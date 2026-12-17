use std::time::Duration;

use jarvix_core::{
    CompactionKind, CompactionOutcome, Core, ModelAdapter, ModelRequest, ModelStream, TurnEvent,
    TurnEventKind, TurnExitReason,
};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;
use termina::event::KeyCode;

use super::super::{
    state::{Activity, Chat, ExchangeItem},
    view,
};

struct PendingAdapter;

impl ModelAdapter for PendingAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn draw_text(chat: &mut Chat) -> String {
    let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
    terminal
        .draw(|frame| view::render(frame, chat, Duration::ZERO))
        .unwrap();
    let buf = terminal.backend().buffer();
    (buf.area.top()..buf.area.bottom())
        .map(|y| {
            (buf.area.left()..buf.area.right())
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn tui_retry_rolls_back_partial_step_output_and_renders_status() {
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("vision".into());
    chat.view.paste("check status");
    chat.handle_key(KeyCode::Enter.into(), &core);
    let turn_id = events.recv().await.unwrap().turn_id;

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Compacted(CompactionOutcome {
            kind: CompactionKind::Prune,
            before_tokens: 10_000,
            after_tokens: 4_000,
        }),
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::ToolCallStarted {
            call_id: "c1".into(),
            name: "exec_command".into(),
            arguments: json!({ "command": "echo ok" }),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::ToolCallFinished {
            call_id: "c1".into(),
            summary: "exit 0".into(),
            is_error: false,
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::StepCompleted {
            summary: "exit 0".into(),
            history_len: 3,
            snapshot: None,
        },
    });

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::ThinkingDelta("partial thought".into()),
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::TextDelta("broken half reply".into()),
    });
    assert_eq!(chat.activity(), Some(Activity::Streaming));

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Retrying {
            attempt: 2,
            max_attempts: 5,
            delay: Duration::from_millis(3_800),
            reason: "model connection was interrupted".into(),
        },
    });
    assert_eq!(
        chat.activity(),
        Some(Activity::Retrying {
            attempt: 2,
            max_attempts: 5,
            delay_secs: 4,
        })
    );
    let screen = draw_text(&mut chat);
    assert!(
        screen.contains("· Retrying (2/5) in 4s…"),
        "expected retrying status in:\n{screen}"
    );
    assert!(
        !screen.contains("broken half reply"),
        "partial failed attempt output should be rolled back:\n{screen}"
    );
    assert_eq!(chat.view.exchanges[0].items.len(), 2);
    assert!(matches!(
        &chat.view.exchanges[0].items[0],
        ExchangeItem::Notice(_)
    ));
    assert!(matches!(
        &chat.view.exchanges[0].items[1],
        ExchangeItem::ToolCall(_)
    ));

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::TextDelta("clean recovered reply".into()),
    });
    assert_eq!(chat.activity(), Some(Activity::Streaming));
    let recovered = draw_text(&mut chat);
    assert!(recovered.contains("clean recovered reply"));
    assert!(!recovered.contains("Retrying"));

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Exited(TurnExitReason::Completed),
    });
    assert_eq!(chat.activity(), None);
}

#[tokio::test]
async fn tui_inserts_steered_prompts_into_transcript_keeps_in_flight_above_and_restores_on_cancel()
{
    use jarvix_core::{ImageContent, ModelOptions, UserMessage};

    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("vision".into());
    chat.set_model_options(ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    });
    chat.view.paste("initial prompt");
    chat.handle_key(KeyCode::Enter.into(), &core);
    let turn_id = events.recv().await.unwrap().turn_id;

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::ToolCallStarted {
            call_id: "c1".into(),
            name: "exec_command".into(),
            arguments: json!({ "command": "sleep 5" }),
        },
    });
    assert_eq!(chat.activity(), Some(Activity::RunningTool));

    chat.view.paste("/compact");
    assert_eq!(chat.pending_steer(KeyCode::Enter.into()), None);
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert_eq!(chat.view.exchanges[0].unconsumed_steers, 0);
    assert_eq!(chat.view.input.lines(), &[""]);
    assert_eq!(
        chat.view.queued_command_summary().as_deref(),
        Some("queued: /compact")
    );

    chat.view.input = super::super::composer::new_editor();
    chat.view.paste("first steer");
    assert_eq!(
        chat.pending_steer(KeyCode::Enter.into()).as_deref(),
        Some("first steer")
    );
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert_eq!(chat.view.input.lines(), &[""]);

    let img = ImageContent {
        media_type: "image/png".into(),
        data: "AAAA".into(),
        width: Some(12),
        height: Some(10),
    };
    chat.view.paste("second steer ");
    chat.view.attach_image_content(img.clone()).unwrap();
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(chat.view.attachments.is_empty());

    chat.view.paste("third steer");
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert_eq!(chat.view.exchanges[0].unconsumed_steers, 3);
    assert_eq!(chat.activity(), Some(Activity::RunningTool));

    let inserted_screen = draw_text(&mut chat);
    assert!(
        inserted_screen.contains("┃ first steer")
            && inserted_screen.contains("┃ second steer [Image #1]")
            && inserted_screen.contains("┃ third steer"),
        "expected steered prompts directly in transcript:\n{inserted_screen}"
    );
    assert!(
        !inserted_screen.contains('↳'),
        "should not render separate queued bar:\n{inserted_screen}"
    );

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::ToolCallOutput {
            call_id: "c1".into(),
            delta: "step1 output".into(),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::ToolCallFinished {
            call_id: "c1".into(),
            summary: "exit 0".into(),
            is_error: false,
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::StepCompleted {
            summary: "exit 0".into(),
            history_len: 3,
            snapshot: None,
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::TextDelta("broken retry draft".into()),
    });
    assert_eq!(chat.activity(), Some(Activity::Streaming));
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Retrying {
            attempt: 1,
            max_attempts: 5,
            delay: Duration::from_secs(2),
            reason: "connection reset".into(),
        },
    });
    assert_eq!(chat.view.exchanges[0].unconsumed_steers, 3);
    assert_eq!(chat.view.exchanges[0].items.len(), 4);

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::UserSteered(UserMessage::text("first steer")),
    });
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::UserSteered(UserMessage::with_images("second steer", vec![img])),
    });
    assert_eq!(chat.view.exchanges[0].unconsumed_steers, 1);
    assert_eq!(chat.activity(), Some(Activity::Waiting));

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::TextDelta("after steers".into()),
    });
    assert_eq!(chat.view.exchanges[0].items.len(), 5);
    assert!(matches!(
        &chat.view.exchanges[0].items[0],
        ExchangeItem::ToolCall(card) if !card.is_running() && card.output == "step1 output"
    ));
    assert!(matches!(
        &chat.view.exchanges[0].items[1],
        ExchangeItem::UserPrompt { text, image_count: 0 } if text == "first steer"
    ));
    assert!(matches!(
        &chat.view.exchanges[0].items[2],
        ExchangeItem::UserPrompt { text, image_count: 1 } if text == "second steer [Image #1]"
    ));
    assert!(matches!(
        &chat.view.exchanges[0].items[3],
        ExchangeItem::Reply(text) if text == "after steers"
    ));
    assert!(matches!(
        &chat.view.exchanges[0].items[4],
        ExchangeItem::UserPrompt { text, image_count: 0 } if text == "third steer"
    ));

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Exited(TurnExitReason::Cancelled),
    });
    assert_eq!(chat.view.exchanges[0].unconsumed_steers, 0);
    assert_eq!(chat.view.exchanges[0].items.len(), 4);
    assert_eq!(chat.view.input.lines(), &["third steer"]);

    let final_screen = draw_text(&mut chat);
    let tool_pos = final_screen.find("1 tool call").unwrap();
    let steer_pos = final_screen.find("┃ first steer").unwrap();
    let reply_pos = final_screen.find("after steers").unwrap();
    assert!(
        tool_pos < steer_pos && steer_pos < reply_pos,
        "expected tool group before steered prompt before reply:\n{final_screen}"
    );
    assert!(
        !final_screen.contains("┃ third steer"),
        "cancelled unconsumed steer should be removed from transcript:\n{final_screen}"
    );

    let core2 = Core::new(PendingAdapter);
    let mut events2 = core2.subscribe();
    let mut text_chat = Chat::new("text-only".into());
    text_chat.view.paste("start");
    text_chat.handle_key(KeyCode::Enter.into(), &core2);
    let _ = events2.recv().await.unwrap();
    text_chat
        .view
        .attach_image_content(ImageContent {
            media_type: "image/png".into(),
            data: "BBBB".into(),
            width: Some(8),
            height: Some(8),
        })
        .unwrap();
    assert_eq!(text_chat.pending_steer(KeyCode::Enter.into()), None);
    text_chat.handle_key(KeyCode::Enter.into(), &core2);
    assert!(
        text_chat
            .view
            .submit_error
            .as_deref()
            .is_some_and(|e| e.contains("does not support image")),
        "err: {:?}",
        text_chat.view.submit_error
    );
    assert_eq!(text_chat.view.attachments.len(), 1);
    assert!(text_chat.view.exchanges[0].items.is_empty());

    let core3 = Core::new(PendingAdapter);
    let mut events3 = core3.subscribe();
    let mut guard_chat = Chat::new("text-only".into());
    guard_chat.view.paste("draft");
    assert_eq!(guard_chat.pending_steer(KeyCode::Enter.into()), None);
    guard_chat.handle_key(KeyCode::Enter.into(), &core3);
    let guard_turn = events3.recv().await.unwrap().turn_id;
    guard_chat.handle_turn_event(TurnEvent {
        turn_id: guard_turn,
        kind: TurnEventKind::Started,
    });
    assert_eq!(guard_chat.pending_steer(KeyCode::Enter.into()), None);
    guard_chat.view.paste("steer text");
    assert_eq!(guard_chat.pending_steer(KeyCode::Char('a').into()), None);
    assert_eq!(
        guard_chat.pending_steer(KeyCode::Enter.into()).as_deref(),
        Some("steer text")
    );
    guard_chat.open_skills(Vec::new());
    assert_eq!(guard_chat.pending_steer(KeyCode::Enter.into()), None);
    guard_chat.view.clear_overlays();
    guard_chat.begin_compaction();
    assert_eq!(guard_chat.pending_steer(KeyCode::Enter.into()), None);
    guard_chat.handle_key(KeyCode::Enter.into(), &core3);
    assert_eq!(guard_chat.view.input.lines(), &["steer text"]);
    assert!(guard_chat.view.exchanges[0].items.is_empty());
    guard_chat.fail_compaction("done".into());
    guard_chat.view.input = super::super::composer::new_editor();
    guard_chat.view.paste("/models");
    assert_eq!(guard_chat.pending_steer(KeyCode::Enter.into()), None);

    guard_chat.view.exchanges[0].append_thinking("t1");
    guard_chat.view.exchanges[0].append_thinking("t2");
    assert!(matches!(
        guard_chat.view.exchanges[0].items.as_slice(),
        [ExchangeItem::Thinking(t)] if t == "t1t2"
    ));
    guard_chat.view.exchanges[0].append_reply("r1");
    guard_chat.view.exchanges[0].append_reply("r2");
    assert!(matches!(
        guard_chat.view.exchanges[0].items.as_slice(),
        [ExchangeItem::Thinking(_), ExchangeItem::Reply(r)] if r == "r1r2"
    ));
    guard_chat.view.exchanges[0].consume_steered_prompt("direct steer".into(), 0);
    assert!(matches!(
        guard_chat.view.exchanges[0].items.last(),
        Some(ExchangeItem::UserPrompt { text, image_count: 0 }) if text == "direct steer"
    ));

    guard_chat.view.exchanges[0].push_steered_prompt("leftover".into(), 0);
    guard_chat.view.input = super::super::composer::new_editor();
    guard_chat.view.paste("user draft");
    guard_chat.handle_turn_event(TurnEvent {
        turn_id: guard_turn,
        kind: TurnEventKind::Exited(TurnExitReason::Cancelled),
    });
    assert_eq!(guard_chat.view.input.lines(), &["user draft"]);

    let core4 = Core::new(PendingAdapter);
    let mut events4 = core4.subscribe();
    guard_chat.view.input = super::super::composer::new_editor();
    guard_chat.view.paste("turn 2");
    guard_chat.handle_key(KeyCode::Enter.into(), &core4);
    let turn2 = events4.recv().await.unwrap().turn_id;
    guard_chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::Started,
    });
    guard_chat.view.exchanges[1].push_steered_prompt("unused".into(), 0);
    guard_chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::Exited(TurnExitReason::Completed),
    });
    assert_eq!(guard_chat.view.input.lines(), &[""]);
}

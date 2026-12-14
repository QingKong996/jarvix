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

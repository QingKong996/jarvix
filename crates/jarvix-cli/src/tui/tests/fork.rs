use super::{
    Chat, ExchangeItem, KeyAction, PendingAdapter, fixtures::test_client, images::sample_image,
    sessions::render_text,
};
use crate::tui::Controller;
use jarvix_core::{
    AssistantContent, AssistantMessage, CompactionKind, CompactionOutcome, Core, Message,
    TextContent, TurnRequest, UserMessage,
};
use jarvix_transport::ForkPoint;
use termina::event::KeyCode;

#[test]
fn slash_completion_and_empty_fork_picker() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("mock".into());
    chat.view.paste("/fo");
    assert!(render_text(&mut chat, 80, 16).contains("Fork conversation into a new session"));
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenFork
    ));
    for key in [KeyCode::Enter, KeyCode::Escape] {
        chat.open_fork(vec![]);
        assert!(render_text(&mut chat, 80, 12).contains("No messages to fork"));
        assert!(matches!(
            chat.handle_key(key.into(), &core),
            KeyAction::Continue
        ));
        assert!(!chat.view.has_overlay());
    }
}

#[tokio::test]
async fn fork_waits_for_a_running_turn() {
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("mock".into());
    chat.view.paste("start");
    chat.handle_key(KeyCode::Enter.into(), &core);
    let started = events.recv().await.unwrap();
    let id = started.turn_id;
    chat.handle_turn_event(started);
    chat.view.paste("/fork");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    assert!(chat.pop_queued_command().is_none());
    assert_eq!(
        chat.view.queued_command_summary().as_deref(),
        Some("queued: /fork")
    );
    core.cancel_turn(id);
}

#[test]
fn picker_defaults_to_latest_and_preserves_history_indices() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("mock".into());
    let points = vec![
        ForkPoint {
            message_index: Some(2),
            turn_number: Some(1),
            preview: "first reply".into(),
            is_latest: false,
        },
        ForkPoint {
            message_index: Some(7),
            turn_number: Some(2),
            preview: "second reply".into(),
            is_latest: true,
        },
    ];
    chat.open_fork(points.clone());
    let screen = render_text(&mut chat, 80, 12);
    let first_pos = screen.find("#1  first reply").unwrap();
    let latest_pos = screen.find("▸ #2  second reply  [latest]").unwrap();
    assert!(first_pos < latest_pos);
    assert!(screen.contains("enter fork"));
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ApplyFork {
            message_index: Some(7)
        }
    ));
    chat.open_fork(points.clone());
    for key in [
        KeyCode::Up,
        KeyCode::Char('k'),
        KeyCode::Down,
        KeyCode::Char('j'),
        KeyCode::Up,
    ] {
        chat.handle_key(key.into(), &core);
    }
    assert!(render_text(&mut chat, 80, 12).contains("▸ #1  first reply"));
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ApplyFork {
            message_index: Some(2)
        }
    ));
    chat.open_fork(points);
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(!chat.view.has_overlay());

    let many: Vec<ForkPoint> = (1..=8)
        .map(|turn| ForkPoint {
            message_index: Some(turn * 2 - 1),
            turn_number: Some(turn),
            preview: format!("reply {turn}"),
            is_latest: turn == 8,
        })
        .collect();
    chat.open_fork(many);
    let bottom = render_text(&mut chat, 80, 7);
    assert!(bottom.contains("▸ #8  reply 8  [latest]"));
    assert!(!bottom.contains("#1  reply 1"));
    for _ in 0..7 {
        chat.handle_key(KeyCode::Up.into(), &core);
    }
    let top = render_text(&mut chat, 80, 7);
    assert!(top.contains("▸ #1  reply 1"));
    assert!(!top.contains("#8  reply 8"));

    chat.begin_compaction();
    chat.finish_compaction(CompactionOutcome {
        kind: CompactionKind::Summary,
        before_tokens: 1_000,
        after_tokens: 200,
    });
    assert!(!chat.view.has_overlay());
}

#[tokio::test]
async fn apply_fork_loads_transcript_up_to_selected_agent_reply() {
    let root = tempfile::tempdir().unwrap();
    let (client, parent) = test_client(root.path(), PendingAdapter);
    let controller = Controller { client };
    let mut chat = Chat::new("mock".into());
    let reply = |text: &str| {
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: text.into() })],
        })
    };
    parent
        .append(&[
            Message::User(UserMessage::text("initial")),
            reply("first reply"),
            Message::User(UserMessage::text("follow-up")),
            reply("second reply"),
        ])
        .unwrap();
    let wakeup_core = Core::new(PendingAdapter);
    let wakeup_id = wakeup_core
        .take_turn(TurnRequest::new("mock", "wakeup"))
        .unwrap();
    wakeup_core.cancel_turn(wakeup_id);
    controller.open_fork(&mut chat);
    chat.show_wakeup(
        wakeup_id,
        "<subagent_event id=\"sa-1\" status=\"idle\">\ndone\n</subagent_event>".into(),
    );
    assert!(!chat.view.has_overlay());

    chat.view.paste("queued draft ");
    chat.view
        .attach_image_content(sample_image("draft", 1, 1))
        .unwrap();
    assert!(!chat.view.attachments.is_empty());
    controller.apply_fork(&mut chat, None);
    assert_eq!(chat.view.exchanges.len(), 2);
    assert!(chat.view.input.lines().join("\n").is_empty());
    assert!(chat.view.attachments.is_empty());
    assert!(
        matches!(chat.view.exchanges[1].items.last(), Some(ExchangeItem::Notice(text)) if text.contains(&parent.id()[..8]))
    );
    controller.apply_fork(&mut chat, Some(1));
    assert_eq!(chat.view.exchanges.len(), 1);
    assert!(chat.view.input.lines().join("\n").is_empty());
    assert!(matches!(
        chat.view.exchanges[0].items.last(),
        Some(ExchangeItem::Notice(_))
    ));
    controller.apply_fork(&mut chat, Some(99));
    assert!(render_text(&mut chat, 80, 16).contains("Invalid fork point"));
}

#[test]
fn sessions_and_archive_pickers_label_forked_sessions_with_origin() {
    use chrono::Utc;
    use jarvix_transport::session_store::{ArchivedSessionSummary, SessionSummary};

    let now = Utc::now();
    let parent_id = "11112222-aaaa-4bbb-8ccc-000000000001".to_owned();
    let fork_id = "33334444-aaaa-4bbb-8ccc-000000000002".to_owned();
    let empty_fork_id = "55556666-aaaa-4bbb-8ccc-000000000003".to_owned();

    let mut chat = Chat::new("mock".into());
    chat.open_sessions(
        vec![
            SessionSummary {
                project_id: String::from("test").try_into().unwrap(),
                title: None,
                title_generating: false,
                parent_session_id: Some(parent_id.clone()),
                id: fork_id.clone(),
                created_at: now.to_rfc3339(),
                updated_at: now,
                preview: "explore option B".into(),
            },
            SessionSummary {
                project_id: String::from("test").try_into().unwrap(),
                title: None,
                title_generating: false,
                parent_session_id: Some(parent_id.clone()),
                id: empty_fork_id,
                created_at: now.to_rfc3339(),
                updated_at: now,
                preview: String::new(),
            },
            SessionSummary {
                project_id: String::from("test").try_into().unwrap(),
                title: None,
                title_generating: false,
                parent_session_id: None,
                id: parent_id.clone(),
                created_at: now.to_rfc3339(),
                updated_at: now,
                preview: "original task".into(),
            },
        ],
        fork_id.clone(),
    );

    let wide = render_text(&mut chat, 110, 14);
    assert!(wide.contains("[fork ← 11112222]  explore option B"));
    assert!(wide.contains("55556666") && wide.contains("[fork ← 11112222]"));
    assert!(wide.contains("11112222") && wide.contains("original task"));
    assert!(wide.contains("[Archive]") && wide.contains("[Delete]"));

    let narrow = render_text(&mut chat, 62, 14);
    assert!(narrow.contains("[fork]") && narrow.contains("[Archive]"));

    chat.open_archive(vec![ArchivedSessionSummary {
        title: Some("Archived title".into()),
        title_generating: false,
        parent_session_id: Some(parent_id),
        id: fork_id,
        archived_at: now,
        updated_at: now,
        preview: "archived fork".into(),
    }]);
    let archived = render_text(&mut chat, 110, 14);
    assert!(archived.contains("[fork ← 11112222]  Archived title"));
    assert!(!archived.contains("archived fork"));
    assert!(archived.contains("[Restore]") && archived.contains("[Delete]"));
}

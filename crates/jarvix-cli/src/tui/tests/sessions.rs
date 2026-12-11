use std::time::Duration;

use chrono::Utc;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, SystemMessage, TextContent, ThinkingContent,
    ToolCallContent, ToolResultMessage, UserMessage,
};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;
use termina::event::KeyCode;

use super::{
    super::{
        state::{Activity, Chat, KeyAction},
        view,
    },
    PendingAdapter, row_text,
};
use crate::session::SessionSummary;

fn render_text(chat: &mut Chat, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| view::render(frame, chat, Duration::ZERO))
        .unwrap();
    let buffer = terminal.backend().buffer();
    (buffer.area.top()..buffer.area.bottom())
        .map(|y| row_text(buffer, y))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn restores_history_into_exchanges_while_hiding_system_messages() {
    let history = vec![
        Message::System(SystemMessage::text("hidden policy")),
        Message::User(UserMessage::text("check status")),
        Message::Assistant(AssistantMessage {
            content: vec![
                AssistantContent::Thinking(ThinkingContent {
                    text: Some("running git status".into()),
                    signature: Some("sig".into()),
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c1".into(),
                    name: "exec_command".into(),
                    arguments: json!({"command": "git status"}),
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c2".into(),
                    name: "exec_command".into(),
                    arguments: json!({"command": "false"}),
                }),
            ],
        }),
        Message::ToolResult(ToolResultMessage::text(
            "c1",
            "exec_command",
            "nothing to commit",
            false,
        )),
        Message::ToolResult(ToolResultMessage::text(
            "c2",
            "exec_command",
            "exit status 1",
            true,
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Working tree is **clean**.".into(),
            })],
        }),
    ];

    let mut chat = Chat::from_history("test-model".into(), &history);
    let rendered = render_text(&mut chat, 80, 30);
    assert!(!rendered.contains("hidden policy"));
    assert!(rendered.contains("check status"));
    assert!(rendered.contains("running git status"));
    assert!(rendered.contains("nothing to commit"));
    assert!(rendered.contains("exit status 1"));
    assert!(rendered.contains("error"));
    assert!(rendered.contains("Working tree is clean."));
}

#[test]
fn session_picker_navigates_both_directions_and_handles_empty_and_escape() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    let now = Utc::now();
    chat.open_sessions(
        vec![
            SessionSummary {
                id: "11112222-aaaa-4bbb-8ccc-000000000001".into(),
                created_at: now.to_rfc3339(),
                updated_at: now,
                turns: 3,
                preview: "refactor transcript".into(),
            },
            SessionSummary {
                id: "33334444-aaaa-4bbb-8ccc-000000000002".into(),
                created_at: now.to_rfc3339(),
                updated_at: now,
                turns: 1,
                preview: "add sessions".into(),
            },
        ],
        "11112222-aaaa-4bbb-8ccc-000000000001".into(),
    );

    let initial = render_text(&mut chat, 80, 16);
    assert!(initial.contains("▸ 11112222"), "screen:\n{initial}");
    assert!(initial.contains("●"), "screen:\n{initial}");
    assert!(initial.contains("  33334444"), "screen:\n{initial}");

    chat.handle_key(KeyCode::Char('j').into(), &core);
    let moved_down = render_text(&mut chat, 80, 16);
    assert!(moved_down.contains("▸ 33334444"), "screen:\n{moved_down}");

    chat.handle_key(KeyCode::Char('k').into(), &core);
    let moved_up = render_text(&mut chat, 80, 16);
    assert!(moved_up.contains("▸ 11112222"), "screen:\n{moved_up}");

    chat.handle_key(KeyCode::Down.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ResumeSession(ref id) if id == "33334444-aaaa-4bbb-8ccc-000000000002"
    ));

    chat.open_sessions(Vec::new(), "none".into());
    let empty_view = render_text(&mut chat, 80, 16);
    assert!(empty_view.contains("No sessions"));
    assert!(matches!(
        chat.handle_key(KeyCode::Escape.into(), &core),
        KeyAction::Continue
    ));
    let after_escape = render_text(&mut chat, 80, 16);
    assert!(!after_escape.contains("No sessions"));
}

#[tokio::test]
async fn slash_completion_aligns_filters_accepts_and_ignores_non_commands() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    chat.handle_key(KeyCode::Char('/').into(), &core);
    let screen = render_text(&mut chat, 80, 20);
    assert!(screen.contains("▸ /sessions"), "screen:\n{screen}");
    assert!(
        screen.contains("Resume workspace sessions"),
        "screen:\n{screen}"
    );
    let prompt_slash_col = screen
        .lines()
        .find(|line| line.contains("› /"))
        .and_then(|line| line.chars().position(|ch| ch == '/'));
    let item_slash_col = screen
        .lines()
        .find(|line| line.contains("▸ /sessions"))
        .and_then(|line| line.chars().position(|ch| ch == '/'));
    assert_eq!(prompt_slash_col, item_slash_col, "screen:\n{screen}");

    chat.handle_key(KeyCode::Tab.into(), &core);
    let after_tab = render_text(&mut chat, 80, 20);
    assert!(
        !after_tab.contains('\t') && after_tab.contains("▸ /sessions"),
        "Tab should keep completion active without inserting tab:\n{after_tab}"
    );

    chat.handle_key(KeyCode::Char(' ').into(), &core);
    let after_space = render_text(&mut chat, 80, 20);
    assert!(after_space.contains("/sessions "), "screen:\n{after_space}");
    assert!(
        !after_space.contains("▸ /sessions"),
        "popup should close after Space accept:\n{after_space}"
    );
    chat.view.paste("abc123");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ResumeSession(ref id) if id == "abc123"
    ));

    chat.view.paste("/zzz");
    let no_match = render_text(&mut chat, 80, 20);
    assert!(
        !no_match.contains("▸ /sessions"),
        "unknown slash prefix must not show completion:\n{no_match}"
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    assert!(
        matches!(chat.activity(), Some(Activity::Waiting)),
        "non-command slash text should submit as a normal prompt"
    );

    let mut fresh = Chat::new("test-model".into());
    fresh.view.paste("/s");
    fresh.handle_key(KeyCode::Escape.into(), &core);
    let dismissed = render_text(&mut fresh, 80, 20);
    assert!(!dismissed.contains("▸ /sessions"), "screen:\n{dismissed}");

    fresh.handle_key(KeyCode::Char('e').into(), &core);
    let reopened = render_text(&mut fresh, 80, 20);
    assert!(reopened.contains("▸ /sessions"), "screen:\n{reopened}");
    assert!(matches!(
        fresh.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenSessions
    ));
}

use std::time::Duration;

use chrono::Utc;
use jarvix_core::{
    AssistantContent, AssistantMessage, CompactionConfig, Core, Message, SystemMessage,
    TURN_CANCELLED_NOTICE, TextContent, ThinkingContent, ToolCallContent, ToolResultMessage,
    UserMessage,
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
use crate::{
    session::SessionSummary,
    skills::{SkillEntry, SkillInvocation},
};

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
        Message::System(SystemMessage::text(
            "<compaction_summary>\nhidden summary body\n</compaction_summary>",
        )),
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
        Message::User(UserMessage::text("aborted task")),
        Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
    ];

    let mut chat = Chat::from_history("test-model".into(), &history);
    chat.set_compaction_config(CompactionConfig {
        context_window: Some(100_000),
        max_output_tokens: Some(8_192),
    });
    chat.set_context_tokens(42_000);
    let rendered = render_text(&mut chat, 80, 30);
    assert!(!rendered.contains("hidden policy"));
    assert!(!rendered.contains("hidden summary body"));
    assert!(!rendered.contains(TURN_CANCELLED_NOTICE));
    assert!(rendered.contains("· Earlier context compacted"));
    assert!(rendered.contains("check status"));
    assert!(rendered.contains("running git status"));
    assert!(rendered.contains("nothing to commit"));
    assert!(rendered.contains("exit status 1"));
    assert!(rendered.contains("error"));
    assert!(rendered.contains("Working tree is clean."));
    assert!(rendered.contains("aborted task"));
    assert!(rendered.contains("· Cancelled"));
    assert!(
        rendered
            .lines()
            .any(|line| line.contains('╰') && line.contains("42%")),
        "expected context usage percentage on composer bottom border:\n{rendered}"
    );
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
    assert!(screen.contains("▸ /compact"), "screen:\n{screen}");
    assert!(
        screen.contains("Compact conversation history"),
        "screen:\n{screen}"
    );
    let prompt_slash_col = screen
        .lines()
        .find(|line| line.contains("› /"))
        .and_then(|line| line.chars().position(|ch| ch == '/'));
    let item_slash_col = screen
        .lines()
        .find(|line| line.contains("▸ /compact"))
        .and_then(|line| line.chars().position(|ch| ch == '/'));
    assert_eq!(prompt_slash_col, item_slash_col, "screen:\n{screen}");

    chat.handle_key(KeyCode::Tab.into(), &core);
    let after_first_tab = render_text(&mut chat, 80, 20);
    assert!(
        !after_first_tab.contains('\t') && after_first_tab.contains("▸ /models"),
        "First Tab should cycle completion to /models:\n{after_first_tab}"
    );
    assert!(
        after_first_tab.contains("Switch model and reasoning effort"),
        "screen:\n{after_first_tab}"
    );

    chat.handle_key(KeyCode::Tab.into(), &core);
    let after_second_tab = render_text(&mut chat, 80, 20);
    assert!(
        after_second_tab.contains("▸ /provider"),
        "Second Tab should cycle completion to /provider:\n{after_second_tab}"
    );

    chat.handle_key(KeyCode::Tab.into(), &core);
    let after_third_tab = render_text(&mut chat, 80, 20);
    assert!(
        after_third_tab.contains("▸ /sessions"),
        "Third Tab should cycle completion to /sessions:\n{after_third_tab}"
    );
    assert!(
        after_third_tab.contains("Resume workspace sessions"),
        "screen:\n{after_third_tab}"
    );

    chat.handle_key(KeyCode::Tab.into(), &core);
    let after_fourth_tab = render_text(&mut chat, 80, 20);
    assert!(
        after_fourth_tab.contains("▸ /skills"),
        "Fourth Tab should cycle to /skills:\n{after_fourth_tab}"
    );
    assert!(
        after_fourth_tab.contains("Enable or disable skills"),
        "screen:\n{after_fourth_tab}"
    );

    chat.handle_key(KeyCode::BackTab.into(), &core);
    let after_backtab = render_text(&mut chat, 80, 20);
    assert!(
        after_backtab.contains("▸ /sessions"),
        "BackTab should cycle back to /sessions:\n{after_backtab}"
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

    chat.view.paste("/compact keep auth");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Compact(Some(ref focus)) if focus == "keep auth"
    ));

    chat.view.paste("/pr");
    let filtered_provider = render_text(&mut chat, 80, 20);
    assert!(
        filtered_provider.contains("▸ /provider") && !filtered_provider.contains("/models"),
        "screen:\n{filtered_provider}"
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenProvider
    ));

    chat.view.paste("/sk");
    let filtered_skill = render_text(&mut chat, 80, 20);
    assert!(
        filtered_skill.contains("▸ /skills") && !filtered_skill.contains("/sessions"),
        "screen:\n{filtered_skill}"
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenSkills
    ));

    chat.view.paste("/zzz");
    let no_match = render_text(&mut chat, 80, 20);
    assert!(
        !no_match.contains("▸ /sessions") && !no_match.contains("▸ /skills"),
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
    fresh.view.paste("/se");
    fresh.handle_key(KeyCode::Escape.into(), &core);
    let dismissed = render_text(&mut fresh, 80, 20);
    assert!(!dismissed.contains("▸ /sessions"), "screen:\n{dismissed}");

    fresh.handle_key(KeyCode::Char('s').into(), &core);
    let reopened = render_text(&mut fresh, 80, 20);
    assert!(reopened.contains("▸ /sessions"), "screen:\n{reopened}");
    assert!(matches!(
        fresh.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenSessions
    ));
}

#[test]
fn skills_management_page_toggles_multiple_skills_and_applies_on_escape() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    chat.open_skills(vec![
        SkillEntry {
            name: "alpha".into(),
            description: "First skill".into(),
            argument_hint: None,
            invocation: SkillInvocation::AutoAndManual,
            enabled: true,
        },
        SkillEntry {
            name: "beta".into(),
            description: "Second skill".into(),
            argument_hint: Some("<target>".into()),
            invocation: SkillInvocation::ManualOnly,
            enabled: false,
        },
        SkillEntry {
            name: "gamma".into(),
            description: "Background skill".into(),
            argument_hint: None,
            invocation: SkillInvocation::AutoOnly,
            enabled: true,
        },
    ]);

    let initial = render_text(&mut chat, 88, 16);
    assert!(initial.contains("Skills"), "screen:\n{initial}");
    assert!(initial.contains("▸ [x] alpha"), "screen:\n{initial}");
    assert!(initial.contains("[auto+manual]"), "screen:\n{initial}");
    assert!(initial.contains("  [ ] beta"), "screen:\n{initial}");
    assert!(initial.contains("[manual]"), "screen:\n{initial}");
    assert!(initial.contains("  [x] gamma"), "screen:\n{initial}");
    assert!(initial.contains("[auto]"), "screen:\n{initial}");
    assert!(initial.contains("First skill"), "screen:\n{initial}");

    assert!(matches!(
        chat.handle_key(KeyCode::Escape.into(), &core),
        KeyAction::Continue
    ));

    chat.open_skills(vec![
        SkillEntry {
            name: "alpha".into(),
            description: "First skill".into(),
            argument_hint: None,
            invocation: SkillInvocation::AutoAndManual,
            enabled: true,
        },
        SkillEntry {
            name: "beta".into(),
            description: "Second skill".into(),
            argument_hint: None,
            invocation: SkillInvocation::ManualOnly,
            enabled: false,
        },
    ]);
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Enter.into(), &core);
    let toggled = render_text(&mut chat, 80, 16);
    assert!(toggled.contains("  [ ] alpha"), "screen:\n{toggled}");
    assert!(toggled.contains("▸ [x] beta"), "screen:\n{toggled}");

    let KeyAction::ApplySkills(applied) = chat.handle_key(KeyCode::Escape.into(), &core) else {
        panic!("expected ApplySkills after toggling");
    };
    assert_eq!(applied.len(), 2);
    assert!(!applied[0].enabled);
    assert!(applied[1].enabled);

    chat.open_skills(Vec::new());
    let empty = render_text(&mut chat, 80, 16);
    assert!(empty.contains("No skills"), "screen:\n{empty}");
}

#[test]
fn dollar_completion_tags_user_invocable_skills_and_replaces_inline() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());
    chat.set_skills(vec![
        SkillEntry {
            name: "deploy".into(),
            description: "Deploy service".into(),
            argument_hint: Some("<env>".into()),
            invocation: SkillInvocation::ManualOnly,
            enabled: true,
        },
        SkillEntry {
            name: "tdd".into(),
            description: "Test-driven loop".into(),
            argument_hint: None,
            invocation: SkillInvocation::AutoAndManual,
            enabled: true,
        },
        SkillEntry {
            name: "internal".into(),
            description: "Hidden from dollar menu".into(),
            argument_hint: None,
            invocation: SkillInvocation::AutoOnly,
            enabled: true,
        },
        SkillEntry {
            name: "off".into(),
            description: "Disabled skill".into(),
            argument_hint: None,
            invocation: SkillInvocation::ManualOnly,
            enabled: false,
        },
    ]);

    chat.handle_key(KeyCode::Char('/').into(), &core);
    let slash_screen = render_text(&mut chat, 96, 20);
    assert!(
        slash_screen.contains("/sessions"),
        "screen:\n{slash_screen}"
    );
    assert!(slash_screen.contains("/skills"), "screen:\n{slash_screen}");
    assert!(!slash_screen.contains("deploy"), "screen:\n{slash_screen}");
    assert!(!slash_screen.contains("tdd"), "screen:\n{slash_screen}");
    chat.handle_key(KeyCode::Backspace.into(), &core);

    chat.handle_key(KeyCode::Char('$').into(), &core);
    let screen = render_text(&mut chat, 96, 20);
    assert!(screen.contains("$deploy"), "screen:\n{screen}");
    assert!(screen.contains("[manual]"), "screen:\n{screen}");
    assert!(screen.contains("<env>"), "screen:\n{screen}");
    assert!(screen.contains("$tdd"), "screen:\n{screen}");
    assert!(screen.contains("[auto+manual]"), "screen:\n{screen}");
    assert!(!screen.contains("$internal"), "screen:\n{screen}");
    assert!(!screen.contains("$off"), "screen:\n{screen}");
    chat.handle_key(KeyCode::Backspace.into(), &core);

    chat.view.paste("use $td");
    let mid_screen = render_text(&mut chat, 96, 20);
    assert!(mid_screen.contains("▸ $tdd"), "screen:\n{mid_screen}");
    assert!(chat.pending_submit_prompt(KeyCode::Enter.into()).is_none());
    chat.handle_key(KeyCode::Enter.into(), &core);
    let after_first = render_text(&mut chat, 96, 20);
    assert!(after_first.contains("use $tdd "), "screen:\n{after_first}");
    assert!(!after_first.contains("▸ $tdd"), "screen:\n{after_first}");

    chat.view.paste("and $de");
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    chat.view.paste("prod");
    assert_eq!(
        chat.pending_submit_prompt(KeyCode::Enter.into()).as_deref(),
        Some("use $tdd and $deploy prod")
    );
}

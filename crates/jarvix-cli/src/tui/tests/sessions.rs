mod goal;
mod titles;

use std::{sync::Arc, time::Duration};

use chrono::Utc;
use jarvix_core::{
    AssistantContent, AssistantMessage, CompactionConfig, ConversationSession, Core, Message,
    SystemMessage, TURN_CANCELLED_NOTICE, TextContent, ThinkingContent, ToolCallContent,
    ToolResultMessage, UserMessage,
};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::{PendingAdapter, row_text};
use crate::tui::{
    state::{Activity, Chat, KeyAction, RewindEntry, RewindMode},
    view,
};
use jarvix_runtime::{
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::{CheckpointKind, CheckpointManager, DiffSummary},
    config::ConfigPaths,
    models::ModelManager,
    session_store::{SessionStore, SessionSummary},
    skills::{SkillEntry, SkillInvocation, SkillsDirs, SkillsTracker},
};

pub(super) fn render_text(chat: &mut Chat, width: u16, height: u16) -> String {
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

    let core = Core::new(PendingAdapter);
    let mut chat = Chat::from_history("test-model".into(), &history);
    chat.set_compaction_config(CompactionConfig {
        context_window: Some(100_000),
        max_output_tokens: Some(8_192),
    });
    chat.set_context_tokens(42_000);
    let collapsed = render_text(&mut chat, 80, 30);
    assert!(collapsed.contains("▸ 2 tool calls · thought"));
    assert!(collapsed.contains("Working tree is clean."));

    chat.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);
    let rendered = render_text(&mut chat, 80, 36);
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
    let last = rendered.lines().last().unwrap_or_default().trim_end();
    assert!(last.ends_with("42%"), "rendered:\n{rendered}");
    assert!(
        !rendered
            .lines()
            .any(|l| l.contains('╰') && l.contains("42%"))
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
                project_id: String::from("test").try_into().unwrap(),
                title: None,
                title_generating: false,
                parent_session_id: None,
                id: "11112222-aaaa-4bbb-8ccc-000000000001".into(),
                created_at: now.to_rfc3339(),
                updated_at: now,
                preview: "refactor transcript".into(),
            },
            SessionSummary {
                project_id: String::from("test").try_into().unwrap(),
                title: None,
                title_generating: false,
                parent_session_id: None,
                id: "33334444-aaaa-4bbb-8ccc-000000000002".into(),
                created_at: now.to_rfc3339(),
                updated_at: now,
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
    assert!(screen.contains("▸ /archive"), "screen:\n{screen}");
    assert!(
        screen.contains("Manage archived sessions"),
        "screen:\n{screen}"
    );
    let prompt_slash_col = screen
        .lines()
        .find(|line| line.contains("› /"))
        .and_then(|line| line.chars().position(|ch| ch == '/'));
    let item_slash_col = screen
        .lines()
        .find(|line| line.contains("▸ /archive"))
        .and_then(|line| line.chars().position(|ch| ch == '/'));
    assert_eq!(prompt_slash_col, item_slash_col, "screen:\n{screen}");

    chat.handle_key(KeyCode::Up.into(), &core);
    let wrapped_up = render_text(&mut chat, 80, 20);
    assert!(
        wrapped_up.contains("▸ /subagents"),
        "Up from first item should wrap to /subagents:\n{wrapped_up}"
    );
    chat.handle_key(KeyCode::Down.into(), &core);
    let wrapped_down = render_text(&mut chat, 80, 20);
    assert!(
        wrapped_down.contains("▸ /archive"),
        "Down from last item should wrap to /archive:\n{wrapped_down}"
    );

    for (cmd, desc) in [
        ("/btw", "Open a side chat with image viewing"),
        ("/compact", "Compact conversation history"),
        ("/exit", "Exit Jarvix"),
        ("/fork", "Fork conversation into a new session"),
        ("/goal", "View or set a goal"),
        ("/models", "Switch model and reasoning effort"),
        ("/new", "Start a new session"),
        ("/permissions", "Set shell permissions"),
        ("/provider", "Configure providers and sync models"),
        ("/rewind", "Rewind conversation or files to a checkpoint"),
        ("/sessions", "Manage workspace sessions"),
        ("/skills", "Enable or disable skills"),
    ] {
        chat.handle_key(KeyCode::Down.into(), &core);
        let screen = render_text(&mut chat, 80, 20);
        assert!(
            screen.contains(&format!("▸ {cmd}")),
            "expected {cmd} selected:\n{screen}"
        );
        assert!(screen.contains(desc), "screen:\n{screen}");
    }

    chat.handle_key(KeyCode::Up.into(), &core);
    let after_up = render_text(&mut chat, 80, 20);
    assert!(
        after_up.contains("▸ /sessions"),
        "Up should move back to /sessions:\n{after_up}"
    );

    chat.handle_key(KeyCode::Tab.into(), &core);
    let after_tab = render_text(&mut chat, 80, 20);
    assert!(
        !after_tab.contains('\t') && after_tab.contains("/sessions "),
        "Tab should accept /sessions into input:\n{after_tab}"
    );
    assert!(
        !after_tab.contains("▸ /sessions"),
        "popup should close after Tab accept:\n{after_tab}"
    );
    chat.view.paste("abc123");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ResumeSession(ref id) if id == "abc123"
    ));

    chat.view.paste("/com");
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    chat.view.paste("keep auth");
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
    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Up.into(), &core);
    assert!(render_text(&mut chat, 80, 16).contains("▸ [ ] alpha"));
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
        slash_screen.contains("/archive")
            && slash_screen.contains("/btw")
            && slash_screen.contains("/fork"),
        "screen:\n{slash_screen}"
    );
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
    assert!(chat.pending_submit(KeyCode::Enter.into()).is_none());
    chat.handle_key(KeyCode::Enter.into(), &core);
    let after_first = render_text(&mut chat, 96, 20);
    assert!(after_first.contains("use $tdd "), "screen:\n{after_first}");
    assert!(!after_first.contains("▸ $tdd"), "screen:\n{after_first}");

    chat.view.paste("and $de");
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.view.paste("prod");
    assert_eq!(
        chat.pending_submit(KeyCode::Enter.into()),
        Some((
            "use $tdd and $deploy prod".into(),
            Some("use $tdd and $deploy prod".into()),
        ))
    );
}

#[test]
fn rewind_picker_navigates_unified_modes_and_handles_chat_only_and_empty() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    chat.view.paste("/rew");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenRewind
    ));

    let now = Utc::now();
    chat.open_rewind(vec![
        RewindEntry {
            skipped: vec![],
            included: vec![],
            id: "step-1".into(),
            kind: CheckpointKind::Step,
            label: "apply_patch: app.txt".into(),
            created_at: now,
            diff: Some(DiffSummary {
                added: 0,
                modified: 1,
                deleted: 0,
            }),
        },
        RewindEntry {
            skipped: vec![],
            included: vec![],
            id: "turn-1".into(),
            kind: CheckpointKind::Turn,
            label: "update app".into(),
            created_at: now,
            diff: None,
        },
    ]);

    let list_view = render_text(&mut chat, 96, 16);
    assert!(list_view.contains("Rewind"), "screen:\n{list_view}");
    assert!(list_view.contains("[step]"), "screen:\n{list_view}");
    assert!(list_view.contains("1 file (~1)"), "screen:\n{list_view}");
    assert!(list_view.contains("[chat only]"), "screen:\n{list_view}");

    // Enter opens mode selector with all 3 unified modes for a Step with diff.
    chat.handle_key(KeyCode::Enter.into(), &core);
    let mode_view = render_text(&mut chat, 96, 16);
    assert!(
        mode_view.contains("Restore chat & code"),
        "screen:\n{mode_view}"
    );
    assert!(
        mode_view.contains("Restore code only"),
        "screen:\n{mode_view}"
    );
    assert!(
        mode_view.contains("Restore chat only"),
        "screen:\n{mode_view}"
    );

    // Backspace returns to checkpoint list; j twice clamps at last entry, k returns to index 0.
    chat.handle_key(KeyCode::Backspace.into(), &core);
    chat.handle_key(KeyCode::Char('j').into(), &core);
    chat.handle_key(KeyCode::Char('j').into(), &core);
    chat.handle_key(KeyCode::Char('k').into(), &core);
    assert!(render_text(&mut chat, 96, 16).contains("▸ [step]"));
    chat.handle_key(KeyCode::Char('j').into(), &core);
    chat.handle_key(KeyCode::Enter.into(), &core);
    let chat_only_view = render_text(&mut chat, 96, 16);
    assert!(
        chat_only_view.contains("Restore chat only"),
        "screen:\n{chat_only_view}"
    );
    assert!(
        !chat_only_view.contains("Restore code only"),
        "screen:\n{chat_only_view}"
    );

    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ApplyRewind {
            ref checkpoint_id,
            mode: RewindMode::ChatOnly,
        } if checkpoint_id == "turn-1"
    ));

    assert!(RewindMode::ChatAndCode.restores_chat());
    assert!(RewindMode::ChatAndCode.restores_code());
    assert!(RewindMode::CodeOnly.restores_code());
    assert!(!RewindMode::CodeOnly.restores_chat());
    assert!(RewindMode::ChatOnly.restores_chat());
    assert!(!RewindMode::ChatOnly.restores_code());

    // Reopen and press Down 3x (clamps at index 2) then k -> index 1 (CodeOnly).
    chat.open_rewind(vec![RewindEntry {
        skipped: vec![],
        included: vec![],
        id: "step-1".into(),
        kind: CheckpointKind::Step,
        label: "apply_patch: app.txt".into(),
        created_at: now,
        diff: Some(DiffSummary {
            added: 1,
            modified: 0,
            deleted: 0,
        }),
    }]);
    chat.handle_key(KeyCode::Enter.into(), &core);
    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Char('k').into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ApplyRewind {
            ref checkpoint_id,
            mode: RewindMode::CodeOnly,
        } if checkpoint_id == "step-1"
    ));

    chat.open_rewind(Vec::new());
    let empty_view = render_text(&mut chat, 80, 14);
    assert!(
        empty_view.contains("No checkpoints"),
        "screen:\n{empty_view}"
    );
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(!render_text(&mut chat, 80, 14).contains("No checkpoints"));

    // Escape closes checkpoint list; overlays gate normal submit & completion independently.
    chat.view.paste("plain prompt");
    chat.open_sessions(Vec::new(), "none".into());
    assert!(chat.pending_submit(KeyCode::Enter.into()).is_none());
    chat.open_provider(super::models::sample_snapshot(), |_| Vec::new());
    assert!(chat.pending_submit(KeyCode::Enter.into()).is_none());
    chat.open_rewind(Vec::new());
    let stacked = render_text(&mut chat, 80, 14);
    assert!(stacked.contains("No checkpoints"), "screen:\n{stacked}");
    assert!(!stacked.contains("No sessions"), "screen:\n{stacked}");
    assert!(chat.pending_submit(KeyCode::Enter.into()).is_none());
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(!render_text(&mut chat, 80, 14).contains("No checkpoints"));
    assert_eq!(
        chat.pending_submit(KeyCode::Enter.into()),
        Some(("plain prompt".into(), Some("plain prompt".into())))
    );

    chat.view.paste("\n");
    let mut slash_chat = Chat::new("test-model".into());
    slash_chat.view.paste("/re");
    assert!(slash_chat.view.completion(false).is_some());
    slash_chat.open_rewind(Vec::new());
    assert!(slash_chat.view.completion(false).is_none());

    chat.show_error("boom rewind".into());
    assert!(render_text(&mut chat, 80, 14).contains("boom rewind"));
}

#[test]
fn runtime_apply_rewind_injects_prompts_for_partial_modes_and_prefills_only_turn_prompts() {
    let ws = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(ws.path().join("app.txt"), "v1\n").unwrap();

    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let session = Arc::new(store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "test-model",
    ));
    let agents = AgentsTracker::new(
        ws.path().to_path_buf(),
        AgentsDirs {
            jarvix_home: None,
            agents_home: None,
        },
    );
    let skills = SkillsTracker::new(
        ws.path().to_path_buf(),
        SkillsDirs {
            jarvix_home: None,
            agents_home: None,
        },
    );
    let models = ModelManager::load(
        ws.path(),
        ConfigPaths {
            jarvix_home: Some(home.path().to_path_buf()),
            models_dev_url: Some("http://127.0.0.1:1/unused".into()),
        },
    );
    let checkpoints = std::sync::Arc::new(std::sync::Mutex::new(CheckpointManager::with_roots(
        ws.path().to_path_buf(),
        home.path().join("checkpoints"),
    )));
    let mut runtime = jarvix_runtime::RuntimeState::new(
        store,
        ws.path().to_path_buf(),
        session,
        agents,
        skills,
        models,
        checkpoints,
    );
    let core = Core::new(PendingAdapter).with_session(Arc::clone(&runtime.session));
    let mut chat = Chat::new("test-model".into());

    // Turn 1 starts at v1.
    runtime
        .prepare_turn(&core, "rewrite app to v2", Some("rewrite app to v2"))
        .unwrap();
    let turn1_id = runtime.session.checkpoints()[0].id.clone();

    // Simulate Step 1 modifying app.txt -> v2 and committing Step 1 messages.
    std::fs::write(ws.path().join("app.txt"), "v2\n").unwrap();
    let step1_snapshot = runtime
        .checkpoints
        .lock()
        .unwrap()
        .capture_active_step_if_changed(Utc::now().timestamp_millis());
    assert!(step1_snapshot.is_some());
    let step1_msgs = vec![
        Message::User(UserMessage::text("rewrite app to v2")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "c1".into(),
                name: "apply_patch".into(),
                arguments: json!({}),
            })],
        }),
        Message::ToolResult(ToolResultMessage::text("c1", "apply_patch", "ok", false)),
    ];
    runtime.session.append(&step1_msgs).unwrap();
    ConversationSession::on_step_completed(
        runtime.session.as_ref(),
        "apply_patch: app.txt",
        step1_msgs.len(),
        step1_snapshot.as_ref(),
    );
    let step1_id = runtime.session.checkpoints()[1].id.clone();

    // Simulate final assistant reply and disk change to v3.
    std::fs::write(ws.path().join("app.txt"), "v3\n").unwrap();
    runtime
        .session
        .push(Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "finished v3".into(),
            })],
        }))
        .unwrap();
    runtime.observe_turn_event(
        &core,
        &jarvix_core::TurnEventKind::Exited(jarvix_core::TurnExitReason::Completed),
    );
    let shadow_dir = home.path().join("checkpoints").join(format!(
        "{}.git",
        jarvix_runtime::checkpoint::workspace_hash(ws.path())
    ));
    assert!(
        shadow_dir
            .join("refs")
            .join("checkpoint-done")
            .join(runtime.session.id())
            .join("t1")
            .is_file(),
        "completed turn must record done ref"
    );

    // 1. CodeOnly to step1: restores disk to v2, keeps chat, records backup, injects system prompt.
    let session = runtime.session.clone();
    let core = Arc::new(core);
    let controller = crate::tui::Controller::from_workspace(&core, runtime);
    let cp_count_before_code_only = session.checkpoints().len();
    controller.apply_rewind(&mut chat, &step1_id, RewindMode::CodeOnly);
    assert!(render_text(&mut chat, 96, 20).contains("· Rewound 1 file (~1)"));
    assert_eq!(
        std::fs::read_to_string(ws.path().join("app.txt")).unwrap(),
        "v2\n"
    );
    assert_eq!(session.checkpoints().len(), cp_count_before_code_only + 1);
    assert_eq!(
        session.checkpoints().last().unwrap().kind,
        CheckpointKind::Backup
    );
    assert!(matches!(
        core.history().last(),
        Some(Message::System(sys)) if sys.text.contains("Workspace files were restored")
    ));

    // 2. ChatOnly to turn1: keeps disk at v2, rewinds chat to [] + system prompt, NO backup created, prefills Turn prompt.
    let cp_count_before_chat_only = session.checkpoints().len();
    controller.apply_rewind(&mut chat, &turn1_id, RewindMode::ChatOnly);
    assert_eq!(
        std::fs::read_to_string(ws.path().join("app.txt")).unwrap(),
        "v2\n"
    );
    assert_eq!(session.checkpoints().len(), cp_count_before_chat_only);
    assert_eq!(core.history().len(), 1);
    assert!(matches!(
        core.history().last(),
        Some(Message::System(sys)) if sys.text.contains("Conversation history was rewound")
    ));
    assert_eq!(
        chat.pending_submit(KeyCode::Enter.into()),
        Some(("rewrite app to v2".into(), Some("rewrite app to v2".into()),))
    );

    // 3. ChatAndCode to step1 then turn1: verifies tracker/token refresh and Turn-only prompt prefill.
    std::fs::write(ws.path().join("app.txt"), "v3\n").unwrap();
    chat.set_compaction_config(CompactionConfig {
        context_window: Some(100_000),
        max_output_tokens: Some(8_192),
    });
    chat.set_context_tokens(90_000);
    controller.open_rewind(&mut chat);
    controller.apply_rewind(&mut chat, &step1_id, RewindMode::ChatAndCode);
    assert_eq!(
        std::fs::read_to_string(ws.path().join("app.txt")).unwrap(),
        "v2\n"
    );
    assert_eq!(core.history(), step1_msgs);
    assert!(!render_text(&mut chat, 96, 20).contains("90%"));
    assert!(
        !core
            .history()
            .iter()
            .any(|m| matches!(m, Message::System(s) if s.text.contains("rewound") || s.text.contains("restored")))
    );
    controller.apply_rewind(&mut chat, &turn1_id, RewindMode::ChatAndCode);
    assert_eq!(
        chat.pending_submit(KeyCode::Enter.into()),
        Some(("rewrite app to v2".into(), Some("rewrite app to v2".into()),))
    );

    // Reopening session in a fresh runtime restores last_tree_hash for immediate step dedup.
    std::fs::write(ws.path().join("app.txt"), "v2\n").unwrap();
    let reopened_store =
        SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let reopened_sess = reopened_store.open(session.id()).unwrap();

    let reopened_cp = std::sync::Arc::new(std::sync::Mutex::new(CheckpointManager::with_roots(
        ws.path().to_path_buf(),
        home.path().join("checkpoints"),
    )));
    let reopened_rt = jarvix_runtime::RuntimeState::new(
        reopened_store,
        ws.path().to_path_buf(),
        Arc::new(reopened_sess),
        AgentsTracker::new(
            ws.path().to_path_buf(),
            AgentsDirs {
                jarvix_home: None,
                agents_home: None,
            },
        ),
        SkillsTracker::new(
            ws.path().to_path_buf(),
            SkillsDirs {
                jarvix_home: None,
                agents_home: None,
            },
        ),
        ModelManager::load(
            ws.path(),
            ConfigPaths {
                jarvix_home: Some(home.path().to_path_buf()),
                models_dev_url: Some("http://127.0.0.1:1/unused".into()),
            },
        ),
        reopened_cp,
    );
    assert_eq!(
        reopened_rt
            .checkpoints
            .lock()
            .unwrap()
            .capture_step_if_changed(session.id(), 99, Utc::now().timestamp_millis()),
        None
    );

    // 4. Cancelled turn must not mark the turn completed in shadow git; unknown checkpoint surfaces error.
    controller.apply_rewind(&mut chat, "missing-cp", RewindMode::ChatOnly);
    assert!(render_text(&mut chat, 80, 14).contains("checkpoint not found: missing-cp"));

    let mut runtime = reopened_rt;
    let core = Core::new(PendingAdapter).with_session(runtime.session.clone());
    runtime
        .prepare_turn(
            &core,
            "  cancelled   turn\nline ",
            Some("  cancelled   turn\nline "),
        )
        .unwrap();
    assert_eq!(
        runtime.session.checkpoints().last().unwrap().label,
        "cancelled turn line"
    );
    let cancelled_turn_seq = runtime.session.checkpoints().last().unwrap().turn_seq;
    runtime.observe_turn_event(
        &core,
        &jarvix_core::TurnEventKind::Exited(jarvix_core::TurnExitReason::Cancelled),
    );
    let done_ref = shadow_dir
        .join("refs")
        .join("checkpoint-done")
        .join(session.id())
        .join(format!("t{cancelled_turn_seq}"));
    assert!(
        !done_ref.exists(),
        "cancelled turn must not create done ref"
    );
}

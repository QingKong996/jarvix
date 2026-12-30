use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::Utc;
use jarvix_adapter::ProviderProtocol;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, TextContent, TurnEventKind, UserContent,
    UserMessage,
};
use jarvix_session::Session;
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Color};
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::{
    super::{
        state::{ArchiveActionButton, Chat, KeyAction, SessionActionButton, format_local_time},
        theme, view,
    },
    PendingAdapter, row_text,
};
use jarvix_runtime::{
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::{ConfigPaths, ModelConfig},
    models::{ModelManager, ProviderDraft},
    session_store::{ArchivedSessionSummary, SessionStore, SessionSummary},
    skills::{SkillsDirs, SkillsTracker},
    subagent::{
        SubagentModel, SubagentModelContext, WhiteboardLimits, open_subagents, open_whiteboard,
    },
};

fn render_buffer(chat: &mut Chat, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| view::render(frame, chat, Duration::ZERO))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn render_text(chat: &mut Chat, width: u16, height: u16) -> String {
    let buffer = render_buffer(chat, width, height);
    (buffer.area.top()..buffer.area.bottom())
        .map(|y| row_text(&buffer, y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn row_with(buffer: &Buffer, needle: &str) -> (u16, String) {
    for y in buffer.area.top()..buffer.area.bottom() {
        let text = row_text(buffer, y);
        if text.contains(needle) {
            return (y, text);
        }
    }
    panic!("missing row containing {needle:?}");
}

fn token_fg(buffer: &Buffer, y: u16, row: &str, token: &str) -> Color {
    let col = row
        .find(token)
        .unwrap_or_else(|| panic!("missing {token:?} in {row:?}"));
    let x = row[..col].chars().count() as u16;
    buffer[(x, y)].fg
}

fn make_runtime(
    store: &SessionStore,
    ws: &std::path::Path,
    cp_root: &std::path::Path,
    session: Arc<Session>,
) -> (jarvix_runtime::RuntimeState, Arc<Mutex<CheckpointManager>>) {
    let checkpoints = Arc::new(Mutex::new(CheckpointManager::with_roots(
        ws.to_path_buf(),
        cp_root.to_path_buf(),
    )));
    let runtime = jarvix_runtime::RuntimeState::new(
        store.clone(),
        ws.to_path_buf(),
        session,
        AgentsTracker::new(ws.to_path_buf(), AgentsDirs::default()),
        SkillsTracker::new(ws.to_path_buf(), SkillsDirs::default()),
        ModelManager::load(ws, ConfigPaths::default()),
        Arc::clone(&checkpoints),
    );
    (runtime, checkpoints)
}

#[test]
fn sessions_picker_visible_buttons_shortcuts_and_safe_delete_confirmation() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());
    let now = Utc::now();
    let id1 = "11112222-aaaa-4bbb-8ccc-000000000001".to_owned();
    let id2 = "33334444-aaaa-4bbb-8ccc-000000000002".to_owned();

    chat.open_sessions(
        vec![
            SessionSummary {
                project_id: String::from("test").try_into().unwrap(),
                title: None,
                title_generating: false,
                parent_session_id: None,
                id: id1.clone(),
                created_at: now.to_rfc3339(),
                updated_at: now,
                preview: "first session".into(),
            },
            SessionSummary {
                project_id: String::from("test").try_into().unwrap(),
                title: None,
                title_generating: false,
                parent_session_id: None,
                id: id2.clone(),
                created_at: now.to_rfc3339(),
                updated_at: now,
                preview: "second session".into(),
            },
        ],
        id1.clone(),
    );

    let buffer = render_buffer(&mut chat, 90, 16);
    let (y1, row1) = row_with(&buffer, "first session");
    let (_, row2) = row_with(&buffer, "second session");
    assert!(row1.find("[Archive]").unwrap() < row1.find("[Delete]").unwrap());
    assert!(row2.find("[Archive]").unwrap() < row2.find("[Delete]").unwrap());
    assert_eq!(
        token_fg(&buffer, y1, &row1, "[Delete]"),
        theme::DANGER_MUTED
    );
    assert_eq!(
        chat.view.sessions.as_ref().unwrap().action,
        SessionActionButton::Open
    );

    chat.handle_key(KeyCode::Right.into(), &core);
    assert_eq!(
        chat.view.sessions.as_ref().unwrap().action,
        SessionActionButton::Archive
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ArchiveSession(ref got) if got == &id1
    ));
    assert!(chat.view.sessions.is_some());

    chat.handle_key(KeyCode::Tab.into(), &core);
    assert_eq!(
        chat.view.sessions.as_ref().unwrap().action,
        SessionActionButton::Delete
    );
    let focused_delete = render_buffer(&mut chat, 90, 16);
    let (y1_del, row1_del) = row_with(&focused_delete, "first session");
    assert_eq!(
        token_fg(&focused_delete, y1_del, &row1_del, "[Delete]"),
        theme::DANGER
    );
    chat.handle_key(KeyCode::Tab.into(), &core);
    assert_eq!(
        chat.view.sessions.as_ref().unwrap().action,
        SessionActionButton::Open
    );
    chat.handle_key(KeyCode::Left.into(), &core);
    assert_eq!(
        chat.view.sessions.as_ref().unwrap().action,
        SessionActionButton::Delete
    );

    chat.handle_key(KeyCode::Down.into(), &core);
    assert_eq!(
        chat.view.sessions.as_ref().unwrap().action,
        SessionActionButton::Open
    );

    assert!(matches!(
        chat.handle_key(KeyCode::Char('a').into(), &core),
        KeyAction::ArchiveSession(ref got) if got == &id2
    ));

    chat.handle_key(KeyCode::Left.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    let confirm_buf = render_buffer(&mut chat, 90, 16);
    let (_, row1_keep) = row_with(&confirm_buf, "first session");
    let (y2_confirm, row2_confirm) = row_with(&confirm_buf, "second session");
    assert!(row1_keep.contains("[Archive]") && row1_keep.contains("[Delete]"));
    assert!(row2_confirm.find("[Cancel]").unwrap() < row2_confirm.find("[Confirm]").unwrap());
    assert_eq!(
        token_fg(&confirm_buf, y2_confirm, &row2_confirm, "[Confirm]"),
        theme::DANGER_MUTED
    );
    assert!(
        !chat
            .view
            .sessions
            .as_ref()
            .unwrap()
            .confirm_delete
            .as_ref()
            .unwrap()
            .confirm_focused
    );

    // Pressing Enter immediately cancels (safe default) and stays in /sessions.
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .confirm_delete
            .is_none()
    );

    // Pressing 'd' opens confirm; unrelated keys and 'n'/'Esc' never delete.
    chat.handle_key(KeyCode::Char('d').into(), &core);
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .confirm_delete
            .is_some()
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Char('d').into(), &core),
        KeyAction::Continue
    ));
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .confirm_delete
            .is_some()
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Escape.into(), &core),
        KeyAction::Continue
    ));
    assert!(chat.view.sessions.is_some());
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .confirm_delete
            .is_none()
    );

    chat.handle_key(KeyCode::Char('d').into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    let confirm_focused_buf = render_buffer(&mut chat, 90, 16);
    let (y2_cf, row2_cf) = row_with(&confirm_focused_buf, "second session");
    assert_eq!(
        token_fg(&confirm_focused_buf, y2_cf, &row2_cf, "[Confirm]"),
        theme::DANGER
    );
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .confirm_delete
            .as_ref()
            .unwrap()
            .confirm_focused
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::DeleteSession(ref got) if got == &id2
    ));

    // Confirm directly via 'y'.
    chat.handle_key(KeyCode::Char('d').into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Char('y').into(), &core),
        KeyAction::DeleteSession(ref got) if got == &id2
    ));
}

#[test]
fn archive_picker_slash_completion_visible_buttons_and_delete_confirm() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    for ch in ['/', 'a', 'r', 'c'] {
        chat.handle_key(KeyCode::Char(ch).into(), &core);
    }
    let popup = render_text(&mut chat, 80, 16);
    assert!(popup.contains("▸ /archive"), "popup:\n{popup}");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenArchive
    ));

    chat.open_archive(Vec::new());
    let empty = render_text(&mut chat, 80, 16);
    assert!(empty.contains("No archived sessions"), "empty:\n{empty}");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    assert!(chat.view.archive.is_none());

    let now = Utc::now();
    let id_new = "aaaa1111-aaaa-4bbb-8ccc-000000000001".to_owned();
    let id_old = "bbbb2222-aaaa-4bbb-8ccc-000000000002".to_owned();
    chat.open_archive(vec![
        ArchivedSessionSummary {
            title: None,
            title_generating: false,
            parent_session_id: None,
            id: id_new.clone(),
            archived_at: now,
            updated_at: now,
            preview: "newer archive".into(),
        },
        ArchivedSessionSummary {
            title: None,
            title_generating: false,
            parent_session_id: None,
            id: id_old.clone(),
            archived_at: now - chrono::Duration::minutes(5),
            updated_at: now - chrono::Duration::minutes(5),
            preview: "older archive".into(),
        },
    ]);

    let buffer = render_buffer(&mut chat, 90, 16);
    let (y_new, row_new) = row_with(&buffer, "newer archive");
    let (_, row_old) = row_with(&buffer, "older archive");
    assert!(row_new.find("[Restore]").unwrap() < row_new.find("[Delete]").unwrap());
    assert!(row_old.find("[Restore]").unwrap() < row_old.find("[Delete]").unwrap());
    assert_eq!(
        token_fg(&buffer, y_new, &row_new, "[Delete]"),
        theme::DANGER_MUTED
    );
    assert_eq!(
        chat.view.archive.as_ref().unwrap().action,
        ArchiveActionButton::RestoreAndOpen
    );

    // Enter on default [Restore & Open] emits RestoreAndOpenSession without closing yet.
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::RestoreAndOpenSession(ref got) if got == &id_new
    ));
    assert!(chat.view.archive.is_some());

    // Right -> [Restore] -> Enter emits RestoreSession.
    chat.handle_key(KeyCode::Right.into(), &core);
    assert_eq!(
        chat.view.archive.as_ref().unwrap().action,
        ArchiveActionButton::Restore
    );
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::RestoreSession(ref got) if got == &id_new
    ));

    // Down resets action to [Restore & Open]; clamping at last row, Up, and Escape all work.
    chat.handle_key(KeyCode::Down.into(), &core);
    assert_eq!(chat.view.archive.as_ref().unwrap().selected, 1);
    assert_eq!(
        chat.view.archive.as_ref().unwrap().action,
        ArchiveActionButton::RestoreAndOpen
    );
    chat.handle_key(KeyCode::Down.into(), &core);
    assert_eq!(chat.view.archive.as_ref().unwrap().selected, 1);
    assert!(matches!(
        chat.handle_key(KeyCode::Char('r').into(), &core),
        KeyAction::RestoreSession(ref got) if got == &id_old
    ));

    chat.handle_key(KeyEvent::new(KeyCode::Tab, Modifiers::SHIFT), &core);
    assert_eq!(
        chat.view.archive.as_ref().unwrap().action,
        ArchiveActionButton::Delete
    );
    let del_buf = render_buffer(&mut chat, 90, 16);
    let (y_old_del, row_old_del) = row_with(&del_buf, "older archive");
    assert_eq!(
        token_fg(&del_buf, y_old_del, &row_old_del, "[Delete]"),
        theme::DANGER
    );
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(chat.view.archive.as_ref().unwrap().confirm_delete.is_some());
    let confirm_buf = render_buffer(&mut chat, 90, 16);
    let (_, row_old_confirm) = row_with(&confirm_buf, "older archive");
    assert!(row_old_confirm.find("[Cancel]").unwrap() < row_old_confirm.find("[Confirm]").unwrap());
    chat.handle_key(KeyCode::Char('n').into(), &core);
    assert!(chat.view.archive.as_ref().unwrap().confirm_delete.is_none());

    chat.handle_key(KeyCode::Char('d').into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Char('y').into(), &core),
        KeyAction::DeleteArchivedSession(ref got) if got == &id_old
    ));

    chat.handle_key(KeyCode::Up.into(), &core);
    assert_eq!(chat.view.archive.as_ref().unwrap().selected, 0);
    chat.handle_key(KeyCode::Down.into(), &core);
    assert_eq!(chat.view.archive.as_ref().unwrap().selected, 1);
    chat.refresh_archive(
        vec![ArchivedSessionSummary {
            title: None,
            title_generating: false,
            parent_session_id: None,
            id: id_new.clone(),
            archived_at: now,
            updated_at: now,
            preview: "newer archive".into(),
        }],
        Some("Trimmed".into()),
    );
    assert_eq!(chat.view.archive.as_ref().unwrap().selected, 0);
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(chat.view.archive.is_none());
}

#[tokio::test]
async fn runtime_archive_restore_and_delete_manage_active_reset_checkpoints_and_busy_guards() {
    let store_dir = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let cp_root = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("note.txt"), "v1\n").unwrap();

    let store = SessionStore::new(
        store_dir.path().to_path_buf(),
        store_dir.path().join("archive"),
    );
    let s1 = Arc::new(store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "mock::m1",
    ));
    let s1_id = s1.id().to_owned();
    let s1_history = vec![Message::User(UserMessage::text("session one"))];
    s1.append(&s1_history).unwrap();

    let s2 = store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "mock::m1",
    );
    let s2_id = s2.id().to_owned();
    let s2_history = vec![Message::User(UserMessage::text("session two"))];
    s2.append(&s2_history).unwrap();

    let board_dir = store_dir.path().join("whiteboards");
    let board = Arc::new(open_whiteboard(
        Some(board_dir.clone()),
        &s1_id,
        WhiteboardLimits::default(),
    ));
    let board1 = board_dir.join(format!("{s1_id}.md"));
    let board2 = board_dir.join(format!("{s2_id}.md"));
    board.append("main", "session one notes").unwrap();
    fs::write(&board2, "session two notes").unwrap();
    for id in [&s1_id, &s2_id] {
        store
            .create_subagent(&s1.meta().project_id, "mock::m1", id, "sa-1", None)
            .unwrap();
    }
    let (manager, events) = open_subagents(
        Arc::new(PendingAdapter),
        &store.registry().resolve(ws.path()).unwrap(),
        Arc::clone(&board),
        SubagentModelContext {
            models: vec![SubagentModel {
                model: "mock::m1".into(),
                display_name: "Test".into(),
                ..Default::default()
            }],
            agents_prompt: None,
        },
        store.clone(),
        &s1_id,
    );
    let core = Core::new(PendingAdapter).with_session(Arc::clone(&s1));
    let (runtime, checkpoints) = make_runtime(&store, ws.path(), cp_root.path(), s1);
    let runtime = runtime.with_subagents(manager, events);
    let core = Arc::new(core);
    let mut runtime = crate::tui::Controller::from_workspace(&core, runtime);
    let mut chat = Chat::from_history("mock::m1".into(), &s1_history);

    {
        let mut guard = checkpoints.lock().unwrap();
        assert!(guard.capture_turn(&s1_id, 1, 1_700_000_001_000).is_some());
        assert!(guard.capture_turn(&s2_id, 1, 1_700_000_002_000).is_some());
    }

    // Archiving active session while busy is blocked and leaves disk untouched.
    chat.begin_compaction();
    runtime.open_sessions(&mut chat);
    runtime.archive_session(&mut chat, &s1_id);
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("cannot archive active session"))
    );
    assert!(store.open(&s1_id).is_ok());

    runtime.delete_session(&mut chat, &s1_id);
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("cannot delete active session"))
    );
    assert!(store.open(&s1_id).is_ok());
    chat.fail_compaction("done".into());

    // Archive active session s1: resets UI/history to empty session and clamps selection.
    chat.set_context_tokens(5_000);
    runtime.open_sessions(&mut chat);
    chat.handle_key(KeyCode::Down.into(), &core);
    assert_eq!(chat.view.sessions.as_ref().unwrap().selected, 1);
    runtime.archive_session(&mut chat, &s1_id);
    assert!(core.history().is_empty());
    assert!(chat.view.exchanges.is_empty());
    assert_eq!(chat.view.context_tokens, 0);
    assert_eq!(chat.view.sessions.as_ref().unwrap().selected, 0);
    assert_ne!(runtime.client.session_id(), s1_id);
    assert_eq!(store.list_for_workspace(ws.path()).unwrap().len(), 1);
    assert_eq!(
        store.list_archived_for_workspace(ws.path()).unwrap().len(),
        1
    );
    assert!(
        chat.view
            .sessions
            .as_ref()
            .unwrap()
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("Archived"))
    );

    // Restore in place moves s1 back to active sessions and refreshes /archive.
    runtime.open_archive(&mut chat);
    runtime.restore_session(&mut chat, &s1_id);
    assert!(chat.view.archive.as_ref().unwrap().entries.is_empty());
    assert!(
        chat.view
            .archive
            .as_ref()
            .unwrap()
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("Restored"))
    );
    assert_eq!(store.list_for_workspace(ws.path()).unwrap().len(), 2);

    // Re-archive s1 so busy/idle Restore & Open paths are exercised next.
    runtime.open_sessions(&mut chat);
    runtime.archive_session(&mut chat, &s1_id);

    // Restore & Open while busy refuses without moving s1 out of archive.
    chat.begin_compaction();
    runtime.open_archive(&mut chat);
    runtime.restore_and_open_session(&mut chat, &s1_id);
    assert_eq!(
        store.list_archived_for_workspace(ws.path()).unwrap().len(),
        1
    );
    assert!(
        chat.view
            .archive
            .as_ref()
            .unwrap()
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("cannot switch sessions"))
    );
    chat.fail_compaction("done".into());

    // Restore & Open when idle restores s1, loads history, and closes /archive.
    runtime.open_archive(&mut chat);
    runtime.restore_and_open_session(&mut chat, &s1_id);
    assert!(chat.view.archive.is_none());
    assert_eq!(runtime.client.session_id(), s1_id);
    assert_eq!(core.history().len(), 1);
    assert_eq!(store.children(&s1_id).unwrap().len(), 1);
    assert_eq!(board.read(None, None).unwrap().content, "session one notes");
    assert!(
        store
            .list_archived_for_workspace(ws.path())
            .unwrap()
            .is_empty()
    );

    // Archive s2 (non-active), then permanently delete s2 from /archive and verify refs cleaned.
    runtime.open_sessions(&mut chat);
    runtime.archive_session(&mut chat, &s2_id);
    assert_eq!(runtime.client.session_id(), s1_id);
    runtime.open_archive(&mut chat);
    runtime.delete_archived_session(&mut chat, &s2_id);
    assert!(!board2.exists());
    assert!(store.children(&s2_id).unwrap().is_empty());
    assert!(board1.is_file());
    assert_eq!(store.children(&s1_id).unwrap().len(), 1);
    assert_eq!(board.read(None, None).unwrap().content, "session one notes");
    assert!(
        store
            .list_archived_for_workspace(ws.path())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        checkpoints
            .lock()
            .unwrap()
            .delete_session_refs(&s2_id)
            .unwrap(),
        0
    );

    // Resuming the already-active session closes /sessions immediately.
    runtime.open_sessions(&mut chat);
    runtime.resume_session(&mut chat, &s1_id);
    assert!(chat.view.sessions.is_none());

    // Permanently delete active session s1: clears file, cleans checkpoint refs, resets session.
    runtime.open_sessions(&mut chat);
    runtime.delete_session(&mut chat, &s1_id);
    assert!(!board1.exists());
    assert!(board.read(None, None).unwrap().content.is_empty());
    assert!(store.children(&s1_id).unwrap().is_empty());
    assert!(core.history().is_empty());
    assert!(chat.view.exchanges.is_empty());
    assert_ne!(runtime.client.session_id(), s1_id);
    assert!(store.list_for_workspace(ws.path()).unwrap().is_empty());
    assert_eq!(
        checkpoints
            .lock()
            .unwrap()
            .delete_session_refs(&s1_id)
            .unwrap(),
        0
    );
}

#[test]
fn runtime_tool_finished_syncs_agents_and_save_model_detail_updates_active_only_when_matching() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let cp_root = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("AGENTS.md"), "rule v1\n").unwrap();
    fs::write(
        home.path().join("config.toml"),
        "[providers.mock]\nname = \"Mock\"\nbase_url = \"http://127.0.0.1:1/v1\"\napi_key = \"k\"\n[providers.mock.models.m1]\nname = \"Model One\"\n[providers.mock.models.m2]\nname = \"Model Two\"\n",
    )
    .unwrap();

    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let session = Arc::new(store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "mock::m1",
    ));
    let mut agents = AgentsTracker::new(ws.path().to_path_buf(), AgentsDirs::default());
    let core = Core::new(PendingAdapter).with_session(Arc::clone(&session));
    session
        .push(Message::User(UserMessage::text("before rename")))
        .unwrap();
    agents.sync_changes(&core);
    let models = ModelManager::load(
        ws.path(),
        ConfigPaths {
            jarvix_home: Some(home.path().to_path_buf()),
            models_dev_url: Some("http://127.0.0.1:1/unused".into()),
        },
    );
    let checkpoints = Arc::new(Mutex::new(CheckpointManager::with_roots(
        ws.path().to_path_buf(),
        cp_root.path().to_path_buf(),
    )));
    let mut runtime = jarvix_runtime::RuntimeState::new(
        store.clone(),
        ws.path().to_path_buf(),
        session,
        agents,
        SkillsTracker::new(ws.path().to_path_buf(), SkillsDirs::default()),
        models,
        checkpoints,
    );
    let mut chat = Chat::new("mock::m1".into());
    chat.set_model_label("Model One".into());

    fs::write(ws.path().join("AGENTS.md"), "rule v2\n").unwrap();
    runtime.observe_turn_event(
        &core,
        &TurnEventKind::ToolCallFinished {
            call_id: "c1".into(),
            summary: "ok".into(),
            is_error: false,
        },
    );
    assert!(
        core.history()
            .iter()
            .any(|msg| matches!(msg, Message::System(s) if s.text.contains("rule v2")))
    );

    fs::write(ws.path().join("AGENTS.md"), "rule v3 steer\n").unwrap();
    runtime.prepare_steer(&core, "follow up").unwrap();
    assert!(
        core.history()
            .iter()
            .any(|msg| matches!(msg, Message::System(s) if s.text.contains("rule v3 steer")))
    );

    let core = Arc::new(core);
    let mut runtime = crate::tui::Controller::from_workspace(&core, runtime);
    runtime.save_model_detail(
        &mut chat,
        "mock",
        Some("m2"),
        "m2",
        ModelConfig {
            name: Some("Model Two Updated".into()),
            ..ModelConfig::default()
        },
    );
    assert_eq!(chat.active_model(), "mock::m1");
    assert_eq!(chat.active_model_label(), "Model One");

    runtime.save_model_detail(
        &mut chat,
        "mock",
        Some("m1"),
        "m1",
        ModelConfig {
            name: Some("Model One Edited".into()),
            ..ModelConfig::default()
        },
    );
    assert_eq!(chat.active_model(), "mock::m1");
    assert_eq!(chat.active_model_label(), "Model One Edited");

    runtime.save_model_detail(
        &mut chat,
        "mock",
        Some("m1"),
        "m1-renamed",
        ModelConfig {
            name: Some("Model One Renamed".into()),
            ..ModelConfig::default()
        },
    );
    assert_eq!(chat.active_model(), "mock::m1-renamed");
    assert_eq!(chat.active_model_label(), "Model One Renamed");
    assert_eq!(
        store.open(&runtime.client.session_id()).unwrap().model(),
        "mock::m1-renamed"
    );
    assert!(chat.active_model_options().prompt_cache_key.is_none());

    let _ = runtime.open_provider(&mut chat);
    runtime.save_provider(
        &mut chat,
        ProviderDraft {
            original_id: None,
            id: "custom-p".into(),
            name: "Custom P".into(),
            protocol: ProviderProtocol::OpenAi,
            base_url: "http://127.0.0.1:2/v1".into(),
            api_key: "secret".into(),
            api_key_env: String::new(),
        },
        false,
    );
    let screen = render_text(&mut chat, 100, 20);
    assert!(
        screen
            .lines()
            .any(|line| line.contains("Providers") && line.contains("Models · custom-p")),
        "{screen}"
    );
    assert!(
        fs::read_to_string(home.path().join("config.toml"))
            .unwrap()
            .contains("[providers.custom-p]")
    );
}

#[test]
fn runtime_new_and_clear_commands_save_current_and_start_fresh_session() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let cp_root = tempfile::tempdir().unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let session = Arc::new(store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "test-model",
    ));
    let first_id = session.id().to_owned();
    let history = vec![
        Message::User(UserMessage {
            content: vec![UserContent::Text(TextContent {
                text: "First session prompt".into(),
            })],
        }),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "First reply".into(),
            })],
        }),
    ];
    session.append(&history).unwrap();
    let core = Core::new(PendingAdapter).with_session(Arc::clone(&session));
    let models = ModelManager::load(
        ws.path(),
        ConfigPaths {
            jarvix_home: Some(home.path().to_path_buf()),
            models_dev_url: Some("http://127.0.0.1:1/unused".into()),
        },
    );
    let checkpoints = Arc::new(Mutex::new(CheckpointManager::with_roots(
        ws.path().to_path_buf(),
        cp_root.path().to_path_buf(),
    )));
    let runtime = jarvix_runtime::RuntimeState::new(
        SessionStore::new(home.path().join("sessions"), home.path().join("archive")),
        ws.path().to_path_buf(),
        session,
        AgentsTracker::new(ws.path().to_path_buf(), AgentsDirs::default()),
        SkillsTracker::new(ws.path().to_path_buf(), SkillsDirs::default()),
        models,
        checkpoints,
    );
    let mut chat = Chat::from_history("test-model".into(), &history);
    let core = Arc::new(core);
    let mut runtime = crate::tui::Controller::from_workspace(&core, runtime);
    chat.set_model_options(runtime.client.model().options);
    assert_eq!(runtime.client.session_id(), first_id);
    chat.set_context_tokens(1200);

    chat.view.paste("/new");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::NewSession
    ));
    runtime.new_session(&mut chat);

    let second_id = runtime.client.session_id().to_owned();
    assert_ne!(second_id, first_id);
    assert!(core.history().is_empty());
    assert!(chat.view.exchanges.is_empty());
    assert_eq!(chat.view.context_tokens, 0);
    let saved = store.list_for_workspace(ws.path()).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].id, first_id);

    runtime.resume_session(&mut chat, &first_id);
    assert_eq!(runtime.client.session_id(), first_id);
    assert!(chat.view.prediction.is_some());
    assert_eq!(core.history(), history);
    runtime.select_model(
        &mut chat,
        jarvix_transport::models::ModelRole::Main,
        "test-model",
        None,
    );

    chat.view.paste("/clear ");
    assert!(chat.pending_submit(KeyCode::Enter.into()).is_none());
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::NewSession
    ));
    runtime.new_session(&mut chat);

    assert_ne!(runtime.client.session_id(), first_id);
    assert_eq!(store.list_for_workspace(ws.path()).unwrap().len(), 1);
    let formatted = format_local_time(Utc::now());
    assert_eq!(formatted.len(), 16);
    assert_eq!(&formatted[4..5], "-");
    assert_eq!(&formatted[7..8], "-");
    assert_eq!(&formatted[10..11], " ");
    assert_eq!(&formatted[13..14], ":");
}

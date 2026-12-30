use std::{sync::Arc, time::Duration};

use jarvix_core::{
    Core, Message, ModelAdapter, ModelRequest, ModelStream, TurnEvent, TurnEventKind,
    TurnExitReason, UserMessage,
};
use jarvix_session::Session;
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::{
    state::{Chat, KeyAction},
    view,
};
use jarvix_runtime::subagent::{SubagentListItem, SubagentStatus};

struct PendingAdapter;

impl ModelAdapter for PendingAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, Modifiers::NONE)
}

fn type_text(chat: &mut Chat, core: &Core, text: &str) {
    for ch in text.chars() {
        chat.handle_key(key(KeyCode::Char(ch)), core);
    }
}

fn buffer_text(buffer: &Buffer) -> String {
    (0..buffer.area.height)
        .map(|y| {
            let mut row = String::new();
            for x in 0..buffer.area.width {
                row.push_str(buffer[(x, y)].symbol());
            }
            row.trim_end().to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sample_subagents() -> Vec<(SubagentListItem, jarvix_transport::Conversation)> {
    vec![
        SubagentListItem {
            id: "sa-1".into(),
            name: Some("researcher".into()),
            status: SubagentStatus::Running,
            is_self: false,
            parent_agent_id: "main".into(),
            depth: 2,
            pending: Default::default(),
            live_step: Default::default(),
            task_preview: "inspect core modules".into(),
            current_activity: Some("calling exec_command".into()),
            turns_completed: 1,
            last_worked: None,
            last_reply_preview: None,
            last_error: None,
        },
        SubagentListItem {
            id: "sa-2".into(),
            name: Some("tester".into()),
            status: SubagentStatus::Interrupted,
            is_self: false,
            parent_agent_id: "main".into(),
            depth: 2,
            pending: Default::default(),
            live_step: Default::default(),
            task_preview: "run suite".into(),
            current_activity: None,
            turns_completed: 0,
            last_worked: None,
            last_reply_preview: None,
            last_error: None,
        },
        SubagentListItem {
            id: "sa-3".into(),
            name: Some("reviewer".into()),
            status: SubagentStatus::Failed,
            is_self: false,
            parent_agent_id: "main".into(),
            depth: 2,
            pending: Default::default(),
            live_step: Default::default(),
            task_preview: "audit diff".into(),
            current_activity: None,
            turns_completed: 1,
            last_worked: None,
            last_reply_preview: None,
            last_error: Some("network error".into()),
        },
    ]
    .into_iter()
    .map(|item| {
        let session = Arc::new(Session::in_memory());
        session
            .push(Message::User(UserMessage::text(format!(
                "conversation {}",
                item.id
            ))))
            .unwrap();
        (item, session.into())
    })
    .collect()
}

fn render_screen(chat: &mut Chat, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| view::render(frame, chat, Duration::ZERO))
        .unwrap();
    buffer_text(terminal.backend().buffer())
}

#[test]
fn subagents_sidebar_auto_shows_toggles_with_ctrl_b_and_hides_on_narrow_terminal() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::from_history(
        "mock::model".into(),
        &[Message::User(UserMessage::text("hi"))],
    );

    let empty_screen = render_screen(&mut chat, 110, 28);
    assert!(!empty_screen.contains("Subagents"));

    chat.sync_subagents(sample_subagents());
    let wide_screen = render_screen(&mut chat, 110, 28);
    assert!(
        wide_screen
            .lines()
            .any(|line| line.trim_start().starts_with("Subagents"))
    );
    assert!(wide_screen.contains("1/3"));
    assert!(wide_screen.contains("sa-1 · researcher"));
    assert!(wide_screen.contains("calling exec_command"));
    assert!(wide_screen.contains("sa-2 · tester"));
    assert!(wide_screen.contains("interrupted"));
    assert!(wide_screen.contains("sa-3 · reviewer"));
    assert!(wide_screen.contains("network error"));

    let narrow_screen = render_screen(&mut chat, 80, 28);
    assert!(!narrow_screen.contains("Subagents"));
    assert!(narrow_screen.contains("1 subagent"));

    let ctrl_b = KeyEvent::new(KeyCode::Char('b'), Modifiers::CONTROL);
    assert!(matches!(
        chat.handle_key(ctrl_b, &core),
        KeyAction::Continue
    ));
    let hidden_screen = render_screen(&mut chat, 110, 28);
    assert!(!hidden_screen.contains("Subagents"));

    assert!(matches!(
        chat.handle_key(ctrl_b, &core),
        KeyAction::Continue
    ));
    let reopened_screen = render_screen(&mut chat, 110, 28);
    assert!(reopened_screen.contains("Subagents"));
}

#[tokio::test]
async fn non_destructive_slash_commands_run_during_turn_and_destructive_commands_queue() {
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("mock::model".into());

    type_text(&mut chat, &core, "start work");
    chat.handle_key(key(KeyCode::Enter), &core);
    let started = events.recv().await.unwrap();
    let turn_id = started.turn_id;
    chat.handle_turn_event(started);
    assert!(chat.is_busy());

    type_text(&mut chat, &core, "/mo");
    let popup_screen = render_screen(&mut chat, 100, 26);
    assert!(popup_screen.contains("/models"));
    let action = chat.handle_key(key(KeyCode::Enter), &core);
    assert!(matches!(action, KeyAction::OpenModels));

    chat.open_skills(Vec::new());
    let esc_close = chat.handle_key(key(KeyCode::Escape), &core);
    assert!(matches!(esc_close, KeyAction::Continue));
    assert!(!chat.view.has_overlay());
    assert!(chat.is_busy());

    type_text(&mut chat, &core, "/subagents");
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::Continue
    ));
    assert!(render_screen(&mut chat, 110, 26).contains("Subagents"));

    type_text(&mut chat, &core, "/compact focus notes");
    assert!(chat.pending_steer(key(KeyCode::Enter)).is_none());
    let queued_result = chat.handle_key(key(KeyCode::Enter), &core);
    assert!(matches!(queued_result, KeyAction::Continue));
    assert!(chat.pop_queued_command().is_none());

    type_text(&mut chat, &core, "/new");
    chat.handle_key(key(KeyCode::Enter), &core);

    let running_screen = render_screen(&mut chat, 110, 26);
    assert!(running_screen.contains("queued: /compact focus notes (+1)"));

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Exited(TurnExitReason::Completed),
    });
    assert!(!chat.is_busy());

    assert!(matches!(
        chat.pop_queued_command(),
        Some(KeyAction::Compact(Some(focus))) if focus == "focus notes"
    ));
    assert!(matches!(
        chat.pop_queued_command(),
        Some(KeyAction::NewSession)
    ));
    assert!(chat.pop_queued_command().is_none());
}

#[tokio::test]
async fn cancelled_turn_clears_queued_slash_commands() {
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("mock::model".into());

    type_text(&mut chat, &core, "start work");
    chat.handle_key(key(KeyCode::Enter), &core);
    let started = events.recv().await.unwrap();
    let turn_id = started.turn_id;
    chat.handle_turn_event(started);

    type_text(&mut chat, &core, "/new");
    chat.handle_key(key(KeyCode::Enter), &core);
    assert!(chat.view.queued_command_summary().is_some());

    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Exited(TurnExitReason::Cancelled),
    });
    assert!(chat.view.queued_command_summary().is_none());
    assert!(chat.pop_queued_command().is_none());
}

#[test]
fn sidebar_focus_filters_and_protects_draft() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::from_history(
        "mock".into(),
        &[Message::User(UserMessage::text("main prompt"))],
    );
    chat.sync_subagents(sample_subagents());
    render_screen(&mut chat, 110, 28);
    type_text(&mut chat, &core, "x");
    chat.handle_key(key(KeyCode::Left), &core);
    assert!(!chat.view.subagents.focused());
    chat.handle_key(key(KeyCode::Left), &core);
    assert!(chat.view.subagents.focused());
    chat.handle_key(key(KeyCode::Up), &core);
    let all = render_screen(&mut chat, 110, 28);
    assert!(
        all.contains("❯ All")
            && all.contains("main prompt")
            && all.contains("▸ sa-1 · researcher · running · calling exec_command")
            && all.contains("▸ sa-3 · reviewer · failed · network error")
            && !all.contains("conversation sa-1")
            && !all.contains("conversation sa-3"),
        "{all}"
    );
    let ctrl_o = KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL);
    chat.handle_key(ctrl_o, &core);
    let all_expanded = render_screen(&mut chat, 110, 28);
    assert!(
        all_expanded.contains("▾ sa-3 · reviewer · failed · network error")
            && all_expanded.contains("conversation sa-3"),
        "{all_expanded}"
    );
    chat.handle_key(ctrl_o, &core);
    let all_collapsed = render_screen(&mut chat, 110, 28);
    assert!(
        all_collapsed.contains("▸ sa-3 · reviewer · failed · network error")
            && !all_collapsed.contains("conversation sa-3"),
        "{all_collapsed}"
    );
    chat.handle_key(key(KeyCode::Left), &core);
    chat.handle_key(key(KeyCode::Down), &core);
    assert!(!render_screen(&mut chat, 110, 28).contains("conversation sa-1"));
    chat.handle_key(key(KeyCode::Down), &core);
    let child = render_screen(&mut chat, 110, 28);
    assert!(
        child.contains("conversation sa-1")
            && !child.contains("main prompt")
            && !child.contains("conversation sa-2"),
        "{child}"
    );
    let mut reordered = sample_subagents();
    reordered.reverse();
    chat.sync_subagents(reordered);
    assert_eq!(chat.view.subagents.selected(), 4);
    let short = render_screen(&mut chat, 110, 10);
    assert!(short.contains("sa-1 · researcher"), "{short}");
    assert!(chat.pending_submit(key(KeyCode::Enter)).is_none());
    chat.handle_key(key(KeyCode::Enter), &core);
    assert!(!chat.is_busy() && !chat.view.subagents.focused());
    assert!(chat.pending_submit(key(KeyCode::Enter)).is_none());
    assert!(
        matches!(chat.handle_key(key(KeyCode::Enter),&core),KeyAction::SendToSubagent(id) if id=="sa-1")
    );
    chat.handle_key(key(KeyCode::Left), &core);
    chat.handle_key(key(KeyCode::Right), &core);
    type_text(&mut chat, &core, "a");
    assert_eq!(chat.view.input.lines(), &["ax"]);
    chat.handle_key(key(KeyCode::Left), &core);
    chat.handle_key(key(KeyCode::Left), &core);
    assert!(chat.view.subagents.focused());
    assert!(render_screen(&mut chat, 80, 28).contains("main prompt"));
    assert!(!chat.view.subagents.focused());
}

struct ReplyAdapter;

impl ModelAdapter for ReplyAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        use jarvix_core::{AssistantContent, AssistantMessage, ModelEvent, TextContent};
        assert!(
            request
                .messages
                .iter()
                .any(|m| matches!(m,Message::User(user) if user.text_body()=="saved child"))
        );
        let reply = AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "done".into(),
            })],
        };
        Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
            reply,
        ))]))
    }
}

#[tokio::test]
async fn sidebar_restores_only_children_of_active_session() {
    let home = tempfile::tempdir().unwrap();
    let store = jarvix_runtime::session_store::SessionStore::new(
        home.path().join("sessions"),
        home.path().join("archive"),
    );
    let parent = store.create(
        &store.registry().resolve(home.path()).unwrap().project.id,
        "mock",
    );
    let other = store.create(
        &store.registry().resolve(home.path()).unwrap().project.id,
        "mock",
    );
    parent
        .push(Message::User(UserMessage::text("main prompt")))
        .unwrap();
    for (id, text) in [
        (parent.id(), "saved child"),
        (other.id(), "unrelated child"),
    ] {
        store
            .create_subagent(
                &parent.meta().project_id,
                "mock",
                id,
                "sa-1",
                Some("tester".into()),
            )
            .unwrap()
            .push(Message::User(UserMessage::text(text)))
            .unwrap();
    }
    let mut chat = Chat::from_history("mock".into(), &store.open(parent.id()).unwrap().messages());
    chat.view.subagents.restore(
        store
            .children(parent.id())
            .unwrap()
            .into_iter()
            .map(|s| Arc::new(s).into())
            .collect(),
    );
    assert_eq!(chat.view.subagents.count(), 1);
    assert!(render_screen(&mut chat, 110, 28).contains("sa-1 · tester"));
    let core = Core::new(PendingAdapter);
    chat.handle_key(key(KeyCode::Left), &core);
    chat.handle_key(key(KeyCode::Down), &core);
    let child = render_screen(&mut chat, 110, 28);
    assert!(
        child.contains("saved child")
            && !child.contains("main prompt")
            && !child.contains("unrelated child"),
        "{child}"
    );

    use jarvix_runtime::subagent::{
        SubagentModel, SubagentModelContext, WhiteboardLimits, open_subagents, open_whiteboard,
    };
    let (manager, events) = open_subagents(
        Arc::new(ReplyAdapter),
        &store.registry().resolve(home.path()).unwrap(),
        Arc::new(open_whiteboard(
            None,
            parent.id(),
            WhiteboardLimits::default(),
        )),
        SubagentModelContext {
            models: vec![SubagentModel {
                model: "mock".into(),
                display_name: "Test".into(),
                ..Default::default()
            }],
            agents_prompt: None,
        },
        store.clone(),
        parent.id(),
    );
    use jarvix_runtime::{
        agents::{AgentsDirs, AgentsTracker},
        checkpoint::CheckpointManager,
        config::ConfigPaths,
        models::ModelManager,
        skills::{SkillsDirs, SkillsTracker},
    };
    let checkpoints = tempfile::tempdir().unwrap();
    let path = home.path();
    let parent = Arc::new(parent);
    let workspace = jarvix_runtime::RuntimeState::new(
        store.clone(),
        path.to_owned(),
        parent.clone(),
        AgentsTracker::new(path.to_owned(), AgentsDirs::default()),
        SkillsTracker::new(path.to_owned(), SkillsDirs::default()),
        ModelManager::load(path, ConfigPaths::default()),
        Arc::new(std::sync::Mutex::new(CheckpointManager::with_roots(
            path.to_owned(),
            checkpoints.path().to_owned(),
        ))),
    )
    .with_subagents(manager.clone(), events);
    let client = jarvix_transport::Client::connect(jarvix_runtime::Runtime::new(
        Arc::new(Core::new(PendingAdapter).with_session(parent.clone())),
        workspace,
    ));
    let mut events = client.subscribe();
    chat.handle_key(key(KeyCode::Right), &core);
    for text in ["direct message", "follow up"] {
        type_text(&mut chat, &core, text);
        assert!(chat.pending_submit(key(KeyCode::Enter)).is_none());
        let KeyAction::SendToSubagent(id) = chat.handle_key(key(KeyCode::Enter), &core) else {
            panic!("missing destination")
        };
        assert_eq!(id, "sa-1");
        chat.submit_to_subagent(&client, &id).unwrap();
        assert_eq!(chat.view.subagents.count(), 1);
        assert_eq!(chat.view.input.lines(), &[""]);
        assert!(render_screen(&mut chat, 110, 28).contains(text));
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while manager.has_running() {
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    chat.sync_subagents(client.subagents());
    let screen = render_screen(&mut chat, 110, 28);
    assert!(screen.contains("done"), "{screen}");
    let saved = store.children(parent.id()).unwrap();
    let prompts: Vec<_> = saved[0]
        .messages()
        .into_iter()
        .filter_map(|m| match m {
            Message::User(user) => Some(user.text_body()),
            _ => None,
        })
        .collect();
    assert_eq!(prompts, ["saved child", "direct message", "follow up"]);
    assert_eq!(store.open(parent.id()).unwrap().messages().len(), 1);
    manager.kill("sa-1").unwrap();
    type_text(&mut chat, &core, "keep draft");
    assert!(chat.submit_to_subagent(&client, "sa-1").is_err());
    assert_eq!(chat.view.input.lines(), &["keep draft"]);
}

#[tokio::test]
async fn child_input_does_not_steer_running_main_turn() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("mock".into());
    type_text(&mut chat, &core, "start");
    chat.handle_key(key(KeyCode::Enter), &core);
    assert!(chat.is_running());
    chat.sync_subagents(sample_subagents());
    render_screen(&mut chat, 110, 28);
    for keycode in [KeyCode::Left, KeyCode::Down, KeyCode::Right] {
        chat.handle_key(key(keycode), &core);
    }
    type_text(&mut chat, &core, "only child");
    assert!(chat.pending_steer(key(KeyCode::Enter)).is_none());
    assert!(
        matches!(chat.handle_key(key(KeyCode::Enter),&core),KeyAction::SendToSubagent(id) if id=="sa-1")
    );
    assert!(chat.is_running());
    core.cancel_active_turn();
}

#[test]
fn agent_prompts_keep_sender_and_use_user_prompt_rows() {
    let body = "<agent_message source=\"main\">\nline one\nline two\n</agent_message>\n\n<agent_message source=\"subagent\" id=\"sa-1\" name=\"worker\">\npeer note\n</agent_message>\n\n<subagent_event from=\"sa-2\" event=\"completed\">\nsummary\n</subagent_event>";
    let mut chat = Chat::from_history("mock".into(), &[Message::User(UserMessage::text(body))]);
    let screen = render_screen(&mut chat, 110, 28);
    assert!(
        screen.contains("Message from main")
            && screen.contains("line one")
            && screen.contains("line two")
            && screen.contains("Message from sa-1 (worker)")
            && screen.contains("peer note")
            && screen.contains("sa-2 completed"),
        "{screen}"
    );
    assert!(!screen.contains("<agent_message"));
    assert!(
        matches!(&chat.view.exchanges[0].items[1],super::state::ExchangeItem::UserPrompt{text,..} if text=="line one\nline two")
    );
    assert!(
        matches!(&chat.view.exchanges[0].items[3],super::state::ExchangeItem::UserPrompt{text,..} if text=="peer note")
    );
}

#[test]
fn filtered_subagent_keeps_running_tool_calls_ungrouped_until_completed() {
    use jarvix_core::{AssistantContent, AssistantMessage, ToolCallContent, ToolResultMessage};
    use serde_json::json;

    use crate::{
        shell::EXEC_COMMAND_TOOL,
        subagent::{LiveStep, LiveStepItem},
    };

    let session = Arc::new(Session::in_memory());
    let shell_call = |call_id: &str, command: &str| {
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: call_id.into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({ "command": command, "working_dir": "." }),
            })],
        })
    };
    let shell_result = |call_id: &str, text: &str| {
        Message::ToolResult(ToolResultMessage::text(
            call_id,
            EXEC_COMMAND_TOOL,
            text,
            false,
        ))
    };
    session
        .push(Message::User(UserMessage::text("turn 1")))
        .unwrap();
    session.push(shell_call("c1", "ls")).unwrap();
    session.push(shell_result("c1", "a.rs\n")).unwrap();

    let mut item = SubagentListItem {
        id: "sa-1".into(),
        name: Some("worker".into()),
        status: SubagentStatus::Running,
        is_self: false,
        parent_agent_id: "main".into(),
        depth: 2,
        pending: Default::default(),
        live_step: LiveStep {
            committed_len: session.message_count(),
            items: vec![LiveStepItem::ToolCall {
                call_id: "c2".into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({ "command": "cargo check", "working_dir": "." }),
                output: "compiling\n".into(),
                finished: None,
            }],
        },
        task_preview: "turn 1".into(),
        current_activity: Some("calling exec_command".into()),
        turns_completed: 0,
        last_worked: None,
        last_reply_preview: None,
        last_error: None,
    };

    let core = Core::new(PendingAdapter);
    let mut chat = Chat::from_history(
        "mock".into(),
        &[Message::User(UserMessage::text("main prompt"))],
    );
    chat.sync_subagents(vec![(item.clone(), Arc::clone(&session).into())]);
    render_screen(&mut chat, 110, 32);
    chat.handle_key(key(KeyCode::Left), &core);
    chat.handle_key(key(KeyCode::Down), &core);

    let running_screen = render_screen(&mut chat, 110, 32);
    assert!(
        running_screen.contains("▸ $ shell · ls"),
        "{running_screen}"
    );
    assert!(
        running_screen.contains("╭─ $ shell")
            && running_screen.contains("compiling")
            && running_screen.contains("running…"),
        "{running_screen}"
    );
    assert!(
        !running_screen.contains("▸ 1 tool call") && !running_screen.contains("▸ 2 tool calls"),
        "{running_screen}"
    );

    session.push(shell_call("c2", "cargo check")).unwrap();
    session.push(shell_result("c2", "ok\n")).unwrap();
    item.status = SubagentStatus::Idle;
    item.live_step = LiveStep::default();
    item.last_worked = Some(Duration::from_secs(4));
    chat.sync_subagents(vec![(item, Arc::clone(&session).into())]);

    let done_screen = render_screen(&mut chat, 110, 32);
    assert!(
        done_screen.contains("▸ Worked for 4s · 2 tool calls"),
        "{done_screen}"
    );
    assert!(
        !done_screen.contains("▸ $ shell · ls") && !done_screen.contains("╭─ $ shell"),
        "{done_screen}"
    );
}

#[tokio::test]
async fn exit_and_quit_slash_commands_quit_immediately_even_while_busy() {
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("mock::model".into());

    type_text(&mut chat, &core, "/");
    let names: Vec<String> = chat
        .view
        .completion(false)
        .unwrap()
        .items
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert!(
        names.iter().any(|n| n == "/exit")
            && names.iter().any(|n| n == "/new")
            && names.iter().any(|n| n == "/sessions")
    );
    assert!(
        !names.iter().any(|n| n == "/quit")
            && !names.iter().any(|n| n == "/clear")
            && !names.iter().any(|n| n == "/resume")
    );
    chat.handle_key(key(KeyCode::Backspace), &core);

    type_text(&mut chat, &core, "/res");
    let resume_popup = render_screen(&mut chat, 80, 16);
    assert!(resume_popup.contains("/resume") && resume_popup.contains("Manage workspace sessions"));
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::OpenSessions
    ));

    type_text(&mut chat, &core, "/resume abc123");
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::ResumeSession(ref id) if id == "abc123"
    ));

    type_text(&mut chat, &core, "/cl");
    let clear_popup = render_screen(&mut chat, 80, 16);
    assert!(clear_popup.contains("/clear") && clear_popup.contains("Start a new session"));
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::NewSession
    ));

    type_text(&mut chat, &core, "/ex");
    assert!(render_screen(&mut chat, 80, 16).contains("Exit Jarvix"));
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::Quit
    ));

    type_text(&mut chat, &core, "/qu");
    assert!(render_screen(&mut chat, 80, 16).contains("/quit"));
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::Quit
    ));

    type_text(&mut chat, &core, "start work");
    chat.handle_key(key(KeyCode::Enter), &core);
    let started = events.recv().await.unwrap();
    let turn_id = started.turn_id;
    chat.handle_turn_event(started);
    assert!(chat.is_busy());

    type_text(&mut chat, &core, "/exit");
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::Quit
    ));
    assert!(chat.view.queued_command_summary().is_none());

    core.cancel_turn(turn_id);
    chat.handle_turn_event(TurnEvent {
        turn_id,
        kind: TurnEventKind::Exited(TurnExitReason::Cancelled),
    });

    chat.begin_compaction();
    assert!(chat.is_busy());
    type_text(&mut chat, &core, "/quit");
    assert!(matches!(
        chat.handle_key(key(KeyCode::Enter), &core),
        KeyAction::Quit
    ));
    assert!(chat.view.queued_command_summary().is_none());
}

#[test]
fn scrolled_sidebar_click_selects_the_visible_worker_and_resize_keeps_it_visible() {
    use ratatui::layout::{Position, Rect};
    use termina::event::{MouseButton, MouseEvent, MouseEventKind};
    let mut chat = Chat::new("mock".into());
    chat.sync_subagents(sample_subagents());
    let panel = &mut chat.view.subagents;
    let area = Rect::new(2, 4, 22, 5);
    panel.set_layout(area, 7, vec![0, 1, 2, 5, 9]);
    assert!(panel.scroll_at(Position::new(3, 5), 3));
    assert_eq!(panel.scroll_offset(), 3);
    assert!(chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 3,
        row: 6,
        modifiers: Modifiers::NONE
    }));
    let panel = &mut chat.view.subagents;
    assert_eq!(panel.selected(), 3);
    assert_eq!(panel.recipient(), Some("sa-2"));
    panel.set_layout(area, 7, vec![0, 1, 2, 5, 9]);
    assert_eq!(panel.scroll_offset(), 4);
    panel.set_layout(Rect::new(2, 4, 22, 3), 9, vec![0, 1, 2, 5, 9]);
    assert_eq!(panel.scroll_offset(), 5);
    chat.reset_subagents();
    assert!(chat.view.subagents.items().is_empty());
}

#[test]
fn collaboration_tools_show_their_targets_and_whiteboard_edits() {
    use super::state::{ToolCard, ToolCardKind};
    use serde_json::json;
    let args = json!({"name":" worker ","to":"sa-1","id":"sa-2","ids":["sa-1","sa-2"],"start_line":2,"end_line":4,"content":"note","patch":"@@\n-old\n+new"});
    let card = |name| ToolCard::from_call("call".into(), name, &args).kind;
    assert!(
        matches!(card("spawn_subagent"),ToolCardKind::SpawnSubagent{name:Some(name),..} if name=="worker")
    );
    assert!(
        matches!(card("send_message"),ToolCardKind::SendMessage{to,content} if to=="sa-1" && content=="note")
    );
    assert!(matches!(card("kill_subagent"),ToolCardKind::KillSubagent{id} if id=="sa-2"));
    assert!(
        matches!(card("wait_subagent"),ToolCardKind::WaitSubagent{targets} if targets=="all · sa-1, sa-2")
    );
    assert!(matches!(
        card("whiteboard_read"),
        ToolCardKind::WhiteboardRead {
            start_line: Some(2),
            end_line: Some(4)
        }
    ));
    assert!(
        matches!(card("whiteboard_append"),ToolCardKind::WhiteboardAppend{content} if content=="note")
    );
    assert!(
        matches!(card("whiteboard_patch"),ToolCardKind::WhiteboardPatch{diff} if diff=="@@\n-old\n+new")
    );
}

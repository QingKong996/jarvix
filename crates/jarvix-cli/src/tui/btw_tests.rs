use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelEvent, ModelRequest,
    ModelStream, TextContent, Tool, ToolCallContent, ToolContext, ToolDefinition, ToolExecution,
    TurnEventKind, TurnExitReason, UserMessage,
};
use jarvix_runtime::{
    BTW_SYSTEM_PROMPT, Runtime, Workspace,
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
};
use jarvix_transport::{Client, Event};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::{Value, json};
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};

use super::{
    Controller,
    state::{Chat, KeyAction, Status},
    view,
};
use ratatui::buffer::Buffer;

struct PendingAdapter;

impl ModelAdapter for PendingAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn row_text(buffer: &Buffer, y: u16) -> String {
    (buffer.area.left()..buffer.area.right())
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

struct StubTool;

impl Tool for StubTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "stub_tool".into(),
            description: "stub".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        }
    }

    fn execute(
        &self,
        _arguments: Value,
        _context: ToolContext,
    ) -> futures_util::future::BoxFuture<'_, ToolExecution> {
        Box::pin(async {
            ToolExecution {
                output: "stub output".into(),
                summary: "ok".into(),
                images: Vec::new(),
                is_error: false,
            }
        })
    }
}

struct QueueAdapter {
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    replies: Arc<Mutex<Vec<String>>>,
}

impl ModelAdapter for QueueAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.requests.lock().unwrap().push(request);
        let text = self.replies.lock().unwrap().remove(0);
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::TextDelta(text.clone())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text })],
            })),
        ]))
    }
}

fn build_controller(
    dir: &Path,
    adapter: impl ModelAdapter + 'static,
    existing_session_id: Option<&str>,
) -> (Controller, String) {
    let store = SessionStore::new(dir.join("sessions"), dir.join("archive"));
    let session = Arc::new(match existing_session_id {
        Some(id) => store.open(id).unwrap(),
        None => store.create(dir, "mock::m1"),
    });
    let session_id = session.id().to_owned();
    let workspace = Workspace::new(
        store,
        dir.to_owned(),
        Arc::clone(&session),
        AgentsTracker::new(dir.to_owned(), AgentsDirs::default()),
        SkillsTracker::new(dir.to_owned(), SkillsDirs::default()),
        ModelManager::load(dir, ConfigPaths::default()),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            dir.to_owned(),
            dir.join("checkpoints"),
        ))),
    );
    let core = Core::new(adapter)
        .with_system("Main sys")
        .with_tool(StubTool)
        .with_session(session);
    let client = Client::connect(Runtime::new(Arc::new(core), workspace));
    (Controller { client }, session_id)
}

fn render_screen(chat: &mut Chat, width: u16, height: u16) -> String {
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

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, Modifiers::NONE)
}

fn click(x: u16, y: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x,
        row: y,
        modifiers: Modifiers::NONE,
    }
}

async fn drain_btw_turn(
    events: &mut tokio::sync::broadcast::Receiver<Event>,
    chat: &mut Chat,
) -> TurnExitReason {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::BtwTurn(event) = events.recv().await.unwrap() {
                let exit = match &event.kind {
                    TurnEventKind::Exited(reason) => Some(reason.clone()),
                    _ => None,
                };
                chat.handle_btw_turn_event(event);
                if let Some(reason) = exit {
                    return reason;
                }
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn btw_supports_multiturn_kv_prefix_persistence_auto_expand_and_confirmed_close() {
    let dir = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let replies = Arc::new(Mutex::new(vec![
        "Main reply".into(),
        "Btw reply 1".into(),
        "Btw reply 2".into(),
    ]));
    let (mut controller, session_a) = build_controller(
        dir.path(),
        QueueAdapter {
            requests: Arc::clone(&requests),
            replies: Arc::clone(&replies),
        },
        None,
    );
    let mut events = controller.client.subscribe();
    let mut chat = Chat::new("mock::m1".into());

    chat.view.paste("Main question");
    chat.on_key(key(KeyCode::Enter), &controller.client);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Event::Turn(event) = events.recv().await.unwrap() {
                let done = matches!(event.kind, TurnEventKind::Exited(_));
                chat.handle_client_turn(event, &controller.client);
                if done {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();

    chat.view.paste("/btw first side question");
    let action = chat.on_key(key(KeyCode::Enter), &controller.client);
    let KeyAction::OpenBtw(prompt) = action else {
        panic!("expected OpenBtw action");
    };
    assert_eq!(prompt.as_deref(), Some("first side question"));
    controller.open_btw(&mut chat, prompt);
    assert_eq!(
        drain_btw_turn(&mut events, &mut chat).await,
        TurnExitReason::Completed
    );

    assert!(chat.view.btw_focused());
    chat.view.paste("second side question");
    let send_action = chat.on_key(key(KeyCode::Enter), &controller.client);
    assert!(matches!(send_action, KeyAction::SendBtw));
    controller.send_btw(&mut chat);
    assert_eq!(
        drain_btw_turn(&mut events, &mut chat).await,
        TurnExitReason::Completed
    );

    let screen = render_screen(&mut chat, 120, 28);
    assert!(screen.contains("Main question"));
    assert!(screen.contains("Main reply"));
    assert!(screen.contains("btw"));
    assert!(screen.contains("first side question"));
    assert!(screen.contains("Btw reply 1"));
    assert!(screen.contains("second side question"));
    assert!(screen.contains("Btw reply 2"));

    assert_eq!(controller.client.history().len(), 2);

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 3);
    assert_eq!(captured[1].system, captured[0].system);
    assert_eq!(captured[1].tools, captured[0].tools);
    assert_eq!(
        captured[1].options.prompt_cache_key.as_deref(),
        Some(session_a.as_str())
    );
    assert_eq!(captured[1].messages.len(), 4);
    assert!(matches!(
        &captured[1].messages[2],
        Message::System(sys) if sys.text == BTW_SYSTEM_PROMPT
    ));
    assert_eq!(captured[2].messages.len(), 6);
    drop(captured);

    let btw_file = dir.path().join("btw").join(format!("{session_a}.json"));
    assert!(btw_file.is_file());

    controller.new_session(&mut chat);
    assert!(chat.view.btw.is_none());
    assert!(btw_file.is_file());

    controller.resume_session(&mut chat, &session_a);
    let restored = chat.view.btw.as_ref().expect("btw should auto-expand");
    assert_eq!(restored.exchanges.len(), 2);

    let (reopened_ctrl, _) = build_controller(dir.path(), PendingAdapter, Some(&session_a));
    let mut reopened_chat = Chat::from_history("mock::m1".into(), &reopened_ctrl.client.history());
    reopened_ctrl.restore_btw(&mut reopened_chat);
    assert_eq!(
        reopened_chat
            .view
            .btw
            .as_ref()
            .expect("btw should auto-expand on reopen")
            .exchanges
            .len(),
        2
    );

    chat.view.btw.as_mut().unwrap().focused = true;
    chat.on_key(key(KeyCode::Escape), &controller.client);
    let confirm_screen = render_screen(&mut chat, 120, 28);
    assert!(confirm_screen.contains("Close btw?"));
    assert!(confirm_screen.contains("[Cancel]"));
    assert!(confirm_screen.contains("[Confirm]"));

    let cancel = chat.on_key(key(KeyCode::Enter), &controller.client);
    assert!(matches!(cancel, KeyAction::Continue));
    assert!(chat.view.btw.is_some());
    assert!(btw_file.is_file());

    let close_btn = chat.view.btw.as_ref().unwrap().close_button_area;
    assert!(!close_btn.is_empty());
    assert!(chat.view.handle_mouse(click(close_btn.x, close_btn.y)));
    assert!(chat.view.btw.as_ref().unwrap().confirm_close.is_some());
    let _ = render_screen(&mut chat, 120, 28);

    let confirm_btn = chat.view.btw.as_ref().unwrap().confirm_button_area;
    assert!(!confirm_btn.is_empty());
    assert!(chat.view.handle_mouse(click(confirm_btn.x, confirm_btn.y)));
    assert!(matches!(
        chat.view.take_mouse_action(),
        Some(KeyAction::CloseBtw)
    ));
    controller.close_btw(&mut chat);
    assert!(chat.view.btw.is_none());
    assert!(!btw_file.exists());
}

#[tokio::test]
async fn btw_opens_while_main_is_running_and_esc_stops_running_btw_without_closing() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, session_id) = build_controller(dir.path(), PendingAdapter, None);
    let mut events = controller.client.subscribe();
    let mut chat = Chat::new("mock::m1".into());

    chat.view.paste("Long main task");
    chat.on_key(key(KeyCode::Enter), &controller.client);
    assert!(chat.is_running());

    chat.view.paste("/btw");
    let action = chat.on_key(key(KeyCode::Enter), &controller.client);
    assert!(matches!(action, KeyAction::OpenBtw(None)));
    controller.open_btw(&mut chat, None);
    assert!(chat.view.btw_focused());

    chat.view.paste("side question while busy");
    let send = chat.on_key(key(KeyCode::Enter), &controller.client);
    assert!(matches!(send, KeyAction::SendBtw));
    controller.send_btw(&mut chat);
    assert!(chat.view.btw.as_ref().unwrap().is_running());

    let first_esc = chat.on_key(key(KeyCode::Escape), &controller.client);
    assert!(matches!(first_esc, KeyAction::Continue));
    assert_eq!(chat.view.status(), Some(Status::Stop));
    assert!(chat.view.btw.as_ref().unwrap().confirm_close.is_none());

    let second_esc = chat.on_key(key(KeyCode::Escape), &controller.client);
    let KeyAction::InterruptBtw(turn_id) = second_esc else {
        panic!("expected InterruptBtw on second Esc");
    };
    controller.interrupt_btw(turn_id);
    assert_eq!(
        drain_btw_turn(&mut events, &mut chat).await,
        TurnExitReason::Cancelled
    );
    assert!(chat.view.btw.is_some());
    assert!(!chat.view.btw.as_ref().unwrap().is_running());

    chat.view.paste("/close");
    chat.on_key(key(KeyCode::Enter), &controller.client);
    assert!(chat.view.btw.as_ref().unwrap().confirm_close.is_some());
    let confirm = chat.on_key(key(KeyCode::Char('y')), &controller.client);
    assert!(matches!(confirm, KeyAction::CloseBtw));
    controller.close_btw(&mut chat);
    assert!(chat.view.btw.is_none());
    assert!(
        !dir.path()
            .join("btw")
            .join(format!("{session_id}.json"))
            .exists()
    );
}

#[test]
fn btw_focus_switches_via_tab_edge_arrows_and_mouse_and_strips_blocked_tool_artifacts() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, session_id) = build_controller(dir.path(), PendingAdapter, None);
    let mut chat = Chat::new("mock::m1".into());

    chat.view.paste("/b");
    let completion = chat.view.completion(false).expect("slash menu");
    assert_eq!(completion.items[0].name, "/btw");
    chat.view.input.delete_char();
    chat.view.input.delete_char();

    controller.open_btw(&mut chat, None);
    assert!(chat.view.btw_focused());
    let _ = render_screen(&mut chat, 110, 26);

    chat.on_key(key(KeyCode::Tab), &controller.client);
    assert!(!chat.view.btw_focused());

    chat.on_key(key(KeyCode::Tab), &controller.client);
    assert!(chat.view.btw_focused());

    chat.on_key(key(KeyCode::Left), &controller.client);
    assert!(!chat.view.btw_focused());

    chat.view.paste("abc");
    chat.on_key(key(KeyCode::Right), &controller.client);
    assert!(chat.view.btw_focused());

    assert!(chat.view.handle_mouse(click(4, 4)));
    assert!(!chat.view.btw_focused());

    let btw_area = chat.view.btw.as_ref().unwrap().area;
    assert!(
        chat.view
            .handle_mouse(click(btw_area.x + 1, btw_area.y + 2))
    );
    assert!(chat.view.btw_focused());

    let narrow = render_screen(&mut chat, 60, 22);
    assert!(narrow.contains("btw"));

    let store = SessionStore::new(dir.path().join("sessions"), dir.path().join("archive"));
    let seeded = store.create(dir.path(), "mock::m1");
    seeded
        .push(Message::User(UserMessage::text("persisted main")))
        .unwrap();
    let seeded_id = seeded.id().to_owned();
    let btw_path = dir.path().join("btw").join(format!("{seeded_id}.json"));
    let record = json!({
        "version": 1,
        "session_id": seeded_id,
        "model": "mock::m1",
        "prefix_len": 1,
        "messages": [
            Message::System(jarvix_core::SystemMessage::text(BTW_SYSTEM_PROMPT)),
            Message::User(UserMessage::text("ask")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "blocked-1".into(),
                    name: "stub_tool".into(),
                    arguments: json!({}),
                })],
            }),
            Message::ToolResult(jarvix_core::ToolResultMessage::text(
                "blocked-1",
                "stub_tool",
                "disabled",
                true,
            )),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "clean answer".into(),
                })],
            }),
        ]
    });
    std::fs::write(&btw_path, serde_json::to_vec(&record).unwrap()).unwrap();
    let (mut reopened_ctrl, _) = build_controller(dir.path(), PendingAdapter, Some(&seeded_id));
    let snapshot = reopened_ctrl.client.btw_snapshot().unwrap();
    assert_eq!(snapshot.messages.len(), 2);

    reopened_ctrl.delete_session(&mut chat, &seeded_id);
    assert!(!btw_path.exists());
    let _ = session_id;
}

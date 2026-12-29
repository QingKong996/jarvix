mod editor_tests;
mod files_tests;

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use jarvix_core::{
    AssistantContent, AssistantMessage, Core, ImageContent, Message, ModelAdapter, ModelEvent,
    ModelRequest, ModelStream, TextContent, ThinkingContent, Tool, ToolCallContent, ToolContext,
    ToolDefinition, ToolExecution, TurnEvent, TurnEventKind, TurnExitReason, UserMessage,
};
use jarvix_runtime::{
    BTW_SYSTEM_PROMPT, Runtime, RuntimeState,
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
};
use jarvix_transport::{BtwEvent, Client, Event};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::{Value, json};
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use tokio::sync::{Notify, broadcast::error::RecvError};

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
        if request.options.prompt_cache_key.is_none() {
            return Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage::default(),
            ))]));
        }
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
    let cwd = dir.join("workspace");
    std::fs::create_dir_all(&cwd).unwrap();
    let store = SessionStore::new(dir.join("sessions"), dir.join("archive"));
    let session = Arc::new(match existing_session_id {
        Some(id) => store.open(id).unwrap(),
        None => store.create(
            &store.registry().resolve(&cwd).unwrap().project.id,
            "mock::m1",
        ),
    });
    let session_id = session.id().to_owned();
    let workspace = RuntimeState::new(
        store,
        cwd.clone(),
        Arc::clone(&session),
        AgentsTracker::new(cwd.clone(), AgentsDirs::default()),
        SkillsTracker::new(cwd.clone(), SkillsDirs::default()),
        ModelManager::load(
            &cwd,
            ConfigPaths {
                jarvix_home: Some(dir.to_owned()),
                models_dev_url: Some("http://127.0.0.1:1/unused".into()),
            },
        ),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            cwd.clone(),
            dir.join("checkpoints"),
        ))),
    );
    let core = Core::new(adapter)
        .with_system("Main sys")
        .with_tool(StubTool)
        .with_tool(jarvix_runtime::view_image::ViewImageTool::new(cwd))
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
    events: &mut tokio::sync::broadcast::Receiver<BtwEvent>,
    chat: &mut Chat,
) -> TurnExitReason {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let BtwEvent { btw_id, event } = events.recv().await.unwrap();
            let exit = match &event.kind {
                TurnEventKind::Exited(reason) => Some(reason.clone()),
                _ => None,
            };
            chat.handle_btw_turn_event(btw_id, event);
            if let Some(reason) = exit {
                return reason;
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
    let mut btw_events = controller.client.subscribe_btw();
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
    assert_eq!(
        prompt.as_ref().map(|p| p.display_prompt.as_str()),
        Some("first side question")
    );
    controller.open_btw(&mut chat, prompt);
    assert_eq!(
        drain_btw_turn(&mut btw_events, &mut chat).await,
        TurnExitReason::Completed
    );

    assert!(chat.view.btw_focused());
    chat.view.paste("second side question");
    let send_action = chat.on_key(key(KeyCode::Enter), &controller.client);
    assert!(matches!(send_action, KeyAction::SendBtw));
    controller.send_btw(&mut chat);
    assert_eq!(
        drain_btw_turn(&mut btw_events, &mut chat).await,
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
    let mut btw_events = controller.client.subscribe_btw();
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
    let KeyAction::InterruptBtw { btw_id, turn_id } = second_esc else {
        panic!("expected InterruptBtw on second Esc");
    };
    controller.interrupt_btw(btw_id, turn_id);
    assert_eq!(
        drain_btw_turn(&mut btw_events, &mut chat).await,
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
    chat.on_key(key(KeyCode::Left), &controller.client);
    chat.on_key(key(KeyCode::Right), &controller.client);
    assert!(!chat.view.btw_focused());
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
    let seeded = store.create(
        &store
            .registry()
            .resolve(&controller.client.cwd())
            .unwrap()
            .project
            .id,
        "mock::m1",
    );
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

struct ThinkingLongReplyAdapter;

impl ModelAdapter for ThinkingLongReplyAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        let thinking = "Secret reasoning detail".to_owned();
        let text = (0..30)
            .map(|i| format!("Line {i:02} selectable answer body"))
            .collect::<Vec<_>>()
            .join("\n");
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::ThinkingDelta(thinking.clone())),
            Ok(ModelEvent::TextDelta(text.clone())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some(thinking),
                        signature: None,
                    }),
                    AssistantContent::Text(TextContent { text }),
                ],
            })),
        ]))
    }
}

#[tokio::test]
async fn btw_redraw_preserves_scroll_collapse_and_selection_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, _) = build_controller(dir.path(), ThinkingLongReplyAdapter, None);
    let mut btw_events = controller.client.subscribe_btw();
    let mut chat = Chat::new("mock::m1".into());

    controller.open_btw(&mut chat, None);
    chat.view.paste("show details");
    controller.send_btw(&mut chat);
    assert_eq!(
        drain_btw_turn(&mut btw_events, &mut chat).await,
        TurnExitReason::Completed
    );

    let initial = render_screen(&mut chat, 120, 18);
    assert!(!initial.contains("Secret reasoning detail"));
    let area = chat.view.btw.as_ref().unwrap().transcript.area;
    for (kind, scrolled) in [
        (MouseEventKind::ScrollUp, true),
        (MouseEventKind::ScrollDown, false),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column: area.x + 1,
            row: area.y + 1,
            modifiers: Modifiers::NONE
        }));
        assert_eq!(
            chat.view
                .btw
                .as_ref()
                .unwrap()
                .transcript
                .scroll_percent()
                .is_some(),
            scrolled
        );
    }

    chat.on_key(key(KeyCode::PageUp), &controller.client);
    let scrolled = chat.view.btw.as_ref().unwrap().transcript.scroll_percent();
    assert!(scrolled.is_some());
    chat.on_key(key(KeyCode::PageDown), &controller.client);
    assert_ne!(
        chat.view.btw.as_ref().unwrap().transcript.scroll_percent(),
        scrolled
    );
    chat.on_key(key(KeyCode::PageUp), &controller.client);
    let _ = render_screen(&mut chat, 120, 18);
    let _ = render_screen(&mut chat, 120, 18);
    assert_eq!(
        chat.view.btw.as_ref().unwrap().transcript.scroll_percent(),
        scrolled
    );

    chat.on_key(
        KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL),
        &controller.client,
    );
    chat.on_key(key(KeyCode::PageUp), &controller.client);
    chat.on_key(key(KeyCode::PageUp), &controller.client);
    chat.on_key(key(KeyCode::PageUp), &controller.client);
    let expanded_first = render_screen(&mut chat, 120, 18);
    let _ = render_screen(&mut chat, 60, 18);
    let expanded_second = render_screen(&mut chat, 120, 18);
    assert!(expanded_first.contains("Secret reasoning detail"));
    assert!(expanded_second.contains("Secret reasoning detail"));
    assert!(
        chat.view
            .btw
            .as_ref()
            .unwrap()
            .transcript
            .scroll_percent()
            .is_some()
    );

    let transcript_area = chat.view.btw.as_ref().unwrap().transcript.area;
    let row = expanded_second
        .lines()
        .position(|line| line.contains("Line 00"))
        .unwrap() as u16;
    let start_col = transcript_area.x;
    let end_col = transcript_area.x + 15;
    assert!(chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: start_col,
        row,
        modifiers: Modifiers::NONE,
    }));
    assert!(chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: end_col,
        row,
        modifiers: Modifiers::NONE,
    }));
    assert!(chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: end_col,
        row,
        modifiers: Modifiers::NONE,
    }));
    assert!(chat.view.btw.as_ref().unwrap().transcript.has_selection());

    let _ = render_screen(&mut chat, 120, 18);
    assert!(chat.view.btw.as_ref().unwrap().transcript.has_selection());

    let copy = chat.on_key(
        KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL),
        &controller.client,
    );
    let KeyAction::Copy(copied) = copy else {
        panic!("expected Copy action after redraw");
    };
    assert!(copied.contains("Line 00"));
}

struct DropNotify(Arc<Notify>);

impl Drop for DropNotify {
    fn drop(&mut self) {
        self.0.notify_waiters();
    }
}

struct OverflowIsolationAdapter {
    main_started: Arc<Notify>,
    release_main: Arc<Notify>,
    btw_done: Arc<Notify>,
    btw_calls: Mutex<usize>,
}

impl ModelAdapter for OverflowIsolationAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let is_btw = request
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::System(sys) if sys.text == BTW_SYSTEM_PROMPT));
        if !is_btw {
            let started = Arc::clone(&self.main_started);
            let release = Arc::clone(&self.release_main);
            return Box::pin(futures_util::stream::once(async move {
                started.notify_one();
                release.notified().await;
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "main completed cleanly".into(),
                    })],
                }))
            }));
        }
        let call = {
            let mut count = self.btw_calls.lock().unwrap();
            *count += 1;
            *count
        };
        if call == 1 {
            let guard = DropNotify(Arc::clone(&self.btw_done));
            let mut events: Vec<Result<ModelEvent, jarvix_core::ModelError>> = (0..1100)
                .map(|_| Ok(ModelEvent::TextDelta("x".into())))
                .collect();
            events.push(Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "burst final".into(),
                })],
            })));
            return Box::pin(futures_util::stream::unfold(
                (events.into_iter(), guard),
                |(mut iter, guard)| async move { iter.next().map(|item| (item, (iter, guard))) },
            ));
        }
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::TextDelta("second ".into())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "second committed answer".into(),
                })],
            })),
        ]))
    }
}

#[tokio::test]
async fn btw_stream_overflow_isolates_main_exit_and_reconciles_lagged_turns() {
    let dir = tempfile::tempdir().unwrap();
    let main_started = Arc::new(Notify::new());
    let release_main = Arc::new(Notify::new());
    let btw_done = Arc::new(Notify::new());
    let (controller, _) = build_controller(
        dir.path(),
        OverflowIsolationAdapter {
            main_started: Arc::clone(&main_started),
            release_main: Arc::clone(&release_main),
            btw_done: Arc::clone(&btw_done),
            btw_calls: Mutex::new(0),
        },
        None,
    );
    let mut main_events = controller.client.subscribe();
    let mut btw_events = controller.client.subscribe_btw();
    let mut chat = Chat::new("mock::m1".into());

    chat.view.paste("main work");
    chat.on_key(key(KeyCode::Enter), &controller.client);
    tokio::time::timeout(Duration::from_secs(2), main_started.notified())
        .await
        .unwrap();

    controller.open_btw(&mut chat, None);
    let gen1 = chat.view.btw.as_ref().unwrap().id;
    chat.view.paste("flood btw");
    controller.send_btw(&mut chat);
    tokio::time::timeout(Duration::from_secs(5), btw_done.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while controller
            .client
            .btw_snapshot()
            .is_some_and(|s| s.active_turn.is_some())
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    release_main.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match main_events.recv().await {
                Ok(Event::Turn(event)) => {
                    let done = matches!(event.kind, TurnEventKind::Exited(_));
                    chat.handle_client_turn(event, &controller.client);
                    if done {
                        break;
                    }
                }
                Ok(_) => {}
                Err(RecvError::Lagged(skipped)) => {
                    panic!("main stream lagged by {skipped} due to btw burst");
                }
                Err(RecvError::Closed) => panic!("main stream closed"),
            }
        }
    })
    .await
    .unwrap();
    assert!(!chat.is_running());

    assert!(matches!(btw_events.recv().await, Err(RecvError::Lagged(_))));
    while btw_events.try_recv().is_ok() {}
    chat.mark_btw_lagged();
    controller.reconcile_btw_after_lag(&mut chat);
    let btw = chat.view.btw.as_ref().unwrap();
    assert!(!btw.is_running());
    assert!(!btw.needs_resync);
    assert_eq!(btw.exchanges.len(), 1);
    assert!(!btw.exchanges[0].skipped_output);

    controller.close_btw(&mut chat);
    controller.open_btw(&mut chat, None);
    let gen2 = chat.view.btw.as_ref().unwrap().id;
    assert_ne!(gen1, gen2);
    chat.view.paste("lagged active turn");
    controller.send_btw(&mut chat);
    let active_id = chat.view.btw.as_ref().unwrap().active_turn.unwrap();

    assert!(!chat.handle_btw_turn_event(
        gen1,
        TurnEvent {
            turn_id: active_id,
            kind: TurnEventKind::Exited(TurnExitReason::Cancelled),
        },
    ));
    assert!(chat.view.btw.as_ref().unwrap().is_running());

    chat.mark_btw_lagged();
    assert!(chat.view.btw.as_ref().unwrap().needs_resync);
    let exit_event = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(BtwEvent { btw_id, event }) = btw_events.recv().await
                && btw_id == gen2
                && matches!(event.kind, TurnEventKind::Exited(_))
            {
                break event;
            }
        }
    })
    .await
    .unwrap();
    let needs_resync = chat.handle_btw_turn_event(gen2, exit_event);
    assert!(needs_resync);
    controller.reconcile_btw_after_lag(&mut chat);
    let synced = chat.view.btw.as_ref().unwrap();
    assert!(!synced.is_running());
    assert!(!synced.needs_resync);
    assert_eq!(synced.exchanges.len(), 1);
    assert!(!synced.exchanges[0].skipped_output);
}

#[tokio::test]
async fn btw_preserves_retry_on_close_error_and_preserves_failed_slash_drafts_and_images() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, session_id) = build_controller(dir.path(), PendingAdapter, None);
    let mut chat = Chat::new("mock::m1".into());
    let sample_image = || ImageContent {
        media_type: "image/png".into(),
        data: "aGVsbG8=".into(),
        width: Some(10),
        height: Some(10),
    };

    let btw_dir = dir.path().join("btw");
    std::fs::create_dir_all(&btw_dir).unwrap();
    let btw_file = btw_dir.join(format!("{session_id}.json"));
    std::fs::write(&btw_file, b"{corrupt").unwrap();

    chat.view.paste("/btw describe");
    chat.view.attach_image_content(sample_image()).unwrap();
    let KeyAction::OpenBtw(prepared) = chat.on_key(key(KeyCode::Enter), &controller.client) else {
        panic!("expected OpenBtw");
    };
    controller.open_btw(&mut chat, prepared);
    assert!(chat.view.btw.is_none());
    assert!(chat.view.submit_error.is_some());
    assert_eq!(
        chat.view.input.lines().join("\n"),
        "/btw describe [Image #1]"
    );
    assert_eq!(chat.view.attachments.len(), 1);

    std::fs::remove_file(&btw_file).unwrap();
    chat = Chat::new("mock::m1".into());
    controller.open_btw(&mut chat, None);
    assert!(btw_file.is_file());

    std::fs::remove_file(&btw_file).unwrap();
    std::fs::create_dir(&btw_file).unwrap();
    controller.close_btw(&mut chat);
    assert!(chat.view.btw.as_ref().unwrap().submit_error.is_some());

    std::fs::remove_dir(&btw_file).unwrap();
    controller.close_btw(&mut chat);
    assert!(chat.view.btw.is_none());

    controller.open_btw(&mut chat, None);
    chat.view.btw.as_mut().unwrap().focused = false;
    chat.view.paste("/btw inspect");
    chat.view.attach_image_content(sample_image()).unwrap();
    let KeyAction::OpenBtw(prepared) = chat.on_key(key(KeyCode::Enter), &controller.client) else {
        panic!("expected OpenBtw");
    };
    controller.open_btw(&mut chat, prepared);
    let btw = chat.view.btw.as_ref().unwrap();
    assert!(btw.submit_error.is_some());
    assert_eq!(btw.input.lines().join("\n"), "inspect [Image #1]");
    assert_eq!(btw.attachments.len(), 1);

    chat.view.btw.as_mut().unwrap().clear_input();
    chat.view.paste("running");
    controller.send_btw(&mut chat);
    chat.view.paste("keep btw draft");
    chat.view.btw.as_mut().unwrap().focused = false;
    chat.view.paste("/btw busy check");
    chat.view.attach_image_content(sample_image()).unwrap();
    let KeyAction::OpenBtw(prepared) = chat.on_key(key(KeyCode::Enter), &controller.client) else {
        panic!("expected OpenBtw");
    };
    controller.open_btw(&mut chat, prepared);
    let btw = chat.view.btw.as_ref().unwrap();
    assert_eq!(btw.input.lines().join("\n"), "keep btw draft");
    assert_eq!(
        chat.view.input.lines().join("\n"),
        "/btw busy check [Image #1]"
    );
    assert_eq!(chat.view.attachments.len(), 1);

    let (reopened, _) = build_controller(dir.path(), PendingAdapter, Some(&session_id));
    let mut narrow_chat = Chat::from_history(
        "mock::m1".into(),
        &[Message::User(UserMessage::text("main"))],
    );
    reopened.restore_btw(&mut narrow_chat);
    let narrow_screen = render_screen(&mut narrow_chat, 60, 22);
    assert!(narrow_screen.contains("btw"));
}

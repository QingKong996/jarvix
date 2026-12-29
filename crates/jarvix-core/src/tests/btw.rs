use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::*;

struct CountingTool {
    calls: Arc<AtomicUsize>,
}

impl Tool for CountingTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read_file".into(),
            description: "Read a file".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        }
    }

    fn execute(&self, _arguments: Value, _context: ToolContext) -> BoxFuture<'_, ToolExecution> {
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::SeqCst);
            ToolExecution {
                output: "file body".into(),
                summary: "read ok".into(),
                images: Vec::new(),
                is_error: false,
            }
        })
    }
}

struct CapturedAdapter {
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    responses: Mutex<Vec<Vec<Result<ModelEvent, ModelError>>>>,
}

impl ModelAdapter for CapturedAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.requests.lock().unwrap().push(request);
        let events = self.responses.lock().unwrap().remove(0);
        Box::pin(futures_util::stream::iter(events))
    }
}

struct IdSession {
    id: String,
    messages: Mutex<Vec<Message>>,
}

impl IdSession {
    fn new(id: &str, messages: Vec<Message>) -> Self {
        Self {
            id: id.to_owned(),
            messages: Mutex::new(messages),
        }
    }
}

impl ConversationSession for IdSession {
    fn id(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn messages(&self) -> Vec<Message> {
        self.messages.lock().unwrap().clone()
    }

    fn append(&self, messages: &[Message]) {
        self.messages.lock().unwrap().extend_from_slice(messages);
    }

    fn replace(&self, messages: Vec<Message>) {
        *self.messages.lock().unwrap() = messages;
    }
}

fn text_events(text: &str) -> Vec<Result<ModelEvent, ModelError>> {
    vec![
        Ok(ModelEvent::TextDelta(text.to_owned())),
        Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: text.to_owned(),
            })],
        })),
    ]
}

fn tool_call_events(call_id: &str, name: &str) -> Vec<Result<ModelEvent, ModelError>> {
    vec![Ok(ModelEvent::Completed(AssistantMessage {
        content: vec![AssistantContent::ToolCall(ToolCallContent {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments: json!({ "path": "Cargo.toml" }),
        })],
    }))]
}

#[tokio::test]
async fn side_chat_retries_blocked_calls_twice_and_can_still_use_allowed_tools() {
    let calls = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let parent = Core::new(CapturedAdapter {
        requests: requests.clone(),
        responses: Mutex::new(vec![
            tool_call_events("read", "read_file"),
            tool_call_events("first", "write_file"),
            tool_call_events("second", "write_file"),
            tool_call_events("third", "write_file"),
            text_events("too late"),
        ]),
    })
    .with_tool(CountingTool {
        calls: calls.clone(),
    });
    let side = parent.fork_with_tool_allowlist(
        Arc::new(IdSession::new("side", vec![])),
        &["read_file"],
        "read only",
    );
    let mut events = side.subscribe();
    side.take_turn(TurnRequest::new("model", "check")).unwrap();
    loop {
        if let TurnEventKind::Exited(reason) = next_event(&mut events).await.kind {
            assert_eq!(reason, TurnExitReason::Failed("read only".into()));
            break;
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(requests.lock().unwrap().len(), 4);
    let history = side.history();
    let failures: Vec<_> = history
        .iter()
        .filter_map(|message| match message {
            Message::ToolResult(result) if result.is_error => Some(result.text_body()),
            _ => None,
        })
        .collect();
    assert_eq!(failures, ["read only"; 3]);
}

#[tokio::test]
async fn fork_without_tool_execution_preserves_prefix_and_blocks_tool_calls() {
    let tool_calls = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let main_history = vec![
        Message::User(UserMessage::text("read Cargo.toml")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "c1".into(),
                name: "read_file".into(),
                arguments: json!({ "path": "Cargo.toml" }),
            })],
        }),
        Message::ToolResult(ToolResultMessage::text(
            "c1",
            "read_file",
            "[workspace]",
            false,
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "It is a workspace.".into(),
            })],
        }),
    ];
    let adapter = CapturedAdapter {
        requests: Arc::clone(&requests),
        responses: Mutex::new(vec![
            text_events("It is a workspace based on the context."),
            text_events("Second turn answer."),
        ]),
    };
    let main_session = Arc::new(IdSession::new("sess-main-1", main_history.clone()));
    let main_core = Core::new(adapter)
        .with_system("Main system prompt")
        .with_tool(CountingTool {
            calls: Arc::clone(&tool_calls),
        })
        .with_session(Arc::clone(&main_session));

    let mut btw_seed = main_core.history();
    btw_seed.push(Message::System(SystemMessage::text(
        "Side chat: tools disabled.",
    )));
    let btw_core = main_core.fork_without_tool_execution_history(btw_seed.clone());
    let mut events = btw_core.subscribe();

    let t1 = btw_core
        .take_turn(TurnRequest::new("test-model", "what is this repo?"))
        .unwrap();
    let mut seen_t1 = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == t1 {
            let done = matches!(event.kind, TurnEventKind::Exited(_));
            seen_t1.push(event.kind);
            if done {
                break;
            }
        }
    }
    assert_eq!(
        seen_t1,
        vec![
            TurnEventKind::Started,
            TurnEventKind::TextDelta("It is a workspace based on the context.".into()),
            TurnEventKind::Exited(TurnExitReason::Completed),
        ]
    );
    assert_eq!(tool_calls.load(Ordering::SeqCst), 0);

    let t2 = btw_core
        .take_turn(TurnRequest::new("test-model", "follow up"))
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == t2 && matches!(event.kind, TurnEventKind::Exited(_)) {
            assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
            break;
        }
    }

    assert_eq!(main_core.history(), main_history);

    let captured = requests.lock().unwrap();
    assert_eq!(captured.len(), 2);
    for req in captured.iter() {
        assert_eq!(req.system.as_deref(), Some("Main system prompt"));
        assert_eq!(req.tools.len(), 1);
        assert_eq!(req.tools[0].name, "read_file");
        assert_eq!(req.options.prompt_cache_key.as_deref(), Some("sess-main-1"));
        assert_eq!(&req.messages[..main_history.len()], main_history.as_slice());
        assert_eq!(
            req.messages[main_history.len()],
            Message::System(SystemMessage::text("Side chat: tools disabled."))
        );
    }
    assert_eq!(captured[1].messages.len(), btw_seed.len() + 3);
}

#[tokio::test]
async fn disabled_tools_preserve_only_reply_text_and_accept_empty_results() {
    for with_text in [false, true] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let mut response = tool_call_events("unexpected", "read_file");
        if with_text && let Ok(ModelEvent::Completed(reply)) = &mut response[0] {
            reply.content.push(AssistantContent::Text(TextContent {
                text: "Answer".into(),
            }));
            response.insert(0, Ok(ModelEvent::TextDelta("Answer".into())));
        }
        let core = Core::new(CapturedAdapter {
            requests: requests.clone(),
            responses: Mutex::new(vec![response]),
        })
        .fork_without_tool_execution_history(Vec::new());
        let mut events = core.subscribe();
        core.take_turn(TurnRequest::new("m", "hello")).unwrap();
        assert_eq!(events.recv().await.unwrap().kind, TurnEventKind::Started);
        if with_text {
            assert_eq!(
                events.recv().await.unwrap().kind,
                TurnEventKind::TextDelta("Answer".into())
            );
        }
        assert_eq!(
            events.recv().await.unwrap().kind,
            TurnEventKind::Exited(TurnExitReason::Completed)
        );
        assert_eq!(requests.lock().unwrap().len(), 1);
        if with_text {
            assert!(
                matches!(core.history().as_slice(), [Message::User(_), Message::Assistant(reply)]
                if matches!(reply.content.as_slice(), [AssistantContent::Text(text)] if text.text == "Answer"))
            );
        } else {
            assert!(core.history().is_empty());
        }
    }
}

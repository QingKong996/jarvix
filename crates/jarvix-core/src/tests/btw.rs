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
            tool_call_events("btw-c1", "read_file"),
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
    assert_eq!(captured.len(), 3);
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
    assert!(matches!(
        &captured[1].messages[main_history.len() + 3],
        Message::ToolResult(result)
            if result.call_id == "btw-c1"
                && result.is_error
                && result.text_body() == TOOL_EXECUTION_DISABLED_ERROR
    ));
}

#[tokio::test]
async fn fork_without_tool_execution_fails_cleanly_after_repeated_blocked_calls() {
    let tool_calls = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let adapter = CapturedAdapter {
        requests,
        responses: Mutex::new(vec![
            tool_call_events("c1", "read_file"),
            tool_call_events("c2", "read_file"),
            tool_call_events("c3", "read_file"),
            text_events("unexpected extra retry"),
        ]),
    };
    let main_core = Core::new(adapter).with_tool(CountingTool {
        calls: Arc::clone(&tool_calls),
    });
    let btw_core = main_core.fork_without_tool_execution_history(Vec::new());
    let mut events = btw_core.subscribe();

    let id = btw_core
        .take_turn(TurnRequest::new("test-model", "keep trying"))
        .unwrap();
    let exit = loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == id
            && let TurnEventKind::Exited(reason) = event.kind
        {
            break reason;
        }
    };
    assert!(matches!(exit, TurnExitReason::Failed(_)));
    assert_eq!(tool_calls.load(Ordering::SeqCst), 0);

    let history = btw_core.history();
    let tool_call_count = history
        .iter()
        .filter(|msg| matches!(msg, Message::Assistant(a) if a.has_tool_calls()))
        .count();
    let tool_result_count = history
        .iter()
        .filter(|msg| matches!(msg, Message::ToolResult(r) if r.is_error))
        .count();
    assert_eq!(tool_call_count, 3);
    assert_eq!(tool_result_count, 3);
}

#[tokio::test]
async fn blocked_tool_step_with_streamed_text_emits_step_rollback() {
    let tool_calls = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let adapter = CapturedAdapter {
        requests,
        responses: Mutex::new(vec![
            vec![
                Ok(ModelEvent::TextDelta("Let me check ".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![
                        AssistantContent::Text(TextContent {
                            text: "Let me check ".into(),
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c-roll".into(),
                            name: "read_file".into(),
                            arguments: json!({ "path": "Cargo.toml" }),
                        }),
                    ],
                })),
            ],
            text_events("Direct answer."),
            vec![Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![
                    AssistantContent::Text(TextContent {
                        text: "Unstreamed text".into(),
                    }),
                    AssistantContent::ToolCall(ToolCallContent {
                        call_id: "c-unstreamed".into(),
                        name: "read_file".into(),
                        arguments: json!({ "path": "Cargo.toml" }),
                    }),
                ],
            }))],
            text_events("Second direct answer."),
        ]),
    };
    let main_core = Core::new(adapter).with_tool(CountingTool {
        calls: Arc::clone(&tool_calls),
    });
    let btw_core = main_core.fork_without_tool_execution_history(Vec::new());
    let mut events = btw_core.subscribe();

    let id = btw_core
        .take_turn(TurnRequest::new("test-model", "answer directly"))
        .unwrap();
    let mut seen = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == id {
            let done = matches!(event.kind, TurnEventKind::Exited(_));
            seen.push(event.kind);
            if done {
                break;
            }
        }
    }
    assert_eq!(
        seen,
        vec![
            TurnEventKind::Started,
            TurnEventKind::TextDelta("Let me check ".into()),
            TurnEventKind::StepRolledBack,
            TurnEventKind::TextDelta("Direct answer.".into()),
            TurnEventKind::Exited(TurnExitReason::Completed),
        ]
    );

    let id2 = btw_core
        .take_turn(TurnRequest::new("test-model", "unstreamed check"))
        .unwrap();
    let mut seen2 = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == id2 {
            let done = matches!(event.kind, TurnEventKind::Exited(_));
            seen2.push(event.kind);
            if done {
                break;
            }
        }
    }
    assert_eq!(
        seen2,
        vec![
            TurnEventKind::Started,
            TurnEventKind::TextDelta("Second direct answer.".into()),
            TurnEventKind::Exited(TurnExitReason::Completed),
        ]
    );
    assert_eq!(tool_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn retry_discards_partial_output_before_an_unstreamed_blocked_call() {
    let adapter = CapturedAdapter {
        requests: Arc::default(),
        responses: Mutex::new(vec![
            vec![
                Ok(ModelEvent::TextDelta("partial".into())),
                Err(ModelError::retryable("disconnected")),
            ],
            tool_call_events("blocked", "read_file"),
            text_events("recovered"),
        ]),
    };
    let core = Core::new(adapter)
        .with_retry_policy(RetryPolicy {
            base_delay: std::time::Duration::from_millis(1),
            ..Default::default()
        })
        .fork_without_tool_execution_history(vec![]);
    let mut events = core.subscribe();
    core.take_turn(TurnRequest::new("test", "question"))
        .unwrap();
    let mut retries = 0;
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event.kind {
            TurnEventKind::Retrying { .. } => retries += 1,
            TurnEventKind::StepRolledBack => panic!("retry already discarded the failed stream"),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(retries, 1);
}

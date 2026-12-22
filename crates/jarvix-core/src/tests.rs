mod btw;
mod history;
mod images;
mod retry;
mod session;
mod steer;
mod system_injection;
mod wakeup;

use futures_util::future::BoxFuture;
use proptest::prelude::*;
use serde_json::json;

use super::*;

struct InterruptedAdapter;

impl ModelAdapter for InterruptedAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let [Message::User(user)] = request.messages.as_slice() else {
            panic!("expected only the current prompt after a failed turn");
        };
        let [UserContent::Text(TextContent { text: prompt })] = user.content.as_slice() else {
            panic!("expected a single text user message");
        };
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::ThinkingDelta(request.model)),
            Ok(ModelEvent::TextDelta(prompt.clone())),
            Err(ModelError::permanent("stream interrupted")),
        ]))
    }
}

#[tokio::test]
async fn publishes_model_deltas_without_keeping_failed_turns_in_history() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    for prompt in ["hello", "try again"] {
        let id = core
            .take_turn(TurnRequest::new("test-model", prompt))
            .unwrap();

        let expected = [
            TurnEventKind::Started,
            TurnEventKind::ThinkingDelta("test-model".into()),
            TurnEventKind::TextDelta(prompt.into()),
            TurnEventKind::Exited(TurnExitReason::Failed("stream interrupted".into())),
        ];
        for expected in expected {
            let event = events.recv().await.unwrap();
            assert_eq!(event.turn_id, id);
            assert_eq!(event.kind, expected);
        }
    }
}

#[tokio::test]
async fn owns_the_active_turn_until_cancellation_finishes() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    let request = TurnRequest::new("test-model", "hello");

    let id = core.take_turn(request.clone()).unwrap();
    assert!(matches!(core.take_turn(request), Err(TakeTurnError::Busy)));
    assert!(core.cancel_turn(id));

    let started = events.try_recv().unwrap();
    assert_eq!(started.kind, TurnEventKind::Started);
    let exited = events.recv().await.unwrap();
    assert_eq!(exited.turn_id, id);
    assert_eq!(
        exited.kind,
        TurnEventKind::Exited(TurnExitReason::Cancelled)
    );
    assert!(!core.cancel_turn(id));
    assert_eq!(
        core.history(),
        vec![
            Message::User(UserMessage::text("hello")),
            Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
        ],
    );
}

struct RecordingAdapter {
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
}

impl ModelAdapter for RecordingAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let turn_index = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request.messages);
            seen.len()
        };
        let events = match turn_index {
            1 => vec![
                Ok(ModelEvent::ThinkingDelta("plan".into())),
                Ok(ModelEvent::TextDelta("first".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![
                        AssistantContent::Thinking(ThinkingContent {
                            text: Some("plan".into()),
                            signature: Some("sig-1".into()),
                        }),
                        AssistantContent::Text(TextContent {
                            text: "first".into(),
                        }),
                    ],
                })),
            ],
            2 | 3 => vec![
                Ok(ModelEvent::ThinkingDelta("plain".into())),
                Ok(ModelEvent::TextDelta("second".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![
                        AssistantContent::Thinking(ThinkingContent {
                            text: Some("plain".into()),
                            signature: None,
                        }),
                        AssistantContent::Text(TextContent {
                            text: "second".into(),
                        }),
                    ],
                })),
            ],
            _ => panic!("unexpected extra step {turn_index} in RecordingAdapter"),
        };
        Box::pin(futures_util::stream::iter(events))
    }
}

#[tokio::test]
async fn keeps_thinking_and_signatures_in_conversation_history() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(RecordingAdapter {
        seen: Arc::clone(&seen),
    });
    let mut events = core.subscribe();

    for prompt in ["one", "two", "three"] {
        let id = core
            .take_turn(TurnRequest::new("test-model", prompt))
            .unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if event.turn_id == id && matches!(event.kind, TurnEventKind::Exited(_)) {
                assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
                break;
            }
        }
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[2],
        vec![
            Message::User(UserMessage::text("one")),
            Message::Assistant(AssistantMessage {
                content: vec![
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some("plan".into()),
                        signature: Some("sig-1".into()),
                    }),
                    AssistantContent::Text(TextContent {
                        text: "first".into(),
                    }),
                ],
            }),
            Message::User(UserMessage::text("two")),
            Message::Assistant(AssistantMessage {
                content: vec![
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some("plain".into()),
                        signature: None,
                    }),
                    AssistantContent::Text(TextContent {
                        text: "second".into(),
                    }),
                ],
            }),
            Message::User(UserMessage::text("three")),
        ],
    );
}

struct EchoTool;

impl Tool for EchoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "echo".into(),
            description: "Echo input".into(),
            parameters: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: serde_json::Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let text = arguments
                .get("text")
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_owned();
            context.emit_output(format!("{text}\n"));
            ToolExecution {
                output: text,
                summary: "ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

struct ToolLoopAdapter {
    seen: Arc<Mutex<Vec<ModelRequest>>>,
    fail_second_step: bool,
}

impl ModelAdapter for ToolLoopAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let step = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request);
            seen.len()
        };
        let events = match step {
            1 => vec![Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![
                    AssistantContent::ToolCall(ToolCallContent {
                        call_id: "call-1".into(),
                        name: "echo".into(),
                        arguments: json!({"text": "ping"}),
                    }),
                    AssistantContent::ToolCall(ToolCallContent {
                        call_id: "call-2".into(),
                        name: "missing".into(),
                        arguments: json!({}),
                    }),
                ],
            }))],
            2 if self.fail_second_step => vec![Err(ModelError::permanent("transient error"))],
            _ => vec![
                Ok(ModelEvent::TextDelta("done".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "done".into(),
                    })],
                })),
            ],
        };
        Box::pin(futures_util::stream::iter(events))
    }
}

#[tokio::test]
async fn runs_tool_calls_streams_output_and_keeps_completed_steps_on_failure() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(ToolLoopAdapter {
        seen: Arc::clone(&seen),
        fail_second_step: true,
    })
    .with_system("env context")
    .with_tool(EchoTool);
    let mut events = core.subscribe();

    let first_id = core
        .take_turn(TurnRequest::new("test-model", "run echo"))
        .unwrap();

    let mut received = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == first_id {
            let done = matches!(event.kind, TurnEventKind::Exited(_));
            received.push(event.kind);
            if done {
                break;
            }
        }
    }

    assert_eq!(
        received,
        vec![
            TurnEventKind::Started,
            TurnEventKind::ToolCallStarted {
                call_id: "call-1".into(),
                name: "echo".into(),
                arguments: json!({"text": "ping"}),
            },
            TurnEventKind::ToolCallOutput {
                call_id: "call-1".into(),
                delta: "ping\n".into(),
            },
            TurnEventKind::ToolCallFinished {
                call_id: "call-1".into(),
                summary: "ok".into(),
                is_error: false,
            },
            TurnEventKind::ToolCallStarted {
                call_id: "call-2".into(),
                name: "missing".into(),
                arguments: json!({}),
            },
            TurnEventKind::ToolCallFinished {
                call_id: "call-2".into(),
                summary: "unknown tool: missing".into(),
                is_error: true,
            },
            TurnEventKind::StepCompleted {
                summary: "ok; unknown tool: missing".into(),
                history_len: 4,
                snapshot: None,
            },
            TurnEventKind::Exited(TurnExitReason::Failed("transient error".into())),
        ],
    );

    let second_id = core
        .take_turn(TurnRequest::new("test-model", "continue"))
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == second_id && matches!(event.kind, TurnEventKind::Exited(_)) {
            assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
            break;
        }
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].system.as_deref(), Some("env context"));
    assert_eq!(seen[0].tools.len(), 1);
    assert_eq!(seen[0].tools[0].name, "echo");
    assert_eq!(
        seen[2].messages,
        vec![
            Message::User(UserMessage::text("run echo")),
            Message::Assistant(AssistantMessage {
                content: vec![
                    AssistantContent::ToolCall(ToolCallContent {
                        call_id: "call-1".into(),
                        name: "echo".into(),
                        arguments: json!({"text": "ping"}),
                    }),
                    AssistantContent::ToolCall(ToolCallContent {
                        call_id: "call-2".into(),
                        name: "missing".into(),
                        arguments: json!({}),
                    }),
                ],
            }),
            Message::ToolResult(ToolResultMessage::text("call-1", "echo", "ping", false)),
            Message::ToolResult(ToolResultMessage::text(
                "call-2",
                "missing",
                "unknown tool: missing",
                true,
            )),
            Message::User(UserMessage::text("continue")),
        ],
    );
}

#[tokio::test]
async fn rejects_empty_requests_and_skips_history_for_textless_replies() {
    struct ThinkingOnlyAdapter {
        seen: Arc<Mutex<Vec<Vec<Message>>>>,
    }

    impl ModelAdapter for ThinkingOnlyAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            self.seen.lock().unwrap().push(request.messages);
            Box::pin(futures_util::stream::iter([
                Ok(ModelEvent::ThinkingDelta("silent".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Thinking(ThinkingContent {
                        text: Some("silent".into()),
                        signature: None,
                    })],
                })),
            ]))
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(ThinkingOnlyAdapter {
        seen: Arc::clone(&seen),
    });
    assert!(matches!(
        core.take_turn(TurnRequest::new("test-model", "   ")),
        Err(TakeTurnError::EmptyPrompt),
    ));
    assert!(matches!(
        core.take_turn(TurnRequest::new(" \t ", "hello")),
        Err(TakeTurnError::EmptyModel),
    ));

    let mut events = core.subscribe();
    for prompt in ["first", "second"] {
        let id = core
            .take_turn(TurnRequest::new("test-model", prompt))
            .unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if event.turn_id == id && matches!(event.kind, TurnEventKind::Exited(_)) {
                assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
                break;
            }
        }
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1], vec![Message::User(UserMessage::text("second"))]);
}

#[tokio::test]
async fn cancelling_mid_tool_batch_keeps_prior_completed_steps_and_drops_unpaired_calls() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    struct BlockingTool {
        started: Arc<Notify>,
        runs: Arc<AtomicUsize>,
    }

    impl Tool for BlockingTool {
        fn definition(&self) -> ToolDefinition {
            ToolDefinition {
                name: "block".into(),
                description: "Blocks until cancelled".into(),
                parameters: json!({"type": "object"}),
            }
        }

        fn execute<'a>(
            &'a self,
            _arguments: serde_json::Value,
            context: ToolContext,
        ) -> BoxFuture<'a, ToolExecution> {
            Box::pin(async move {
                self.runs.fetch_add(1, Ordering::SeqCst);
                self.started.notify_one();
                context.cancellation().cancelled().await;
                ToolExecution {
                    output: "cancelled".into(),
                    summary: "cancelled".into(),
                    is_error: true,
                    images: Vec::new(),
                }
            })
        }
    }

    struct TwoStepToolAdapter {
        seen: Arc<Mutex<Vec<Vec<Message>>>>,
    }

    impl ModelAdapter for TwoStepToolAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            let step = {
                let mut seen = self.seen.lock().unwrap();
                seen.push(request.messages);
                seen.len()
            };
            let event = match step {
                1 => ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::ToolCall(ToolCallContent {
                        call_id: "step1-call".into(),
                        name: "echo".into(),
                        arguments: json!({"text": "ok"}),
                    })],
                }),
                2 => ModelEvent::Completed(AssistantMessage {
                    content: vec![
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "step2-block".into(),
                            name: "block".into(),
                            arguments: json!({}),
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "step2-never".into(),
                            name: "echo".into(),
                            arguments: json!({"text": "must not run"}),
                        }),
                    ],
                }),
                3 => ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "recovered".into(),
                    })],
                }),
                _ => panic!("unexpected extra step {step} in TwoStepToolAdapter"),
            };
            Box::pin(futures_util::stream::iter([Ok(event)]))
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let block_started = Arc::new(Notify::new());
    let block_runs = Arc::new(AtomicUsize::new(0));
    let core = Core::new(TwoStepToolAdapter {
        seen: Arc::clone(&seen),
    })
    .with_tool(EchoTool)
    .with_tool(BlockingTool {
        started: Arc::clone(&block_started),
        runs: Arc::clone(&block_runs),
    });
    let mut events = core.subscribe();

    let first_id = core
        .take_turn(TurnRequest::new("test-model", "start"))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), block_started.notified())
        .await
        .expect("blocking tool should start");
    assert!(core.cancel_turn(first_id));

    let mut received = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == first_id {
            let done = matches!(event.kind, TurnEventKind::Exited(_));
            received.push(event.kind);
            if done {
                break;
            }
        }
    }
    assert_eq!(block_runs.load(Ordering::SeqCst), 1);
    assert_eq!(
        received.last(),
        Some(&TurnEventKind::Exited(TurnExitReason::Cancelled)),
    );
    assert!(!received.iter().any(|kind| matches!(
        kind,
        TurnEventKind::ToolCallStarted { call_id, .. } if call_id == "step2-never"
    )));

    let second_id = core
        .take_turn(TurnRequest::new("test-model", "next"))
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == second_id && matches!(event.kind, TurnEventKind::Exited(_)) {
            assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
            break;
        }
    }

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[2],
        vec![
            Message::User(UserMessage::text("start")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "step1-call".into(),
                    name: "echo".into(),
                    arguments: json!({"text": "ok"}),
                })],
            }),
            Message::ToolResult(ToolResultMessage::text("step1-call", "echo", "ok", false)),
            Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
            Message::User(UserMessage::text("next")),
        ],
    );
}

#[derive(Debug, Clone)]
enum TurnOutcomeScript {
    Reply(String),
    ThinkingOnly(String),
    ImmediateFailure,
    ImmediateCancel,
    ToolThenReply { calls: Vec<String>, reply: String },
    ToolThenFailure { calls: Vec<String> },
    ToolThenCancel { calls: Vec<String> },
}

fn non_empty_text() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9\u{4e00}-\u{9fff}][a-zA-Z0-9 \u{4e00}-\u{9fff}]{0,15}"
}

fn turn_script_strategy() -> impl Strategy<Value = (String, TurnOutcomeScript)> {
    let outcome = prop_oneof![
        non_empty_text().prop_map(TurnOutcomeScript::Reply),
        non_empty_text().prop_map(TurnOutcomeScript::ThinkingOnly),
        Just(TurnOutcomeScript::ImmediateFailure),
        Just(TurnOutcomeScript::ImmediateCancel),
        (
            prop::collection::vec(non_empty_text(), 1..=3),
            non_empty_text(),
        )
            .prop_map(|(calls, reply)| TurnOutcomeScript::ToolThenReply { calls, reply }),
        prop::collection::vec(non_empty_text(), 1..=3)
            .prop_map(|calls| TurnOutcomeScript::ToolThenFailure { calls }),
        prop::collection::vec(non_empty_text(), 1..=3)
            .prop_map(|calls| TurnOutcomeScript::ToolThenCancel { calls }),
    ];
    (non_empty_text(), outcome)
}

fn push_expected_tool_batch(
    expected: &mut Vec<Message>,
    call_seq: &mut usize,
    prompt: &str,
    calls: &[String],
) {
    expected.push(Message::User(UserMessage::text(prompt)));
    let mut tool_calls = Vec::new();
    let mut results = Vec::new();
    for arg in calls {
        *call_seq += 1;
        let call_id = format!("c{}", *call_seq);
        tool_calls.push(AssistantContent::ToolCall(ToolCallContent {
            call_id: call_id.clone(),
            name: "echo".into(),
            arguments: json!({"text": arg}),
        }));
        results.push(Message::ToolResult(ToolResultMessage::text(
            call_id,
            "echo",
            arg.clone(),
            false,
        )));
    }
    expected.push(Message::Assistant(AssistantMessage {
        content: tool_calls,
    }));
    expected.extend(results);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn history_preserves_tool_call_pairing_and_turn_outcomes_for_arbitrary_scripts(
        scripts in prop::collection::vec(turn_script_strategy(), 1..=6),
    ) {
        struct ScriptedAdapter {
            turns: Mutex<Vec<TurnOutcomeScript>>,
            active: Mutex<Option<TurnOutcomeScript>>,
            seen: Arc<Mutex<Vec<Vec<Message>>>>,
            call_seq: Mutex<usize>,
            cancel_ready: Arc<tokio::sync::Notify>,
        }

        impl ModelAdapter for ScriptedAdapter {
            fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
                let is_new_turn = matches!(request.messages.last(), Some(Message::User(_)));
                self.seen.lock().unwrap().push(request.messages);

                let mut active = self.active.lock().unwrap();
                if is_new_turn {
                    let mut turns = self.turns.lock().unwrap();
                    *active = if turns.is_empty() {
                        None
                    } else {
                        Some(turns.remove(0))
                    };
                }

                let make_calls = |calls: Vec<String>| {
                    let mut seq = self.call_seq.lock().unwrap();
                    calls
                        .into_iter()
                        .map(|arg| {
                            *seq += 1;
                            AssistantContent::ToolCall(ToolCallContent {
                                call_id: format!("c{}", *seq),
                                name: "echo".into(),
                                arguments: json!({"text": arg}),
                            })
                        })
                        .collect()
                };

                let events = match active.take() {
                    Some(TurnOutcomeScript::Reply(text)) => vec![
                        Ok(ModelEvent::TextDelta(text.clone())),
                        Ok(ModelEvent::Completed(AssistantMessage {
                            content: vec![AssistantContent::Text(TextContent { text })],
                        })),
                    ],
                    Some(TurnOutcomeScript::ThinkingOnly(thought)) => vec![
                        Ok(ModelEvent::ThinkingDelta(thought.clone())),
                        Ok(ModelEvent::Completed(AssistantMessage {
                            content: vec![AssistantContent::Thinking(ThinkingContent {
                                text: Some(thought),
                                signature: None,
                            })],
                        })),
                    ],
                    Some(TurnOutcomeScript::ImmediateFailure) => {
                        vec![Err(ModelError::permanent("boom"))]
                    }
                    Some(TurnOutcomeScript::ImmediateCancel) => {
                        let notify = Arc::clone(&self.cancel_ready);
                        return Box::pin(futures_util::stream::once(async move {
                            notify.notify_one();
                            std::future::pending::<Result<ModelEvent, ModelError>>().await
                        }));
                    }
                    Some(TurnOutcomeScript::ToolThenReply { calls, reply }) => {
                        let content = make_calls(calls);
                        *active = Some(TurnOutcomeScript::Reply(reply));
                        vec![Ok(ModelEvent::Completed(AssistantMessage { content }))]
                    }
                    Some(TurnOutcomeScript::ToolThenFailure { calls }) => {
                        let content = make_calls(calls);
                        *active = Some(TurnOutcomeScript::ImmediateFailure);
                        vec![Ok(ModelEvent::Completed(AssistantMessage { content }))]
                    }
                    Some(TurnOutcomeScript::ToolThenCancel { calls }) => {
                        let content = make_calls(calls);
                        *active = Some(TurnOutcomeScript::ImmediateCancel);
                        vec![Ok(ModelEvent::Completed(AssistantMessage { content }))]
                    }
                    None => vec![Ok(ModelEvent::Completed(AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent {
                            text: "probe".into(),
                        })],
                    }))],
                };
                Box::pin(futures_util::stream::iter(events))
            }
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let (final_history, expected_history) = runtime.block_on(async {
            let seen = Arc::new(Mutex::new(Vec::new()));
            let cancel_ready = Arc::new(tokio::sync::Notify::new());
            let outcomes: Vec<_> = scripts.iter().map(|(_, outcome)| outcome.clone()).collect();
            let core = Core::new(ScriptedAdapter {
                turns: Mutex::new(outcomes),
                active: Mutex::new(None),
                seen: Arc::clone(&seen),
                call_seq: Mutex::new(0),
                cancel_ready: Arc::clone(&cancel_ready),
            })
            .with_tool(EchoTool);
            let mut events = core.subscribe();

            let mut expected = Vec::new();
            let mut call_seq = 0_usize;
            for (prompt, outcome) in &scripts {
                let id = core
                    .take_turn(TurnRequest::new("test-model", prompt.clone()))
                    .unwrap();
                let should_cancel = matches!(
                    outcome,
                    TurnOutcomeScript::ImmediateCancel | TurnOutcomeScript::ToolThenCancel { .. }
                );
                let mut cancelled = false;
                let mut turn_events = Vec::new();
                loop {
                    let event = tokio::select! {
                        _ = cancel_ready.notified(), if should_cancel && !cancelled => {
                            assert!(core.cancel_turn(id));
                            cancelled = true;
                            continue;
                        }
                        event = events.recv() => event.unwrap(),
                    };
                    if event.turn_id == id {
                        let done = matches!(event.kind, TurnEventKind::Exited(_));
                        turn_events.push(event.kind);
                        if done {
                            break;
                        }
                    }
                }
                assert_eq!(turn_events.first(), Some(&TurnEventKind::Started));
                let mut started_calls = Vec::new();
                for kind in &turn_events {
                    match kind {
                        TurnEventKind::ToolCallStarted { call_id, .. } => {
                            started_calls.push(call_id.clone());
                        }
                        TurnEventKind::ToolCallFinished { call_id, .. } => {
                            assert!(started_calls.contains(call_id));
                        }
                        _ => {}
                    }
                }

                match outcome {
                    TurnOutcomeScript::Reply(text) => {
                        expected.push(Message::User(UserMessage::text(prompt.clone())));
                        expected.push(Message::Assistant(AssistantMessage {
                            content: vec![AssistantContent::Text(TextContent {
                                text: text.clone(),
                            })],
                        }));
                    }
                    TurnOutcomeScript::ThinkingOnly(_) | TurnOutcomeScript::ImmediateFailure => {}
                    TurnOutcomeScript::ImmediateCancel => {
                        assert_eq!(
                            turn_events.last(),
                            Some(&TurnEventKind::Exited(TurnExitReason::Cancelled))
                        );
                        expected.push(Message::User(UserMessage::text(prompt.clone())));
                        expected.push(Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)));
                    }
                    TurnOutcomeScript::ToolThenReply { calls, reply } => {
                        push_expected_tool_batch(&mut expected, &mut call_seq, prompt, calls);
                        expected.push(Message::Assistant(AssistantMessage {
                            content: vec![AssistantContent::Text(TextContent {
                                text: reply.clone(),
                            })],
                        }));
                    }
                    TurnOutcomeScript::ToolThenFailure { calls } => {
                        push_expected_tool_batch(&mut expected, &mut call_seq, prompt, calls);
                    }
                    TurnOutcomeScript::ToolThenCancel { calls } => {
                        assert_eq!(
                            turn_events.last(),
                            Some(&TurnEventKind::Exited(TurnExitReason::Cancelled))
                        );
                        push_expected_tool_batch(&mut expected, &mut call_seq, prompt, calls);
                        expected.push(Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)));
                    }
                }
            }

            let probe_id = core
                .take_turn(TurnRequest::new("test-model", "probe"))
                .unwrap();
            loop {
                let event = events.recv().await.unwrap();
                if event.turn_id == probe_id && matches!(event.kind, TurnEventKind::Exited(_)) {
                    break;
                }
            }

            let mut probe_messages = seen.lock().unwrap().last().unwrap().clone();
            let last = probe_messages.pop();
            assert_eq!(last, Some(Message::User(UserMessage::text("probe"))));
            (probe_messages, expected)
        });

        prop_assert_eq!(&final_history, &expected_history);

        // Structural invariant: every Assistant ToolCall batch is immediately followed by exact matching ToolResults.
        let mut idx = 0;
        while idx < final_history.len() {
            match &final_history[idx] {
                Message::ToolResult(_) => {
                    prop_assert!(false, "orphaned ToolResult at index {idx}");
                }
                Message::Assistant(assistant) => {
                    let calls: Vec<_> = assistant.tool_calls().collect();
                    for (offset, call) in calls.iter().enumerate() {
                        match final_history.get(idx + 1 + offset) {
                            Some(Message::ToolResult(result)) => {
                                prop_assert_eq!(&result.call_id, &call.call_id);
                                prop_assert_eq!(&result.tool_name, &call.name);
                            }
                            other => {
                                prop_assert!(
                                    false,
                                    "expected ToolResult for {}, got {:?}",
                                    call.call_id,
                                    other
                                );
                            }
                        }
                    }
                    idx += 1 + calls.len();
                }
                Message::System(_) | Message::User(_) => idx += 1,
            }
        }
    }
}

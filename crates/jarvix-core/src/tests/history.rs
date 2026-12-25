use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelError, ModelEvent,
    ModelRequest, ModelStream, ReplaceHistoryError, SystemMessage, TURN_CANCELLED_NOTICE,
    TextContent, ThinkingContent, TokenUsage, Tool, ToolCallContent, ToolContext, ToolDefinition,
    ToolExecution, ToolResultMessage, TurnEventKind, TurnExitReason, TurnRequest, UserMessage,
};

struct EchoHistoryAdapter {
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
}

impl ModelAdapter for EchoHistoryAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.seen.lock().unwrap().push(request.messages);
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::TextDelta("reply".into())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "reply".into(),
                })],
            })),
        ]))
    }
}

struct BlockingAdapter {
    started: Arc<Notify>,
}

impl ModelAdapter for BlockingAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        let started = Arc::clone(&self.started);
        Box::pin(futures_util::stream::once(async move {
            started.notify_one();
            std::future::pending::<Result<ModelEvent, ModelError>>().await
        }))
    }
}

#[test]
fn messages_serialize_with_expected_role_tags_and_roundtrip() {
    let cases: Vec<(Message, &str)> = vec![
        (Message::System(SystemMessage::text("policy")), "system"),
        (Message::User(UserMessage::text("inspect")), "user"),
        (
            Message::Assistant(AssistantMessage {
                content: vec![
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some("plan".into()),
                        signature: Some("sig-1".into()),
                    }),
                    AssistantContent::ToolCall(ToolCallContent {
                        call_id: "c1".into(),
                        name: "exec_command".into(),
                        arguments: json!({"command": "ls"}),
                    }),
                ],
            }),
            "assistant",
        ),
        (
            Message::ToolResult(ToolResultMessage::text(
                "c1",
                "exec_command",
                "Cargo.toml",
                false,
            )),
            "tool_result",
        ),
    ];

    for (message, expected_role) in cases {
        let value: Value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["role"], expected_role);
        if expected_role == "assistant" {
            assert_eq!(value["content"][0]["type"], "thinking");
            assert_eq!(value["content"][0]["signature"], "sig-1");
            assert_eq!(value["content"][1]["type"], "tool_call");
        }
        let decoded: Message = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, message);
    }

    let unsigned_thinking = Message::Assistant(AssistantMessage {
        content: vec![AssistantContent::Thinking(ThinkingContent {
            text: Some("plain".into()),
            signature: None,
        })],
    });
    let encoded = serde_json::to_value(&unsigned_thinking).unwrap();
    assert!(encoded["content"][0].get("signature").is_none());
}

#[tokio::test]
async fn seeds_exports_and_replaces_history_for_subsequent_turns() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seed = vec![
        Message::User(UserMessage::text("old question")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "old answer".into(),
            })],
        }),
    ];
    let core = Core::new(EchoHistoryAdapter {
        seen: Arc::clone(&seen),
    })
    .with_history(seed.clone());
    assert_eq!(core.history(), seed);

    let mut events = core.subscribe();
    let run_turn = |prompt: &str| {
        core.take_turn(TurnRequest::new("test-model", prompt))
            .unwrap()
    };

    let t1 = run_turn("next");
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == t1 && matches!(event.kind, TurnEventKind::Exited(_)) {
            assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
            break;
        }
    }

    let replacement = vec![Message::User(UserMessage::text("fresh"))];
    core.replace_history(replacement.clone()).unwrap();
    assert_eq!(core.history(), replacement);

    let t2 = run_turn("after replace");
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == t2 && matches!(event.kind, TurnEventKind::Exited(_)) {
            assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
            break;
        }
    }

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[0],
        vec![
            seed[0].clone(),
            seed[1].clone(),
            Message::User(UserMessage::text("next")),
        ],
    );
    assert_eq!(
        seen[1],
        vec![
            Message::User(UserMessage::text("fresh")),
            Message::User(UserMessage::text("after replace")),
        ],
    );
}

#[tokio::test]
async fn replace_history_rejects_while_turn_is_running() {
    let started = Arc::new(Notify::new());
    let core = Core::new(BlockingAdapter {
        started: Arc::clone(&started),
    });
    let mut events = core.subscribe();
    let id = core
        .take_turn(TurnRequest::new("test-model", "wait"))
        .unwrap();
    started.notified().await;

    assert_eq!(
        core.replace_history(Vec::new()),
        Err(ReplaceHistoryError::Busy)
    );
    assert!(core.cancel_turn(id));
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == id && matches!(event.kind, TurnEventKind::Exited(_)) {
            assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Cancelled));
            break;
        }
    }
    core.replace_history(Vec::new()).unwrap();
    assert!(core.history().is_empty());

    let drop_started = Arc::new(Notify::new());
    let drop_core = Core::new(BlockingAdapter {
        started: Arc::clone(&drop_started),
    });
    let mut drop_events = drop_core.subscribe();
    let drop_id = drop_core
        .take_turn(TurnRequest::new("test-model", "cancel on drop"))
        .unwrap();
    drop_started.notified().await;
    drop(drop_core);

    let exited = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let event = drop_events.recv().await.unwrap();
            if event.turn_id == drop_id
                && let TurnEventKind::Exited(reason) = event.kind
            {
                break reason;
            }
        }
    })
    .await
    .expect("dropping Core should cancel the active turn");
    assert_eq!(exited, TurnExitReason::Cancelled);

    for (expected, canonical, aliases) in [
        (
            crate::ReasoningEffort::Off,
            "off",
            &["off", "none", "zero"][..],
        ),
        (crate::ReasoningEffort::Low, "low", &["low", "minimal"][..]),
        (
            crate::ReasoningEffort::Medium,
            "medium",
            &["medium", "med"][..],
        ),
        (crate::ReasoningEffort::High, "high", &["high"][..]),
        (
            crate::ReasoningEffort::XHigh,
            "xhigh",
            &["xhigh", "extra_high", "extra-high"][..],
        ),
        (crate::ReasoningEffort::Max, "max", &["max"][..]),
    ] {
        assert_eq!(expected.as_str(), canonical);
        assert_eq!(expected.to_string(), canonical);
        for &alias in aliases {
            assert_eq!(crate::ReasoningEffort::parse(alias), Some(expected));
        }
    }
    assert_eq!(crate::ReasoningEffort::parse("unknown"), None);
}

struct EchoTool;

impl Tool for EchoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "echo".into(),
            description: "Echo input".into(),
            parameters: json!({"type": "object"}),
        }
    }

    fn execute(
        &self,
        arguments: Value,
        _context: ToolContext,
    ) -> BoxFuture<'static, ToolExecution> {
        Box::pin(async move {
            let label = arguments
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("ok")
                .to_owned();
            ToolExecution {
                output: format!("out:{label}"),
                summary: format!("echo:{label}"),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

struct TwoStepAdapter {
    step: AtomicUsize,
    round2_gate: Option<Arc<Notify>>,
    cancel_gate: Option<Arc<Notify>>,
}

impl ModelAdapter for TwoStepAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        let round = self.step.fetch_add(1, Ordering::SeqCst);
        let round2_gate = self.round2_gate.clone();
        let cancel_gate = self.cancel_gate.clone();
        match round {
            0 => Box::pin(futures_util::stream::iter([
                Ok(ModelEvent::Usage(TokenUsage {
                    input_tokens: 120,
                    output_tokens: 30,
                    ..TokenUsage::default()
                })),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c1".into(),
                            name: "echo".into(),
                            arguments: json!({"label": "first"}),
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: "c2".into(),
                            name: "echo".into(),
                            arguments: json!({"label": "second"}),
                        }),
                    ],
                })),
            ])),
            1 => {
                if let Some(gate) = cancel_gate {
                    Box::pin(futures_util::stream::once(async move {
                        gate.notify_one();
                        std::future::pending::<Result<ModelEvent, ModelError>>().await
                    }))
                } else {
                    Box::pin(futures_util::stream::unfold(
                        (round2_gate, 0u8),
                        |(gate, phase)| async move {
                            match phase {
                                0 => {
                                    if let Some(gate) = gate {
                                        gate.notified().await;
                                    }
                                    Some((
                                        Ok(ModelEvent::Usage(TokenUsage {
                                            input_tokens: 240,
                                            output_tokens: 20,
                                            ..TokenUsage::default()
                                        })),
                                        (None, 1),
                                    ))
                                }
                                1 => Some((
                                    Ok(ModelEvent::Completed(AssistantMessage {
                                        content: vec![AssistantContent::Text(TextContent {
                                            text: "all done".into(),
                                        })],
                                    })),
                                    (None, 2),
                                )),
                                _ => None,
                            }
                        },
                    ))
                }
            }
            _ => unreachable!("unexpected model round {round}"),
        }
    }
}

#[tokio::test]
async fn commits_completed_steps_incrementally_and_avoids_duplication_on_exit() {
    let round2_gate = Arc::new(Notify::new());
    let core = Core::new(TwoStepAdapter {
        step: AtomicUsize::new(0),
        round2_gate: Some(Arc::clone(&round2_gate)),
        cancel_gate: None,
    })
    .with_tool(EchoTool)
    .with_step_hook(|| {
        Some(crate::StepSnapshot {
            tree_hash: "snap-1".into(),
            project_id: String::from("test").try_into().unwrap(),
            roots: Default::default(),
        })
    });
    let mut events = core.subscribe();
    let id = core
        .take_turn(TurnRequest::new("test-model", "run tools"))
        .unwrap();

    let mut step_snapshot = None;
    let mut step_event = None;
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id != id {
            continue;
        }
        match event.kind {
            TurnEventKind::StepCompleted {
                summary,
                history_len,
                snapshot,
            } => {
                step_event = Some((summary, history_len, snapshot));
                step_snapshot = Some((core.history(), core.last_usage()));
                round2_gate.notify_one();
            }
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }

    assert_eq!(
        step_event,
        Some((
            "echo:first; echo:second".to_owned(),
            4usize,
            Some("snap-1".to_owned())
        ))
    );
    let (mid_history, mid_usage) = step_snapshot.expect("expected StepCompleted event");
    assert_eq!(mid_history.len(), 4);
    assert!(matches!(mid_history[0], Message::User(_)));
    assert!(matches!(mid_history[1], Message::Assistant(_)));
    assert!(matches!(mid_history[2], Message::ToolResult(_)));
    assert!(matches!(mid_history[3], Message::ToolResult(_)));
    assert_eq!(
        mid_usage,
        Some(TokenUsage {
            input_tokens: 120,
            output_tokens: 30,
            ..TokenUsage::default()
        })
    );

    let final_history = core.history();
    assert_eq!(final_history.len(), 5);
    assert_eq!(&final_history[..4], mid_history.as_slice());
    assert!(matches!(final_history[4], Message::Assistant(_)));

    let gate = Arc::new(Notify::new());
    let cancel_core = Core::new(TwoStepAdapter {
        step: AtomicUsize::new(0),
        round2_gate: None,
        cancel_gate: Some(Arc::clone(&gate)),
    })
    .with_tool(EchoTool);
    let mut cancel_events = cancel_core.subscribe();
    let cancel_id = cancel_core
        .take_turn(TurnRequest::new("test-model", "cancel after step"))
        .unwrap();
    let mut saw_step = false;
    loop {
        tokio::select! {
            _ = gate.notified() => {
                assert!(cancel_core.cancel_turn(cancel_id));
            }
            event = cancel_events.recv() => {
                let event = event.unwrap();
                if event.turn_id != cancel_id {
                    continue;
                }
                match event.kind {
                    TurnEventKind::StepCompleted { .. } => saw_step = true,
                    TurnEventKind::Exited(reason) => {
                        assert_eq!(reason, TurnExitReason::Cancelled);
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(saw_step);
    let cancelled_history = cancel_core.history();
    assert_eq!(cancelled_history.len(), 5);
    assert!(matches!(cancelled_history[0], Message::User(_)));
    assert!(matches!(cancelled_history[1], Message::Assistant(_)));
    assert!(matches!(cancelled_history[2], Message::ToolResult(_)));
    assert!(matches!(cancelled_history[3], Message::ToolResult(_)));
    assert_eq!(
        cancelled_history[4],
        Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE))
    );
}

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelError, ModelEvent,
    ModelRequest, ModelStream, ReplaceHistoryError, SystemMessage, TextContent, ThinkingContent,
    ToolCallContent, ToolResultMessage, TurnEventKind, TurnExitReason, TurnRequest, UserMessage,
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

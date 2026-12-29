use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::json;
use tokio::sync::Notify;

use crate::{
    AssistantContent, AssistantMessage, Core, InjectSystemError, Message, ModelAdapter, ModelError,
    ModelEvent, ModelRequest, ModelStream, SystemMessage, TURN_CANCELLED_NOTICE, TextContent, Tool,
    ToolCallContent, ToolContext, ToolDefinition, ToolExecution, ToolResultMessage, TurnEventKind,
    TurnExitReason, TurnRequest, UserMessage,
};

type StepOutcome = Vec<Result<ModelEvent, ModelError>>;

struct SequencedAdapter {
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    outcomes: Arc<Mutex<Vec<StepOutcome>>>,
}

impl ModelAdapter for SequencedAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.seen.lock().unwrap().push(request.messages);
        let events = self.outcomes.lock().unwrap().remove(0);
        Box::pin(futures_util::stream::iter(events))
    }
}

async fn wait_for_exit(
    events: &mut tokio::sync::broadcast::Receiver<crate::TurnEvent>,
    id: crate::TurnId,
) -> TurnExitReason {
    loop {
        let event = super::next_event(events).await;
        if event.turn_id == id
            && let TurnEventKind::Exited(reason) = event.kind
        {
            return reason;
        }
    }
}

#[test]
fn rejects_empty_and_whitespace_system_injections() {
    let core = Core::new(SequencedAdapter {
        seen: Arc::default(),
        outcomes: Arc::default(),
    });
    assert_eq!(core.inject_system(""), Err(InjectSystemError::EmptyPrompt));
    assert_eq!(
        core.inject_system(" \n\t "),
        Err(InjectSystemError::EmptyPrompt)
    );
}

#[tokio::test]
async fn injects_system_between_turns_and_preserves_it_across_failed_turns() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let outcomes = Arc::new(Mutex::new(vec![
        vec![
            Ok(ModelEvent::TextDelta("ok".into())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
            })),
        ],
        vec![Err(ModelError::permanent("transient"))],
        vec![
            Ok(ModelEvent::TextDelta("recovered".into())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "recovered".into(),
                })],
            })),
        ],
    ]));
    let core = Core::new(SequencedAdapter {
        seen: Arc::clone(&seen),
        outcomes,
    });
    let mut events = core.subscribe();

    core.inject_system("dir rule").unwrap();
    let t1 = core
        .take_turn(TurnRequest::new("test-model", "first"))
        .unwrap();
    assert_eq!(
        wait_for_exit(&mut events, t1).await,
        TurnExitReason::Completed
    );

    core.inject_system("second rule").unwrap();
    let t2 = core
        .take_turn(TurnRequest::new("test-model", "will fail"))
        .unwrap();
    assert_eq!(
        wait_for_exit(&mut events, t2).await,
        TurnExitReason::Failed("transient".into())
    );

    let t3 = core
        .take_turn(TurnRequest::new("test-model", "recover"))
        .unwrap();
    assert_eq!(
        wait_for_exit(&mut events, t3).await,
        TurnExitReason::Completed
    );

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[0],
        vec![
            Message::System(SystemMessage::text("dir rule")),
            Message::User(UserMessage::text("first")),
        ],
    );
    assert_eq!(
        seen[2],
        vec![
            Message::System(SystemMessage::text("dir rule")),
            Message::User(UserMessage::text("first")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
            }),
            Message::System(SystemMessage::text("second rule")),
            Message::User(UserMessage::text("recover")),
        ],
    );
}

struct GateTool {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Tool for GateTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "gate".into(),
            description: "Wait until released".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    fn execute<'a>(
        &'a self,
        _arguments: serde_json::Value,
        _context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        let entered = Arc::clone(&self.entered);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            entered.notify_one();
            release.notified().await;
            ToolExecution {
                output: "gate ok".into(),
                summary: "ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

struct GatedFinalAdapter {
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    final_started: Arc<Notify>,
    final_release: Arc<Notify>,
}

impl ModelAdapter for GatedFinalAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let step = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request.messages);
            seen.len()
        };
        let final_started = Arc::clone(&self.final_started);
        let final_release = Arc::clone(&self.final_release);
        match step {
            1 => Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage {
                    content: vec![AssistantContent::ToolCall(ToolCallContent {
                        call_id: "c1".into(),
                        name: "gate".into(),
                        arguments: json!({}),
                    })],
                },
            ))])),
            2 => Box::pin(futures_util::stream::once(async move {
                final_started.notify_one();
                final_release.notified().await;
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "done".into(),
                    })],
                }))
            })),
            _ => Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "next".into(),
                    })],
                },
            ))])),
        }
    }
}

#[tokio::test]
async fn queues_system_injection_during_active_turn_for_next_step_and_next_turn() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let tool_entered = Arc::new(Notify::new());
    let tool_release = Arc::new(Notify::new());
    let final_started = Arc::new(Notify::new());
    let final_release = Arc::new(Notify::new());

    let core = Core::new(GatedFinalAdapter {
        seen: Arc::clone(&seen),
        final_started: Arc::clone(&final_started),
        final_release: Arc::clone(&final_release),
    })
    .with_tool(GateTool {
        entered: Arc::clone(&tool_entered),
        release: Arc::clone(&tool_release),
    });
    let mut events = core.subscribe();

    let t1 = core
        .take_turn(TurnRequest::new("test-model", "run"))
        .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(2), tool_entered.notified())
        .await
        .expect("tool should start executing");
    core.inject_system("mid-turn rule").unwrap();
    tool_release.notify_one();

    tokio::time::timeout(std::time::Duration::from_secs(2), final_started.notified())
        .await
        .expect("final model call should start");
    core.inject_system("after-final rule").unwrap();
    final_release.notify_one();

    assert_eq!(
        wait_for_exit(&mut events, t1).await,
        TurnExitReason::Completed
    );

    let t2 = core
        .take_turn(TurnRequest::new("test-model", "follow-up"))
        .unwrap();
    assert_eq!(
        wait_for_exit(&mut events, t2).await,
        TurnExitReason::Completed
    );

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[1],
        vec![
            Message::User(UserMessage::text("run")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c1".into(),
                    name: "gate".into(),
                    arguments: json!({}),
                })],
            }),
            Message::ToolResult(ToolResultMessage::text("c1", "gate", "gate ok", false)),
            Message::System(SystemMessage::text("mid-turn rule")),
        ],
    );
    assert_eq!(
        seen[2],
        vec![
            Message::User(UserMessage::text("run")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c1".into(),
                    name: "gate".into(),
                    arguments: json!({}),
                })],
            }),
            Message::ToolResult(ToolResultMessage::text("c1", "gate", "gate ok", false)),
            Message::System(SystemMessage::text("mid-turn rule")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "done".into(),
                })],
            }),
            Message::System(SystemMessage::text("after-final rule")),
            Message::User(UserMessage::text("follow-up")),
        ],
    );
}

struct BlockingFirstAdapter {
    seen: Arc<Mutex<Vec<Vec<Message>>>>,
    started: Arc<Notify>,
}

impl ModelAdapter for BlockingFirstAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let step = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request.messages);
            seen.len()
        };
        let started = Arc::clone(&self.started);
        if step == 1 {
            Box::pin(futures_util::stream::once(async move {
                started.notify_one();
                std::future::pending::<Result<ModelEvent, ModelError>>().await
            }))
        } else {
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
                },
            ))]))
        }
    }
}

#[tokio::test]
async fn preserves_queued_system_injection_when_active_turn_is_cancelled() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(Notify::new());
    let core = Core::new(BlockingFirstAdapter {
        seen: Arc::clone(&seen),
        started: Arc::clone(&started),
    });
    let mut events = core.subscribe();

    let t1 = core
        .take_turn(TurnRequest::new("test-model", "aborted"))
        .unwrap();
    started.notified().await;
    core.inject_system("survives cancel").unwrap();
    assert!(core.cancel_turn(t1));
    assert_eq!(
        wait_for_exit(&mut events, t1).await,
        TurnExitReason::Cancelled
    );

    let t2 = core
        .take_turn(TurnRequest::new("test-model", "after cancel"))
        .unwrap();
    assert_eq!(
        wait_for_exit(&mut events, t2).await,
        TurnExitReason::Completed
    );

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen[1],
        vec![
            Message::User(UserMessage::text("aborted")),
            Message::System(SystemMessage::text("survives cancel")),
            Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
            Message::User(UserMessage::text("after cancel")),
        ],
    );
}

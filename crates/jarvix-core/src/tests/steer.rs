use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    AssistantContent, AssistantMessage, Core, ImageContent, Message, ModelAdapter, ModelEvent,
    ModelOptions, ModelRequest, ModelStream, SteerTurnError, TextContent, Tool, ToolCallContent,
    ToolContext, ToolDefinition, ToolExecution, TurnEventKind, TurnExitReason, TurnId, TurnRequest,
    UserMessage,
};

struct GatedTool {
    started: Arc<Notify>,
    release: Arc<Notify>,
    runs: Arc<AtomicUsize>,
}

impl Tool for GatedTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "slow_check".into(),
            description: "slow check".into(),
            parameters: json!({ "type": "object" }),
        }
    }

    fn execute<'a>(
        &'a self,
        _arguments: Value,
        _context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        Box::pin(async move {
            started.notify_one();
            release.notified().await;
            ToolExecution {
                output: "tool ok".into(),
                summary: "tool ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

struct SteerToolAdapter {
    seen: Arc<Mutex<Vec<ModelRequest>>>,
}

impl ModelAdapter for SteerToolAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let mut seen = self.seen.lock().unwrap();
        let step = seen.len();
        seen.push(request);
        drop(seen);

        let events = if step == 0 {
            vec![Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c1".into(),
                    name: "slow_check".into(),
                    arguments: json!({}),
                })],
            }))]
        } else if step == 1 {
            vec![
                Ok(ModelEvent::TextDelta("handled both".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "handled both".into(),
                    })],
                })),
            ]
        } else {
            panic!("unexpected extra step {step} in SteerToolAdapter");
        };
        Box::pin(futures_util::stream::iter(events))
    }
}

struct GatedReplyAdapter {
    seen: Arc<Mutex<Vec<ModelRequest>>>,
    first_started: Arc<Notify>,
    release_first: Arc<Notify>,
}

impl ModelAdapter for GatedReplyAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let mut seen = self.seen.lock().unwrap();
        let step = seen.len();
        seen.push(request);
        drop(seen);

        if step == 0 {
            let started = Arc::clone(&self.first_started);
            let release = Arc::clone(&self.release_first);
            Box::pin(futures_util::stream::unfold(0u8, move |phase| {
                let started = Arc::clone(&started);
                let release = Arc::clone(&release);
                async move {
                    match phase {
                        0 => {
                            started.notify_one();
                            Some((Ok(ModelEvent::TextDelta("first reply".into())), 1))
                        }
                        1 => {
                            release.notified().await;
                            Some((
                                Ok(ModelEvent::Completed(AssistantMessage {
                                    content: vec![AssistantContent::Text(TextContent {
                                        text: "first reply".into(),
                                    })],
                                })),
                                2,
                            ))
                        }
                        _ => None,
                    }
                }
            }))
        } else if step == 1 {
            Box::pin(futures_util::stream::iter([
                Ok(ModelEvent::TextDelta("follow-up reply".into())),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "follow-up reply".into(),
                    })],
                })),
            ]))
        } else {
            panic!("unexpected extra step {step} in GatedReplyAdapter");
        }
    }
}

#[tokio::test]
async fn steers_multiple_prompts_mid_tool_loop_without_interrupting_running_tool() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let tool_started = Arc::new(Notify::new());
    let tool_release = Arc::new(Notify::new());
    let tool_runs = Arc::new(AtomicUsize::new(0));
    let core = Core::new(SteerToolAdapter {
        seen: Arc::clone(&seen),
    })
    .with_tool(GatedTool {
        started: Arc::clone(&tool_started),
        release: Arc::clone(&tool_release),
        runs: Arc::clone(&tool_runs),
    });

    let img = ImageContent {
        media_type: "image/png".into(),
        data: "AAAA".into(),
        width: Some(16),
        height: Some(16),
    };
    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("vision", "initial task").with_options(ModelOptions {
                supports_images: true,
                ..ModelOptions::default()
            }),
        )
        .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(2), tool_started.notified())
        .await
        .expect("gated tool should start");
    core.steer_turn(turn_id, UserMessage::text("steer one"))
        .unwrap();
    core.steer_turn(
        turn_id,
        UserMessage::with_images("steer two", vec![img.clone()]),
    )
    .unwrap();
    tool_release.notify_one();

    let mut steered_events = Vec::new();
    let exit = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id != turn_id {
            continue;
        }
        match ev.kind {
            TurnEventKind::UserSteered(user) => steered_events.push(user),
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };

    assert_eq!(exit, TurnExitReason::Completed);
    assert_eq!(tool_runs.load(Ordering::SeqCst), 1);
    assert_eq!(
        steered_events,
        vec![
            UserMessage::text("steer one"),
            UserMessage::with_images("steer two", vec![img.clone()]),
        ]
    );

    let captured = seen.lock().unwrap();
    assert_eq!(captured.len(), 2);
    let step2_msgs = &captured[1].messages;
    assert!(matches!(
        step2_msgs.as_slice(),
        [
            Message::User(u0),
            Message::Assistant(_),
            Message::ToolResult(_),
            Message::User(u1),
            Message::User(u2),
        ] if u0.text_body() == "initial task"
            && u1.text_body() == "steer one"
            && u2.text_body() == "steer two"
            && u2.has_images()
    ));

    let history = core.history();
    assert_eq!(history.len(), 6);
    assert!(matches!(&history[3], Message::User(u) if u.text_body() == "steer one"));
    assert!(
        matches!(&history[4], Message::User(u) if u.text_body() == "steer two" && u.has_images())
    );
}

#[tokio::test]
async fn steers_multiple_prompts_during_final_reply_and_continues_turn() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let first_started = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let core = Core::new(GatedReplyAdapter {
        seen: Arc::clone(&seen),
        first_started: Arc::clone(&first_started),
        release_first: Arc::clone(&release_first),
    });

    let mut events = core.subscribe();
    let turn_id = core.take_turn(TurnRequest::new("m", "start")).unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(2), first_started.notified())
        .await
        .expect("first reply should start");
    core.steer_turn(turn_id, UserMessage::text("extra one"))
        .unwrap();
    core.steer_turn(turn_id, UserMessage::text("extra two"))
        .unwrap();
    release_first.notify_one();

    let mut steered_texts = Vec::new();
    let exit = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id != turn_id {
            continue;
        }
        match ev.kind {
            TurnEventKind::UserSteered(user) => steered_texts.push(user.text_body()),
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };

    assert_eq!(exit, TurnExitReason::Completed);
    assert_eq!(steered_texts, vec!["extra one", "extra two"]);

    let captured = seen.lock().unwrap();
    assert_eq!(captured.len(), 2);
    assert!(matches!(
        captured[1].messages.as_slice(),
        [
            Message::User(u0),
            Message::Assistant(_),
            Message::User(u1),
            Message::User(u2),
        ] if u0.text_body() == "start"
            && u1.text_body() == "extra one"
            && u2.text_body() == "extra two"
    ));

    let history = core.history();
    assert_eq!(history.len(), 5);
}

#[tokio::test]
async fn steer_validates_empty_non_running_and_images_unsupported() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let first_started = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let core = Core::new(GatedReplyAdapter {
        seen,
        first_started: Arc::clone(&first_started),
        release_first: Arc::clone(&release_first),
    });

    assert_eq!(
        core.steer_turn(TurnId(1), UserMessage::text("hi")),
        Err(SteerTurnError::NotRunning)
    );
    assert_eq!(
        core.steer_turn(TurnId(1), UserMessage::text("   ")),
        Err(SteerTurnError::EmptyPrompt)
    );

    let mut events = core.subscribe();
    let turn_id = core.take_turn(TurnRequest::new("text-only", "hi")).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), first_started.notified())
        .await
        .expect("first reply should start");

    assert_eq!(
        core.steer_turn(TurnId(999), UserMessage::text("wrong id")),
        Err(SteerTurnError::NotRunning)
    );
    let img = ImageContent {
        media_type: "image/png".into(),
        data: "AAAA".into(),
        width: Some(8),
        height: Some(8),
    };
    assert_eq!(
        core.steer_turn(turn_id, UserMessage::with_images("look", vec![img])),
        Err(SteerTurnError::ImagesUnsupported)
    );
    release_first.notify_one();

    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn_id && matches!(ev.kind, TurnEventKind::Exited(_)) {
            break;
        }
    }

    assert_eq!(
        core.steer_turn(turn_id, UserMessage::text("too late")),
        Err(SteerTurnError::NotRunning)
    );
}

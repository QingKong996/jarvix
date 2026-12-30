use super::*;
use crate::{Event, Runtime};
use jarvix_core::{Message, TurnEventKind, UserMessage};
use tokio::sync::{Notify, mpsc::UnboundedReceiver};

fn pause() -> ScriptStep {
    tool_call_step("pause", WAIT_SUBAGENT_TOOL, json!({}))
}

fn delegate() -> ScriptStep {
    tool_call_step(
        "new",
        SPAWN_SUBAGENT_TOOL,
        json!({"task": "work", "model": "test::model"}),
    )
}

fn setup(
    dir: &Path,
    adapter: Arc<dyn ModelAdapter>,
    saved: Option<&str>,
) -> (Arc<Runtime>, UnboundedReceiver<Event>) {
    let store = SessionStore::new(dir.join("local"), dir.join("archive"));
    let project = store.registry().resolve(dir).unwrap();
    let session = Arc::new(match saved {
        Some(id) => store.open(id).unwrap(),
        None => store.create(&project.project.id, "test::model"),
    });
    let (manager, rx) = open_subagents(
        Arc::clone(&adapter),
        &project,
        Arc::new(open_whiteboard(
            None,
            session.id(),
            WhiteboardLimits::default(),
        )),
        default_model_context(),
        store,
        session.id(),
    );
    let core = Core::new(adapter)
        .with_tools(manager.main_tools())
        .with_session(Arc::clone(&session));
    let workspace = worker_workspace(dir, dir, manager, rx, Some(session));
    let (tx, events) = tokio::sync::mpsc::unbounded_channel();
    let runtime = Runtime::new(Arc::new(core), workspace).connect(move |event| {
        let _ = tx.send(event);
    });
    (runtime, events)
}

async fn next(events: &mut UnboundedReceiver<Event>) -> Event {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn idle(events: &mut UnboundedReceiver<Event>) -> TurnExitReason {
    loop {
        if let Event::Idle(reason) = next(events).await {
            return reason;
        }
    }
}

#[tokio::test]
async fn main_ends_its_turn_then_resumes_once_with_the_worker_result() {
    let dir = tempdir().unwrap();
    let release = Arc::new(Notify::new());
    let worker = Arc::clone(&release);
    let adapter = RoutedAdapter::shared(vec![
        (
            MAIN_AGENT_ID,
            vec![
                delegate(),
                reply_step("Review in progress"),
                Box::new(|request| {
                    assert!(
                        matches!(request.messages.last(), Some(Message::User(message))
                    if message.text_body().contains("worker result"))
                    );
                    reply_step("review complete")(request)
                }),
            ],
        ),
        (
            "sa-1",
            vec![Box::new(move |_| {
                let worker = Arc::clone(&worker);
                Box::pin(stream::once(async move {
                    worker.notified().await;
                    Ok(ModelEvent::Completed(AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent {
                            text: "worker result".into(),
                        })],
                    }))
                }))
            })],
        ),
    ]);
    let (runtime, mut events) = setup(dir.path(), adapter, None);
    runtime.send_prompt("delegate".into(), vec![]).unwrap();
    loop {
        match next(&mut events).await {
            Event::Turn(event)
                if event.kind == TurnEventKind::Exited(TurnExitReason::Completed) =>
            {
                break;
            }
            Event::Idle(_) => panic!("premature idle"),
            _ => {}
        }
    }
    assert!(runtime.active_turn().is_none());
    assert!(runtime.state().waiting_for_children);
    release.notify_one();
    let mut wakeups = 0;
    loop {
        match next(&mut events).await {
            Event::Wakeup { prompt, .. } => {
                assert!(prompt.contains("worker result"));
                wakeups += 1;
            }
            Event::Idle(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(wakeups, 1);
    assert!(!runtime.state().waiting_for_children);
    assert!(format!("{:?}", runtime.core().history()).contains("review complete"));
}

#[tokio::test]
async fn dormant_tree_restores_original_depth_and_reports_past_unloaded_parents() {
    let dir = tempdir().unwrap();
    let adapter = RoutedAdapter::shared(vec![
        (
            MAIN_AGENT_ID,
            vec![
                delegate(),
                tool_call_step("wait-all", WAIT_SUBAGENT_TOOL, json!({})),
                Box::new(|request| {
                    assert!(
                        matches!(request.messages.last(), Some(Message::ToolResult(result))
                        if !result.is_error && result.text_body().contains("sa-1 · status: waiting"))
                    );
                    reply_step("Workers need input")(request)
                }),
            ],
        ),
        ("sa-1", vec![delegate(), pause()]),
        ("sa-2", vec![delegate(), pause()]),
        ("sa-3", vec![delegate(), pause()]),
        ("sa-4", vec![pause()]),
    ]);
    let (runtime, mut events) = setup(dir.path(), adapter, None);
    runtime.send_prompt("delegate".into(), vec![]).unwrap();
    assert_eq!(idle(&mut events).await, TurnExitReason::Completed);
    let agents = runtime.subagents();
    assert_eq!(agents.len(), 4);
    assert!(
        agents
            .iter()
            .all(|(item, _)| item.status == SubagentStatus::Waiting)
    );
    assert_eq!(agents[3].1.parent_agent_id(), Some("sa-3"));
    let id = runtime.state().session.id().to_owned();
    drop(agents);
    drop(runtime);

    let adapter = RoutedAdapter::shared(vec![
        (
            "sa-4",
            vec![Box::new(|request| {
                assert!(!request.tools.iter().any(|t| t.name == SPAWN_SUBAGENT_TOOL));
                reply_step("resumed leaf")(request)
            })],
        ),
        (
            MAIN_AGENT_ID,
            vec![Box::new(|request| {
                assert!(
                    matches!(request.messages.last(), Some(Message::User(message))
                if message.text_body().contains("resumed leaf"))
                );
                reply_step("received")(request)
            })],
        ),
    ]);
    let (runtime, mut events) = setup(dir.path(), adapter, Some(&id));
    runtime
        .send_to_subagent("sa-4", UserMessage::text("continue"))
        .unwrap();
    assert_eq!(idle(&mut events).await, TurnExitReason::Completed);
    let agents = runtime.subagents();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].0.depth, 5);
    assert_eq!(agents[0].0.parent_agent_id, "sa-3");
    assert_eq!(agents[0].0.status, SubagentStatus::Idle);
}

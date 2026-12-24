use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    AssistantContent, AssistantMessage, CompactionConfig, Core, ModelAdapter, ModelError,
    ModelEvent, ModelOptions, ModelRequest, ModelStream, TextContent, ToolCallContent,
    TurnExitReason, TurnRequest,
};
use futures_util::stream;
use proptest::prelude::*;
use serde_json::json;
use tokio::sync::Notify;

use super::*;
type ScriptStep = Box<dyn FnMut(ModelRequest) -> ModelStream<'static> + Send>;

struct RoutedAdapter {
    queues: Mutex<HashMap<String, VecDeque<ScriptStep>>>,
}

impl RoutedAdapter {
    fn shared(routes: Vec<(&str, Vec<ScriptStep>)>) -> Arc<dyn ModelAdapter> {
        let map = routes
            .into_iter()
            .map(|(key, steps)| (key.to_owned(), VecDeque::from(steps)))
            .collect();
        Arc::new(Self {
            queues: Mutex::new(map),
        })
    }
}

impl ModelAdapter for RoutedAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let key = detect_agent_key(request.system.as_deref());
        let mut step = self
            .queues
            .lock()
            .expect("routed adapter lock poisoned")
            .get_mut(&key)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| panic!("unexpected model call for agent `{key}`"));
        step(request)
    }
}

fn detect_agent_key(system: Option<&str>) -> String {
    let Some(system) = system else {
        return MAIN_AGENT_ID.to_owned();
    };
    if let Some(rest) = system.split("You are subagent `").nth(1)
        && let Some(identity) = rest.split('`').next()
    {
        return identity
            .split_whitespace()
            .next()
            .unwrap_or(MAIN_AGENT_ID)
            .to_owned();
    }
    MAIN_AGENT_ID.to_owned()
}

fn reply_step(text: &str) -> ScriptStep {
    let text = text.to_owned();
    Box::new(move |_| {
        let delta = text.clone();
        let done = text.clone();
        Box::pin(stream::iter([
            Ok(ModelEvent::TextDelta(delta)),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text: done })],
            })),
        ]))
    })
}

fn tool_call_step(call_id: &str, name: &str, arguments: serde_json::Value) -> ScriptStep {
    let call_id = call_id.to_owned();
    let name = name.to_owned();
    Box::new(move |_| {
        let call = ToolCallContent {
            call_id: call_id.clone(),
            name: name.clone(),
            arguments: arguments.clone(),
        };
        Box::pin(stream::iter([Ok(ModelEvent::Completed(
            AssistantMessage {
                content: vec![AssistantContent::ToolCall(call)],
            },
        ))]))
    })
}

fn error_step(message: &str) -> ScriptStep {
    let message = message.to_owned();
    Box::new(move |_| Box::pin(stream::iter([Err(ModelError::permanent(message.clone()))])))
}

fn default_model_context() -> SubagentModelContext {
    SubagentModelContext {
        model: "test::model".into(),
        options: ModelOptions::default(),
        compaction: CompactionConfig::default(),
        agents_prompt: None,
    }
}

async fn wait_until<F>(timeout: Duration, mut predicate: F)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if predicate() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for expected subagent state"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

struct TestHost;
impl SubagentHost for TestHost {
    fn tools(&self) -> AgentTools {
        AgentTools {
            system_prompt: String::new(),
            tools: Vec::new(),
        }
    }

    fn create_session(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<String>,
    ) -> Result<Arc<dyn ConversationSession>, CreateSessionError> {
        unreachable!()
    }

    fn load_session(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<Arc<dyn ConversationSession>>, String> {
        unreachable!()
    }
}

impl WhiteboardBackend for TestHost {
    fn load(&self, id: &str) -> (String, u64) {
        if id == "saved" {
            return ("one\ntwo\nthree".into(), 1);
        }
        (String::new(), 0)
    }

    fn save(&self, _: &str, _: &str) -> Result<(), WhiteboardError> {
        Err(WhiteboardError::Persistence("disk full".into()))
    }

    fn delete(&self, _: &str) -> Result<(), WhiteboardError> {
        unreachable!()
    }

    fn apply_patch(&self, _: &str, _: &str, _: u64) -> Result<String, WhiteboardError> {
        unreachable!()
    }
}

fn test_manager(adapter: Arc<dyn ModelAdapter>) -> SubagentManager {
    let board = Whiteboard::new(Box::new(TestHost), "test", WhiteboardLimits::default());
    SubagentManager::new(
        adapter,
        Box::new(TestHost),
        Arc::new(board),
        default_model_context(),
        None,
    )
    .0
}
#[tokio::test]
async fn subagent_tools_forbid_recursive_spawn_and_kill() {
    let seen_tools = Arc::new(Mutex::new(Vec::<String>::new()));
    let capture = Arc::clone(&seen_tools);
    let adapter = RoutedAdapter::shared(vec![(
        "sa-1",
        vec![Box::new(move |request| {
            let mut names: Vec<String> = request.tools.into_iter().map(|t| t.name).collect();
            names.sort();
            *capture.lock().unwrap() = names;
            Box::pin(stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "checked".into(),
                    })],
                },
            ))]))
        })],
    )]);

    let manager = test_manager(adapter);

    let main_tool_names: Vec<String> = manager
        .main_tools()
        .into_iter()
        .map(|tool| tool.definition().name)
        .collect();
    assert!(main_tool_names.contains(&SPAWN_SUBAGENT_TOOL.to_owned()));
    assert!(main_tool_names.contains(&KILL_SUBAGENT_TOOL.to_owned()));
    assert!(main_tool_names.contains(&SEND_MESSAGE_TOOL.to_owned()));
    assert!(main_tool_names.contains(&LIST_SUBAGENTS_TOOL.to_owned()));
    assert!(main_tool_names.contains(&WAIT_SUBAGENT_TOOL.to_owned()));
    assert!(main_tool_names.contains(&WHITEBOARD_READ_TOOL.to_owned()));
    assert!(main_tool_names.contains(&WHITEBOARD_APPEND_TOOL.to_owned()));
    assert!(main_tool_names.contains(&WHITEBOARD_PATCH_TOOL.to_owned()));

    manager.spawn("inspect tools".into(), None).unwrap();
    wait_until(Duration::from_secs(2), || !manager.has_running()).await;

    let sub_tools = seen_tools.lock().unwrap().clone();
    assert!(!sub_tools.contains(&SPAWN_SUBAGENT_TOOL.to_owned()));
    assert!(!sub_tools.contains(&KILL_SUBAGENT_TOOL.to_owned()));
    assert!(sub_tools.contains(&SEND_MESSAGE_TOOL.to_owned()));
    assert!(sub_tools.contains(&LIST_SUBAGENTS_TOOL.to_owned()));
    assert!(!sub_tools.contains(&WAIT_SUBAGENT_TOOL.to_owned()));
    assert!(sub_tools.contains(&WHITEBOARD_READ_TOOL.to_owned()));
    assert!(sub_tools.contains(&WHITEBOARD_APPEND_TOOL.to_owned()));
    assert!(sub_tools.contains(&WHITEBOARD_PATCH_TOOL.to_owned()));
}

#[tokio::test]
async fn explicit_message_to_main_does_not_emit_duplicate_completion_event() {
    let adapter = RoutedAdapter::shared(vec![(
        "sa-1",
        vec![
            tool_call_step(
                "c1",
                SEND_MESSAGE_TOOL,
                json!({ "to": "main", "content": "report ready" }),
            ),
            reply_step("done"),
        ],
    )]);
    let manager = test_manager(adapter);

    let spawned = manager
        .spawn("do work".into(), Some("worker".into()))
        .unwrap();
    wait_until(Duration::from_secs(2), || !manager.has_running()).await;

    let items = manager.take_main_inbox();
    assert_eq!(items.len(), 1);
    assert!(
        items[0]
            .body
            .contains("<agent_message source=\"subagent\" id=\"sa-1\" name=\"worker\">")
    );
    assert!(items[0].body.contains("report ready"));
    assert_eq!(
        summarize_main_wakeup_notice(&items[0].body).as_deref(),
        Some("· Message from sa-1 (worker)")
    );

    let listed = manager.list(MAIN_AGENT_ID);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, spawned.id);
    assert_eq!(listed[0].task_preview, "do work");
    assert_eq!(listed[0].status, SubagentStatus::Idle);
}

#[tokio::test]
async fn peer_message_puts_sender_into_waiting_without_waking_main() {
    let release_sa1 = Arc::new(Notify::new());
    let release_sa1_clone = Arc::clone(&release_sa1);
    let release_sa2 = Arc::new(Notify::new());
    let release_sa2_clone = Arc::clone(&release_sa2);
    let adapter = RoutedAdapter::shared(vec![
        (
            "sa-1",
            vec![
                Box::new(move |_| {
                    let release = Arc::clone(&release_sa1_clone);
                    Box::pin(stream::once(async move {
                        release.notified().await;
                        Ok(ModelEvent::Completed(AssistantMessage {
                            content: vec![AssistantContent::ToolCall(ToolCallContent {
                                call_id: "p1".into(),
                                name: SEND_MESSAGE_TOOL.into(),
                                arguments: json!({ "to": "sa-2", "content": "need data" }),
                            })],
                        }))
                    }))
                }),
                reply_step("waiting for sa-2"),
                tool_call_step(
                    "p3",
                    SEND_MESSAGE_TOOL,
                    json!({ "to": "main", "content": "combined final answer" }),
                ),
                reply_step("sent to main"),
            ],
        ),
        (
            "sa-2",
            vec![
                Box::new(move |_| {
                    let release = Arc::clone(&release_sa2_clone);
                    Box::pin(stream::once(async move {
                        release.notified().await;
                        Ok(ModelEvent::Completed(AssistantMessage {
                            content: vec![AssistantContent::Text(TextContent {
                                text: "ready".into(),
                            })],
                        }))
                    }))
                }),
                tool_call_step(
                    "p2",
                    SEND_MESSAGE_TOOL,
                    json!({ "to": "sa-1", "content": "here is data" }),
                ),
                reply_step("replied to sa-1"),
            ],
        ),
    ]);

    let manager = test_manager(adapter);

    let sa1 = manager
        .spawn("ask peer".into(), Some("alpha".into()))
        .unwrap();
    let sa2 = manager
        .spawn("help peer".into(), Some("beta".into()))
        .unwrap();
    assert_eq!(sa1.id, "sa-1");
    assert_eq!(sa2.id, "sa-2");

    release_sa1.notify_one();
    wait_until(Duration::from_secs(2), || {
        manager
            .list(MAIN_AGENT_ID)
            .iter()
            .any(|item| item.id == "sa-1" && item.status == SubagentStatus::Waiting)
    })
    .await;
    assert!(!manager.has_pending_main_inbox());

    release_sa2.notify_one();
    wait_until(Duration::from_secs(3), || {
        !manager.has_running() && manager.has_pending_main_inbox()
    })
    .await;

    let inbox = manager.take_main_inbox();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].body.contains("combined final answer"));

    let listed = manager.list("sa-1");
    assert!(listed.iter().any(|item| item.id == "sa-1" && item.is_self));
    assert!(
        listed
            .iter()
            .any(|item| item.id == "sa-2" && item.status == SubagentStatus::Waiting)
    );
}

#[tokio::test]
async fn failed_and_interrupted_subagents_can_be_resumed_by_send_message() {
    let started = Arc::new(Notify::new());
    let started_clone = Arc::clone(&started);
    let adapter = RoutedAdapter::shared(vec![(
        "sa-1",
        vec![
            error_step("transient failure"),
            Box::new(move |_| {
                let started = Arc::clone(&started_clone);
                Box::pin(stream::once(async move {
                    started.notify_one();
                    std::future::pending::<Result<ModelEvent, ModelError>>().await
                }))
            }),
            reply_step("recovered after interrupt"),
        ],
    )]);

    let manager = test_manager(adapter);

    manager.spawn("flaky task".into(), None).unwrap();
    wait_until(Duration::from_secs(2), || {
        manager
            .list(MAIN_AGENT_ID)
            .first()
            .is_some_and(|item| item.status == SubagentStatus::Failed)
    })
    .await;
    let failure_notice = manager.take_main_inbox();
    assert_eq!(failure_notice.len(), 1);
    assert!(failure_notice[0].body.contains("transient failure"));

    manager
        .send_message(MAIN_AGENT_ID, "sa-1", "retry now".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();

    assert_eq!(manager.interrupt_running(), 1);
    wait_until(Duration::from_secs(2), || {
        manager
            .list(MAIN_AGENT_ID)
            .first()
            .is_some_and(|item| item.status == SubagentStatus::Interrupted)
    })
    .await;
    assert!(!manager.has_pending_main_inbox());

    manager
        .send_message(MAIN_AGENT_ID, "sa-1", "continue".into())
        .unwrap();
    wait_until(Duration::from_secs(2), || {
        !manager.has_running() && manager.has_pending_main_inbox()
    })
    .await;
    let final_items = manager.take_main_inbox();
    assert_eq!(final_items.len(), 1);
    assert!(final_items[0].body.contains("recovered after interrupt"));

    manager.kill("sa-1").unwrap();
    assert!(
        manager
            .send_message(MAIN_AGENT_ID, "sa-1", "after kill".into())
            .is_err()
    );
}

#[tokio::test]
async fn wait_all_returns_answers_and_errors_without_duplicate_wakeups() {
    let adapter = RoutedAdapter::shared(vec![
        (
            MAIN_AGENT_ID,
            vec![
                tool_call_step("wait", WAIT_SUBAGENT_TOOL, json!({"ids":["sa-1","sa-2"]})),
                reply_step("handled"),
            ],
        ),
        ("sa-1", vec![Box::new(|_| Box::pin(stream::pending()))]),
        ("sa-2", vec![Box::new(|_| Box::pin(stream::pending()))]),
    ]);
    let manager = test_manager(Arc::clone(&adapter));
    let core = Core::new(adapter).with_tools(manager.main_tools());
    let mut events = core.subscribe();
    core.take_turn(TurnRequest::new("test::model", "wait"))
        .unwrap();
    manager.spawn("first".into(), None).unwrap();
    manager.spawn("second".into(), None).unwrap();
    wait_until(Duration::from_secs(2), || {
        manager
            .inner
            .table
            .lock()
            .unwrap()
            .slots
            .iter()
            .all(|slot| slot.waiters == 1 && slot.current_activity.as_deref() == Some("thinking"))
    })
    .await;
    manager
        .inner
        .on_turn_completed("sa-1", Some("worker answer".into()), false, false, false);
    manager
        .inner
        .on_turn_failed("sa-2", "worker failure".into());
    let mut output = String::new();
    let mut failed = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            use crate::TurnEventKind;
            match events.recv().await.unwrap().kind {
                TurnEventKind::ToolCallOutput { delta, .. } => output.push_str(&delta),
                TurnEventKind::ToolCallFinished {
                    is_error, summary, ..
                } => {
                    assert_eq!(summary, "1 failed · 1 idle");
                    failed = is_error;
                }
                TurnEventKind::Exited(reason) => {
                    assert_eq!(reason, TurnExitReason::Completed);
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(failed);
    assert!(output.contains("timed_out: false"));
    assert!(output.contains("worker answer"));
    assert!(output.contains("worker failure"));
    assert!(!manager.has_pending_main_inbox());
    manager.kill_all();
}

#[tokio::test]
async fn wait_any_leaves_other_workers_running_and_timeout_preserves_notifications() {
    use super::wait::WaitMode;
    let manager = test_manager(RoutedAdapter::shared(vec![
        ("sa-1", vec![error_step("failed early")]),
        ("sa-2", vec![Box::new(|_| Box::pin(stream::pending()))]),
    ]));
    manager.spawn("first".into(), None).unwrap();
    manager.spawn("second".into(), None).unwrap();
    let outcome = manager
        .wait(None, WaitMode::Any, Duration::from_secs(2))
        .await
        .unwrap();
    assert!(!outcome.timed_out);
    assert_eq!(outcome.entries[0].status, SubagentStatus::Failed);
    assert_eq!(outcome.entries[1].status, SubagentStatus::Running);
    assert!(!manager.has_pending_main_inbox());
    let timeout = manager
        .wait(None, WaitMode::All, Duration::from_millis(5))
        .await
        .unwrap();
    assert!(timeout.timed_out);
    assert_eq!(timeout.entries.len(), 1);
    assert_eq!(timeout.entries[0].id, "sa-2");
    assert_eq!(manager.running_count(), 1);
    manager.inner.on_turn_failed("sa-2", "late failure".into());
    assert!(manager.take_main_inbox()[0].body.contains("late failure"));
    manager.kill_all();
}

#[tokio::test]
async fn dropping_wait_restores_undelivered_results_and_releases_other_workers() {
    use super::wait::WaitMode;
    let manager = test_manager(RoutedAdapter::shared(vec![]));
    manager.spawn("first".into(), None).unwrap();
    manager.spawn("second".into(), None).unwrap();
    let mut pending = Box::pin(manager.wait(None, WaitMode::All, Duration::from_secs(1)));
    assert!(futures_util::poll!(&mut pending).is_pending());
    manager.inner.on_turn_failed("sa-1", "early failure".into());
    assert!(!manager.has_pending_main_inbox());
    drop(pending);
    assert!(manager.take_main_inbox()[0].body.contains("early failure"));
    manager
        .inner
        .on_turn_completed("sa-2", Some("late answer".into()), false, false, false);
    assert!(manager.take_main_inbox()[0].body.contains("late answer"));
    manager.kill_all();
}

#[tokio::test]
async fn wait_validates_ids_and_reports_interruption_and_kill() {
    use super::wait::WaitMode;
    let manager = test_manager(RoutedAdapter::shared(vec![]));
    let timeout = Duration::from_secs(1);
    assert!(
        manager
            .wait(None, WaitMode::All, timeout)
            .await
            .unwrap()
            .entries
            .is_empty()
    );
    manager.spawn("worker".into(), None).unwrap();
    assert!(
        manager
            .wait(Some(vec!["unknown".into()]), WaitMode::All, timeout)
            .await
            .is_err()
    );
    let mut pending = Box::pin(manager.wait(None, WaitMode::All, timeout));
    assert!(futures_util::poll!(&mut pending).is_pending());
    manager.interrupt_running();
    assert_eq!(
        pending.await.unwrap().entries[0].status,
        SubagentStatus::Interrupted
    );
    manager.kill_all();
    let outcome = manager
        .wait(Some(vec!["sa-1".into()]), WaitMode::All, timeout)
        .await
        .unwrap();
    assert_eq!(outcome.entries[0].status, SubagentStatus::Killed);
}

#[tokio::test]
async fn wait_wakes_on_completion_before_its_deadline() {
    use super::wait::WaitMode;
    let manager = test_manager(RoutedAdapter::shared(vec![(
        "sa-1",
        vec![reply_step("done")],
    )]));
    let spawned = manager.spawn("job".into(), None).unwrap();
    let mut pending = Box::pin(manager.wait(
        Some(vec![spawned.id]),
        WaitMode::All,
        Duration::from_secs(30),
    ));
    assert!(futures_util::poll!(&mut pending).is_pending());
    let outcome = tokio::select! {
        biased;
        _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("completion did not wake the waiter"),
        result = pending => result.unwrap(),
    };
    assert!(!outcome.timed_out);
    assert_eq!(outcome.entries[0].status, SubagentStatus::Idle);
    assert_eq!(outcome.entries[0].last_reply.as_deref(), Some("done"));
    manager.kill_all();
}

#[test]
fn failed_whiteboard_save_preserves_content_version_and_author() {
    let board = Whiteboard::new(Box::new(TestHost), "test", WhiteboardLimits::default());
    let before = board.read(None, None).unwrap();
    assert_eq!(
        board.append("sa-1", "uncommitted"),
        Err(WhiteboardError::Persistence("disk full".into()))
    );
    assert_eq!(board.read(None, None).unwrap(), before);
}

#[test]
fn failed_wakeup_requeues_the_batch_ahead_of_new_messages_exactly_once() {
    let adapter = RoutedAdapter::shared(vec![]);
    let manager = test_manager(Arc::clone(&adapter));
    let core = Core::new(adapter);
    let send = |body: &str| manager::MainInboxItem { body: body.into() };
    manager.requeue_main_inbox_front(vec![send("first"), send("second")]);

    let failed = core.dispatch_inbox(&manager, false, |body| {
        assert_eq!(body, "first\n\nsecond");
        manager.requeue_main_inbox_front(vec![send("third")]);
        Err("start failed".into())
    });
    assert!(matches!(failed, Err(error) if error == "start failed"));
    let mut delivered = Vec::new();
    for _ in 0..2 {
        core.dispatch_inbox(&manager, false, |body| {
            delivered.push(body);
            Ok(())
        })
        .unwrap();
    }
    assert_eq!(delivered, ["first\n\nsecond\n\nthird"]);
}

#[test]
fn unavailable_active_turn_defers_wakeup_until_a_new_turn_can_start() {
    let adapter = RoutedAdapter::shared(vec![]);
    let manager = test_manager(Arc::clone(&adapter));
    let core = Core::new(adapter);
    manager.requeue_main_inbox_front(vec![manager::MainInboxItem {
        body: "result".into(),
    }]);
    let state = core
        .dispatch_inbox(&manager, true, |_| panic!("unexpected overlapping turn"))
        .unwrap();
    assert!(matches!(state, MainAgentState::Busy));
    let mut received = None;
    core.dispatch_inbox(&manager, false, |body| {
        received = Some(body);
        Ok(())
    })
    .unwrap();
    assert_eq!(received.as_deref(), Some("result"));
    assert!(!manager.has_pending_main_inbox());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn inbox_preserves_every_message_across_failures_and_deferred_turns(
        steps in prop::collection::vec((0usize..4, any::<bool>(), any::<bool>()), 1..32),
    ) {
        let adapter = RoutedAdapter::shared(vec![]);
        let manager = test_manager(Arc::clone(&adapter));
        let core = Core::new(adapter);
        let mut sent = Vec::new();
        let mut delivered = Vec::new();

        // Always finish with a successful drain and an empty poll.
        for (count, active, fail) in steps.into_iter().chain([(0, false, false); 2]) {
            for index in 0..count {
                let text = format!("message {}\n收到", sent.len());
                manager.send_message(&format!("sa-{}", index + 1), MAIN_AGENT_ID, text.clone()).unwrap();
                sent.push(text);
            }
            let pending = &sent[delivered.len()..];
            let mut attempted = None;
            let result = core.dispatch_inbox(&manager, active, |body| {
                attempted = Some(body);
                if fail { Err("retry".into()) } else { Ok(()) }
            });
            if active || pending.is_empty() {
                prop_assert!(attempted.is_none());
                prop_assert_eq!(matches!(result.unwrap(), MainAgentState::Busy), active);
                continue;
            }
            let batch = attempted.expect("pending messages should trigger a turn");
            let messages: Vec<_> = wakeup_parts(&batch).unwrap().into_iter()
                .map(|(_, body)| body.unwrap().to_owned()).collect();
            prop_assert_eq!(messages.as_slice(), pending);
            if fail {
                prop_assert_eq!(result.err(), Some("retry".to_owned()));
            } else {
                prop_assert!(matches!(result, Ok(MainAgentState::Busy)));
                delivered.extend(messages);
            }
        }
        prop_assert_eq!(delivered, sent);
        prop_assert!(!manager.has_pending_main_inbox());
    }
}

#[tokio::test]
async fn resumed_worker_tracks_live_output_until_interrupted_or_switched() {
    let manager = test_manager(RoutedAdapter::shared(vec![(
        "sa-1",
        vec![
            reply_step("done"),
            Box::new(|_| Box::pin(stream::pending())),
        ],
    )]));
    manager.spawn("initial".into(), None).unwrap();
    wait_until(Duration::from_secs(2), || manager.has_pending_main_inbox()).await;
    assert_eq!(manager.running_count(), 0);
    manager.take_main_inbox();
    assert!(
        manager
            .send_user_message("sa-1", UserMessage::text(" "))
            .is_err()
    );
    manager
        .send_user_message("sa-1", UserMessage::text("continue"))
        .unwrap();
    let current = || manager.list(MAIN_AGENT_ID).remove(0);
    assert_eq!(current().pending.start(), 2);
    assert_eq!(manager.running_count(), 1);
    let inner = &manager.inner;
    inner.push_thinking_delta("sa-1", "plan");
    inner.push_thinking_delta("sa-1", "ning");
    inner.push_text_delta("sa-1", "work");
    inner.push_text_delta("sa-1", "ing");
    inner.push_tool_call_started("sa-1", "c".into(), "search".into(), json!({}));
    inner.push_tool_call_output("sa-1", "other", "wrong");
    inner.push_tool_call_output("sa-1", "c", "result");
    inner.push_tool_call_finished("sa-1", "c", "found".into(), false);
    let step = current().live_step;
    assert_eq!(step.committed_len, 2);
    assert_eq!(
        step.items,
        [
            LiveStepItem::Thinking("planning".into()),
            LiveStepItem::Reply("working".into()),
            LiveStepItem::ToolCall {
                call_id: "c".into(),
                name: "search".into(),
                arguments: json!({}),
                output: "result".into(),
                finished: Some(("found".into(), false))
            }
        ]
    );
    inner.reset_live_step("sa-1", Some("next".into()));
    assert!(current().live_step.items.is_empty());
    assert_eq!(current().live_step.committed_len, 2);
    assert_eq!(manager.interrupt_running(), 1);
    inner.push_text_delta("sa-1", "late");
    assert!(current().live_step.items.is_empty());
    manager.switch_session("new");
    assert!(manager.list(MAIN_AGENT_ID).is_empty());
    assert!(!manager.has_pending_main_inbox());
}

#[test]
fn collaboration_labels_distinguish_targets_and_include_workspace_instructions() {
    assert_eq!(wait_label(&json!({})), "all");
    assert_eq!(wait_label(&json!({"ids":["sa-1"]})), "sa-1");
    assert_eq!(
        wait_label(&json!({"ids":["sa-1","sa-2"],"mode":"any"})),
        "any · sa-1, sa-2"
    );
    let main = main_agent_system_prompt("workspace rules");
    assert!(main.contains("workspace rules") && main.contains(SPAWN_SUBAGENT_TOOL));
    let child = subagent_system_prompt("base", "sa-1", None, Some("project rules"));
    assert!(child.contains("project rules"));
}

#[tokio::test]
async fn worker_tools_report_partial_ranges_and_running_and_finished_counts() {
    use crate::{EventSender, ToolContext, TurnId};
    let manager = test_manager(RoutedAdapter::shared(vec![(
        "sa-1",
        vec![reply_step("answer")],
    )]));
    let tools = manager.main_tools();
    let find = |name: &str| {
        tools
            .iter()
            .find(|tool| tool.definition().name == name)
            .unwrap()
    };
    let context = || {
        ToolContext::new(
            TurnId(42),
            "call".into(),
            Default::default(),
            EventSender {
                broadcast: tokio::sync::broadcast::channel(1).0,
                observer: None,
            },
        )
    };
    let list = find(LIST_SUBAGENTS_TOOL);
    assert!(list.supports_parallel(&json!({})));
    manager.spawn("research".into(), None).unwrap();
    let running = list.execute(json!({}), context()).await;
    assert_eq!(running.summary, "1 total · 1 running");
    wait_until(Duration::from_secs(2), || !manager.has_running()).await;
    let stopped = list.execute(json!({}), context()).await;
    assert_eq!(stopped.summary, "1 subagent");
    assert!(stopped.output.contains("last_reply: answer"));

    let read = find(WHITEBOARD_READ_TOOL);
    assert!(read.supports_parallel(&json!({})));
    assert_eq!(
        read.execute(json!({}), context()).await.summary,
        "v0 · empty"
    );
    manager.whiteboard().switch_session("saved");
    for (params, summary) in [
        (json!({}), "v1 · 3 lines"),
        (json!({"start_line":2}), "v1 · L2-L3 / 3"),
        (json!({"end_line":2}), "v1 · L1-L2 / 3"),
        (json!({"start_line":4}), "v1 · out of range (3 lines)"),
    ] {
        assert_eq!(read.execute(params, context()).await.summary, summary);
    }
}

#[tokio::test]
async fn dropping_last_manager_cancels_a_worker_with_a_pending_model_stream() {
    let started = Arc::new(Notify::new());
    let ready = started.clone();
    let adapter = RoutedAdapter::shared(vec![(
        "sa-1",
        vec![Box::new(move |request| {
            assert_eq!(request.model, "updated");
            assert!(request.system.unwrap().contains("updated rules"));
            ready.notify_one();
            Box::pin(stream::pending())
        })],
    )]);
    let weak = Arc::downgrade(&adapter);
    let manager = test_manager(adapter);
    manager.update_model_context("updated".into(), Default::default(), Default::default());
    manager.update_agents_prompt(Some("updated rules".into()));
    manager.spawn("hold".into(), None).unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    drop(manager);
    wait_until(Duration::from_secs(2), || weak.upgrade().is_none()).await;
}

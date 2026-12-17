use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::stream;
use jarvix_core::{
    AssistantContent, AssistantMessage, CompactionConfig, Core, ModelAdapter, ModelError,
    ModelEvent, ModelOptions, ModelRequest, ModelStream, TextContent, ToolCallContent,
    TurnExitReason, TurnRequest,
};
use serde_json::json;
use tempfile::tempdir;
use tokio::sync::Notify;

use super::{manager::SubagentStatus, whiteboard::WhiteboardError, *};
use crate::{
    agents::{AgentsDirs, AgentsTracker},
    run_prompt_with_subagents,
    skills::{SkillsDirs, SkillsTracker},
};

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

#[test]
fn whiteboard_supports_partial_reads_dual_limits_conflicts_and_persistence() {
    let dir = tempdir().unwrap();
    let limits = WhiteboardLimits {
        append_limit_bytes: 40,
        hard_limit_bytes: 60,
    };
    let wb = Whiteboard::new(Some(dir.path().to_path_buf()), "sess-1", limits);

    let initial = wb.read(None, None).unwrap();
    assert_eq!(initial.version, 0);
    assert_eq!(initial.total_lines, 0);
    assert!(initial.content.is_empty());

    let r1 = wb.append("main", "line1\nline2\nline3\nline4").unwrap();
    assert_eq!(r1.version, 1);
    assert_eq!(r1.total_lines, 4);

    let partial = wb.read(Some(2), Some(3)).unwrap();
    assert_eq!(partial.start_line, 2);
    assert_eq!(partial.end_line, 3);
    assert_eq!(partial.total_lines, 4);
    assert_eq!(partial.content, "line2\nline3");

    assert!(matches!(
        wb.read(Some(0), None),
        Err(WhiteboardError::InvalidLineRange(_))
    ));
    assert!(matches!(
        wb.read(Some(3), Some(2)),
        Err(WhiteboardError::InvalidLineRange(_))
    ));
    let past_end = wb.read(Some(10), None).unwrap();
    assert_eq!(past_end.start_line, 0);
    assert!(past_end.content.is_empty());

    assert!(matches!(
        wb.append("sa-1", "12345678901234567890"),
        Err(WhiteboardError::AppendLimitExceeded { .. })
    ));

    let patched = wb
        .patch(
            "sa-1",
            "@@\n line1\n-line2\n+line2-expanded-beyond-40-bytes-ok\n line3",
            Some(1),
        )
        .unwrap();
    assert_eq!(patched.version, 2);
    assert!(patched.bytes > limits.append_limit_bytes);
    assert!(patched.bytes <= limits.hard_limit_bytes);

    assert!(matches!(
        wb.patch(
            "sa-1",
            "@@\n line3\n-line4\n+this-line-pushes-past-the-sixty-byte-hard-limit",
            Some(2),
        ),
        Err(WhiteboardError::HardLimitExceeded { .. })
    ));

    assert!(matches!(
        wb.patch("main", "@@\n-line1\n+x", Some(1)),
        Err(WhiteboardError::VersionConflict {
            expected: 1,
            current: 2
        })
    ));
    assert!(matches!(
        wb.patch("main", "@@\n-nonexistent\n+x", None),
        Err(WhiteboardError::PatchConflict {
            current_version: 2,
            ..
        })
    ));

    let envelope_patch = "*** Begin Patch\n*** Update File: whiteboard\n@@\n line1\n-line2-expanded-beyond-40-bytes-ok\n+line2\n line3\n*** End Patch";
    let compacted = wb.patch("main", envelope_patch, Some(2)).unwrap();
    assert_eq!(compacted.version, 3);
    assert!(compacted.bytes <= limits.append_limit_bytes);
    wb.append("main", "line5").unwrap();

    let reloaded = Whiteboard::new(Some(dir.path().to_path_buf()), "sess-1", limits);
    let after_reload = reloaded.read(None, None).unwrap();
    assert_eq!(after_reload.version, 1);
    assert_eq!(after_reload.content, "line1\nline2\nline3\nline4\nline5");

    reloaded.switch_session("sess-2");
    assert_eq!(reloaded.read(None, None).unwrap().total_lines, 0);
    assert!(dir.path().join("sess-1.md").is_file());
    reloaded.switch_session("sess-1");
    assert_eq!(
        reloaded.read(None, None).unwrap().content,
        "line1\nline2\nline3\nline4\nline5"
    );
}

#[tokio::test]
async fn main_agent_can_use_whiteboard_without_spawning_subagents() {
    let dir = tempdir().unwrap();
    let wb_dir = dir.path().join("wb");
    let wb = Arc::new(Whiteboard::new(
        Some(wb_dir.clone()),
        "solo-sess",
        WhiteboardLimits::default(),
    ));
    let adapter = RoutedAdapter::shared(vec![(
        MAIN_AGENT_ID,
        vec![
            tool_call_step(
                "w1",
                WHITEBOARD_APPEND_TOOL,
                json!({ "content": "a\nb\nc" }),
            ),
            tool_call_step(
                "w2",
                WHITEBOARD_READ_TOOL,
                json!({ "start_line": 2, "end_line": 3 }),
            ),
            reply_step("recorded on whiteboard"),
        ],
    )]);

    let (subagents, mut subagent_rx) = SubagentManager::new(
        Arc::clone(&adapter),
        dir.path().to_path_buf(),
        Arc::clone(&wb),
        default_model_context(),
    );
    let core = Core::new(adapter).with_tools(subagents.main_tools());
    let mut agents = AgentsTracker::new(dir.path().to_path_buf(), AgentsDirs::default());
    let mut skills = SkillsTracker::new(dir.path().to_path_buf(), SkillsDirs::default());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let exit = run_prompt_with_subagents(
        &core,
        TurnRequest::new("test::model", "take notes"),
        &mut agents,
        &mut skills,
        &mut stdout,
        &mut stderr,
        false,
        std::future::pending(),
        Some((&subagents, &mut subagent_rx)),
    )
    .await
    .unwrap();

    assert_eq!(exit, TurnExitReason::Completed);
    assert!(subagents.list(MAIN_AGENT_ID).is_empty());
    assert!(wb_dir.join("solo-sess.md").is_file());
    assert_eq!(wb.read(Some(2), Some(3)).unwrap().content, "b\nc");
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

    let cwd = tempdir().unwrap();
    let wb = Arc::new(Whiteboard::new(
        None,
        "test-session",
        WhiteboardLimits::default(),
    ));
    let (manager, _rx) = SubagentManager::new(
        adapter,
        cwd.path().to_path_buf(),
        wb,
        default_model_context(),
    );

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
    let cwd = tempdir().unwrap();
    let wb = Arc::new(Whiteboard::new(
        None,
        "test-session",
        WhiteboardLimits::default(),
    ));
    let (manager, _rx) = SubagentManager::new(
        adapter,
        cwd.path().to_path_buf(),
        wb,
        default_model_context(),
    );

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

    let cwd = tempdir().unwrap();
    let wb = Arc::new(Whiteboard::new(
        None,
        "test-session",
        WhiteboardLimits::default(),
    ));
    let (manager, _rx) = SubagentManager::new(
        adapter,
        cwd.path().to_path_buf(),
        wb,
        default_model_context(),
    );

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

    let cwd = tempdir().unwrap();
    let wb = Arc::new(Whiteboard::new(
        None,
        "test-session",
        WhiteboardLimits::default(),
    ));
    let (manager, _rx) = SubagentManager::new(
        adapter,
        cwd.path().to_path_buf(),
        wb,
        default_model_context(),
    );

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
    started.notified().await;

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
async fn oneshot_cli_waits_for_subagent_and_runs_wakeup_turn() {
    let dir = tempdir().unwrap();
    let store = crate::session_store::SessionStore::new(
        dir.path().join("sessions"),
        dir.path().join("archive"),
    );
    let parent = Arc::new(store.create(dir.path(), "test::model"));
    let wb_dir = dir.path().join("wb");
    let wb = Arc::new(Whiteboard::new(
        Some(wb_dir.clone()),
        parent.id(),
        WhiteboardLimits::default(),
    ));

    let adapter = RoutedAdapter::shared(vec![
        (
            MAIN_AGENT_ID,
            vec![
                tool_call_step(
                    "m1",
                    SPAWN_SUBAGENT_TOOL,
                    json!({ "task": "compute result", "name": "worker" }),
                ),
                reply_step("spawned worker"),
                reply_step("final summary: 42"),
            ],
        ),
        (
            "sa-1",
            vec![
                tool_call_step(
                    "s1",
                    WHITEBOARD_APPEND_TOOL,
                    json!({ "content": "answer=42" }),
                ),
                reply_step("worker finished with 42"),
            ],
        ),
    ]);

    let (subagents, mut subagent_rx) = SubagentManager::new(
        Arc::clone(&adapter),
        dir.path().to_path_buf(),
        wb,
        default_model_context(),
    );
    subagents.bind_session_store(store.clone(), parent.id());
    let core = Core::new(adapter)
        .with_tools(subagents.main_tools())
        .with_session(Arc::clone(&parent));
    let mut agents = AgentsTracker::new(dir.path().to_path_buf(), AgentsDirs::default());
    let mut skills = SkillsTracker::new(dir.path().to_path_buf(), SkillsDirs::default());
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let exit = run_prompt_with_subagents(
        &core,
        TurnRequest::new("test::model", "delegate"),
        &mut agents,
        &mut skills,
        &mut stdout,
        &mut stderr,
        false,
        std::future::pending(),
        Some((&subagents, &mut subagent_rx)),
    )
    .await
    .unwrap();

    assert_eq!(exit, TurnExitReason::Completed);
    let out = String::from_utf8(stdout).unwrap();
    assert!(out.contains("spawned worker"));
    assert!(out.contains("final summary: 42"));
    let child = store.open(&format!("{}--sa-1", parent.id())).unwrap();
    let link = child.meta().subagent.as_ref().unwrap();
    assert_eq!(link.parent_session_id, parent.id());
    assert_eq!(link.agent_id, "sa-1");
    assert_eq!(link.name.as_deref(), Some("worker"));
    let history = format!("{:?}", child.messages());
    assert!(history.contains("<agent_message source=\\\"main\\\">"));
    assert!(history.contains("compute result"));
    assert!(history.contains("whiteboard_append"));
    assert!(history.contains("worker finished with 42"));
    assert_eq!(store.list_for_workspace(dir.path()).unwrap().len(), 1);
    assert_eq!(
        store.open_latest_for_workspace(dir.path()).unwrap().id(),
        parent.id()
    );
    assert!(wb_dir.join(format!("{}.md", parent.id())).is_file());
    assert_eq!(
        std::fs::read_to_string(wb_dir.join(format!("{}.md", parent.id()))).unwrap(),
        "answer=42\n"
    );
}

fn wait_manager(adapter: Arc<dyn ModelAdapter>) -> SubagentManager {
    SubagentManager::new(
        adapter,
        std::env::current_dir().unwrap(),
        Arc::new(Whiteboard::new(None, "wait", WhiteboardLimits::default())),
        default_model_context(),
    )
    .0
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
    let manager = wait_manager(Arc::clone(&adapter));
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
            use jarvix_core::TurnEventKind;
            match events.recv().await.unwrap().kind {
                TurnEventKind::ToolCallOutput { delta, .. } => output.push_str(&delta),
                TurnEventKind::ToolCallFinished { is_error, .. } => failed = is_error,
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
    let manager = wait_manager(RoutedAdapter::shared(vec![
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
    assert_eq!(manager.running_count(), 1);
    manager.inner.on_turn_failed("sa-2", "late failure".into());
    assert!(manager.take_main_inbox()[0].body.contains("late failure"));
    manager.kill_all();
}

#[tokio::test]
async fn dropping_wait_restores_undelivered_results_and_releases_other_workers() {
    use super::wait::WaitMode;
    let manager = wait_manager(RoutedAdapter::shared(vec![]));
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
    let manager = wait_manager(RoutedAdapter::shared(vec![]));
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
    let manager = wait_manager(RoutedAdapter::shared(vec![(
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

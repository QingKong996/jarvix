mod hierarchy;
mod permissions;

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::stream;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, ModelAdapter, ModelEvent, ModelRequest, ModelStream,
    TextContent, ToolCallContent, TurnExitReason,
};
use proptest::prelude::*;
use serde_json::json;
use tempfile::tempdir;

use super::*;
use crate::{
    agents::{AgentsDirs, AgentsTracker},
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
        if request
            .system
            .as_deref()
            .is_some_and(|system| system.contains("single-line title"))
        {
            return reply_step("Task title")(request);
        }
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

fn default_model_context() -> SubagentModelContext {
    SubagentModelContext {
        models: vec![SubagentModel {
            model: "test::model".into(),
            display_name: "Test".into(),
            ..Default::default()
        }],
        agents_prompt: None,
    }
}

#[test]
fn whiteboard_supports_partial_reads_dual_limits_conflicts_and_persistence() {
    let dir = tempdir().unwrap();
    let limits = WhiteboardLimits {
        append_limit_bytes: 40,
        hard_limit_bytes: 60,
    };
    let wb = open_whiteboard(Some(dir.path().to_path_buf()), "sess-1", limits);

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

    let reloaded = open_whiteboard(Some(dir.path().to_path_buf()), "sess-1", limits);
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
    let wb = Arc::new(open_whiteboard(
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

    let store = SessionStore::new(dir.path().join("local"), dir.path().join("archive"));
    let (subagents, subagent_rx) = open_subagents(
        Arc::clone(&adapter),
        &store.registry().resolve(dir.path()).unwrap(),
        Arc::clone(&wb),
        default_model_context(),
        store,
        "solo-sess",
    );
    let core = Core::new(adapter).with_tools(subagents.main_tools());
    let (exit, _) = run_with_workers(
        dir.path(),
        core,
        subagents.clone(),
        subagent_rx,
        None,
        "take notes",
    )
    .await;
    assert_eq!(exit, TurnExitReason::Completed);
    assert!(subagents.list(MAIN_AGENT_ID).is_empty());
    assert!(wb_dir.join("solo-sess.md").is_file());
    assert_eq!(wb.read(Some(2), Some(3)).unwrap().content, "b\nc");
}

#[tokio::test]
async fn oneshot_cli_waits_for_subagent_and_runs_wakeup_turn() {
    let dir = tempdir().unwrap();
    let store = crate::session_store::SessionStore::new(
        dir.path().join("sessions"),
        dir.path().join("archive"),
    );
    let parent = Arc::new(store.create(
        &store.registry().resolve(dir.path()).unwrap().project.id,
        "test::model",
    ));
    let wb_dir = dir.path().join("wb");
    let wb = Arc::new(open_whiteboard(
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
                    json!({ "task": "compute result", "name": "worker", "model": "test::model" }),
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

    let (subagents, subagent_rx) = open_subagents(
        Arc::clone(&adapter),
        &store.registry().resolve(dir.path()).unwrap(),
        wb,
        default_model_context(),
        store.clone(),
        parent.id(),
    );
    let core = Core::new(adapter)
        .with_tools(subagents.main_tools())
        .with_session(Arc::clone(&parent));
    let (exit, stdout) = run_with_workers(
        dir.path(),
        core,
        subagents,
        subagent_rx,
        Some(parent.clone()),
        "delegate",
    )
    .await;
    assert_eq!(exit, TurnExitReason::Completed);
    let out = String::from_utf8(stdout).unwrap();
    assert!(out.contains("spawned worker"));
    assert!(out.contains("final summary: 42"));
    let child = store.open(&format!("{}--sa-1", parent.id())).unwrap();
    let link = child.meta().subagent.unwrap();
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

#[tokio::test]
async fn spawned_workers_keep_their_model_and_compaction_when_roles_change() {
    use crate::{
        ReasoningEffort,
        config::{Modality, ModelConfig},
    };
    use tokio::sync::mpsc;

    struct Recorder(mpsc::UnboundedSender<ModelRequest>);

    impl ModelAdapter for Recorder {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            self.0.send(request.clone()).unwrap();
            reply_step(&"response ".repeat(512))(request)
        }
    }

    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().join("local"), dir.path().join("archive"));
    let parent = Arc::new(store.create(
        &store.registry().resolve(dir.path()).unwrap().project.id,
        "mock::start",
    ));
    let (tx, mut requests) = mpsc::unbounded_channel();
    let adapter = Arc::new(Recorder(tx));
    let (workers, events) = open_subagents(
        adapter.clone(),
        &store.registry().resolve(dir.path()).unwrap(),
        Arc::new(open_whiteboard(
            None,
            parent.id(),
            WhiteboardLimits::default(),
        )),
        default_model_context(),
        store,
        parent.id(),
    );
    let core = Core::new(adapter).with_session(parent.clone());
    let home = tempdir().unwrap();
    let workspace = worker_workspace(
        dir.path(),
        home.path(),
        workers.clone(),
        events,
        Some(parent),
    );
    let runtime = crate::Runtime::new(Arc::new(core), workspace);
    let high = Some(ReasoningEffort::High);
    let low = Some(ReasoningEffort::Low);
    runtime.switch_session_model("mock::first", high).unwrap();
    runtime
        .save_model_detail(
            "mock",
            None,
            "first",
            ModelConfig {
                reasoning_efforts: Some(vec![ReasoningEffort::High]),
                ..Default::default()
            },
        )
        .unwrap();
    runtime
        .save_model_detail(
            "mock",
            None,
            "worker",
            ModelConfig {
                context_window: Some(512),
                reasoning_efforts: Some(vec![ReasoningEffort::Low]),
                input_modalities: Some(vec![Modality::Image]),
                max_output_tokens: Some(64),
                ..Default::default()
            },
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        workers
            .spawn("follow".into(), None, "mock::first", high)
            .unwrap();
        let first = requests.recv().await.unwrap();
        assert_eq!(first.model, "mock::first");
        assert_eq!(first.options.reasoning_effort, high);
        runtime.set_subagent_model("mock", "worker", true).unwrap();
        assert!(
            workers
                .spawn("excluded".into(), None, "mock::first", high)
                .is_err()
        );
        let pinned = workers
            .spawn("pinned".into(), None, "mock::worker", low)
            .unwrap();
        runtime.switch_model("mock::second", high).unwrap();
        let pinned_request = requests.recv().await.unwrap();
        assert_eq!(pinned_request.model, "mock::worker");
        assert_eq!(pinned_request.options.reasoning_effort, low);
        assert_eq!(pinned_request.options.max_output_tokens, Some(64));
        assert!(pinned_request.options.supports_images);
        assert!(
            workers
                .spawn("excluded".into(), None, "mock::second", None)
                .is_err()
        );
        workers
            .spawn("still pinned".into(), None, "mock::worker", low)
            .unwrap();
        assert_eq!(requests.recv().await.unwrap().model, "mock::worker");
        runtime.set_subagent_model("mock", "second", true).unwrap();
        runtime.set_subagent_model("mock", "worker", false).unwrap();
        workers
            .spawn("new choice".into(), None, "mock::second", None)
            .unwrap();
        let next = requests.recv().await.unwrap();
        assert_eq!(next.model, "mock::second");
        assert_eq!(next.options.reasoning_effort, None);
        while workers.has_running() {
            tokio::task::yield_now().await;
        }
        workers
            .send_message(MAIN_AGENT_ID, &pinned.id, "continue".into())
            .unwrap();
        let summary = requests.recv().await.unwrap();
        assert!(summary.system.unwrap().contains("compacting"));
        assert_eq!(summary.model, "mock::worker");
        assert_eq!(summary.options.reasoning_effort, None);
        assert_eq!(summary.options.max_output_tokens, Some(64));
        let reply = requests.recv().await.unwrap();
        assert_eq!(reply.model, "mock::worker");
        assert_eq!(reply.options.reasoning_effort, low);
    })
    .await
    .unwrap();
    workers.kill_all();
}

#[tokio::test]
async fn rewind_stops_workers_only_after_validation_in_every_mode() {
    use crate::RewindMode::{ChatAndCode, ChatOnly, CodeOnly};
    use jarvix_session::{CheckpointKind, SessionCheckpoint};

    let home = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let parent = Arc::new(store.create(
        &store.registry().resolve(dir.path()).unwrap().project.id,
        "mock",
    ));
    let adapter = RoutedAdapter::shared(vec![]);
    let (workers, events) = open_subagents(
        adapter.clone(),
        &store.registry().resolve(dir.path()).unwrap(),
        Arc::new(open_whiteboard(
            None,
            parent.id(),
            WhiteboardLimits::default(),
        )),
        default_model_context(),
        store,
        parent.id(),
    );
    let core = Core::new(adapter).with_session(parent.clone());
    let workspace = worker_workspace(
        dir.path(),
        home.path(),
        workers.clone(),
        events,
        Some(parent.clone()),
    );
    let tree = workspace
        .checkpoints
        .lock()
        .unwrap()
        .capture_current_tree()
        .unwrap();
    for (id, tree_hash) in [
        ("chat", None),
        ("missing", Some("0".repeat(40))),
        ("valid", Some(tree)),
    ] {
        parent
            .record_checkpoint(SessionCheckpoint {
                project_id: crate::checkpoint::workspace_hash(dir.path())
                    .try_into()
                    .unwrap(),
                roots: [(
                    String::from("primary").try_into().unwrap(),
                    crate::project::clean_path(dir.path()),
                )]
                .into(),
                id: id.into(),
                kind: CheckpointKind::Turn,
                turn_seq: 1,
                history_len: 0,
                tree_hash,
                label: id.into(),
                prompt: None,
                created_at: chrono::Utc::now().to_rfc3339(),
            })
            .unwrap();
    }
    let runtime = crate::Runtime::new(Arc::new(core), workspace);
    let entries = runtime.list_checkpoints();
    let chat_only = entries.iter().find(|entry| entry.id == "chat").unwrap();
    assert_eq!(chat_only.available_modes(), [ChatOnly]);
    for (mode, label, chat, code) in [
        (ChatOnly, "Restore chat only", true, false),
        (CodeOnly, "Restore code only", false, true),
        (ChatAndCode, "Restore chat & code", true, true),
    ] {
        assert_eq!(mode.label(), label);
        assert_eq!(mode.restores_chat(), chat);
        assert_eq!(mode.restores_code(), code);
    }
    workers
        .spawn("work".into(), None, "test::model", None)
        .unwrap();
    for (id, mode) in [
        ("unknown", ChatOnly),
        ("chat", CodeOnly),
        ("missing", ChatAndCode),
    ] {
        assert!(runtime.rewind(id, mode).is_err());
        assert!(workers.has_running());
    }
    runtime.rewind("chat", ChatOnly).unwrap();
    assert!(!workers.has_running());
    for mode in [CodeOnly, ChatAndCode] {
        workers
            .spawn("work".into(), None, "test::model", None)
            .unwrap();
        runtime.rewind("valid", mode).unwrap();
        assert!(!workers.has_running());
    }
}

fn worker_workspace(
    dir: &std::path::Path,
    home: &std::path::Path,
    subagents: SubagentManager,
    subagent_rx: tokio::sync::mpsc::UnboundedReceiver<MainSubagentEvent>,
    session: Option<Arc<jarvix_session::Session>>,
) -> crate::RuntimeState {
    let agents = AgentsTracker::new(dir.to_owned(), AgentsDirs::default());
    let skills = SkillsTracker::new(dir.to_owned(), SkillsDirs::default());
    let store_for_run =
        crate::session_store::SessionStore::new(dir.join("local"), dir.join("archive"));
    let session = session.unwrap_or_else(|| {
        Arc::new(store_for_run.create(
            &store_for_run.registry().resolve(dir).unwrap().project.id,
            "test::model",
        ))
    });
    crate::RuntimeState::new(
        store_for_run,
        dir.to_owned(),
        session,
        agents,
        skills,
        crate::models::ModelManager::load(dir, crate::config::ConfigPaths::default()),
        Arc::new(Mutex::new(
            crate::checkpoint::CheckpointManager::with_roots(
                dir.to_owned(),
                home.join("checkpoints"),
            ),
        )),
    )
    .with_subagents(subagents, subagent_rx)
}

async fn run_with_workers(
    dir: &std::path::Path,
    core: Core,
    subagents: SubagentManager,
    subagent_rx: tokio::sync::mpsc::UnboundedReceiver<MainSubagentEvent>,
    session: Option<Arc<jarvix_session::Session>>,
    prompt: &str,
) -> (TurnExitReason, Vec<u8>) {
    let home = tempdir().unwrap();
    let workspace = worker_workspace(dir, home.path(), subagents, subagent_rx, session);
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let runtime = crate::Runtime::new(Arc::new(core), workspace).connect(move |event| {
        let _ = tx.send(event);
    });
    runtime.send_prompt(prompt.into(), vec![]).unwrap();
    let mut stdout = Vec::new();
    let exit = loop {
        match tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            crate::Event::Turn(jarvix_core::TurnEvent {
                kind: jarvix_core::TurnEventKind::TextDelta(text),
                ..
            }) => stdout.extend_from_slice(text.as_bytes()),
            crate::Event::Idle(reason) => break reason,
            _ => {}
        }
    };

    (exit, stdout)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn whiteboard_counts_utf8_bytes_and_only_commits_accepted_writes(
        limit in 4usize..96,
        writes in prop::collection::vec(("[a-z中🙂 ]{0,10}", any::<bool>()), 1..24),
    ) {
        let limits = WhiteboardLimits { append_limit_bytes: limit, hard_limit_bytes: 128 };
        let board = open_whiteboard(None, "test", limits);
        let mut lines = Vec::new();
        let mut bytes = 0;
        let mut author = None;
        for (line, from_main) in writes {
            let writer = if from_main { "main" } else { "sa-1" };
            let attempted = bytes + line.len() + 1;
            let result = board.append(writer, &line);
            if line.trim().is_empty() {
                prop_assert_eq!(result, Err(WhiteboardError::EmptyContent));
            } else if attempted > limit {
                prop_assert_eq!(result, Err(WhiteboardError::AppendLimitExceeded {
                    current_bytes: bytes,
                    attempted_bytes: attempted,
                    append_limit_bytes: limit,
                }));
            } else {
                lines.push(line);
                bytes = attempted;
                author = Some(writer);
                prop_assert_eq!(result.unwrap().version, lines.len() as u64);
            }
            let current = board.read(None, None).unwrap();
            prop_assert_eq!(current.content, lines.join("\n"));
            prop_assert_eq!(current.total_lines, lines.len());
            prop_assert_eq!(current.version, lines.len() as u64);
            prop_assert_eq!(current.bytes, bytes);
            prop_assert_eq!(current.last_updated_by.as_deref(), author);
        }
    }

    #[test]
    fn stale_whiteboard_patches_preserve_the_last_committed_revision(
        edits in prop::collection::vec(("[a-z中]{1,10}", any::<bool>()), 1..20),
    ) {
        let board = open_whiteboard(None, "test", WhiteboardLimits::default());
        board.append("main", "initial").unwrap();
        let mut content = String::from("initial");
        let mut version = 1;
        for (index, (text, stale)) in edits.into_iter().enumerate() {
            let replacement = format!("{index}-{text}");
            let patch = format!("@@\n-{content}\n+{replacement}");
            let expected = if stale { version - 1 } else { version };
            let result = board.patch("sa-1", &patch, Some(expected));
            if stale {
                prop_assert_eq!(result, Err(WhiteboardError::VersionConflict { expected, current: version }));
            } else {
                version += 1;
                content = replacement;
                prop_assert_eq!(result.unwrap().version, version);
            }
            let current = board.read(None, None).unwrap();
            prop_assert_eq!(current.version, version);
            prop_assert_eq!(&current.content, &content);
        }
    }
}

#[test]
fn switching_and_deleting_whiteboards_is_scoped_and_idempotent() {
    let dir = tempdir().unwrap();
    let board = open_whiteboard(
        Some(dir.path().into()),
        "first",
        WhiteboardLimits::default(),
    );
    board.append("main", "alpha\nbeta").unwrap();
    let range = board.read(Some(2), Some(2)).unwrap();
    assert_eq!(range.content, "beta");
    assert_eq!(range.append_limit_bytes, 32768);
    assert_eq!(range.hard_limit_bytes, 65536);
    board.switch_session("other");
    assert_eq!(board.read(None, None).unwrap().total_lines, 0);
    board.append("main", "other").unwrap();
    board.switch_session("first");
    assert_eq!(board.read(None, None).unwrap().content, "alpha\nbeta");
    board.delete_session("other").unwrap();
    board.delete_session("other").unwrap();
    assert!(!dir.path().join("other.md").exists());
    assert!(dir.path().join("first.md").exists());
    std::fs::create_dir(dir.path().join("blocked.md")).unwrap();
    for id in ["blocked", " ", "a/b", "a\\b", "a..b"] {
        assert!(board.delete_session(id).is_err());
    }
}

#[tokio::test]
async fn saved_workers_can_be_resumed_and_new_workers_skip_occupied_ids() {
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().join("sessions"), dir.path().join("archive"));
    let child = store
        .create_subagent_session(
            &store.registry().resolve(dir.path()).unwrap().project.id,
            "mock::saved",
            jarvix_core::SubagentSessionMeta {
                parent_session_id: "parent".into(),
                agent_id: "sa-1".into(),
                ancestors: Vec::new(),
                name: Some("saved".into()),
                reasoning_effort: Some(crate::ReasoningEffort::High),
            },
        )
        .unwrap();
    child
        .push(jarvix_core::Message::User(jarvix_core::UserMessage::text(
            "first",
        )))
        .unwrap();
    let host = LocalSubagentHost {
        policy: None,
        project_id: child.meta().project_id,
        roots: vec![dir.path().into()],
        store: store.clone(),
    };
    assert!(host.load_session("parent", "sa-2").unwrap().is_none());
    let adapter = RoutedAdapter::shared(vec![
        (
            "sa-1",
            vec![Box::new(|request| {
                assert_eq!(request.model, "mock::saved");
                assert_eq!(
                    request.options.reasoning_effort,
                    Some(crate::ReasoningEffort::High)
                );
                reply_step("resumed")(request)
            })],
        ),
        ("sa-2", vec![reply_step("new")]),
    ]);
    let (manager, mut events) = open_subagents(
        adapter,
        &store.registry().resolve(dir.path()).unwrap(),
        Arc::new(open_whiteboard(None, "parent", WhiteboardLimits::default())),
        default_model_context(),
        store.clone(),
        "parent",
    );
    assert_eq!(
        manager
            .spawn("new".into(), None, "test::model", None)
            .unwrap()
            .id,
        "sa-2"
    );
    assert!(
        manager
            .send_user_message("sa-1", jarvix_core::UserMessage::text("blocked"))
            .unwrap_err()
            .contains("not allowed")
    );
    manager.update_models(vec![SubagentModel {
        model: "mock::saved".into(),
        reasoning_efforts: vec![crate::ReasoningEffort::High],
        ..Default::default()
    }]);
    manager
        .send_user_message("sa-1", jarvix_core::UserMessage::text("continue"))
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while manager.has_running() {
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    let saved = store.open(child.id()).unwrap();
    assert_eq!(saved.message_count(), 3);
    assert_eq!(
        saved.meta().subagent.as_ref().unwrap().name.as_deref(),
        Some("saved")
    );
    manager.switch_session("another");
    assert!(
        manager
            .send_user_message("sa-1", jarvix_core::UserMessage::text("wrong parent"))
            .is_err()
    );
}

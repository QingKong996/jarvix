use super::*;
use crate::{
    Runtime,
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
    subagent::{
        SubagentModel, SubagentModelContext, WhiteboardLimits, open_subagents, open_whiteboard,
    },
};
use jarvix_core::{
    AssistantMessage, ModelAdapter, ModelRequest, ModelStream, ToolCallContent, ToolResultMessage,
    TurnRequest, format_compaction_summary,
};
use jarvix_session::{CheckpointKind, SessionCheckpoint};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

struct Pending;
impl ModelAdapter for Pending {
    fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn runtime(root: &Path, messages: &[Message]) -> Runtime {
    let cwd = root.join("workspace");
    fs::create_dir(&cwd).unwrap();
    let store = SessionStore::new(root.join("sessions"), root.join("archive"));
    let session = Arc::new(store.create(
        &store.registry().resolve(&cwd).unwrap().project.id,
        "mock::before",
    ));
    session.append(messages).unwrap();
    let board = Arc::new(open_whiteboard(
        Some(root.join("boards")),
        session.id(),
        WhiteboardLimits::default(),
    ));
    let (agents, events) = open_subagents(
        Arc::new(Pending),
        &store.registry().resolve(&cwd).unwrap(),
        board,
        SubagentModelContext {
            models: vec![SubagentModel {
                model: session.model(),
                display_name: "Test".into(),
                ..Default::default()
            }],
            agents_prompt: None,
        },
        store.clone(),
        session.id(),
    );
    let core = jarvix_core::Core::new(Pending).with_session(session.clone());
    let workspace = RuntimeState::new(
        store,
        cwd.clone(),
        session,
        AgentsTracker::new(cwd.clone(), AgentsDirs::default()),
        SkillsTracker::new(cwd.clone(), SkillsDirs::default()),
        ModelManager::load(&cwd, ConfigPaths::default()),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            cwd,
            root.join("checkpoints"),
        ))),
    )
    .with_subagents(agents, events);
    Runtime::new(Arc::new(core), workspace)
}

fn user(text: &str) -> Message {
    Message::User(UserMessage::text(text))
}

fn reply(text: &str) -> Message {
    Message::Assistant(AssistantMessage {
        content: vec![AssistantContent::Text(TextContent { text: text.into() })],
    })
}

fn tool_call(id: &str) -> Message {
    Message::Assistant(AssistantMessage {
        content: vec![AssistantContent::ToolCall(ToolCallContent {
            call_id: id.into(),
            name: "exec_command".into(),
            arguments: serde_json::json!({}),
        })],
    })
}

const WAKEUP: &str = "<agent_message source=\"subagent\" id=\"1\">\nready\n</agent_message>";

#[test]
fn points_list_completed_agent_replies_and_trailing_conversations() {
    assert!(list_fork_points(&[]).is_empty());
    assert!(list_fork_points(&[user(WAKEUP)]).is_empty());

    let interrupted_only = list_fork_points(&[
        user("first"),
        Message::System(SystemMessage::text("aborted")),
    ]);
    assert_eq!(
        interrupted_only,
        vec![ForkPoint {
            message_index: None,
            turn_number: None,
            preview: "Current conversation".into(),
            is_latest: true,
        }]
    );

    let summary_only = list_fork_points(&[Message::System(SystemMessage::text(
        format_compaction_summary("earlier summary"),
    ))]);
    assert_eq!(
        summary_only,
        vec![ForkPoint {
            message_index: None,
            turn_number: None,
            preview: "Current conversation".into(),
            is_latest: true,
        }]
    );

    let mut history = vec![
        user("q1"),
        tool_call("c1"),
        Message::ToolResult(ToolResultMessage::text("c1", "exec_command", "ok", false)),
        reply("first\n   answer"),
        user("q2"),
        Message::Assistant(AssistantMessage::default()),
        reply("intermediate commentary"),
        reply("second answer"),
        Message::System(SystemMessage::text("trailing notice")),
    ];
    let points = list_fork_points(&history);
    assert_eq!(
        points,
        vec![
            ForkPoint {
                message_index: Some(3),
                turn_number: Some(1),
                preview: "first answer".into(),
                is_latest: false,
            },
            ForkPoint {
                message_index: Some(7),
                turn_number: Some(2),
                preview: "second answer".into(),
                is_latest: true,
            },
        ]
    );

    history.push(user("interrupted follow-up"));
    let with_trailing = list_fork_points(&history);
    assert_eq!(
        with_trailing,
        vec![
            ForkPoint {
                message_index: Some(3),
                turn_number: Some(1),
                preview: "first answer".into(),
                is_latest: false,
            },
            ForkPoint {
                message_index: Some(7),
                turn_number: Some(2),
                preview: "second answer".into(),
                is_latest: false,
            },
            ForkPoint {
                message_index: None,
                turn_number: None,
                preview: "Current conversation".into(),
                is_latest: true,
            },
        ]
    );
}

#[test]
fn compacted_summary_and_distilled_turns_validate_fork_boundaries() {
    let root = tempfile::tempdir().unwrap();
    let summary = Message::System(SystemMessage::text(format_compaction_summary(
        "carried over",
    )));
    let rt = runtime(root.path(), std::slice::from_ref(&summary));
    let forked_summary = rt.fork_session(None).unwrap();
    assert_eq!(forked_summary.history, vec![summary]);

    let distilled_root = tempfile::tempdir().unwrap();
    let distilled = [
        user("q1"),
        reply("checking files"),
        reply("final answer 1"),
        user("q2"),
        reply("final answer 2"),
    ];
    let distilled_rt = runtime(distilled_root.path(), &distilled);
    assert!(distilled_rt.fork_session(Some(1)).is_err());
    let forked = distilled_rt.fork_session(Some(2)).unwrap();
    assert_eq!(&forked.history[..3], &distilled[..3]);
    assert!(matches!(&forked.history[3], Message::System(m) if m.text.contains("Re-read files")));
}

#[test]
fn historical_forks_slice_inclusively_through_selected_agent_reply() {
    let root = tempfile::tempdir().unwrap();
    let messages = [
        user("first"),
        tool_call("c1"),
        Message::ToolResult(ToolResultMessage::text("c1", "exec_command", "ok", false)),
        reply("answer one"),
        user("second"),
        reply("answer two"),
    ];
    let rt = runtime(root.path(), &messages);
    let original = rt.session_id();

    let earlier = rt.fork_session(Some(3)).unwrap();
    assert_eq!(&earlier.history[..4], &messages[..4]);
    assert_eq!(earlier.history.len(), 5);
    assert!(matches!(&earlier.history[4], Message::System(m) if m.text.contains("Re-read files")));
    assert_eq!(rt.history(), earlier.history);

    let store = rt.state().store.clone();
    let loaded = store.open(&earlier.session_id).unwrap();
    assert_eq!(loaded.messages(), earlier.history);
    assert_eq!(
        loaded.meta().parent_session_id.as_deref(),
        Some(original.as_str())
    );

    rt.resume_session(&original).unwrap();
    let at_latest_reply = rt.fork_session(Some(5)).unwrap();
    assert_eq!(at_latest_reply.history, messages);
    assert_eq!(store.open(&original).unwrap().messages(), messages);
}

#[tokio::test]
async fn latest_fork_is_durable_and_independent_of_parent_and_children() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(root.path(), &[user("first"), reply("done")]);
    let parent = rt.state().session.clone();
    rt.switch_session_model("mock::after", None).unwrap();
    parent
        .record_checkpoint(SessionCheckpoint {
            project_id: String::from("test").try_into().unwrap(),
            roots: Default::default(),
            id: "cp-1".into(),
            kind: CheckpointKind::Turn,
            turn_seq: 1,
            history_len: 0,
            tree_hash: None,
            label: "first".into(),
            prompt: Some("first".into()),
            created_at: chrono::Utc::now().to_rfc3339(),
        })
        .unwrap();
    assert_eq!(rt.list_checkpoints().len(), 1);
    let workers = rt.state().subagents.clone().unwrap();
    workers.whiteboard().append("main", "parent note").unwrap();
    workers
        .spawn("work".into(), None, "mock::after", None)
        .unwrap();
    let path = |id: &str| root.path().join("sessions").join(format!("{id}.jsonl"));
    let before = fs::read(path(parent.id())).unwrap();
    let file = rt.cwd().join("example");
    fs::write(&file, "later edit").unwrap();
    let fork = rt.fork_session(None).unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "later edit");
    assert_eq!(fs::read(path(parent.id())).unwrap(), before);
    assert_ne!(fork.session_id, parent.id());
    assert_eq!(fork.parent_session_id, parent.id());
    assert_eq!(fork.history, parent.messages());
    assert_eq!(fork.notice, format!("· Forked from {}", &parent.id()[..8]));
    assert!(!workers.has_running());
    assert!(rt.children().unwrap().is_empty());
    assert!(
        workers
            .whiteboard()
            .read(None, None)
            .unwrap()
            .content
            .is_empty()
    );
    assert!(rt.list_checkpoints().is_empty());
    let disk = fs::read_to_string(path(&fork.session_id)).unwrap();
    assert_eq!(disk.lines().count(), 3);
    let store = rt.state().store.clone();
    let loaded = store.open(&fork.session_id).unwrap();
    assert_eq!(loaded.meta().model, "mock::after");
    assert!(loaded.meta().subagent.is_none());
    assert_eq!(loaded.messages(), fork.history);
    rt.resume_session(parent.id()).unwrap();
    assert_eq!(
        workers.whiteboard().read(None, None).unwrap().content,
        "parent note"
    );
    rt.delete_session(parent.id()).unwrap();
    rt.resume_session(&fork.session_id).unwrap();
    assert_eq!(rt.history(), fork.history);
    rt.archive_session(&fork.session_id).unwrap();
    assert_eq!(
        rt.list_archived_sessions().unwrap()[0]
            .parent_session_id
            .as_deref(),
        Some(parent.id())
    );
}

#[tokio::test]
async fn invalid_or_busy_forks_leave_session_active() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(root.path(), &[user(WAKEUP)]);
    assert_eq!(
        rt.fork_session(None).unwrap_err(),
        "Cannot fork an empty session"
    );
    let parent = rt.state().session.clone();
    parent
        .append(&[
            Message::System(SystemMessage::text("rule")),
            user("first"),
            tool_call("c1"),
            Message::ToolResult(ToolResultMessage::text("c1", "exec_command", "ok", false)),
            Message::Assistant(AssistantMessage::default()),
        ])
        .unwrap();
    for index in [0, 1, 2, 3, 4, 5, 6, usize::MAX] {
        assert!(rt.fork_session(Some(index)).is_err());
    }
    let rt = rt.connect(|_| {});
    let turn = rt.send_prompt("busy".into(), vec![]).unwrap();
    assert_eq!(rt.fork_session(None).unwrap_err(), "A turn is running");
    assert_eq!(rt.session_id(), parent.id());
    assert_eq!(rt.list_sessions().unwrap().len(), 1);
    rt.interrupt(turn);
}

#[tokio::test]
async fn failed_activation_cleans_up_fork_file() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(root.path(), &[user("first"), reply("done")]);
    let turn = rt
        .core()
        .take_turn(TurnRequest::new("mock::before", "active"))
        .unwrap();
    {
        let mut state = rt.state();
        assert!(execute_fork(&mut state, &rt, None, None).is_err());
    }
    assert_eq!(rt.list_sessions().unwrap().len(), 1);
    rt.core().cancel_turn(turn);
}

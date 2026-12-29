use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::stream;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelEvent, ModelRequest,
    ModelStream, TextContent, TurnEventKind, TurnExitReason, UserMessage,
};
use serde_json::json;
use tokio::sync::Notify;

use crate::{
    Event, Runtime, RuntimeState,
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
};

struct DropNotify(Arc<Notify>);

impl Drop for DropNotify {
    fn drop(&mut self) {
        self.0.notify_waiters();
    }
}

struct GatedAdapter {
    started: Arc<Notify>,
    release: Arc<Notify>,
    dropped: Arc<Notify>,
}

impl ModelAdapter for GatedAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        let started = Arc::clone(&self.started);
        let release = Arc::clone(&self.release);
        let dropped = Arc::clone(&self.dropped);
        Box::pin(stream::once(async move {
            let _guard = DropNotify(dropped);
            started.notify_one();
            release.notified().await;
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "late".into(),
                })],
            }))
        }))
    }
}

struct QueueAdapter {
    replies: Mutex<Vec<String>>,
}

impl ModelAdapter for QueueAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let text = if request
            .system
            .as_deref()
            .is_some_and(|system| system.contains("single-line title"))
        {
            "Side conversation".into()
        } else {
            self.replies.lock().unwrap().remove(0)
        };
        Box::pin(stream::iter([
            Ok(ModelEvent::TextDelta(text.clone())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text })],
            })),
        ]))
    }
}

fn build_runtime(
    dir: &Path,
    adapter: impl ModelAdapter + 'static,
    existing: Option<&str>,
    config_toml: Option<&str>,
) -> (Arc<Runtime>, String, Arc<Mutex<Vec<Event>>>) {
    let cwd = dir.join("workspace");
    fs::create_dir_all(&cwd).unwrap();
    let store = SessionStore::new(dir.join("sessions"), dir.join("archive"));
    let session = Arc::new(match existing {
        Some(id) => store.open(id).unwrap(),
        None => store.create(
            &store.registry().resolve(&cwd).unwrap().project.id,
            "mock::m1",
        ),
    });
    let session_id = session.id().to_owned();
    let cfg_paths = if let Some(toml) = config_toml {
        let cfg_dir = dir.join("cfg");
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::write(cfg_dir.join("config.toml"), toml).unwrap();
        ConfigPaths {
            jarvix_home: Some(cfg_dir),
            models_dev_url: None,
        }
    } else {
        ConfigPaths::default()
    };
    let workspace = RuntimeState::new(
        store,
        cwd.clone(),
        Arc::clone(&session),
        AgentsTracker::new(cwd.clone(), AgentsDirs::default()),
        SkillsTracker::new(cwd.clone(), SkillsDirs::default()),
        ModelManager::load(&cwd, cfg_paths),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            cwd,
            dir.join("checkpoints"),
        ))),
    );
    let core = Core::new(adapter).with_session(session);
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&recorded);
    let runtime = Runtime::new(Arc::new(core), workspace).connect(move |event| {
        sink.lock().unwrap().push(event);
    });
    (runtime, session_id, recorded)
}

#[tokio::test]
async fn detached_btw_writer_cannot_resurrect_deleted_file_or_clobber_reopened_session() {
    let dir = tempfile::tempdir().unwrap();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let dropped = Arc::new(Notify::new());
    let (runtime, session_id, _) = build_runtime(
        dir.path(),
        GatedAdapter {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            dropped: Arc::clone(&dropped),
        },
        None,
        None,
    );

    runtime.open_btw().unwrap();
    let btw_file = dir.path().join("btw").join(format!("{session_id}.json"));
    let parent_file = dir
        .path()
        .join("sessions")
        .join(format!("{session_id}.jsonl"));
    assert!(btw_file.is_file());
    assert!(parent_file.is_file());

    runtime.send_btw_message("blocked".into(), vec![]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();

    runtime.new_session().unwrap();
    runtime.delete_session(&session_id).unwrap();
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), dropped.notified())
        .await
        .unwrap();
    tokio::task::yield_now().await;
    assert!(!btw_file.exists());
    assert!(!parent_file.exists());
}

#[tokio::test]
async fn corrupt_unsupported_and_mismatched_btw_files_are_refused_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let (runtime, session_id, _) = build_runtime(
        dir.path(),
        QueueAdapter {
            replies: Mutex::new(vec![]),
        },
        None,
        None,
    );
    let btw_dir = dir.path().join("btw");
    fs::create_dir_all(&btw_dir).unwrap();
    let btw_file = btw_dir.join(format!("{session_id}.json"));

    let cases = [
        b"{not json".to_vec(),
        serde_json::to_vec(&json!({
            "version": 99,
            "session_id": session_id,
            "model": "mock::m1",
            "prefix_len": 0,
            "messages": []
        }))
        .unwrap(),
        serde_json::to_vec(&json!({
            "version": 1,
            "session_id": "other-session",
            "model": "mock::m1",
            "prefix_len": 0,
            "messages": []
        }))
        .unwrap(),
    ];
    for bytes in cases {
        fs::write(&btw_file, &bytes).unwrap();
        assert!(runtime.open_btw().is_err());
        assert_eq!(fs::read(&btw_file).unwrap(), bytes);
    }
}

#[tokio::test]
async fn external_delete_prevents_stale_runtime_resurrection_and_delete_failure_preserves_parent() {
    let dir = tempfile::tempdir().unwrap();
    let (rt1, session_id, events1) = build_runtime(
        dir.path(),
        QueueAdapter {
            replies: Mutex::new(vec!["reply from rt1".into()]),
        },
        None,
        None,
    );
    rt1.open_btw().unwrap();
    let btw_file = dir.path().join("btw").join(format!("{session_id}.json"));
    let parent_file = dir
        .path()
        .join("sessions")
        .join(format!("{session_id}.jsonl"));
    assert!(btw_file.is_file());

    let (rt2, _, _) = build_runtime(
        dir.path(),
        QueueAdapter {
            replies: Mutex::new(vec![]),
        },
        Some(&session_id),
        None,
    );
    assert!(rt2.btw_snapshot().is_some());
    rt2.close_btw().unwrap();
    assert!(!btw_file.exists());

    rt1.send_btw_message("late write".into(), vec![]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if events1.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    Event::BtwTurn { event, .. }
                        if matches!(event.kind, TurnEventKind::Exited(TurnExitReason::Failed(_)))
                )
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!btw_file.exists());
    assert!(
        rt1.send_btw_message("second late write".into(), vec![])
            .is_err()
    );

    rt2.open_btw().unwrap();
    assert!(btw_file.is_file());
    rt1.close_btw().unwrap();
    assert!(btw_file.is_file());
    rt2.close_btw().unwrap();
    assert!(!btw_file.exists());

    fs::create_dir(&btw_file).unwrap();
    assert!(rt2.delete_session(&session_id).is_err());
    assert!(parent_file.is_file());

    fs::remove_dir(&btw_file).unwrap();
    rt2.delete_session(&session_id).unwrap();
    assert!(!parent_file.exists());
}

#[tokio::test]
async fn real_compaction_in_btw_keeps_display_messages_isolated_and_interrupt_all_detaches() {
    let dir = tempfile::tempdir().unwrap();
    let config = r#"
[providers.mock]
protocol = "openai"
base_url = "http://127.0.0.1:1/v1"
api_key = "k"

[providers.mock.models.m1]
context_window = 500
max_output_tokens = 100
"#;
    let long_main = "main context block ".repeat(120);
    let (runtime, session_id, events) = build_runtime(
        dir.path(),
        QueueAdapter {
            replies: Mutex::new(vec![
                "main done".into(),
                "compacted summary".into(),
                "btw answer after compact".into(),
            ]),
        },
        None,
        Some(config),
    );
    runtime.send_prompt(long_main, vec![]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    Event::Turn(e) if matches!(e.kind, TurnEventKind::Exited(TurnExitReason::Completed))
                )
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    runtime.open_btw().unwrap();
    runtime
        .send_btw_message("btw question".into(), vec![])
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if events.lock().unwrap().iter().any(|ev| {
                matches!(
                    ev,
                    Event::BtwTurn { event, .. }
                        if matches!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed))
                )
            }) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(events.lock().unwrap().iter().any(|ev| {
        matches!(
            ev,
            Event::BtwTurn { event, .. } if matches!(event.kind, TurnEventKind::Compacted(_))
        )
    }));

    runtime.interrupt_all();
    assert!(runtime.btw_snapshot().is_none());

    let (reopened, _, _) = build_runtime(
        dir.path(),
        QueueAdapter {
            replies: Mutex::new(vec![]),
        },
        Some(&session_id),
        Some(config),
    );
    let snapshot = reopened.btw_snapshot().unwrap();
    assert_eq!(snapshot.messages.len(), 2);
    assert!(matches!(
        &snapshot.messages[0],
        Message::User(user) if user.text_body() == "btw question"
    ));
    assert!(matches!(
        &snapshot.messages[1],
        Message::Assistant(assistant)
            if assistant.content.iter().any(|part| matches!(
                part,
                AssistantContent::Text(TextContent { text }) if text == "btw answer after compact"
            ))
    ));
    assert_eq!(reopened.history().len(), 2);
    assert!(matches!(
        &reopened.history()[0],
        Message::User(UserMessage { .. })
    ));
}

#[test]
fn display_history_excludes_blocked_calls_and_their_results_from_mixed_batches() {
    use jarvix_core::{ToolCallContent, ToolResultMessage};
    let call = |name: &str| {
        AssistantContent::ToolCall(ToolCallContent {
            call_id: name.into(),
            name: name.into(),
            arguments: json!({}),
        })
    };
    let reply = |content| Message::Assistant(AssistantMessage { content });
    let result =
        |name: &str| Message::ToolResult(ToolResultMessage::text(name, name, "done", false));
    let image = super::VIEW_IMAGE_TOOL;
    let messages = [
        reply(vec![call("blocked")]),
        result("blocked"),
        reply(vec![call(image), call("other")]),
        result(image),
        result("other"),
    ];
    let visible: Vec<_> = messages
        .iter()
        .filter_map(super::strip_blocked_tool_artifacts)
        .collect();
    assert_eq!(visible, [reply(vec![call(image)]), result(image)]);
}

#[test]
fn stale_close_preserves_newer_revision_and_compaction_only_replaces_model_history() {
    use jarvix_core::ConversationSession;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("parent.json");
    let writer = super::BtwSession::create(
        "parent".into(),
        path.clone(),
        "mock::m1".into(),
        None,
        0,
        vec![],
    )
    .unwrap();
    let reload = || {
        super::BtwSession::load(path.clone(), "parent")
            .unwrap()
            .unwrap()
    };
    let stale = reload();
    let conversation = [
        Message::User(UserMessage::text("one")),
        Message::User(UserMessage::text("two")),
    ];
    writer.append(&conversation);
    assert_eq!(writer.message_count(), 2);
    stale.append(&conversation);
    assert_eq!(stale.message_count(), 0);
    assert!(stale.check_writable().is_err());
    stale.close_and_delete().unwrap();
    assert_eq!(reload().messages(), conversation);

    writer.replace(vec![Message::User(UserMessage::text("summary"))]);
    let current = reload();
    assert_eq!(current.id(), Some("parent"));
    assert_eq!(current.messages(), writer.messages());
    assert_eq!(current.message_count(), 1);
    assert_eq!(current.display_messages(), conversation);
    current.retire();
    current.append(&conversation);
    assert_eq!(reload().message_count(), 1);
    let mut changed: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    changed["session_id"] = json!("other");
    fs::write(&path, changed.to_string()).unwrap();
    writer.append(&conversation);
    assert_eq!(writer.message_count(), 1);
    assert!(writer.check_writable().is_err());
    fs::write(&path, b"broken").unwrap();
    assert!(writer.close_and_delete().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"broken");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(writer.close_and_delete().is_err());
    fs::remove_dir(&path).unwrap();
    writer.close_and_delete().unwrap();
}

#[test]
fn btw_paths_require_a_single_session_identifier() {
    let dir = tempfile::tempdir().unwrap();
    for id in [" ", "a/b", "a\\b", "a..b"] {
        assert!(super::btw_file_path(dir.path(), id).is_err());
    }
    super::remove_file_checked(&dir.path().join("absent")).unwrap();
}

#[tokio::test]
async fn only_the_current_side_chat_can_interrupt_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let started = Arc::new(Notify::new());
    let (runtime, _, events) = build_runtime(
        dir.path(),
        GatedAdapter {
            started: started.clone(),
            release: Arc::new(Notify::new()),
            dropped: Arc::new(Notify::new()),
        },
        None,
        None,
    );
    let old = runtime.open_btw().unwrap().id;
    runtime.close_btw().unwrap();
    let current = runtime.open_btw().unwrap().id;
    assert_ne!(old, current);
    let turn = runtime.send_btw_message("hold".into(), vec![]).unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    assert!(
        matches!(events.lock().unwrap().first(), Some(Event::BtwTurn { btw_id, event }) if *btw_id == current && matches!(event.kind, TurnEventKind::Started))
    );
    assert!(!runtime.interrupt_btw(old, turn));
    assert!(!runtime.state().clear_btw_active_turn(old, turn));
    assert_eq!(runtime.btw_snapshot().unwrap().active_turn, Some(turn));
    assert!(runtime.interrupt_btw(current, turn));
    tokio::time::timeout(Duration::from_secs(2), async {
        while runtime.btw_snapshot().unwrap().active_turn.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!runtime.interrupt_btw(current, turn));
}

#[tokio::test]
async fn deleting_from_the_wrong_store_cannot_remove_the_side_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let (runtime, id, _) = build_runtime(
        dir.path(),
        QueueAdapter {
            replies: Mutex::default(),
        },
        None,
        None,
    );
    let side = dir.path().join("btw").join(format!("{id}.json"));
    runtime.open_btw().unwrap();
    assert!(runtime.delete_archived_session(&id).is_err());
    let lease = runtime
        .store()
        .registry()
        .project_lock(&runtime.project_id())
        .unwrap();
    assert!(runtime.delete_session(&id).is_err());
    assert!(runtime.btw_snapshot().is_some());
    assert!(runtime.archive_session(&id).unwrap());
    drop(lease);
    assert!(runtime.delete_session(&id).is_err());
    assert!(side.is_file());
    runtime.restore_session(&id).unwrap();
    runtime.resume_session(&id).unwrap();
    assert!(runtime.btw_snapshot().is_some());
    runtime.new_session().unwrap();
    assert!(!runtime.archive_session(&id).unwrap());
    runtime.open_btw().unwrap();
    runtime.delete_archived_session(&id).unwrap();
    assert!(runtime.btw_snapshot().is_some());
    assert!(!side.exists());
    assert!(runtime.restore_session(&id).is_err());
}

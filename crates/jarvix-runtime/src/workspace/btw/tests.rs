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
    Event, Runtime, Workspace,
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
    let store = SessionStore::new(dir.join("sessions"), dir.join("archive"));
    let session = Arc::new(match existing {
        Some(id) => store.open(id).unwrap(),
        None => store.create(dir, "mock::m1"),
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
    let workspace = Workspace::new(
        store,
        dir.to_owned(),
        Arc::clone(&session),
        AgentsTracker::new(dir.to_owned(), AgentsDirs::default()),
        SkillsTracker::new(dir.to_owned(), SkillsDirs::default()),
        ModelManager::load(dir, cfg_paths),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            dir.to_owned(),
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

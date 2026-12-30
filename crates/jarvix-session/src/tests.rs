use std::sync::{Arc, Mutex};

use jarvix_core::{
    AssistantContent, AssistantMessage, ConversationSession, GoalState, Message, TextContent,
    UserMessage,
};

use crate::{
    CheckpointKind, SESSION_VERSION, Session, SessionCheckpoint, SessionError, SessionMeta,
    SessionPersistence,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum PersistEvent {
    Materialize(String, usize),
    Append { total: usize, added: usize },
    Replace(usize),
    ModelChanged(String, usize),
    GoalChanged(Option<GoalState>),
    Checkpoint(String, CheckpointKind),
}

#[derive(Default)]
struct RecordingPersistence {
    events: Mutex<Vec<PersistEvent>>,
    replay_override: Mutex<Option<Vec<Message>>>,
    fail_next: Mutex<Option<String>>,
}

impl RecordingPersistence {
    fn events(&self) -> Vec<PersistEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl SessionPersistence for RecordingPersistence {
    fn ensure_materialized(&self, meta: &SessionMeta, messages: &[Message]) -> Result<(), String> {
        if let Some(err) = self.fail_next.lock().unwrap().take() {
            return Err(err);
        }
        self.events
            .lock()
            .unwrap()
            .push(PersistEvent::Materialize(meta.id.clone(), messages.len()));
        Ok(())
    }

    fn on_append(
        &self,
        _meta: &SessionMeta,
        all_messages: &[Message],
        appended: &[Message],
    ) -> Result<(), String> {
        if let Some(err) = self.fail_next.lock().unwrap().take() {
            return Err(err);
        }
        self.events.lock().unwrap().push(PersistEvent::Append {
            total: all_messages.len(),
            added: appended.len(),
        });
        Ok(())
    }

    fn on_replace(&self, _meta: &SessionMeta, messages: &[Message]) -> Result<(), String> {
        if let Some(err) = self.fail_next.lock().unwrap().take() {
            return Err(err);
        }
        self.events
            .lock()
            .unwrap()
            .push(PersistEvent::Replace(messages.len()));
        Ok(())
    }

    fn on_goal_changed(
        &self,
        _: &SessionMeta,
        _: &[Message],
        goal: Option<&GoalState>,
    ) -> Result<(), String> {
        if let Some(err) = self.fail_next.lock().unwrap().take() {
            return Err(err);
        }
        self.events
            .lock()
            .unwrap()
            .push(PersistEvent::GoalChanged(goal.cloned()));
        Ok(())
    }

    fn on_model_changed(&self, model: &str, history_len: usize) -> Result<(), String> {
        if let Some(err) = self.fail_next.lock().unwrap().take() {
            return Err(err);
        }
        self.events
            .lock()
            .unwrap()
            .push(PersistEvent::ModelChanged(model.into(), history_len));
        Ok(())
    }

    fn on_checkpoint(
        &self,
        _meta: &SessionMeta,
        checkpoint: &SessionCheckpoint,
    ) -> Result<(), String> {
        if let Some(err) = self.fail_next.lock().unwrap().take() {
            return Err(err);
        }
        self.events.lock().unwrap().push(PersistEvent::Checkpoint(
            checkpoint.id.clone(),
            checkpoint.kind,
        ));
        Ok(())
    }

    fn history_at_checkpoint(&self, _checkpoint_id: &str) -> Result<Option<Vec<Message>>, String> {
        Ok(self.replay_override.lock().unwrap().clone())
    }
}

#[test]
fn goal_updates_are_durable_before_publication_and_excluded_from_children() {
    let persistence = Arc::new(RecordingPersistence::default());
    let session = Session::new(sample_meta("main"), Some(persistence.clone()));
    let goal = GoalState::active("verify".into());
    session.set_goal(Some(goal.clone())).unwrap();
    *persistence.fail_next.lock().unwrap() = Some("disk full".into());
    assert_eq!(session.set_goal(None), Err("disk full".into()));
    assert_eq!(session.goal(), Some(goal.clone()));
    session.set_goal(None).unwrap();
    let mut child = sample_meta("child");
    child.subagent = Some(crate::SubagentSessionMeta {
        parent_session_id: "main".into(),
        agent_id: "sa-1".into(),
        ancestors: Vec::new(),
        name: None,
        reasoning_effort: None,
    });
    let child =
        Session::new(child, Some(persistence.clone())).with_restored_goal(Some(goal.clone()));
    child.set_goal(Some(goal.clone())).unwrap();
    assert_eq!(child.subagent().unwrap().agent_id, "sa-1");
    assert!(child.goal().is_none());
    assert_eq!(
        persistence.events(),
        [
            PersistEvent::GoalChanged(Some(goal)),
            PersistEvent::GoalChanged(None)
        ]
    );
}

#[test]
fn session_lineage_round_trips_and_legacy_headers_default_to_none() {
    let mut meta = sample_meta("fork");
    let legacy = serde_json::to_value(&meta).unwrap();
    assert_eq!(legacy["version"], SESSION_VERSION);
    assert!(legacy.get("parent_session_id").is_none());
    let restored: SessionMeta = serde_json::from_value(legacy).unwrap();
    assert_eq!(restored.parent_session_id, None);

    meta.parent_session_id = Some("parent".into());
    let header = serde_json::to_value(meta).unwrap();
    assert_eq!(header["parent_session_id"], "parent");
    assert!(header.get("subagent").is_none());
    let restored: SessionMeta = serde_json::from_value(header).unwrap();
    assert_eq!(restored.parent_session_id.as_deref(), Some("parent"));
}

fn sample_meta(id: &str) -> SessionMeta {
    SessionMeta {
        version: SESSION_VERSION,
        id: id.into(),
        project_id: String::from("test").try_into().unwrap(),
        model: "test-model".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        parent_session_id: None,
        title: None,
        title_source: None,
        subagent: None,
    }
}

#[test]
fn in_memory_session_holds_messages_and_checkpoints_without_persistence() {
    let session = Session::in_memory();
    assert!(!session.id().is_empty());
    assert!(session.messages().is_empty());

    let msg1 = Message::User(UserMessage::text("hello"));
    let msg2 = Message::Assistant(AssistantMessage {
        content: vec![AssistantContent::Text(TextContent { text: "hi".into() })],
    });
    session.push(msg1.clone()).unwrap();
    session.append(std::slice::from_ref(&msg2)).unwrap();
    assert_eq!(session.message_count(), 2);
    assert_eq!(ConversationSession::message_count(&session), 2);
    assert_eq!(session.messages(), vec![msg1.clone(), msg2.clone()]);
    assert_eq!(
        ConversationSession::messages(&session),
        vec![msg1.clone(), msg2]
    );

    session
        .begin_turn_checkpoint(SessionCheckpoint {
            project_id: String::from("test").try_into().unwrap(),
            roots: Default::default(),
            id: "cp-1".into(),
            kind: CheckpointKind::Turn,
            turn_seq: 1,
            history_len: 1,
            tree_hash: Some("tree-a".into()),
            label: "hello".into(),
            prompt: Some("hello".into()),
            created_at: "2026-01-01T00:00:01Z".into(),
        })
        .unwrap();
    session
        .record_checkpoint(SessionCheckpoint {
            project_id: String::from("test").try_into().unwrap(),
            roots: Default::default(),
            id: "cp-2".into(),
            kind: CheckpointKind::Step,
            turn_seq: 1,
            history_len: 2,
            tree_hash: Some("tree-b".into()),
            label: "step".into(),
            prompt: None,
            created_at: "2026-01-01T00:00:02Z".into(),
        })
        .unwrap();
    assert_eq!(session.checkpoints().len(), 2);
    assert_eq!(session.find_checkpoint("cp-1").unwrap().id, "cp-1");
    assert_eq!(session.find_checkpoint("cp-2").unwrap().id, "cp-2");
    assert!(session.find_checkpoint("missing").is_none());
    assert_eq!(session.next_turn_seq(), 2);
    assert_eq!(session.last_tree_hash().as_deref(), Some("tree-b"));
    assert_eq!(session.history_at_checkpoint("cp-1").unwrap(), vec![msg1]);
    assert_eq!(
        session.history_at_checkpoint("missing"),
        Err(SessionError::CheckpointNotFound("missing".into()))
    );

    let replaced = vec![Message::User(UserMessage::text("fresh"))];
    ConversationSession::replace(&session, replaced.clone());
    assert_eq!(session.messages(), replaced);
}

#[test]
fn session_delegates_writes_checkpoints_and_replay_to_persistence() {
    let sink = Arc::new(RecordingPersistence::default());
    let session = Session::new(
        sample_meta("sess-1"),
        Some(Arc::clone(&sink) as Arc<dyn SessionPersistence>),
    );
    assert_eq!(session.model(), "test-model");
    assert_eq!(ConversationSession::id(&session), Some("sess-1"));
    assert_eq!(session.take_active_turn_seq(), None);
    let debug = format!("{session:?}");
    assert!(debug.contains("sess-1") && debug.contains("has_persistence: true"));

    session.append(&[]).unwrap();
    assert!(sink.events().is_empty());

    let m1 = Message::User(UserMessage::text("first"));
    let m2 = Message::User(UserMessage::text("second"));
    ConversationSession::append(&session, std::slice::from_ref(&m1));
    session
        .begin_turn_checkpoint(SessionCheckpoint {
            project_id: String::from("test").try_into().unwrap(),
            roots: Default::default(),
            id: "cp-turn".into(),
            kind: CheckpointKind::Turn,
            turn_seq: 1,
            history_len: 1,
            tree_hash: Some("t1".into()),
            label: "first".into(),
            prompt: None,
            created_at: "2026-01-01T00:00:01Z".into(),
        })
        .unwrap();
    ConversationSession::append(&session, std::slice::from_ref(&m2));
    ConversationSession::on_step_completed(
        &session,
        "  step   ok ",
        2,
        Some(&jarvix_core::StepSnapshot {
            tree_hash: "t2".into(),
            project_id: session.meta().project_id,
            roots: Default::default(),
        }),
    );
    assert_eq!(session.checkpoints().last().unwrap().label, "step ok");
    assert_eq!(session.take_active_turn_seq(), Some(1));
    assert_eq!(session.take_active_turn_seq(), None);
    ConversationSession::on_step_completed(
        &session,
        "ignored without active turn",
        2,
        Some(&jarvix_core::StepSnapshot {
            tree_hash: "t3".into(),
            project_id: session.meta().project_id,
            roots: Default::default(),
        }),
    );
    ConversationSession::replace(&session, vec![m1.clone()]);

    let events = sink.events();
    assert_eq!(events.len(), 5);
    assert_eq!(events[0], PersistEvent::Append { total: 1, added: 1 });
    assert_eq!(
        events[1],
        PersistEvent::Checkpoint("cp-turn".into(), CheckpointKind::Turn)
    );
    assert_eq!(events[2], PersistEvent::Append { total: 2, added: 1 });
    assert!(matches!(
        events[3],
        PersistEvent::Checkpoint(_, CheckpointKind::Step)
    ));
    assert_eq!(events[4], PersistEvent::Replace(1));

    *sink.replay_override.lock().unwrap() = Some(vec![m1.clone(), m2.clone()]);
    assert_eq!(
        session.history_at_checkpoint("cp-turn").unwrap(),
        vec![m1.clone(), m2]
    );

    *sink.fail_next.lock().unwrap() = Some("disk full".into());
    assert_eq!(
        session.push(Message::User(UserMessage::text("x"))),
        Err(SessionError::Persistence("disk full".into()))
    );

    let restored = Session::restore(
        sample_meta("sess-2"),
        vec![m1.clone()],
        Vec::new(),
        Some(Arc::clone(&sink) as Arc<dyn SessionPersistence>),
    );
    assert_eq!(restored.messages(), vec![m1]);
    assert_eq!(sink.events().len(), 5);
}

#[test]
fn checkpoint_kind_roundtrips_labels() {
    for (kind, raw, tag) in [
        (CheckpointKind::Turn, "turn", "[turn]"),
        (CheckpointKind::Step, "step", "[step]"),
        (CheckpointKind::Backup, "backup", "[backup]"),
    ] {
        assert_eq!(kind.as_str(), raw);
        assert_eq!(CheckpointKind::parse(raw), Some(kind));
        assert_eq!(kind.tag(), tag);
    }
    assert_eq!(CheckpointKind::parse("unknown"), None);
}

#[test]
fn model_switch_commits_once_and_can_retry_after_persistence_failure() {
    let sink = Arc::new(RecordingPersistence::default());
    let session = Session::new(sample_meta("session"), Some(sink.clone()));
    *sink.fail_next.lock().unwrap() = Some("disk full".into());
    assert_eq!(
        session.switch_model("other"),
        Err(SessionError::Persistence("disk full".into()))
    );
    assert_eq!(session.model(), "test-model");
    session.switch_model("other").unwrap();
    session.switch_model("other").unwrap();
    assert_eq!(session.model(), "other");
    assert_eq!(session.meta().model, "test-model");
    assert_eq!(
        sink.events(),
        [PersistEvent::ModelChanged("other".into(), 0)]
    );
}

#[test]
fn fork_title_capture_starts_at_the_first_local_turn_and_syncs_only_its_own_title() {
    let persistence = Arc::new(RecordingPersistence::default());
    let mut meta = sample_meta("branch");
    meta.parent_session_id = Some("parent".into());
    let turn = [
        Message::User(UserMessage::text("prompt")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "reply".into(),
            })],
        }),
    ];
    let checkpoint = SessionCheckpoint {
        id: "first".into(),
        kind: CheckpointKind::Turn,
        turn_seq: 1,
        history_len: turn.len(),
        tree_hash: None,
        project_id: meta.project_id.clone(),
        roots: Default::default(),
        label: "first".into(),
        prompt: None,
        created_at: meta.created_at.clone(),
    };
    let session = Session::restore(
        meta.clone(),
        turn.to_vec(),
        vec![checkpoint],
        Some(persistence.clone()),
    );
    assert!(session.title_context().is_none());
    *persistence.fail_next.lock().unwrap() = Some("disk full".into());
    assert_eq!(
        session.ensure_persisted(),
        Err(SessionError::Persistence("disk full".into()))
    );
    session.ensure_persisted().unwrap();
    assert_eq!(
        persistence.events(),
        [PersistEvent::Materialize("branch".into(), 2)]
    );
    session.capture_title_turn();
    session.append(&turn).unwrap();
    assert!(session.take_title_turn().unwrap().has_user_input());
    assert!(session.take_title_turn().is_none());
    assert!(session.title_context().unwrap().has_user_input());
    meta.title = Some("Branch title".into());
    meta.title_source = Some(crate::TitleSource::Auto);
    session.sync_title(&meta);
    session.sync_title(&sample_meta("parent"));
    assert_eq!(session.meta(), meta);
}

#[test]
fn titles_are_optional_in_version_one_headers() {
    let mut meta = sample_meta("session");
    let legacy = serde_json::to_value(&meta).unwrap();
    assert_eq!(legacy["version"], SESSION_VERSION);
    assert!(legacy.get("title").is_none() && legacy.get("title_source").is_none());
    assert_eq!(serde_json::from_value::<SessionMeta>(legacy).unwrap(), meta);
    for source in [crate::TitleSource::Auto, crate::TitleSource::Manual] {
        meta.title = Some("Refactor parser".into());
        meta.title_source = Some(source);
        let json = serde_json::to_string(&meta).unwrap();
        assert_eq!(serde_json::from_str::<SessionMeta>(&json).unwrap(), meta);
    }
}

#[test]
fn owned_appends_preserve_existing_snapshots_and_publish_all_new_messages() {
    let session = Session::in_memory();
    let first = Message::User(UserMessage::text("one"));
    session.push(first.clone()).unwrap();
    let conversation: &dyn ConversationSession = &session;
    let snapshot = conversation.message_snapshot();
    let second = Message::User(UserMessage::text("two"));
    conversation.append_owned(vec![second.clone()]);
    assert_eq!(snapshot.as_slice(), std::slice::from_ref(&first));
    assert_eq!(conversation.messages(), [first, second]);
    assert_eq!(conversation.message_count(), 2);
}

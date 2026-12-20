use std::{fs, path::PathBuf, thread, time::Duration};

use chrono::Utc;
use jarvix_core::{
    AssistantContent, AssistantMessage, ConversationSession, ImageContent, Message, SystemMessage,
    TextContent, ToolCallContent, ToolResultMessage, UserMessage,
};
use jarvix_session::{CheckpointKind, SessionCheckpoint, SessionError, SessionMeta};
use serde_json::json;
use tempfile::tempdir;

use super::{SessionStore, SessionStoreError, resolve_store_base};

#[test]
fn writes_meta_header_on_first_line_and_appends_messages_lazily() {
    let dir = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let session = store.create(workspace.path(), "deepseek::deepseek-flash");
    let path = dir.path().join(format!("{}.jsonl", session.id()));

    session.append(&[]).unwrap();
    session
        .push(Message::System(SystemMessage::text("pre-turn rule")))
        .unwrap();
    assert!(!path.exists());
    assert_eq!(session.messages().len(), 1);

    let first_turn = vec![
        Message::User(UserMessage::text("hello")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: "hi".into() })],
        }),
    ];
    session.append(&first_turn).unwrap();
    assert!(path.exists());

    let content = fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 4);
    let header: SessionMeta = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(header.version, 1);
    assert_eq!(header.id, session.id());
    assert_eq!(header.model, "deepseek::deepseek-flash");
    assert_eq!(
        serde_json::from_str::<Message>(lines[1]).unwrap(),
        Message::System(SystemMessage::text("pre-turn rule"))
    );
    assert_eq!(
        serde_json::from_str::<Message>(lines[2]).unwrap(),
        first_turn[0]
    );
    assert_eq!(
        serde_json::from_str::<Message>(lines[3]).unwrap(),
        first_turn[1]
    );

    session
        .append(&[
            Message::System(SystemMessage::text("rule")),
            Message::User(UserMessage::text("second")),
        ])
        .unwrap();

    let updated = fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = updated.lines().collect();
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[0], content.lines().next().unwrap());

    let reopened = store.open(&session.id()[..8]).unwrap();
    assert_eq!(reopened.id(), session.id());
    assert_eq!(reopened.model(), "deepseek::deepseek-flash");
    assert_eq!(reopened.messages(), session.messages());
}

#[test]
fn recovers_a_truncated_utf8_record_and_repairs_it_only_on_append() {
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let session = store.create(dir.path(), "mock");
    let path = dir.path().join(format!("{}.jsonl", session.id()));
    session
        .push(Message::User(UserMessage::text("原文")))
        .unwrap();
    let original = fs::read(&path).unwrap();
    let mut broken = original.clone();
    broken.extend_from_slice(
        b"{\"role\":\"replace\",\"messages\":[{\"role\":\"user\",\"content\":\"\xe4\xb8",
    );
    fs::write(&path, &broken).unwrap();

    let first = store.open_latest_for_workspace(dir.path()).unwrap();
    let second = store.open(session.id()).unwrap();
    assert_eq!(first.messages(), session.messages());
    assert!(matches!(
        first.history_at_checkpoint("missing"),
        Err(SessionError::CheckpointNotFound(_))
    ));
    assert_eq!(fs::read(&path).unwrap(), broken);

    let followup = Message::User(UserMessage::text("继续"));
    let last = Message::User(UserMessage::text("下一条"));
    first.push(followup.clone()).unwrap();
    second.push(last.clone()).unwrap();
    let saved = fs::read(&path).unwrap();
    assert!(saved.starts_with(&original));
    let mut expected = session.messages();
    expected.extend([followup, last]);
    assert_eq!(store.open(session.id()).unwrap().messages(), expected);
}

#[test]
fn archive_keeps_complete_unterminated_records_and_removes_only_truncated_ones() {
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let session = store.create(dir.path(), "mock");
    let path = dir.path().join(format!("{}.jsonl", session.id()));
    session
        .push(Message::User(UserMessage::text("keep")))
        .unwrap();
    let original = fs::read_to_string(&path).unwrap();
    for content in [
        original.trim_end().to_owned(),
        format!("{original}{{\"role\":\"checkpoint\""),
    ] {
        fs::write(&path, content).unwrap();
        assert_eq!(
            store.open(session.id()).unwrap().messages(),
            session.messages()
        );
        store.archive(session.id()).unwrap();
        let archived = store.list_archived_for_workspace(dir.path()).unwrap();
        assert_eq!(archived[0].preview, "keep");
        store.restore(session.id()).unwrap();
        assert!(fs::read_to_string(&path).unwrap().starts_with(&original));
        assert_eq!(
            store.open(session.id()).unwrap().messages(),
            session.messages()
        );
    }
}

#[test]
fn rejects_corrupt_headers_terminated_records_and_unknown_record_types() {
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let session = store.create(dir.path(), "mock");
    let path = dir.path().join(format!("{}.jsonl", session.id()));
    session
        .push(Message::User(UserMessage::text("keep")))
        .unwrap();
    let original = fs::read_to_string(&path).unwrap();
    for content in [
        "{\"version\":".to_owned(),
        format!("{original}{{\n"),
        format!("{original}{{\n{}", original.lines().nth(1).unwrap()),
        format!("{original}{{\"role\":\"unknown\"}}"),
    ] {
        fs::write(&path, &content).unwrap();
        assert!(matches!(
            store.open(session.id()),
            Err(SessionStoreError::InvalidFile { .. })
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }
}

#[test]
fn lists_and_opens_latest_sessions_scoped_to_workspace() {
    let dir = tempdir().unwrap();
    let ws_a = tempdir().unwrap();
    let ws_b = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));

    let older = store.create(ws_a.path(), "model-a");
    older
        .push(Message::User(UserMessage::text("older prompt\nline 2")))
        .unwrap();

    thread::sleep(Duration::from_millis(20));

    let other_ws = store.create(ws_b.path(), "model-b");
    other_ws
        .push(Message::User(UserMessage::text("other workspace")))
        .unwrap();

    thread::sleep(Duration::from_millis(20));

    let newer = store.create(ws_a.path(), "model-a");
    newer
        .append(&[
            Message::User(UserMessage::text("first")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
            }),
            Message::User(UserMessage::text("second")),
        ])
        .unwrap();

    fs::write(dir.path().join("broken.jsonl"), "not-json\n").unwrap();

    let listed = store.list_for_workspace(ws_a.path()).unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, newer.id());
    assert_eq!(listed[0].preview, "first");
    assert_eq!(listed[1].id, older.id());
    assert_eq!(listed[1].preview, "older prompt line 2");

    let latest = store.open_latest_for_workspace(ws_a.path()).unwrap();
    assert_eq!(latest.id(), newer.id());
    assert_eq!(latest.messages().len(), 3);

    let path = dir.path().join(format!("{}.jsonl", newer.id()));
    let mut contents = fs::read_to_string(&path).unwrap();
    contents.push_str("not-json\n");
    fs::write(path, contents).unwrap();
    assert_eq!(
        store.list_for_workspace(ws_a.path()).unwrap()[0].preview,
        "first"
    );
    assert!(matches!(
        store.open_latest_for_workspace(ws_a.path()),
        Err(SessionStoreError::InvalidFile { .. })
    ));
}

#[test]
fn rejects_unknown_ambiguous_traversal_and_unsupported_version_sessions() {
    let dir = tempdir().unwrap();
    let empty_ws = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));

    assert!(matches!(
        store.open_latest_for_workspace(empty_ws.path()),
        Err(SessionStoreError::NoWorkspaceSessions)
    ));
    let outside = dir.path().parent().unwrap().join("escape-check.jsonl");
    let nested = dir.path().join("sub");
    fs::create_dir_all(&nested).unwrap();
    let nested_file = nested.join("inside.jsonl");
    let valid_meta = SessionMeta {
        version: 1,
        id: "inside".into(),
        cwd: empty_ws.path().display().to_string(),
        model: "m".into(),
        created_at: "2026-12-11T00:00:00Z".into(),
        subagent: None,
    };
    let meta_line = format!("{}\n", serde_json::to_string(&valid_meta).unwrap());
    fs::write(&outside, &meta_line).unwrap();
    fs::write(&nested_file, &meta_line).unwrap();
    for bad in [
        "",
        "   ",
        "../escape-check",
        "sub/inside",
        "sub\\inside",
        "..",
        "missing",
    ] {
        assert!(
            matches!(store.open(bad), Err(SessionStoreError::NotFound(_))),
            "expected NotFound for {bad:?}"
        );
    }
    let _ = fs::remove_file(&outside);

    let meta_a = SessionMeta {
        version: 1,
        id: "aaaa1111".into(),
        cwd: empty_ws.path().display().to_string(),
        model: "m".into(),
        created_at: "2026-12-11T00:00:00Z".into(),
        subagent: None,
    };
    let meta_b = SessionMeta {
        id: "aaaa2222".into(),
        ..meta_a.clone()
    };
    let meta_v2 = SessionMeta {
        version: 2,
        id: "bbbb1111".into(),
        ..meta_a.clone()
    };
    fs::write(
        dir.path().join("aaaa1111.jsonl"),
        format!("{}\n", serde_json::to_string(&meta_a).unwrap()),
    )
    .unwrap();
    fs::write(
        dir.path().join("aaaa2222.jsonl"),
        format!("{}\n", serde_json::to_string(&meta_b).unwrap()),
    )
    .unwrap();
    fs::write(
        dir.path().join("bbbb1111.jsonl"),
        format!("{}\n", serde_json::to_string(&meta_v2).unwrap()),
    )
    .unwrap();

    assert!(matches!(
        store.open("aaaa"),
        Err(SessionStoreError::AmbiguousId(_))
    ));
    assert!(matches!(
        store.open("bbbb1111"),
        Err(SessionStoreError::UnsupportedVersion(2))
    ));
}

#[test]
fn replace_record_appends_to_jsonl_preserves_preview_and_replays_legacy_records() {
    let dir = tempdir().unwrap();
    let ws = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let session = store.create(ws.path(), "deepseek::deepseek-chat");

    let initial = vec![
        Message::User(UserMessage::text("Original opening goal")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "First reply".into(),
            })],
        }),
        Message::User(UserMessage::text("Second prompt")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Second reply".into(),
            })],
        }),
    ];
    session.append(&initial).unwrap();

    let compacted = vec![
        Message::System(SystemMessage::text(
            "<compaction_summary>\nHandoff summary\n</compaction_summary>",
        )),
        Message::User(UserMessage::text("Second prompt")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Second reply".into(),
            })],
        }),
    ];
    session.replace(compacted.clone()).unwrap();

    session
        .push(Message::User(UserMessage::text("Third prompt")))
        .unwrap();
    let mut after_followup = compacted;
    after_followup.push(Message::User(UserMessage::text("Third prompt")));

    let raw = fs::read_to_string(dir.path().join(format!("{}.jsonl", session.id()))).unwrap();
    assert!(raw.contains("Original opening goal"));
    assert!(raw.contains("\"role\":\"replace\""));
    assert!(raw.contains("Third prompt"));

    let reopened = store.open(session.id()).unwrap();
    assert_eq!(reopened.messages(), after_followup);

    let summaries = store.list_for_workspace(ws.path()).unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].preview, "Original opening goal");

    let replaced_only = store.create(ws.path(), "deepseek::deepseek-chat");
    replaced_only
        .replace(vec![
            Message::System(SystemMessage::text(
                "<compaction_summary>\nSum\n</compaction_summary>",
            )),
            Message::User(UserMessage::text("   ")),
            Message::User(UserMessage::text("  First   compacted\n   line  ")),
        ])
        .unwrap();
    let all = store.list_for_workspace(ws.path()).unwrap();
    let replace_summary = all
        .iter()
        .find(|item| item.id == replaced_only.id())
        .unwrap();
    assert_eq!(replace_summary.preview, "First compacted line");

    let legacy_meta = SessionMeta {
        version: 1,
        id: "legacy-1".into(),
        cwd: ws.path().display().to_string(),
        model: "m".into(),
        created_at: "2026-12-11T00:00:00Z".into(),
        subagent: None,
    };
    let legacy_lines = [
        serde_json::to_string(&legacy_meta).unwrap(),
        serde_json::to_string(&Message::User(UserMessage::text("old goal"))).unwrap(),
        json!({
            "role": "compaction",
            "kind": "summary",
            "messages": [Message::User(UserMessage::text("after compact"))]
        })
        .to_string(),
        json!({
            "role": "rewind",
            "messages": [Message::User(UserMessage::text("after rewind"))]
        })
        .to_string(),
    ]
    .join("\n");
    fs::write(
        dir.path().join("legacy-1.jsonl"),
        format!("{legacy_lines}\n"),
    )
    .unwrap();
    let legacy = store.open("legacy-1").unwrap();
    assert_eq!(
        legacy.messages(),
        vec![Message::User(UserMessage::text("after rewind"))]
    );
}

#[test]
fn checkpoints_and_rewinds_persist_interleaved_and_replay_across_replace_and_backup() {
    let dir = tempdir().unwrap();
    let ws = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let session = store.create(ws.path(), "mock::m1");
    let path = dir.path().join(format!("{}.jsonl", session.id()));

    session.switch_model("mock::m2").unwrap();
    let initial_sys = Message::System(SystemMessage::text("agents policy"));
    session.push(initial_sys.clone()).unwrap();
    let cp_turn1 = SessionCheckpoint {
        id: "cp-t1".into(),
        kind: CheckpointKind::Turn,
        turn_seq: session.next_turn_seq(),
        history_len: 1,
        tree_hash: Some("tree-t1".into()),
        label: "edit app".into(),
        prompt: Some("edit app".into()),
        created_at: Utc::now().to_rfc3339(),
    };
    session.begin_turn_checkpoint(cp_turn1).unwrap();
    session.switch_model("mock::m3").unwrap();
    assert!(!path.exists());

    let mem_session = store.create(ws.path(), "mock::m1");
    mem_session.push(initial_sys.clone()).unwrap();
    mem_session
        .record_checkpoint(SessionCheckpoint {
            id: "cp-pending-2".into(),
            kind: CheckpointKind::Step,
            turn_seq: 1,
            history_len: 0,
            tree_hash: None,
            label: "pending".into(),
            prompt: None,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
    mem_session
        .record_checkpoint(SessionCheckpoint {
            id: "cp-pending-3".into(),
            kind: CheckpointKind::Step,
            turn_seq: 1,
            history_len: 1,
            tree_hash: None,
            label: "pending-3".into(),
            prompt: None,
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
    assert_eq!(
        mem_session.history_at_checkpoint("cp-pending-3").unwrap(),
        vec![initial_sys.clone()]
    );
    assert_eq!(
        mem_session.history_at_checkpoint("cp-pending-2").unwrap(),
        Vec::<Message>::new()
    );

    let step1_added = vec![
        Message::User(UserMessage::text("edit app")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "c1".into(),
                name: "apply_patch".into(),
                arguments: json!({"patch": "..."}),
            })],
        }),
        Message::ToolResult(ToolResultMessage::text("c1", "apply_patch", "ok", false)),
    ];
    ConversationSession::append(&session, &step1_added);
    assert!(path.exists());
    let step1_history = session.messages();

    ConversationSession::on_step_completed(
        &session,
        "apply_patch:   1 file",
        step1_history.len(),
        Some("tree-s1"),
    );
    let step1_cp = session.checkpoints().pop().unwrap();
    assert_eq!(step1_cp.kind, CheckpointKind::Step);
    assert_eq!(step1_cp.turn_seq, 1);
    assert_eq!(step1_cp.label, "apply_patch: 1 file");
    assert_eq!(session.last_tree_hash().as_deref(), Some("tree-s1"));
    assert_eq!(session.take_active_turn_seq(), Some(1));

    ConversationSession::append(
        &session,
        &[Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "edited app".into(),
            })],
        })],
    );

    let compacted = vec![
        initial_sys.clone(),
        Message::System(SystemMessage::text(
            "<compaction_summary>\nsum\n</compaction_summary>",
        )),
    ];
    session.replace(compacted.clone()).unwrap();

    assert_eq!(
        session.history_at_checkpoint("cp-t1").unwrap(),
        vec![initial_sys.clone()]
    );
    assert_eq!(
        session.history_at_checkpoint(&step1_cp.id).unwrap(),
        step1_history
    );

    let cp_backup = SessionCheckpoint {
        id: "cp-bak".into(),
        kind: CheckpointKind::Backup,
        turn_seq: session.next_turn_seq(),
        history_len: compacted.len(),
        tree_hash: Some("tree-bak".into()),
        label: "Before rewind to edit app".into(),
        prompt: None,
        created_at: Utc::now().to_rfc3339(),
    };
    session.record_checkpoint(cp_backup).unwrap();
    ConversationSession::replace(&session, vec![initial_sys.clone()]);

    assert_eq!(session.history_at_checkpoint("cp-bak").unwrap(), compacted);

    let reopened = store.open(session.id()).unwrap();
    assert_eq!(reopened.messages(), vec![initial_sys]);
    assert_eq!(reopened.checkpoints().len(), 3);
    assert_eq!(reopened.model(), "mock::m3");
    assert_eq!(reopened.next_turn_seq(), 3);
}

#[test]
fn deletion_removes_only_matching_children_and_prevents_late_writes() {
    let home = tempdir().unwrap();
    let sessions = home.path().join("sessions");
    let store = SessionStore::new(sessions.clone(), home.path().join("archive"));
    let parent = store.create(home.path(), "mock");
    parent
        .push(Message::User(UserMessage::text("main")))
        .unwrap();
    let first = store
        .create_subagent(home.path(), "mock", parent.id(), "sa-1", None)
        .unwrap();
    let second = store
        .create_subagent(home.path(), "mock", parent.id(), "sa-12", None)
        .unwrap();
    let child_path = |id: &str| sessions.join(format!("{id}.jsonl"));
    let second_path = child_path(second.id());
    let header = fs::read_to_string(&second_path).unwrap();
    fs::write(&second_path, format!("{header}truncated message")).unwrap();
    let unrelated = sessions.join(format!("{}--sa-2.jsonl", parent.id()));
    fs::copy(child_path(parent.id()), &unrelated).unwrap();

    assert!(matches!(
        store.delete_archived(parent.id()),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(child_path(first.id()).is_file());
    store.delete_active(parent.id()).unwrap();
    assert!(
        first
            .push(Message::User(UserMessage::text("late")))
            .is_err()
    );
    assert!(second.replace(Vec::new()).is_err());
    assert!(!child_path(first.id()).exists());
    assert!(!second_path.exists());
    assert!(unrelated.is_file());
}

#[test]
fn session_ids_are_case_sensitive_on_disk() {
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let mut meta = store.create(dir.path(), "mock::test").meta().clone();
    meta.id = "abcdef12-3456-4789-8abc-def012345678".into();
    let id = &meta.id;
    let other = id.to_ascii_uppercase();
    let path = dir.path().join(format!("{id}.jsonl"));
    fs::write(path, serde_json::to_vec(&meta).unwrap()).unwrap();

    assert!(matches!(
        store.open(&other),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(store.open(&other[..8]).is_err());
    assert!(store.archive(&other).is_err());
    assert!(store.delete_active(&other).is_err());
    assert_eq!(store.open(&id[..8]).unwrap().id(), id);

    store.archive(id).unwrap();
    assert!(store.restore(&other).is_err());
    assert!(store.delete_archived(&other).is_err());
    store.restore(id).unwrap();
    assert_eq!(store.open(id).unwrap().id(), id);
}

#[test]
fn archive_conflict_preserves_both_files() {
    let home = tempdir().unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let session = store.create(home.path(), "mock");
    session
        .push(Message::User(UserMessage::text("active")))
        .unwrap();
    let name = format!("{}.jsonl", session.id());
    let src = store.dir.join(&name);
    let dst = store.archive_dir.join(name);
    let original = fs::read(&src).unwrap();
    fs::create_dir_all(&store.archive_dir).unwrap();
    fs::write(&dst, b"occupied").unwrap();

    assert!(matches!(
        store.archive(session.id()),
        Err(SessionStoreError::AlreadyExists(id)) if id == session.id()
    ));
    assert_eq!(fs::read(src).unwrap(), original);
    assert_eq!(fs::read(dst).unwrap(), b"occupied");
}

#[test]
fn concurrent_archives_append_only_one_archive_record() {
    let home = tempdir().unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let session = store.create(home.path(), "mock");
    session
        .push(Message::User(UserMessage::text("active")))
        .unwrap();
    let id = session.id();
    let barrier = std::sync::Barrier::new(2);
    let archive = || {
        barrier.wait();
        store.archive(id)
    };
    let results = thread::scope(|scope| {
        let other = scope.spawn(archive);
        [archive(), other.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(matches!(
        results.into_iter().find_map(Result::err),
        Some(SessionStoreError::NotFound(missing)) if missing == id
    ));
    let archived = fs::read_to_string(store.archive_dir.join(format!("{id}.jsonl"))).unwrap();
    assert_eq!(archived.matches(r#""role":"archive""#).count(), 1);
}

#[test]
fn archive_restore_ordering_and_delete_preserve_history_and_reject_direct_open() {
    let dir = tempdir().unwrap();
    let ws_a = tempdir().unwrap();
    let ws_b = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));

    assert!(
        store
            .list_archived_for_workspace(ws_a.path())
            .unwrap()
            .is_empty()
    );

    let s1 = store.create(ws_a.path(), "mock::m1");
    let cp = SessionCheckpoint {
        id: "cp-1".into(),
        kind: CheckpointKind::Turn,
        turn_seq: 1,
        history_len: 0,
        tree_hash: Some("tree-1".into()),
        label: "first task".into(),
        prompt: Some("first task".into()),
        created_at: Utc::now().to_rfc3339(),
    };
    s1.record_checkpoint(cp).unwrap();
    s1.push(Message::User(UserMessage::text("first task")))
        .unwrap();

    let s2 = store.create(ws_a.path(), "mock::m1");
    s2.push(Message::User(UserMessage::text("second task")))
        .unwrap();

    let s_other = store.create(ws_b.path(), "mock::m1");
    s_other
        .push(Message::User(UserMessage::text("other ws task")))
        .unwrap();

    let t1 = store.archive(s1.id()).unwrap();
    thread::sleep(Duration::from_millis(15));
    let t2 = store.archive(s2.id()).unwrap();
    assert!(t2 > t1);
    store.archive(s_other.id()).unwrap();

    assert!(store.list_for_workspace(ws_a.path()).unwrap().is_empty());
    let archived = store.list_archived_for_workspace(ws_a.path()).unwrap();
    assert_eq!(archived.len(), 2);
    assert_eq!(archived[0].id, s2.id());
    assert_eq!(archived[0].preview, "second task");
    assert_eq!(archived[1].id, s1.id());
    assert_eq!(archived[1].preview, "first task");
    assert!(archived[0].archived_at >= archived[1].archived_at);

    assert!(matches!(
        store.open(s1.id()),
        Err(SessionStoreError::Archived(ref id)) if id == s1.id()
    ));
    assert!(matches!(
        store.open(&s1.id()[..8]),
        Err(SessionStoreError::Archived(ref id)) if id == s1.id()
    ));

    store.restore(s1.id()).unwrap();
    let active = store.list_for_workspace(ws_a.path()).unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, s1.id());
    assert_eq!(active[0].preview, "first task");

    let reopened = store.open(s1.id()).unwrap();
    assert_eq!(reopened.messages().len(), 1);
    assert_eq!(reopened.checkpoints().len(), 1);
    assert!(reopened.history_at_checkpoint("cp-1").unwrap().is_empty());

    thread::sleep(Duration::from_millis(15));
    let t3 = store.archive(s1.id()).unwrap();
    assert!(t3 > t2);
    let reordered = store.list_archived_for_workspace(ws_a.path()).unwrap();
    assert_eq!(reordered.len(), 2);
    assert_eq!(reordered[0].id, s1.id());
    assert_eq!(reordered[1].id, s2.id());

    fs::write(dir.path().join(format!("{}.jsonl", s1.id())), "occupied").unwrap();
    assert!(matches!(
        store.restore(s1.id()),
        Err(SessionStoreError::AlreadyExists(ref id)) if id == s1.id()
    ));
    store.delete_active(s1.id()).unwrap();

    store.delete_archived(s1.id()).unwrap();
    assert_eq!(
        store
            .list_archived_for_workspace(ws_a.path())
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        store.delete_archived(s1.id()),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        super::io::exact_session_path(dir.path(), "../escape"),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        super::io::exact_session_path(dir.path(), "foo..bar"),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        super::io::exact_session_path(dir.path(), "sub\\escape"),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        store.archive("missing"),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        store.restore("missing"),
        Err(SessionStoreError::NotFound(_))
    ));

    let replaced_first = store.create(ws_a.path(), "mock::m1");
    replaced_first
        .replace(vec![
            Message::User(UserMessage::text("   ")),
            Message::User(UserMessage::text("preview from replace")),
        ])
        .unwrap();
    replaced_first.replace(Vec::new()).unwrap();
    let active_after = store.list_for_workspace(ws_a.path()).unwrap();
    assert!(
        active_after
            .iter()
            .any(|s| s.id == replaced_first.id() && s.preview == "preview from replace")
    );
}

#[test]
fn session_persists_user_images_and_summarizes_image_only_previews() {
    let dir = tempdir().unwrap();
    let ws = tempdir().unwrap();
    let store = SessionStore::new(dir.path().to_path_buf(), dir.path().join("archive"));
    let img = ImageContent {
        media_type: "image/png".into(),
        data: "iVBORw0KGgo=".into(),
        width: Some(320),
        height: Some(200),
    };

    let s1 = store.create(ws.path(), "mock::m1");
    let h1 = vec![Message::User(UserMessage::with_images(
        "",
        vec![img.clone()],
    ))];
    s1.append(&h1).unwrap();
    let loaded_s1 = store.open(s1.id()).unwrap();
    assert_eq!(loaded_s1.messages(), h1);

    let s2 = store.create(ws.path(), "mock::m1");
    s2.push(Message::User(UserMessage::with_images(
        "",
        vec![img.clone(), img.clone()],
    )))
    .unwrap();

    let s3 = store.create(ws.path(), "mock::m1");
    s3.push(Message::User(UserMessage::with_images(
        "  look   here  ",
        vec![img],
    )))
    .unwrap();

    let summaries = store.list_for_workspace(ws.path()).unwrap();
    let find_preview = |id: &str| {
        summaries
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.preview.as_str())
    };
    assert_eq!(find_preview(s1.id()), Some("[Image #1]"));
    assert_eq!(find_preview(s2.id()), Some("[Image #1] [Image #2]"));
    assert_eq!(find_preview(s3.id()), Some("look here [Image #1]"));

    store.delete_active(s3.id()).unwrap();
    assert!(store.open(s3.id()).is_err());

    let cp_sess = store.create(ws.path(), "mock::m1");
    let cp_msg = Message::User(UserMessage::text("before unlink"));
    cp_sess.push(cp_msg.clone()).unwrap();
    cp_sess
        .record_checkpoint(SessionCheckpoint {
            id: "cp-unlink".into(),
            kind: CheckpointKind::Turn,
            turn_seq: 1,
            history_len: 1,
            tree_hash: None,
            label: "before unlink".into(),
            prompt: Some("before unlink".into()),
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
    fs::remove_file(dir.path().join(format!("{}.jsonl", cp_sess.id()))).unwrap();
    assert_eq!(
        cp_sess.history_at_checkpoint("cp-unlink").unwrap(),
        vec![cp_msg]
    );

    assert_eq!(
        resolve_store_base(
            Some(std::ffi::OsString::from("/custom")),
            Some(PathBuf::from("/home"))
        )
        .unwrap(),
        PathBuf::from("/custom")
    );
    assert_eq!(
        resolve_store_base(
            Some(std::ffi::OsString::new()),
            Some(PathBuf::from("/home"))
        )
        .unwrap(),
        PathBuf::from("/home").join(".jarvix")
    );
    assert!(matches!(
        resolve_store_base(None, None),
        Err(SessionStoreError::NoHomeDir)
    ));
}

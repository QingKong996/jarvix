use super::*;
#[test]
fn deletion_removes_only_matching_children_and_prevents_late_writes() {
    let home = tempdir().unwrap();
    let sessions = home.path().join("sessions");
    let store = SessionStore::new(sessions.clone(), home.path().join("archive"));
    let parent = store.create(
        &store.registry().resolve(home.path()).unwrap().project.id,
        "mock",
    );
    parent
        .push(Message::User(UserMessage::text("main")))
        .unwrap();
    let first = store
        .create_subagent(&parent.meta().project_id, "mock", parent.id(), "sa-1", None)
        .unwrap();
    let second = store
        .create_subagent(
            &parent.meta().project_id,
            "mock",
            parent.id(),
            "sa-12",
            None,
        )
        .unwrap();
    let child_path = |id: &str| sessions.join(format!("{id}.jsonl"));
    let second_path = child_path(second.id());
    let header = fs::read_to_string(&second_path).unwrap();
    let unrelated = sessions.join(format!("{}--sa-2.jsonl", parent.id()));
    fs::copy(child_path(parent.id()), &unrelated).unwrap();
    let children = store.children(parent.id()).unwrap();
    assert_eq!(
        children.iter().map(|child| child.id()).collect::<Vec<_>>(),
        [first.id(), second.id()]
    );
    fs::write(&second_path, format!("{header}truncated message")).unwrap();
    let project = parent.meta().project_id;
    store.check_project(parent.id(), &project).unwrap();
    let wrong = String::from("other").try_into().unwrap();
    assert!(store.check_project(parent.id(), &wrong).is_err());
    assert!(store.check_project(first.id(), &project).is_err());
    assert!(store.open_for_title(first.id()).is_err());
    assert!(store.write_title(first.id(), "child".into(), true).is_err());

    assert!(matches!(
        store.delete_archived(parent.id()),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(child_path(first.id()).is_file());
    store.delete_active(parent.id()).unwrap();
    assert!(matches!(
        store.clone().claim(parent),
        Err(SessionStoreError::NotFound(_))
    ));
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
    let mut meta = store
        .create(
            &store.registry().resolve(dir.path()).unwrap().project.id,
            "mock::test",
        )
        .meta()
        .clone();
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
    let session = store.create(
        &store.registry().resolve(home.path()).unwrap().project.id,
        "mock",
    );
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
    let session = store.create(
        &store.registry().resolve(home.path()).unwrap().project.id,
        "mock",
    );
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

    let s1 = store.create(
        &store.registry().resolve(ws_a.path()).unwrap().project.id,
        "mock::m1",
    );
    let cp = SessionCheckpoint {
        project_id: String::from("test").try_into().unwrap(),
        roots: Default::default(),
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

    let s2 = store.create(
        &store.registry().resolve(ws_a.path()).unwrap().project.id,
        "mock::m1",
    );
    s2.push(Message::User(UserMessage::text("second task")))
        .unwrap();

    let s_other = store.create(
        &store.registry().resolve(ws_b.path()).unwrap().project.id,
        "mock::m1",
    );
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
        super::super::io::exact_session_path(dir.path(), "../escape"),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        super::super::io::exact_session_path(dir.path(), "foo..bar"),
        Err(SessionStoreError::NotFound(_))
    ));
    assert!(matches!(
        super::super::io::exact_session_path(dir.path(), "sub\\escape"),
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

    let replaced_first = store.create(
        &store.registry().resolve(ws_a.path()).unwrap().project.id,
        "mock::m1",
    );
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

    let s1 = store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "mock::m1",
    );
    let h1 = vec![Message::User(UserMessage::with_images(
        "",
        vec![img.clone()],
    ))];
    s1.append(&h1).unwrap();
    let loaded_s1 = store.open(s1.id()).unwrap();
    assert_eq!(loaded_s1.messages(), h1);

    let s2 = store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "mock::m1",
    );
    s2.push(Message::User(UserMessage::with_images(
        "",
        vec![img.clone(), img.clone()],
    )))
    .unwrap();

    let s3 = store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "mock::m1",
    );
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

    let cp_sess = store.create(
        &store.registry().resolve(ws.path()).unwrap().project.id,
        "mock::m1",
    );
    let cp_msg = Message::User(UserMessage::text("before unlink"));
    cp_sess.push(cp_msg.clone()).unwrap();
    cp_sess
        .record_checkpoint(SessionCheckpoint {
            project_id: String::from("test").try_into().unwrap(),
            roots: Default::default(),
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

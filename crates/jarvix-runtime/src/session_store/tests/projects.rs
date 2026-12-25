use super::*;

#[test]
fn index_replays_pending_title_move_and_delete_without_timestamp_changes() {
    let home = tempdir().unwrap();
    let root = tempdir().unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let project = store.registry().resolve(root.path()).unwrap().project;
    let session = store.create(&project.id, "test");
    let page = |archived| store.page(&project.id, archived, 10, 0).unwrap();
    assert!(page(false).is_empty());
    session
        .push(Message::System(SystemMessage::text("pending")))
        .unwrap();
    assert!(page(false).is_empty());
    session.ensure_persisted().unwrap();
    assert_eq!(page(false)[0].summary.id, session.id());
    let file = format!("{}.jsonl", session.id());
    let active = store.dir.join(&file);
    let archived = store.archive_dir.join(&file);
    let mtime = fs::metadata(&active).unwrap().modified().unwrap();
    store.mark_dirty(session.id()).unwrap();
    let text = fs::read_to_string(&active).unwrap();
    let (_, body) = text.split_once('\n').unwrap();
    let mut meta = session.meta();
    meta.title = Some("recovered".into());
    fs::write(
        &active,
        format!("{}\n{body}", serde_json::to_string(&meta).unwrap()),
    )
    .unwrap();
    fs::File::options()
        .write(true)
        .open(&active)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    assert_eq!(page(false)[0].summary.title, meta.title);
    fs::create_dir_all(&store.archive_dir).unwrap();
    store.mark_dirty(session.id()).unwrap();
    fs::rename(&active, &archived).unwrap();
    assert_eq!(page(true).len(), 1);
    assert!(page(false).is_empty());
    assert!(store.registry().delete(project.id.as_str()).is_err());
    store.mark_dirty(session.id()).unwrap();
    fs::remove_file(archived).unwrap();
    assert!(page(true).is_empty());
    store.registry().delete(project.id.as_str()).unwrap();
}

#[test]
fn migration_is_previewable_backed_up_and_makes_legacy_flat_trees_chat_only() {
    let home = tempdir().unwrap();
    let root = tempdir().unwrap();
    let nested = root.path().join("sub");
    fs::create_dir(&nested).unwrap();
    fs::create_dir(root.path().join(".git")).unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    let original = |id: &str| {
        format!(
            "{}\n{}\n{}\n",
            json!({"version":1,"id":id,"created_at":"2026-01-01T00:00:00Z","model":"mock","cwd":nested}),
            json!({"role":"checkpoint","id":"old","kind":"turn","turn_seq":1,"history_len":0,"tree_hash":"a".repeat(40),"label":"edit","created_at":"2026-01-01T00:00:01Z"}),
            serde_json::to_string(&Message::User(UserMessage::text("hello"))).unwrap()
        )
    };
    for (dir, id) in [(&store.dir, "active"), (&store.archive_dir, "archived")] {
        fs::create_dir(dir).unwrap();
        fs::write(dir.join(format!("{id}.jsonl")), original(id)).unwrap();
    }
    let preview = store.migrate(true).unwrap();
    assert_eq!(preview.sessions.len(), 2);
    assert!(!home.path().join("state.sqlite").exists());
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 2);
    let backup = store.migrate(false).unwrap().backup.unwrap();
    assert_eq!(
        fs::read_to_string(backup.join("sessions/active.jsonl")).unwrap(),
        original("active")
    );
    assert_eq!(
        fs::read_to_string(backup.join("archive/archived.jsonl")).unwrap(),
        original("archived")
    );
    let project = store.registry().list().unwrap().pop().unwrap();
    assert_eq!(project.primary(), crate::project::clean_path(root.path()));
    let session = store.open("active").unwrap();
    assert_eq!(session.meta().project_id, project.project.id);
    assert_eq!(session.checkpoints()[0].tree_hash, None);
    assert_eq!(
        store.page(&project.project.id, true, 1, 0).unwrap().len(),
        1
    );
    assert!(store.migrate(false).unwrap().sessions.is_empty());
}

#[test]
fn migration_converts_legacy_typed_sessions_projects_and_archives() {
    let home = tempdir().unwrap();
    let root = tempdir().unwrap();
    let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
    fs::create_dir_all(home.path().join("projects")).unwrap();
    fs::create_dir_all(&store.dir).unwrap();
    fs::write(
        home.path().join("projects/p1.json"),
        json!({
            "type": "project",
            "version": 1,
            "id": "p1",
            "name": "legacy-proj",
            "workingDirectories": [root.path()]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        store.dir.join("s1.jsonl"),
        format!(
            "{}\n{}\n{}\n{}\n{}\n",
            json!({"type":"session","version":6,"id":"s1","name":"chat-one","createdAt":1796197990856_i64,"status":"active","projectId":"p1"}),
            json!({"type":"message","message":{"role":"user","content":"hi"}}),
            json!({"type":"message","message":{"role":"assistant","provider":"deepseek","model":"deepseek-flash","content":[{"type":"thinking","thinking":"plan","signature":"sig"},{"type":"text","text":"ok"},{"type":"toolCall","id":"c1","name":"view_image","arguments":{"path":"a.png"}}]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"c1","toolName":"view_image","isError":false,"content":[{"type":"image","data":"AAAA","mimeType":"image/png"}]}}),
            json!({"type":"todo","version":1,"todo":{"steps":[]}})
        ),
    )
    .unwrap();
    fs::write(
        store.dir.join("s1.meta.json"),
        json!({"type":"session","version":6,"id":"s1","name":"chat-one","createdAt":1796197990856_i64,"status":"archived","archivedAt":1796199405173_i64,"agentParentId":"p0","projectId":"p1"}).to_string(),
    )
    .unwrap();
    fs::write(
        store.dir.join("orphan.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"type":"session","version":1,"id":"orphan","createdAt":1794471635122_i64}),
            json!({"type":"message","message":{"role":"user","content":"123"}})
        ),
    )
    .unwrap();

    let preview = store.migrate(true).unwrap();
    assert_eq!(preview.sessions.len(), 2);
    assert!(!home.path().join("state.sqlite").exists());

    let done = store.migrate(false).unwrap();
    let backup = done.backup.unwrap();
    assert!(backup.join("projects/p1.json").is_file());
    assert!(backup.join("sessions/s1.meta.json").is_file());
    assert!(!store.dir.join("s1.jsonl").exists());
    assert!(!store.dir.join("s1.meta.json").exists());
    assert!(store.archive_dir.join("s1.jsonl").is_file());

    let projects = store.registry().list().unwrap();
    let main_proj = projects
        .iter()
        .find(|p| p.project.name == "legacy-proj")
        .unwrap();
    assert_eq!(
        store
            .page(&main_proj.project.id, true, 10, 0)
            .unwrap()
            .len(),
        1
    );
    let archived_path = store.archive_dir.join("s1.jsonl");
    let (meta, _) = crate::session_store::io::read_session_header(&archived_path).unwrap();
    assert_eq!(meta.model, "deepseek::deepseek-flash");
    assert_eq!(meta.title.as_deref(), Some("chat-one"));
    assert_eq!(meta.parent_session_id.as_deref(), Some("p0"));

    let orphan_session = store.open("orphan").unwrap();
    assert_eq!(orphan_session.messages().len(), 1);
    assert!(store.migrate(false).unwrap().sessions.is_empty());
}

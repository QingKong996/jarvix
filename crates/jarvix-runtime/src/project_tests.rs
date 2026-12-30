use crate::{
    RewindMode, Runtime, SessionStart,
    checkpoint::CheckpointManager,
    project::{clean_path, resolve_path},
    session_store::SessionStore,
};
use jarvix_core::{Message, SystemMessage, UserMessage};
use jarvix_session::{CheckpointKind, SessionCheckpoint};
use std::{fs, path::Path, thread};
use tempfile::tempdir;

fn store(home: &Path) -> SessionStore {
    SessionStore::new(home.join("sessions"), home.join("archive"))
}

#[test]
fn project_locks_validate_names_and_release_even_with_a_duplicate_handle() {
    let home = tempdir().unwrap();
    let lock = |name| crate::project::lock_file(home.path(), name);
    for invalid in ["", "bad.name", "../root"] {
        assert!(lock(invalid).is_err());
    }
    let lease = lock("project_1").unwrap();
    let _duplicate = lease.0.try_clone().unwrap();
    assert!(lock("project_1").is_err());
    drop(lease);
    lock("project_1").unwrap();
}

#[tokio::test]
async fn opening_an_explicit_project_and_resuming_latest_use_the_bound_store() {
    let home = tempdir().unwrap();
    let root = tempdir().unwrap();
    let other = tempdir().unwrap();
    let store = store(home.path());
    let registry = store.registry();
    let project = registry.resolve(root.path()).unwrap().project;
    let foreign = registry.resolve(other.path()).unwrap().project;
    let outside = store.create(&foreign.id, "mock");
    outside
        .push(Message::User(UserMessage::text("private")))
        .unwrap();
    let open = |cwd: &Path, start, model| {
        Runtime::open_store(store.clone(), cwd.to_owned(), start, model, None).unwrap()
    };
    fs::write(home.path().join("config.toml"), "model = 'local::chosen'").unwrap();
    let rt = open(
        other.path(),
        SessionStart::Project(project.id.to_string()),
        None,
    );
    assert_eq!(rt.project_id(), project.id.as_str());
    assert_eq!(rt.model().spec, "local::chosen");
    assert!(rt.ask_user.is_some());
    assert!(rt.state().writer.is_some());
    assert!(rt.delete_session(outside.id()).is_err());
    assert!(store.open(outside.id()).is_ok());
    let id = rt.session_id();
    rt.state().check_target(&id).unwrap();
    let core = rt.core();
    rt.state().effort = Some(jarvix_core::ReasoningEffort::High);
    assert!(!rt.resume_session_with_reload(&id).unwrap());
    assert!(std::sync::Arc::ptr_eq(&core, &rt.core()));
    registry
        .rename(project.id.as_str(), None, "updated")
        .unwrap();
    assert!(rt.resume_session_with_reload(&id).unwrap());
    assert_eq!(rt.state().binding.as_ref().unwrap().project.name, "updated");
    assert_eq!(rt.state().effort, Some(jarvix_core::ReasoningEffort::High));
    rt.state()
        .session
        .push(Message::User(UserMessage::text("saved local prompt")))
        .unwrap();
    assert!(rt.context_tokens() > 1);
    assert_eq!(rt.list_fork_points().len(), 1);
    drop(rt);

    let resumed = open(
        root.path(),
        SessionStart::Resume(None),
        Some(" local::override ".into()),
    );
    assert_eq!(resumed.session_id(), id);
    assert!(resumed.state().writer.is_some());
    assert!(store.archive(&id).is_err());
    assert_eq!(resumed.model().spec, "local::override");
    assert_eq!(resumed.history().len(), 1);
    fs::remove_file(home.path().join("sessions").join(format!("{id}.jsonl"))).unwrap();
    registry
        .rename(project.id.as_str(), None, "after removal")
        .unwrap();
    assert!(resumed.resume_session(&id).is_err());
    assert_eq!(resumed.history().len(), 1);
    let once = open(root.path(), SessionStart::OneShot, None);
    assert!(once.ask_user.is_none());
    assert!(once.respond_ask_user(1, None).is_err());
}

#[tokio::test]
async fn a_bound_session_receives_changes_from_its_own_subagents() {
    let home = tempdir().unwrap();
    let root = tempdir().unwrap();
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let rt = Runtime::open_store(
        store(home.path()),
        root.path().into(),
        SessionStart::New,
        None,
        None,
    )
    .unwrap()
    .connect_identified(move |event| {
        if matches!(event.event, crate::Event::SubagentsChanged) {
            let _ = tx.send(event.session_id);
        }
    });
    for switch in [false, true] {
        if switch {
            rt.new_session().unwrap();
        }
        rt.state().subagents.as_ref().unwrap().kill_all();
        let changed = tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(changed, rt.session_id());
    }
}

#[tokio::test]
async fn same_project_turns_capture_independent_checkpoints_and_release_project() {
    let home = tempdir().unwrap();
    let root = tempdir().unwrap();
    let store = store(home.path());
    let project = store.registry().resolve(root.path()).unwrap().project;
    let open = || {
        Runtime::open_store(
            store.clone(),
            root.path().to_owned(),
            SessionStart::Project(project.id.to_string()),
            None,
            None,
        )
        .unwrap()
        .connect(|_| {})
    };
    let clients = [open(), open()];
    let barrier = std::sync::Barrier::new(2);
    let handle = tokio::runtime::Handle::current();
    let start = |client: &std::sync::Arc<Runtime>| {
        let _guard = handle.enter();
        barrier.wait();
        client.send_prompt("hello".into(), vec![]).unwrap();
    };
    thread::scope(|scope| {
        scope.spawn(|| start(&clients[0]));
        start(&clients[1]);
    });
    let _guard = store.registry().project_lock(project.id.as_str()).unwrap();
    fs::write(root.path().join("change.txt"), "after turn").unwrap();
    thread::scope(|scope| {
        for client in &clients {
            scope.spawn(|| {
                let state = client.state();
                barrier.wait();
                assert!(state.active.is_some());
                assert!(state.session.checkpoints()[0].tree_hash.is_some());
                let mut manager = state.checkpoints.lock().unwrap();
                let step = manager
                    .capture_active_step_if_changed(chrono::Utc::now().timestamp_millis())
                    .unwrap();
                assert!(manager.tree_exists(&step.tree_hash));
            });
        }
    });
    for client in clients {
        client.interrupt_all();
    }
}

#[test]
fn concurrent_classification_enforces_global_boundaries_and_generations() {
    let home = tempdir().unwrap();
    let parent = tempdir().unwrap();
    let extra = tempdir().unwrap();
    let repo = parent.path().join("repo");
    let nested = repo.join("src");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(repo.join(".git")).unwrap();
    let registry = store(home.path()).registry();
    let create = || registry.resolve(&nested).unwrap();
    let (first, second) = thread::scope(|s| {
        let other = s.spawn(create);
        (create(), other.join().unwrap())
    });
    assert_eq!(first, second);
    assert_eq!(first.primary(), clean_path(&repo));
    assert_eq!(first.project.name, "repo");
    let target = registry.create(extra.path(), None).unwrap();
    let target_id = target.project.id.as_str();
    for path in [parent.path(), &repo, &nested] {
        assert!(registry.add(target_id, path).is_err());
        assert!(registry.repoint(target_id, path).is_err());
        assert!(registry.create(path, None).is_err());
    }
    let sibling = parent.path().join("repo-other");
    fs::create_dir(&sibling).unwrap();
    fs::write(sibling.join("kept"), "content").unwrap();
    let file = clean_path(&sibling.join("kept"));
    assert!(!crate::project::live(&file));
    assert!(registry.create(&file, None).is_err());
    let added = registry.add(target_id, &sibling).unwrap();
    assert_eq!(registry.resolve(&sibling).unwrap(), added);
    assert!(resolve_path(&added.live_paths(), &sibling.join("new")).is_ok());
    assert!(resolve_path(&added.live_paths(), &nested).is_err());
    let wid = &added.workspaces[1].id;
    let renamed = registry
        .rename(target_id, Some(wid.as_str()), " renamed ")
        .unwrap();
    assert_eq!(renamed.workspaces[1].name, "renamed");
    assert!(registry.rename(target_id, Some("missing"), "new").is_err());
    registry.remove(target_id, wid.as_str()).unwrap();
    assert!(sibling.join("kept").is_file());
    let next = registry.add(target_id, &sibling).unwrap();
    assert_ne!(next.workspaces[1].id, *wid);
    assert_eq!(registry.list().unwrap().len(), 2);
    let snapshot: Vec<crate::project::ProjectInfo> =
        serde_json::from_slice(&fs::read(home.path().join("registry.json")).unwrap()).unwrap();
    assert_eq!(snapshot, registry.list().unwrap());
}

#[tokio::test]
async fn unavailable_primary_is_read_only_until_repair_or_clean_fork() {
    let home = tempdir().unwrap();
    let source = tempdir().unwrap();
    let destination = tempdir().unwrap();
    let store = store(home.path());
    let registry = store.registry();
    fs::create_dir(destination.path().join(".jarvix")).unwrap();
    fs::write(
        destination.path().join(".jarvix/config.toml"),
        "model = 'new::default'",
    )
    .unwrap();
    let first = registry.resolve(source.path()).unwrap();
    let second = registry.resolve(destination.path()).unwrap();
    let session = store.create(&first.project.id, "test");
    crate::subagent::session_whiteboard(&store, session.id())
        .append("main", "original")
        .unwrap();
    session
        .append(&[
            Message::System(SystemMessage::text(
                "<agents_instructions path=\"old\">secret</agents_instructions>",
            )),
            Message::System(SystemMessage::text("<skills_update>secret</skills_update>")),
            Message::System(SystemMessage::text(
                "<skills_invoked>secret</skills_invoked>",
            )),
            Message::User(UserMessage::text("question")),
        ])
        .unwrap();
    let before = fs::read(
        home.path()
            .join("sessions")
            .join(format!("{}.jsonl", session.id())),
    )
    .unwrap();
    let moved = source.path().with_extension("moved");
    fs::rename(source.path(), &moved).unwrap();
    let runtime = Runtime::open_store(
        store.clone(),
        destination.path().to_owned(),
        SessionStart::Resume(Some(session.id().into())),
        Some("override".into()),
        None,
    )
    .unwrap();
    assert!(runtime.read_only_reason().is_some());
    assert!(runtime.state().writer.is_none());
    assert_eq!(&*runtime.whiteboard_snapshot(), "original\n");
    assert_eq!(runtime.cwd(), first.primary());
    assert!(runtime.switch_model("changed", None).is_err());
    runtime.list_checkpoints();
    assert!(!home.path().join("checkpoints").exists());
    assert_eq!(
        before,
        fs::read(
            home.path()
                .join("sessions")
                .join(format!("{}.jsonl", session.id()))
        )
        .unwrap()
    );
    let fork = runtime
        .fork_to_project(second.project.id.as_str(), None)
        .unwrap();
    assert_eq!(runtime.cwd(), second.primary());
    assert!(runtime.whiteboard_snapshot().is_empty());
    assert_eq!(runtime.model().spec, "new::default");
    assert_eq!(fork.parent_session_id, session.id());
    assert_eq!(fork.history.len(), 2);
    assert!(
        matches!(fork.history.last(),Some(Message::System(s)) if s.text.contains("Project switched"))
    );
    assert_eq!(
        store.open(&fork.session_id).unwrap().meta().project_id,
        second.project.id
    );
    registry.repoint(first.project.id.as_str(), &moved).unwrap();
    runtime.resume_session(session.id()).unwrap();
    assert_eq!(runtime.cwd(), clean_path(&moved));
    assert_eq!(runtime.model().spec, "test");
    assert_eq!(runtime.read_only_reason(), None);
    let snapshot = runtime.whiteboard_snapshot();
    assert!(std::sync::Arc::ptr_eq(
        &snapshot,
        &runtime.whiteboard_snapshot()
    ));
    let board = runtime.state().subagents.as_ref().unwrap().whiteboard();
    board
        .patch("worker", "@@\n-original\n+updated", None)
        .unwrap();
    assert_eq!(&*snapshot, "original\n");
    assert_eq!(runtime.whiteboard_snapshot().trim(), "updated");
    assert!(store.archive(session.id()).is_err());
    drop(runtime);
    fs::rename(&moved, source.path()).unwrap();
}

#[tokio::test]
async fn partitioned_rewind_requires_durable_backup_and_ignores_replaced_roots() {
    let main = tempdir().unwrap();
    let extra = tempdir().unwrap();
    let home = main.path().join(".jarvix");
    let store = store(&home);
    let registry = store.registry();
    let project = registry.resolve(main.path()).unwrap().project;
    let info = registry.add(project.id.as_str(), extra.path()).unwrap();
    let mut manager = CheckpointManager::for_project(&info, &home);
    let session = store.create(&project.id, "test");
    let file = main.path().join("main.txt");
    let addon = extra.path().join("extra.txt");
    fs::write(&file, "base").unwrap();
    fs::write(&addon, "old").unwrap();
    let hash = manager
        .capture_turn(session.id(), 1, 1_700_000_000_000)
        .unwrap();
    assert_eq!(manager.captured_roots.len(), 2);
    let shadow = home.join("checkpoints").join(format!("{}.git", project.id));
    for id in manager.captured_roots.keys() {
        assert!(shadow.join("indices").join(format!("{id}.index")).is_file());
    }
    let cp = SessionCheckpoint {
        id: "turn".into(),
        kind: CheckpointKind::Turn,
        turn_seq: 1,
        history_len: 0,
        project_id: project.id.clone(),
        roots: manager.captured_roots.clone(),
        tree_hash: Some(hash),
        label: "test".into(),
        prompt: None,
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    session.record_checkpoint(cp.clone()).unwrap();
    session
        .push(Message::User(UserMessage::text("keep")))
        .unwrap();
    fs::write(&file, "later").unwrap();
    fs::write(&addon, "new").unwrap();
    let rt = Runtime::open_store(
        store.clone(),
        main.path().to_owned(),
        SessionStart::Resume(Some(session.id().into())),
        None,
        None,
    )
    .unwrap();
    let complete = rt.list_checkpoints().pop().unwrap();
    assert_eq!(complete.included.len(), 2);
    assert!(complete.skipped.is_empty());
    registry
        .remove(project.id.as_str(), info.workspaces[1].id.as_str())
        .unwrap();
    registry.add(project.id.as_str(), extra.path()).unwrap();
    let entry = rt.list_checkpoints().pop().unwrap();
    assert_eq!(entry.included.len(), 1);
    assert!(!entry.skipped.is_empty());
    assert_eq!(entry.diff.unwrap().total(), 1);
    let project_guard = registry.project_lock(project.id.as_str()).unwrap();
    assert!(registry.rename(project.id.as_str(), None, "busy").is_err());
    assert!(rt.rewind("turn", RewindMode::CodeOnly).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "later");
    drop(project_guard);
    let path = home
        .join("sessions")
        .join(format!("{}.jsonl", session.id()));
    let offline = path.with_extension("offline");
    fs::rename(&path, &offline).unwrap();
    assert!(rt.rewind("turn", RewindMode::CodeOnly).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "later");
    fs::rename(offline, path).unwrap();
    let result = rt.rewind("turn", RewindMode::CodeOnly).unwrap();
    assert!(result.notice.contains("Skipped"));
    assert_eq!(fs::read_to_string(file).unwrap(), "base");
    assert_eq!(fs::read_to_string(addon).unwrap(), "new");
    let backup = store
        .open(session.id())
        .unwrap()
        .checkpoints()
        .pop()
        .unwrap();
    assert_eq!(backup.kind, CheckpointKind::Backup);
    assert_eq!(backup.turn_seq, 2);
    let refs = shadow
        .join("refs/checkpoints")
        .join(session.id())
        .join("t2");
    assert_eq!(fs::read_dir(refs).unwrap().count(), 1);
    let mut incompatible = cp;
    incompatible.id = "no-intersection".into();
    incompatible.roots.remove(&project.primary_workspace_id);
    rt.state().session.record_checkpoint(incompatible).unwrap();
    let before = rt.history();
    assert_eq!(
        rt.list_checkpoints()[0].available_modes(),
        [RewindMode::ChatOnly]
    );
    assert!(rt.rewind("no-intersection", RewindMode::CodeOnly).is_err());
    assert_eq!(rt.history(), before);
}

#[tokio::test]
async fn live_workspace_changes_rebind_instructions_skills_and_tool_paths() {
    let main = tempdir().unwrap();
    let extra = tempdir().unwrap();
    let home = tempdir().unwrap();
    let store = store(home.path());
    let registry = store.registry();
    let project = registry.resolve(main.path()).unwrap().project;
    let info = registry.add(project.id.as_str(), extra.path()).unwrap();
    let extra_skill = extra.path().join(".agents/skills/extra-test");
    fs::create_dir_all(&extra_skill).unwrap();
    fs::write(
        extra_skill.join("SKILL.md"),
        "---\nname: extra-test\ndescription: additional\n---\nadded\n",
    )
    .unwrap();
    let rule = extra.path().join("AGENTS.md");
    fs::write(&rule, "extra workspace instructions").unwrap();
    fs::write(home.path().join("AGENTS.md"), "global test instructions").unwrap();
    let global = home.path().join("skills/home-skill");
    fs::create_dir_all(&global).unwrap();
    fs::write(
        global.join("SKILL.md"),
        "---\nname: home-skill\ndescription: global\n---\nbody",
    )
    .unwrap();
    let rt = Runtime::open_store(
        store.clone(),
        extra.path().to_owned(),
        SessionStart::New,
        None,
        None,
    )
    .unwrap();
    assert_eq!(rt.cwd(), info.primary());
    let mut entries = rt.list_skills();
    let skill = entries.iter_mut().find(|s| s.name == "home-skill").unwrap();
    assert!(skill.enabled);
    skill.enabled = false;
    rt.apply_skills(&entries).unwrap();
    assert!(
        !rt.list_skills()
            .iter()
            .find(|s| s.name == "home-skill")
            .unwrap()
            .enabled
    );
    assert!(
        rt.list_skills()
            .iter()
            .any(|skill| skill.name == "extra-test")
    );
    {
        let mut state = rt.state();
        state.sync_instructions(&rt.core());
        assert_eq!(state.skills.roots(), info.live_paths());
        assert!(
            state
                .agents
                .current_instructions()
                .unwrap()
                .contains("global test instructions")
        );
        assert!(
            state
                .agents
                .current_instructions()
                .unwrap()
                .contains("extra workspace instructions")
        );
        state
            .session
            .push(Message::User(UserMessage::text("hello")))
            .unwrap();
    }
    registry
        .remove(project.id.as_str(), info.workspaces[1].id.as_str())
        .unwrap();
    fs::write(&rule, "detached instructions").unwrap();
    rt.resume_session(&rt.session_id()).unwrap();
    assert_eq!(rt.roots(), [info.primary().to_owned()]);
    assert!(resolve_path(&rt.roots(), &rule).is_err());
    assert!(
        !rt.list_skills()
            .iter()
            .any(|skill| skill.name == "extra-test")
    );
    rt.state().sync_instructions(&rt.core());
    assert!(!rt.history().iter().any(|message| matches!(message,
        Message::System(system) if system.text.contains("detached instructions"))));
}

#[tokio::test]
async fn settings_runtime_uses_the_store_home_and_reloads_global_preferences() {
    use crate::config::PermissionMode;
    let home = tempdir().unwrap();
    let store = store(home.path());
    let first = Runtime::open_settings(store.clone()).unwrap();
    let second = Runtime::open_settings(store).unwrap();
    {
        let state = first.state();
        assert_eq!(
            state.agents.source().jarvix_home.as_deref(),
            Some(home.path())
        );
        assert_eq!(
            state.skills.dirs().jarvix_home.as_deref(),
            Some(home.path())
        );
    }
    assert!(first.prompt_prediction_enabled());
    assert_eq!(first.permission_mode(), PermissionMode::AutoReview);
    first.save_prompt_prediction(false).unwrap();
    first
        .save_permission_mode(PermissionMode::FullAccess)
        .unwrap();
    assert!(!first.prompt_prediction_enabled());
    assert_eq!(first.permission_mode(), PermissionMode::FullAccess);
    assert!(second.prompt_prediction_enabled());
    second.reload_models().unwrap();
    assert!(!second.prompt_prediction_enabled());
    assert_eq!(second.permission_mode(), PermissionMode::FullAccess);
    let refreshed = first.refresh_skills();
    assert!(std::sync::Arc::ptr_eq(
        &refreshed,
        &first.synced_skills().unwrap()
    ));
}

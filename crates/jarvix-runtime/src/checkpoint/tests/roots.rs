use super::*;
use crate::project::clean_path;

#[test]
fn step_dedup_tracks_workspace_ids_and_resets_on_history_change() {
    let dir = tempdir().unwrap();
    let root = clean_path(dir.path());
    let project = root.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("file"), "same contents").unwrap();
    let mut manager = CheckpointManager::with_roots(project.clone(), root.join("checkpoints"));
    let before = manager.capture_turn("s", 1, 1_700_000_000_000).unwrap();
    manager.roots = [(String::from("replacement").try_into().unwrap(), project)].into();
    let after = manager
        .capture_step_if_changed("s", 1, 1_700_000_001_000)
        .unwrap();
    assert_ne!(before, after);
    assert_eq!(
        manager.capture_step_if_changed("s", 1, 1_700_000_002_000),
        None
    );
    manager.set_last_tree_hash(Some(before));
    assert_eq!(
        manager.capture_step_if_changed("s", 1, 1_700_000_003_000),
        Some(after)
    );
}

#[test]
fn capture_skips_missing_workspaces_and_private_state_directories() {
    let dir = tempdir().unwrap();
    let root = clean_path(dir.path());
    let project = root.join("project");
    let home = root.join("home");
    let sessions = home.join("sessions");
    let delegated = home.join("delegation").join("sessions");
    fs::create_dir(&project).unwrap();
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(&delegated).unwrap();
    fs::write(sessions.join("private.jsonl"), "private").unwrap();
    let mut manager = CheckpointManager::with_roots(project, root.join("checkpoints"));
    let expected = manager.roots.clone();
    manager.home = Some(home.clone());
    for (id, path) in [
        ("missing", root.join("missing")),
        ("home", home),
        ("sessions", sessions),
        ("delegated", delegated),
    ] {
        manager
            .roots
            .insert(id.to_owned().try_into().unwrap(), path);
    }
    assert_eq!(manager.capture_workspaces().unwrap().roots, expected);
}

#[test]
fn rewind_rejects_files_that_now_belong_to_the_application_home() {
    let dir = tempdir().unwrap();
    let root = clean_path(dir.path());
    let project = root.join("project");
    let home = project.join("home");
    fs::create_dir_all(&home).unwrap();
    let config = home.join("config.toml");
    fs::write(&config, "original").unwrap();
    let mut manager = CheckpointManager::with_roots(project, root.join("checkpoints"));
    let before = manager.capture_current_tree().unwrap();
    fs::write(&config, "current").unwrap();
    let current = manager.capture_workspaces().unwrap();
    let target = manager.checkpoint(&before, 1);
    assert_eq!(manager.plan(&target, &current).unwrap().diff.modified, 1);
    manager.home = Some(home);
    assert!(matches!(
        manager.plan(&target, &current),
        Err(CheckpointError::Unavailable)
    ));
}

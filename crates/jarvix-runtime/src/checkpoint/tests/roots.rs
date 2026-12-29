use super::*;
use crate::project::clean_path;

#[test]
fn capture_skips_missing_workspaces_and_private_state_directories() {
    let dir = tempdir().unwrap();
    let root = clean_path(dir.path());
    let project = root.join("project");
    let home = root.join("home");
    let sessions = home.join("sessions");
    fs::create_dir(&project).unwrap();
    fs::create_dir_all(&sessions).unwrap();
    fs::write(sessions.join("private.jsonl"), "private").unwrap();
    let mut manager = CheckpointManager::with_roots(project, root.join("checkpoints"));
    let expected = manager.roots.clone();
    manager.home = Some(home.clone());
    for (id, path) in [
        ("missing", root.join("missing")),
        ("home", home),
        ("sessions", sessions),
    ] {
        manager
            .roots
            .insert(id.to_owned().try_into().unwrap(), path);
    }
    assert_eq!(manager.capture().unwrap().roots, expected);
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
    let before = manager.capture().unwrap();
    fs::write(&config, "current").unwrap();
    let current = manager.capture().unwrap();
    let target = manager.checkpoint(&before.tree_hash, 1);
    assert_eq!(manager.plan(&target, &current).unwrap().diff.modified, 1);
    manager.home = Some(home);
    assert!(matches!(
        manager.plan(&target, &current),
        Err(CheckpointError::Unavailable)
    ));
}

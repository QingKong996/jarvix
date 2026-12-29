use super::*;
use crate::agents::{AgentsTracker, InstructionSource};
use std::path::{Path, PathBuf};

struct Instructions;

impl InstructionSource for Instructions {
    fn global_dirs(&self) -> Vec<&Path> {
        vec![Path::new("global")]
    }

    fn resolve(&self, path: &Path) -> PathBuf {
        path.to_owned()
    }

    fn is_dir(&self, _: &Path) -> bool {
        false
    }

    fn read(&self, path: &Path) -> Option<String> {
        let parent = path.parent()?;
        Some(parent.file_name()?.to_string_lossy().into_owned())
    }

    fn tool_paths(&self, _: &str, _: &serde_json::Value) -> Vec<(PathBuf, bool)> {
        vec![]
    }
}

#[test]
fn workspace_paths_require_whole_components_and_strict_descendants() {
    let root = Path::new("work");
    assert!(within_workspace(root, root));
    assert_eq!(descendant_components(root, root), None);
    for path in ["working/sub", "work/../outside", "elsewhere/sub"] {
        assert!(!within_workspace(Path::new(path), root));
        assert_eq!(descendant_components(root, Path::new(path)), None);
    }
    let parts = descendant_components(root, Path::new("work/sub/src")).unwrap();
    assert_eq!(parts, ["sub", "src"]);
}

#[test]
fn switching_roots_filters_restored_instructions_and_keeps_the_global_file() {
    let core = Core::new(InterruptedAdapter);
    let mut tracker = AgentsTracker::new("old".into(), Instructions);
    assert_eq!(tracker.current_instructions(), None);
    tracker.sync_changes(&core);
    tracker.observe_path(&core, Path::new("nested/file"), false);
    tracker.observe_path(&core, Path::new("../outside/file"), false);
    assert_eq!(core.history().len(), 3);
    let mut restored = AgentsTracker::from_history("old".into(), Instructions, &core.history());
    let original = restored.current_instructions().unwrap();
    for expected in ["global", "old", "nested"] {
        assert!(original.contains(&format!("\n{expected}\n")));
    }
    let roots = vec![PathBuf::from("new"), PathBuf::from("extra")];
    restored.set_roots(roots.clone());
    assert_eq!(restored.roots(), roots);
    let current = restored.current_instructions().unwrap();
    assert!(current.contains("\nglobal\n"));
    assert!(!current.contains("old"));
    let snapshot = restored.snapshot_messages();
    assert_eq!(snapshot.len(), 3);
    for (message, name) in snapshot.iter().zip(["global", "new", "extra"]) {
        assert!(message.text.contains(&format!("\n{name}\n")));
    }
}

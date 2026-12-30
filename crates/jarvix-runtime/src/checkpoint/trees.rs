use super::*;
use crate::project::{
    DELEGATION_DIR, ProjectInfo, WorkspaceId, WorkspaceRoots, live, within_workspace,
};
use jarvix_core::StepSnapshot;
use jarvix_session::SessionCheckpoint;
use std::collections::BTreeMap;

type Result<T> = std::result::Result<T, CheckpointError>;
pub(super) type Subtrees = BTreeMap<WorkspaceId, String>;

pub(crate) struct WorkspaceTrees {
    pub(super) roots: WorkspaceRoots,
    pub(super) subtrees: Subtrees,
}

struct Change {
    id: WorkspaceId,
    root: PathBuf,
    target: String,
    remove: Vec<String>,
    checkout: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub diff: DiffSummary,
    pub skipped: Vec<String>,
    pub included: Vec<String>,
    changes: Vec<Change>,
}

impl CheckpointManager {
    pub fn for_project(info: &ProjectInfo, home: &Path) -> Self {
        Self::for_project_in(info, home, home)
    }

    pub(crate) fn for_project_in(info: &ProjectInfo, home: &Path, data_home: &Path) -> Self {
        let mut manager = Self::disabled(info.primary().to_owned());
        manager.project_id = info.project.id.clone();
        manager.roots = info
            .workspaces
            .iter()
            .map(|w| (w.id.clone(), w.path.clone()))
            .collect();
        manager.home = Some(clean_path(home));
        if info.read_only_reason().is_none() {
            manager.shadow_dir = Some(
                data_home
                    .join("checkpoints")
                    .join(format!("{}.git", info.project.id)),
            );
        }
        manager
    }

    fn workspace_git(
        &self,
        id: &WorkspaceId,
        root: &Path,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<Vec<u8>> {
        let dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        if !live(root) {
            return Err(CheckpointError::Unavailable);
        }
        let mut cmd = base_git_command(dir, Some(root));
        cmd.env(
            "GIT_INDEX_FILE",
            dir.join("indices").join(format!("{id}.index")),
        )
        .current_dir(root)
        .args(args);
        if args[0] == "add" {
            cmd.args(["--", "."]);
            if let Some(home) = &self.home
                && let Ok(rel) = home.strip_prefix(root)
            {
                let path = rel.to_str().ok_or(CheckpointError::Unavailable)?;
                cmd.arg(format!(
                    ":(top,literal,exclude){}",
                    path.replace(std::path::MAIN_SEPARATOR, "/")
                ));
            }
        }
        run_command_with_timeout(cmd, stdin, GIT_CAPTURE_TIMEOUT)
    }

    pub(crate) fn capture_workspaces(&self) -> Result<WorkspaceTrees> {
        let dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        let mut roots = WorkspaceRoots::new();
        let mut subtrees = Subtrees::new();
        for (id, root) in &self.roots {
            if !live(root)
                || is_dangerous_root(root, env::home_dir().as_deref())
                || self.home.as_ref().is_some_and(|home| {
                    root == home
                        || [
                            "checkpoints",
                            "sessions",
                            "archive",
                            "locks",
                            "whiteboards",
                            "btw",
                            DELEGATION_DIR,
                        ]
                        .iter()
                        .any(|name| within_workspace(root, &home.join(name)))
                })
            {
                warn!(
                    "Skipping unavailable or unsafe workspace {}",
                    root.display()
                );
                continue;
            }
            if roots.is_empty() {
                self.ensure_initialized(dir)?;
                fs::create_dir_all(dir.join("indices"))?;
            }
            self.workspace_git(id, root, &["add", "-A"], None)?;
            let bytes = self.workspace_git(id, root, &["write-tree"], None)?;
            let hash = String::from_utf8_lossy(&bytes);
            subtrees.insert(id.clone(), hash.trim().to_owned());
            roots.insert(id.clone(), root.clone());
        }
        if roots.is_empty() {
            return Err(CheckpointError::Unavailable);
        }
        Ok(WorkspaceTrees { roots, subtrees })
    }

    pub(super) fn write_tree(&self, subtrees: &Subtrees) -> Result<String> {
        let dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        let mut input = String::new();
        for (id, hash) in subtrees {
            input.push_str(&format!("040000 tree {hash}\t{id}\n"));
        }
        let out = self.run_git(
            dir,
            &["mktree"],
            Some(input.as_bytes()),
            GIT_CAPTURE_TIMEOUT,
        )?;
        let tree_hash = String::from_utf8_lossy(&out).trim().to_owned();
        read_or_init_baseline_bytes(dir);
        Ok(tree_hash)
    }

    fn subtrees(&self, hash: &str) -> Result<Subtrees> {
        if !valid_tree_hash(hash) {
            return Err(CheckpointError::SnapshotMissing);
        }
        let dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        let raw = self
            .run_git(dir, &["ls-tree", "-z", hash], None, GIT_CAPTURE_TIMEOUT)
            .map_err(|_| CheckpointError::SnapshotMissing)?;
        let mut trees = Subtrees::new();
        for entry in raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            let line = std::str::from_utf8(entry).map_err(|_| CheckpointError::SnapshotMissing)?;
            let (hash, id) = line
                .strip_prefix("040000 tree ")
                .and_then(|s| s.split_once('\t'))
                .ok_or(CheckpointError::SnapshotMissing)?;
            trees.insert(
                id.to_owned()
                    .try_into()
                    .map_err(|_| CheckpointError::SnapshotMissing)?,
                hash.to_owned(),
            );
        }
        Ok(trees)
    }

    pub(crate) fn plan(
        &self,
        target: &SessionCheckpoint,
        current: &WorkspaceTrees,
    ) -> Result<Plan> {
        if target.project_id != self.project_id {
            return Err(CheckpointError::SnapshotMissing);
        }
        let before = self.subtrees(
            target
                .tree_hash
                .as_deref()
                .ok_or(CheckpointError::SnapshotMissing)?,
        )?;
        let dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        let mut plan = Plan::default();
        for (id, old) in &target.roots {
            let (Some(root), Some(tree), Some(current)) = (
                current.roots.get(id),
                before.get(id),
                current.subtrees.get(id),
            ) else {
                plan.skipped
                    .push(format!("{} (removed or unavailable)", old.display()));
                continue;
            };
            plan.included.push(root.display().to_string());
            if tree == current {
                continue;
            }
            let raw = self.run_git(
                dir,
                &[
                    "diff-tree",
                    "-r",
                    "-z",
                    "--name-status",
                    "--no-renames",
                    tree,
                    current,
                ],
                None,
                GIT_CAPTURE_TIMEOUT,
            )?;
            std::str::from_utf8(&raw)
                .map_err(|_| CheckpointError::Git("Invalid UTF-8 path".into()))?;
            let (remove, checkout, diff) = parse_diff_tree_z(&raw);
            for rel in remove.iter().chain(checkout.iter()) {
                let path = root.join(rel);
                if !within_workspace(&path, root)
                    || self.home.as_ref().is_some_and(|home| {
                        within_workspace(home, root) && within_workspace(&path, home)
                    })
                {
                    return Err(CheckpointError::Unavailable);
                }
                if let Some(parent) = path.parent()
                    && clean_path(parent) != parent
                {
                    return Err(CheckpointError::Unavailable);
                }
            }
            plan.diff.added += diff.added;
            plan.diff.modified += diff.modified;
            plan.diff.deleted += diff.deleted;
            plan.changes.push(Change {
                id: id.clone(),
                root: root.clone(),
                target: tree.clone(),
                remove,
                checkout,
            });
        }
        for (id, root) in &self.roots {
            if !target.roots.contains_key(id) {
                plan.skipped
                    .push(format!("{} (absent from snapshot)", root.display()));
            }
        }
        Ok(plan)
    }

    pub(crate) fn restore(
        &mut self,
        target: &SessionCheckpoint,
        session_id: &str,
        seq: u64,
        now: i64,
        persist: impl FnOnce(StepSnapshot) -> Result<()>,
    ) -> Result<Plan> {
        let _lock = self.lock_shadow()?;
        let current = self.capture_workspaces()?;
        let plan = self.plan(target, &current)?;
        if plan.included.is_empty() {
            return Err(CheckpointError::Unavailable);
        }
        if plan.changes.is_empty() {
            return Ok(plan);
        }
        let backup = StepSnapshot {
            project_id: self.project_id.clone(),
            tree_hash: self.write_tree(&current.subtrees)?,
            roots: current.roots,
        };
        let backup_ref = self.pin_snapshot(
            session_id,
            seq,
            CheckpointKind::Backup,
            &backup.tree_hash,
            now,
        )?;
        if let Err(error) = persist(backup) {
            if let Some(dir) = &self.shadow_dir
                && let Err(cleanup) = self.run_git(
                    dir,
                    &["update-ref", "-d", &backup_ref],
                    None,
                    GIT_CAPTURE_TIMEOUT,
                )
            {
                warn!("Failed to release unrecorded backup {backup_ref}: {cleanup}");
            }
            return Err(error);
        }
        for change in &plan.changes {
            let Change {
                id,
                root,
                target,
                remove,
                checkout,
            } = change;
            self.workspace_git(id, root, &["read-tree", target], None)?;
            for rel in remove {
                remove_workspace_file(root, rel)?;
            }
            if !checkout.is_empty() {
                let mut paths = checkout.join("\0").into_bytes();
                paths.push(0);
                self.workspace_git(
                    id,
                    root,
                    &["checkout-index", "-f", "--stdin", "-z"],
                    Some(&paths),
                )?;
            }
        }
        self.set_last_tree_hash(if plan.skipped.is_empty() {
            target.tree_hash.clone()
        } else {
            None
        });
        Ok(plan)
    }
}

pub mod gc;
mod git;
mod trees;

#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    env, fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

pub use jarvix_session::CheckpointKind;
use thiserror::Error;
use tracing::warn;

pub use self::git::workspace_hash;
use self::{
    gc::{
        CHECKPOINTS_REF_PREFIX, DONE_REF_PREFIX, RefEntry, RetentionLimits, format_checkpoint_ref,
        format_done_ref, parse_checkpoint_ref, parse_done_ref, select_refs_to_prune,
    },
    git::{
        base_git_command, calibrate_baseline_bytes, clean_path, default_checkpoints_dir,
        dir_size_bytes, is_dangerous_root, next_global_turn_ordinal, parse_diff_tree_z,
        read_or_init_baseline_bytes, remove_workspace_file, run_command_with_timeout,
    },
};

const MAX_SIZE_PRUNE_ROUNDS: usize = 4;
const GIT_CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
const GIT_MAINTENANCE_TIMEOUT: Duration = Duration::from_secs(30);
const SHADOW_EXCLUDES: &str = "\
.git/
target/
node_modules/
.venv/
venv/
dist/
build/
.next/
.nuxt/
__pycache__/
";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub added: usize,
    pub modified: usize,
    pub deleted: usize,
}

impl DiffSummary {
    pub fn total(self) -> usize {
        self.added + self.modified + self.deleted
    }

    pub fn is_empty(self) -> bool {
        self.total() == 0
    }

    pub fn format_compact(self) -> String {
        if self.is_empty() {
            return "no file changes".into();
        }
        let mut parts = Vec::new();
        if self.added > 0 {
            parts.push(format!("+{}", self.added));
        }
        if self.modified > 0 {
            parts.push(format!("~{}", self.modified));
        }
        if self.deleted > 0 {
            parts.push(format!("-{}", self.deleted));
        }
        let noun = if self.total() == 1 { "file" } else { "files" };
        format!("{} {noun} ({})", self.total(), parts.join(" "))
    }
}

#[derive(Debug, Error)]
pub enum CheckpointError {
    #[error("file checkpoints are unavailable for this workspace")]
    Unavailable,
    #[error("checkpoint snapshot is no longer available in shadow storage")]
    SnapshotMissing,
    #[error("git checkpoint command timed out")]
    Timeout,
    #[error("git checkpoint command failed: {0}")]
    Git(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone)]
pub struct CheckpointManager {
    pub(crate) project_id: jarvix_core::ProjectId,
    roots: jarvix_core::WorkspaceRoots,
    home: Option<PathBuf>,
    project_root: PathBuf,
    shadow_dir: Option<PathBuf>,
    pub(crate) captured_roots: jarvix_core::WorkspaceRoots,
    last_tree_hash: Option<String>,
    active_step_turn: Option<(String, u64)>,
    step_ordinal: u64,
}

fn valid_tree_hash(hash: &str) -> bool {
    matches!(hash.len(), 40 | 64) && hash.bytes().all(|c| c.is_ascii_hexdigit())
}

impl CheckpointManager {
    pub(crate) fn lock_shadow(&self) -> Result<fs::File, CheckpointError> {
        let dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        fs::create_dir_all(dir.parent().ok_or(CheckpointError::Unavailable)?)?;
        let file = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.with_extension("lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn capture_lock(&self) -> Option<fs::File> {
        self.lock_shadow()
            .map_err(|error| warn!("checkpoint skipped: {error}"))
            .ok()
    }
    pub fn for_workspace(cwd: &Path) -> Self {
        let workspace_root = clean_path(cwd);
        let home = env::home_dir();
        if is_dangerous_root(&workspace_root, home.as_deref()) {
            return Self::disabled(workspace_root);
        }
        match default_checkpoints_dir(home.as_deref()) {
            Some(root) => Self::with_roots(workspace_root, root),
            None => Self::disabled(workspace_root),
        }
    }

    pub fn with_roots(project_root: PathBuf, checkpoints_dir: PathBuf) -> Self {
        let project_root = clean_path(&project_root);
        let shadow_dir =
            Some(checkpoints_dir.join(format!("{}.git", workspace_hash(&project_root))));
        Self {
            shadow_dir,
            ..Self::disabled(project_root)
        }
    }

    fn disabled(project_root: PathBuf) -> Self {
        Self {
            project_id: workspace_hash(&project_root)
                .try_into()
                .expect("valid hash"),
            roots: [(
                String::from("primary").try_into().unwrap(),
                project_root.clone(),
            )]
            .into(),
            home: None,
            project_root,
            shadow_dir: None,
            captured_roots: Default::default(),
            last_tree_hash: None,
            active_step_turn: None,
            step_ordinal: 0,
        }
    }

    pub fn set_last_tree_hash(&mut self, tree_hash: Option<String>) {
        self.last_tree_hash = tree_hash;
    }

    pub fn capture_turn(&mut self, session_id: &str, turn_seq: u64, now_ms: i64) -> Option<String> {
        self.captured_roots.clear();
        self.active_step_turn = Some((session_id.to_owned(), turn_seq));
        self.step_ordinal = 0;
        let _lock = self.capture_lock()?;
        let tree_hash = match self.capture() {
            Ok(snapshot) => {
                self.captured_roots = snapshot.roots;
                snapshot.tree_hash
            }
            Err(error) => {
                warn!("checkpoint turn capture skipped: {error}");
                return None;
            }
        };
        if let Err(error) = self.pin_snapshot(
            session_id,
            turn_seq,
            CheckpointKind::Turn,
            &tree_hash,
            now_ms,
        ) {
            warn!("checkpoint turn pin failed: {error}");
            return None;
        }
        self.last_tree_hash = Some(tree_hash.clone());
        Some(tree_hash)
    }

    pub fn clear_active_step_turn(&mut self) {
        self.active_step_turn = None;
        self.step_ordinal = 0;
    }

    pub fn capture_active_step_if_changed(
        &mut self,
        now_ms: i64,
    ) -> Option<jarvix_core::StepSnapshot> {
        let (session_id, turn_seq) = self.active_step_turn.clone()?;
        let tree_hash = self.capture_step_if_changed(&session_id, turn_seq, now_ms)?;
        Some(jarvix_core::StepSnapshot {
            tree_hash,
            project_id: self.project_id.clone(),
            roots: self.captured_roots.clone(),
        })
    }

    pub fn capture_step_if_changed(
        &mut self,
        session_id: &str,
        turn_seq: u64,
        now_ms: i64,
    ) -> Option<String> {
        let _lock = self.capture_lock()?;
        let tree_hash = match self.capture() {
            Ok(snapshot) => {
                self.captured_roots = snapshot.roots;
                snapshot.tree_hash
            }
            Err(error) => {
                warn!("checkpoint step capture skipped: {error}");
                return None;
            }
        };
        if self.last_tree_hash.as_deref() == Some(tree_hash.as_str()) {
            return None;
        }
        if let Err(error) = self.pin_snapshot(
            session_id,
            turn_seq,
            CheckpointKind::Step,
            &tree_hash,
            now_ms,
        ) {
            warn!("checkpoint step pin failed: {error}");
            return None;
        }
        self.last_tree_hash = Some(tree_hash.clone());
        if let Err(error) = self.prune_locked(Some((session_id, turn_seq))) {
            warn!("checkpoint step GC failed: {error}");
        }
        Some(tree_hash)
    }

    pub fn mark_turn_completed(&mut self, session_id: &str, turn_seq: u64, now_ms: i64) {
        let Some(_lock) = self.capture_lock() else {
            return;
        };
        let Some(shadow_dir) = self.shadow_dir.clone() else {
            return;
        };
        if !shadow_dir.join("HEAD").is_file() {
            return;
        }
        let tree_hash = match self.last_tree_hash.clone() {
            Some(hash) => hash,
            None => match self.capture() {
                Ok(snapshot) => snapshot.tree_hash,
                Err(_) => return,
            },
        };
        if let Ok(commit) = self.commit_tree(&shadow_dir, &tree_hash, now_ms) {
            let done_ref = format_done_ref(session_id, turn_seq);
            let _ = self.run_git(
                &shadow_dir,
                &["update-ref", &done_ref, &commit],
                None,
                GIT_CAPTURE_TIMEOUT,
            );
        }
        if let Err(error) = self.prune_locked(None) {
            warn!("checkpoint GC failed: {error}");
        }
    }

    pub fn capture_current_tree(&self) -> Result<String, CheckpointError> {
        let _lock = self.lock_shadow()?;
        Ok(self.capture()?.tree_hash)
    }
    pub fn tree_exists(&self, tree_hash: &str) -> bool {
        let Some(shadow_dir) = &self.shadow_dir else {
            return false;
        };
        if !valid_tree_hash(tree_hash) {
            return false;
        }
        let spec = format!("{tree_hash}^{{tree}}");
        self.run_git(
            shadow_dir,
            &["cat-file", "-e", &spec],
            None,
            GIT_CAPTURE_TIMEOUT,
        )
        .is_ok()
    }

    pub fn diff_between(&self, target_tree: &str, current_tree: &str) -> Option<DiffSummary> {
        let shadow_dir = self.shadow_dir.as_ref()?;
        if target_tree == current_tree {
            return Some(DiffSummary::default());
        }
        let raw = self
            .run_git(
                shadow_dir,
                &[
                    "diff-tree",
                    "-r",
                    "-z",
                    "--name-status",
                    "--no-renames",
                    target_tree,
                    current_tree,
                ],
                None,
                GIT_CAPTURE_TIMEOUT,
            )
            .ok()?;
        let (_, _, summary) = parse_diff_tree_z(&raw);
        Some(summary)
    }

    pub fn prune_stale(&self, active_turn: Option<(&str, u64)>) -> Result<usize, CheckpointError> {
        let _lock = self.lock_shadow()?;
        self.prune_locked(active_turn)
    }
    fn prune_locked(&self, active_turn: Option<(&str, u64)>) -> Result<usize, CheckpointError> {
        let shadow_dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        let baseline = read_or_init_baseline_bytes(shadow_dir);
        self.prune_stale_with_limits(active_turn, RetentionLimits::from_baseline_bytes(baseline))
    }

    pub(crate) fn prune_stale_with_limits(
        &self,
        active_turn: Option<(&str, u64)>,
        limits: RetentionLimits,
    ) -> Result<usize, CheckpointError> {
        let shadow_dir = self
            .shadow_dir
            .as_ref()
            .ok_or(CheckpointError::Unavailable)?;
        if !shadow_dir.join("HEAD").is_file() {
            return Ok(0);
        }

        let mut total_removed = 0usize;
        for _ in 0..MAX_SIZE_PRUNE_ROUNDS {
            let entries = self.list_checkpoint_refs(shadow_dir)?;
            let completed_turns = self.list_done_refs(shadow_dir)?;
            let current_bytes = dir_size_bytes(shadow_dir);
            let plan = select_refs_to_prune(
                &entries,
                &completed_turns,
                active_turn,
                current_bytes,
                limits,
            );
            let removed = plan.delete_checkpoint_refs.len();
            if removed == 0 {
                if current_bytes > limits.max_bytes {
                    calibrate_baseline_bytes(shadow_dir, current_bytes);
                }
                break;
            }
            for ref_name in plan
                .delete_checkpoint_refs
                .iter()
                .chain(plan.delete_done_refs.iter())
            {
                let _ = self.run_git(
                    shadow_dir,
                    &["update-ref", "-d", ref_name],
                    None,
                    GIT_CAPTURE_TIMEOUT,
                );
            }
            let _ = self.run_git(
                shadow_dir,
                &["gc", "--prune=now", "--quiet"],
                None,
                GIT_MAINTENANCE_TIMEOUT,
            );
            total_removed += removed;
        }
        Ok(total_removed)
    }

    pub fn delete_session_refs(&self, session_id: &str) -> Result<usize, CheckpointError> {
        let Some(shadow_dir) = self.shadow_dir.as_deref() else {
            return Ok(0);
        };
        let _lock = self.lock_shadow()?;
        if !shadow_dir.join("HEAD").is_file() {
            return Ok(0);
        }
        let cp_prefix = format!("{CHECKPOINTS_REF_PREFIX}{session_id}");
        let done_prefix = format!("{DONE_REF_PREFIX}{session_id}");
        let raw = self.run_git(
            shadow_dir,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &cp_prefix,
                &done_prefix,
            ],
            None,
            GIT_CAPTURE_TIMEOUT,
        )?;
        let mut batch = String::new();
        let mut count = 0usize;
        for ref_name in String::from_utf8_lossy(&raw)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            batch.push_str("delete ");
            batch.push_str(ref_name);
            batch.push('\n');
            count += 1;
        }
        if count == 0 {
            return Ok(0);
        }
        self.run_git(
            shadow_dir,
            &["update-ref", "--stdin"],
            Some(batch.as_bytes()),
            GIT_CAPTURE_TIMEOUT,
        )?;
        Ok(count)
    }

    fn list_checkpoint_refs(&self, shadow_dir: &Path) -> Result<Vec<RefEntry>, CheckpointError> {
        let raw = self.run_git(
            shadow_dir,
            &[
                "for-each-ref",
                "--format=%(refname)",
                CHECKPOINTS_REF_PREFIX,
            ],
            None,
            GIT_CAPTURE_TIMEOUT,
        )?;
        Ok(String::from_utf8_lossy(&raw)
            .lines()
            .filter_map(|line| parse_checkpoint_ref(line.trim()))
            .collect())
    }

    fn list_done_refs(&self, shadow_dir: &Path) -> Result<HashSet<(String, u64)>, CheckpointError> {
        let raw = self.run_git(
            shadow_dir,
            &["for-each-ref", "--format=%(refname)", DONE_REF_PREFIX],
            None,
            GIT_CAPTURE_TIMEOUT,
        )?;
        Ok(String::from_utf8_lossy(&raw)
            .lines()
            .filter_map(|line| parse_done_ref(line.trim()))
            .collect())
    }

    fn ensure_initialized(&self, shadow_dir: &Path) -> Result<(), CheckpointError> {
        if !shadow_dir.join("HEAD").is_file() {
            fs::create_dir_all(shadow_dir)?;
            let mut cmd = base_git_command(shadow_dir, None);
            cmd.args(["init", "--bare", "--quiet"]);
            run_command_with_timeout(cmd, None, GIT_CAPTURE_TIMEOUT)?;
            let exclude_path = shadow_dir.join("info").join("exclude");
            if let Some(parent) = exclude_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&exclude_path, SHADOW_EXCLUDES)?;
        }
        Ok(())
    }

    fn pin_snapshot(
        &mut self,
        session_id: &str,
        turn_seq: u64,
        kind: CheckpointKind,
        tree_hash: &str,
        now_ms: i64,
    ) -> Result<String, CheckpointError> {
        let shadow_dir = self
            .shadow_dir
            .clone()
            .ok_or(CheckpointError::Unavailable)?;
        let ordinal = match kind {
            CheckpointKind::Step => self.next_step_ordinal(session_id, turn_seq),
            CheckpointKind::Turn | CheckpointKind::Backup => next_global_turn_ordinal(&shadow_dir)?,
        };
        let ref_name = format_checkpoint_ref(session_id, turn_seq, kind, ordinal);
        let commit = self.commit_tree(&shadow_dir, tree_hash, now_ms)?;
        self.run_git(
            &shadow_dir,
            &["update-ref", &ref_name, &commit],
            None,
            GIT_CAPTURE_TIMEOUT,
        )?;
        Ok(ref_name)
    }

    fn next_step_ordinal(&mut self, session_id: &str, turn_seq: u64) -> u64 {
        let same_turn = self
            .active_step_turn
            .as_ref()
            .is_some_and(|(sid, seq)| sid == session_id && *seq == turn_seq);
        if !same_turn {
            self.active_step_turn = Some((session_id.to_owned(), turn_seq));
            self.step_ordinal = 0;
        }
        self.step_ordinal = self.step_ordinal.saturating_add(1);
        self.step_ordinal
    }

    fn commit_tree(
        &self,
        shadow_dir: &Path,
        tree_hash: &str,
        now_ms: i64,
    ) -> Result<String, CheckpointError> {
        let secs = now_ms.max(0) / 1_000;
        let date = format!("{secs} +0000");
        let mut cmd = base_git_command(shadow_dir, Some(&self.project_root));
        cmd.env("GIT_AUTHOR_NAME", "jarvix")
            .env("GIT_AUTHOR_EMAIL", "jarvix@local")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_NAME", "jarvix")
            .env("GIT_COMMITTER_EMAIL", "jarvix@local")
            .env("GIT_COMMITTER_DATE", &date)
            .args(["commit-tree", tree_hash, "-m", "jarvix checkpoint"]);
        let out = run_command_with_timeout(cmd, None, GIT_CAPTURE_TIMEOUT)?;
        let commit = String::from_utf8_lossy(&out).trim().to_owned();
        if commit.is_empty() {
            return Err(CheckpointError::Git(
                "commit-tree returned empty hash".into(),
            ));
        }
        Ok(commit)
    }

    fn run_git(
        &self,
        shadow_dir: &Path,
        args: &[&str],
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<Vec<u8>, CheckpointError> {
        let mut cmd = base_git_command(shadow_dir, Some(&self.project_root));
        cmd.args(args);
        run_command_with_timeout(cmd, stdin, timeout)
    }
}

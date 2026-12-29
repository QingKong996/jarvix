use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::{DateTime, SecondsFormat, Utc};
use jarvix_core::{Core, Message, TurnExitReason};
use jarvix_session::{CheckpointKind, Session, SessionCheckpoint};
use tracing::warn;
use uuid::Uuid;

use crate::{
    agents::AgentsTracker, checkpoint::CheckpointManager, checkpoint::DiffSummary,
    skills::SkillsTracker,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewindMode {
    ChatAndCode,
    CodeOnly,
    ChatOnly,
}

impl RewindMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::ChatAndCode => "Restore chat & code",
            Self::CodeOnly => "Restore code only",
            Self::ChatOnly => "Restore chat only",
        }
    }

    pub fn restores_code(self) -> bool {
        matches!(self, Self::ChatAndCode | Self::CodeOnly)
    }

    pub fn restores_chat(self) -> bool {
        matches!(self, Self::ChatAndCode | Self::ChatOnly)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindEntry {
    pub id: String,
    pub kind: CheckpointKind,
    pub label: String,
    pub created_at: DateTime<Utc>,
    pub diff: Option<DiffSummary>,
    pub included: Vec<String>,
    pub skipped: Vec<String>,
}

impl RewindEntry {
    pub fn available_modes(&self) -> Vec<RewindMode> {
        if self.diff.is_some() {
            vec![
                RewindMode::ChatAndCode,
                RewindMode::CodeOnly,
                RewindMode::ChatOnly,
            ]
        } else {
            vec![RewindMode::ChatOnly]
        }
    }
}

pub struct RewindResult {
    pub history: Option<Vec<Message>>,
    pub prefill: Option<String>,
    pub notice: String,
}

pub(crate) fn sync_last_tree_hash(
    session: &Session,
    checkpoints: &Arc<Mutex<CheckpointManager>>,
    clear_active: bool,
) {
    if let Ok(mut guard) = checkpoints.lock() {
        if clear_active {
            guard.clear_active_step_turn();
        }
        guard.set_last_tree_hash(session.last_tree_hash());
    }
}

pub(crate) fn finish_turn_checkpoint(
    session: &Session,
    checkpoints: &Arc<Mutex<CheckpointManager>>,
    turn_seq: u64,
    reason: &TurnExitReason,
) {
    let mut guard = checkpoints
        .lock()
        .expect("checkpoint manager lock poisoned");
    guard.clear_active_step_turn();
    if *reason == TurnExitReason::Completed {
        guard.mark_turn_completed(session.id(), turn_seq, Utc::now().timestamp_millis());
    }
}

pub(crate) fn capture_turn_checkpoint(
    session: &Session,
    checkpoints: &mut CheckpointManager,
    prompt: &str,
    prefill: Option<&str>,
) {
    let turn_seq = session.next_turn_seq();
    let history_len = session.message_count();
    let now = Utc::now();
    let tree_hash = checkpoints.capture_turn(session.id(), turn_seq, now.timestamp_millis());
    let checkpoint = SessionCheckpoint {
        id: Uuid::new_v4().to_string(),
        kind: CheckpointKind::Turn,
        turn_seq,
        history_len,
        tree_hash,
        project_id: checkpoints.project_id.clone(),
        roots: checkpoints.captured_roots.clone(),
        label: collapse_preview(prompt),
        prompt: prefill.map(str::to_owned),
        created_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
    };
    if let Err(error) = session.begin_turn_checkpoint(checkpoint) {
        warn!("failed to record turn checkpoint: {error}");
    }
}

pub(crate) fn build_rewind_entries(
    session: &Session,
    checkpoints: &CheckpointManager,
    capture: bool,
) -> Vec<RewindEntry> {
    let lock = capture.then(|| checkpoints.lock_shadow().ok()).flatten();
    let current_tree = lock
        .as_ref()
        .and_then(|_| checkpoints.capture_workspaces().ok());
    session
        .checkpoints()
        .into_iter()
        .rev()
        .map(|cp| {
            let mut plan = current_tree
                .as_ref()
                .and_then(|current| checkpoints.plan(&cp, current).ok())
                .unwrap_or_default();
            if plan.included.is_empty() && plan.skipped.is_empty() {
                plan.skipped.extend(
                    cp.roots.values().map(|path| {
                        format!("{} (snapshot or workspace unavailable)", path.display())
                    }),
                );
            }
            let diff = (!plan.included.is_empty()).then_some(plan.diff);
            let created_at = DateTime::parse_from_rfc3339(&cp.created_at)
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or(DateTime::UNIX_EPOCH);
            RewindEntry {
                id: cp.id,
                kind: cp.kind,
                label: cp.label,
                created_at,
                diff,
                included: plan.included,
                skipped: plan.skipped,
            }
        })
        .collect()
}

pub(crate) fn execute_rewind(
    workspace: &mut super::RuntimeState,
    core: &Core,
    checkpoint_id: &str,
    mode: RewindMode,
) -> Result<RewindResult, String> {
    let session = &workspace.session;
    let Some(target) = session.find_checkpoint(checkpoint_id) else {
        return Err(format!("checkpoint not found: {checkpoint_id}"));
    };

    let target_history = if mode.restores_chat() {
        match session.history_at_checkpoint(checkpoint_id) {
            Ok(history) => Some(history),
            Err(error) => {
                return Err(error.to_string());
            }
        }
    } else {
        None
    };

    let mut code_summary = None;
    if mode.restores_code() {
        let tree_hash = target
            .tree_hash
            .as_deref()
            .ok_or("selected checkpoint has no file snapshot")?;
        let mut checkpoints = workspace
            .checkpoints
            .lock()
            .expect("checkpoint manager lock poisoned");
        let now = Utc::now();
        if !checkpoints.tree_exists(tree_hash) || target.project_id != checkpoints.project_id {
            return Err("Snapshot unavailable".into());
        }
        workspace.shutdown_subagents();
        let turn_seq = session.next_turn_seq();
        let plan = checkpoints
            .restore(
                &target,
                session.id(),
                turn_seq,
                now.timestamp_millis(),
                |snapshot| {
                    let backup = SessionCheckpoint {
                        id: Uuid::new_v4().to_string(),
                        kind: CheckpointKind::Backup,
                        turn_seq,
                        history_len: session.message_count(),
                        tree_hash: Some(snapshot.tree_hash),
                        project_id: snapshot.project_id,
                        roots: snapshot.roots,
                        label: format!("Before rewind to {}", target.label),
                        prompt: None,
                        created_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
                    };
                    session
                        .ensure_persisted()
                        .and_then(|()| session.record_checkpoint(backup))
                        .map_err(std::io::Error::other)?;
                    Ok(())
                },
            )
            .map_err(|e| e.to_string())?;
        let mut summary = plan.diff.format_compact();
        if !plan.skipped.is_empty() {
            summary.push_str(&format!(" · Skipped {}", plan.skipped.join(", ")));
        }
        code_summary = Some(summary);
    } else {
        workspace.shutdown_subagents();
    }

    let cwd = &workspace.cwd;
    let agents = &mut workspace.agents;
    let skills = &mut workspace.skills;
    let mut updated_view_history = None;

    match mode {
        RewindMode::ChatAndCode => {
            if let Some(history) = target_history {
                let updated = match core.rewind_history(history, None) {
                    Ok(updated) => updated,
                    Err(error) => {
                        return Err(error.to_string());
                    }
                };
                refresh_trackers(cwd, agents, skills, &updated);
                updated_view_history = Some(updated);
            }
        }
        RewindMode::ChatOnly => {
            if let Some(history) = target_history {
                let notice_prompt = chat_only_rewind_prompt(&target.label);
                let updated = match core.rewind_history(history, Some(notice_prompt)) {
                    Ok(updated) => updated,
                    Err(error) => {
                        return Err(error.to_string());
                    }
                };
                refresh_trackers(cwd, agents, skills, &updated);
                updated_view_history = Some(updated);
            }
        }
        RewindMode::CodeOnly => {
            let summary = code_summary.as_deref().unwrap_or("no file changes");
            let notice_prompt = code_only_rewind_prompt(&target.label, summary);
            if let Err(error) = core.inject_system(notice_prompt) {
                warn!("failed to inject code rewind notice: {error}");
            }
        }
    }

    let notice = match (mode, code_summary) {
        (RewindMode::ChatAndCode, Some(summary)) => format!("· Rewound chat & {summary}"),
        (RewindMode::CodeOnly, Some(summary)) => format!("· Rewound {summary}"),
        _ => "· Rewound chat".into(),
    };
    Ok(RewindResult {
        history: updated_view_history,
        prefill: target.prompt,
        notice,
    })
}

fn refresh_trackers(
    cwd: &Path,
    agents: &mut AgentsTracker,
    skills: &mut SkillsTracker,
    history: &[Message],
) {
    let roots = agents.roots().to_vec();
    *agents = AgentsTracker::from_history(cwd.to_path_buf(), agents.source().clone(), history);
    *skills = SkillsTracker::from_history(cwd.to_path_buf(), skills.dirs().clone(), history);
    agents.set_roots(roots.clone());
    skills.set_roots(roots);
}

fn code_only_rewind_prompt(label: &str, summary: &str) -> String {
    format!(
        "Workspace files were restored to checkpoint \"{label}\" ({summary}). Previously read or modified files may now differ from earlier messages; re-read files before making assumptions."
    )
}

fn chat_only_rewind_prompt(label: &str) -> String {
    format!(
        "Conversation history was rewound to checkpoint \"{label}\", while workspace files were left unchanged. Files on disk may contain edits made after this point; re-read files before making assumptions."
    )
}

fn collapse_preview(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

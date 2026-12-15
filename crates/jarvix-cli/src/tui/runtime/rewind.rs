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
    agents::AgentsTracker,
    checkpoint::CheckpointManager,
    skills::SkillsTracker,
    tui::state::{Chat, RewindEntry, RewindMode},
};

pub(super) fn sync_last_tree_hash(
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

pub(super) fn finish_turn_checkpoint(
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

pub(super) fn capture_turn_checkpoint(
    session: &Session,
    checkpoints: &mut CheckpointManager,
    core: &Core,
    prompt: &str,
    prefill: Option<&str>,
) {
    let turn_seq = session.next_turn_seq();
    let history_len = core.history().len();
    let now = Utc::now();
    let tree_hash = checkpoints.capture_turn(session.id(), turn_seq, now.timestamp_millis());
    let checkpoint = SessionCheckpoint {
        id: Uuid::new_v4().to_string(),
        kind: CheckpointKind::Turn,
        turn_seq,
        history_len,
        tree_hash,
        label: collapse_preview(prompt),
        prompt: prefill.map(str::to_owned),
        created_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
    };
    if let Err(error) = session.begin_turn_checkpoint(checkpoint) {
        warn!("failed to record turn checkpoint: {error}");
    }
}

pub(super) fn build_rewind_entries(
    session: &Session,
    checkpoints: &CheckpointManager,
) -> Vec<RewindEntry> {
    let current_tree = checkpoints.capture_current_tree().ok();
    session
        .checkpoints()
        .into_iter()
        .rev()
        .map(|cp| {
            let diff = cp.tree_hash.as_deref().and_then(|target| {
                current_tree
                    .as_deref()
                    .and_then(|now_tree| checkpoints.diff_between(target, now_tree))
            });
            let created_at = DateTime::parse_from_rfc3339(&cp.created_at)
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or(DateTime::UNIX_EPOCH);
            RewindEntry {
                id: cp.id,
                kind: cp.kind,
                label: cp.label,
                created_at,
                diff,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_rewind(
    cwd: &Path,
    session: &Session,
    checkpoints: &mut CheckpointManager,
    agents: &mut AgentsTracker,
    skills: &mut SkillsTracker,
    chat: &mut Chat,
    core: &Core,
    checkpoint_id: &str,
    mode: RewindMode,
) {
    let Some(target) = session.find_checkpoint(checkpoint_id) else {
        chat.show_error(format!("checkpoint not found: {checkpoint_id}"));
        return;
    };

    let target_history = if mode.restores_chat() {
        match session.history_at_checkpoint(checkpoint_id) {
            Ok(history) => Some(history),
            Err(error) => {
                chat.show_error(error.to_string());
                return;
            }
        }
    } else {
        None
    };

    let mut code_summary = None;
    if mode.restores_code() {
        let Some(tree_hash) = target.tree_hash.as_deref() else {
            chat.show_error("selected checkpoint has no file snapshot".into());
            return;
        };
        let now = Utc::now();
        match checkpoints.restore_tree(
            tree_hash,
            session.id(),
            target.turn_seq,
            now.timestamp_millis(),
        ) {
            Ok((backup_tree, diff)) => {
                if let Some(backup_hash) = backup_tree {
                    let backup = SessionCheckpoint {
                        id: Uuid::new_v4().to_string(),
                        kind: CheckpointKind::Backup,
                        turn_seq: session.next_turn_seq(),
                        history_len: core.history().len(),
                        tree_hash: Some(backup_hash),
                        label: format!("Before rewind to {}", target.label),
                        prompt: None,
                        created_at: now.to_rfc3339_opts(SecondsFormat::Secs, true),
                    };
                    if let Err(error) = session.record_checkpoint(backup) {
                        warn!("failed to record backup checkpoint: {error}");
                    }
                }
                code_summary = Some(diff.format_compact());
            }
            Err(error) => {
                chat.show_error(error.to_string());
                return;
            }
        }
    }

    let mut updated_view_history = None;

    match mode {
        RewindMode::ChatAndCode => {
            if let Some(history) = target_history {
                let updated = match core.rewind_history(history, None) {
                    Ok(updated) => updated,
                    Err(error) => {
                        chat.show_error(error.to_string());
                        return;
                    }
                };
                refresh_trackers(cwd, agents, skills, chat, core, &updated);
                updated_view_history = Some(updated);
            }
        }
        RewindMode::ChatOnly => {
            if let Some(history) = target_history {
                let notice_prompt = chat_only_rewind_prompt(&target.label);
                let updated = match core.rewind_history(history, Some(notice_prompt)) {
                    Ok(updated) => updated,
                    Err(error) => {
                        chat.show_error(error.to_string());
                        return;
                    }
                };
                refresh_trackers(cwd, agents, skills, chat, core, &updated);
                updated_view_history = Some(updated);
            }
        }
        RewindMode::CodeOnly => {
            let summary = code_summary.as_deref().unwrap_or("no file changes");
            let notice_prompt = code_only_rewind_prompt(&target.label, summary);
            if let Err(error) = core.inject_system(notice_prompt) {
                warn!("failed to inject code rewind notice: {error}");
            }
            chat.set_context_tokens(
                core.estimated_context_tokens(chat.active_model(), &chat.active_model_options()),
            );
        }
    }

    let prefill = target.prompt.as_deref();
    let notice = match (mode, code_summary) {
        (RewindMode::ChatAndCode, Some(summary)) => format!("· Rewound chat & {summary}"),
        (RewindMode::CodeOnly, Some(summary)) => format!("· Rewound {summary}"),
        _ => "· Rewound chat".into(),
    };
    chat.apply_rewind_view(updated_view_history.as_deref(), prefill, notice);
}

fn refresh_trackers(
    cwd: &Path,
    agents: &mut AgentsTracker,
    skills: &mut SkillsTracker,
    chat: &mut Chat,
    core: &Core,
    history: &[Message],
) {
    *agents = AgentsTracker::from_history(cwd.to_path_buf(), agents.dirs().clone(), history);
    *skills = SkillsTracker::from_history(cwd.to_path_buf(), skills.dirs().clone(), history);
    chat.set_context_tokens(
        core.estimated_context_tokens(chat.active_model(), &chat.active_model_options()),
    );
    chat.set_skills(skills.list_entries());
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

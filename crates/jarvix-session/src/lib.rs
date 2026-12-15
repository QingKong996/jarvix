mod compact;
mod io;
mod store;

#[cfg(test)]
mod tests;

use std::{
    fs::{self, OpenOptions},
    io::{self as stdio, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use chrono::{SecondsFormat, Utc};
use futures_util::future::BoxFuture;
use jarvix_core::{
    CompactError, CompactionKind, CompactionOutcome, ConversationSession, ManualCompactionContext,
    Message, ModelAdapter, ModelOptions, StepCompactionContext, StepCompactionExit, TokenUsage,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

pub use self::{
    compact::prune_tool_outputs,
    store::{ArchivedSessionSummary, SessionStore, SessionSummary},
};
use self::{
    compact::{run_manual_compaction, run_step_compaction},
    io::replay_history_until_checkpoint,
};

pub(crate) const SESSION_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    Turn,
    Step,
    Backup,
}

impl CheckpointKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Step => "step",
            Self::Backup => "backup",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "turn" => Some(Self::Turn),
            "step" => Some(Self::Step),
            "backup" => Some(Self::Backup),
            _ => None,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::Turn => "[turn]",
            Self::Step => "[step]",
            Self::Backup => "[backup]",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CompactionTag {
    Compaction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CheckpointTag {
    Checkpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RewindTag {
    Rewind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ArchiveTag {
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCheckpoint {
    pub id: String,
    pub kind: CheckpointKind,
    pub turn_seq: u64,
    pub history_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_hash: Option<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct CompactionRecord {
    role: CompactionTag,
    kind: CompactionKind,
    messages: Vec<Message>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CheckpointRecord {
    role: CheckpointTag,
    #[serde(flatten)]
    checkpoint: SessionCheckpoint,
}

#[derive(Debug, Serialize, Deserialize)]
struct RewindRecord {
    role: RewindTag,
    messages: Vec<Message>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ArchiveRecord {
    pub(crate) role: ArchiveTag,
    pub(crate) archived_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum SessionRecord {
    Compaction(CompactionRecord),
    Checkpoint(CheckpointRecord),
    Rewind(RewindRecord),
    Archive(ArchiveRecord),
    Message(Message),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub version: u32,
    pub id: String,
    pub cwd: String,
    pub model: String,
    pub created_at: String,
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("could not determine home directory for sessions")]
    NoHomeDir,
    #[error("no sessions found for this workspace")]
    NoWorkspaceSessions,
    #[error("session not found: {0}")]
    NotFound(String),
    #[error("session {0} is archived; restore it via /archive first")]
    Archived(String),
    #[error("session already exists: {0}")]
    AlreadyExists(String),
    #[error("session id prefix is ambiguous: {0}")]
    AmbiguousId(String),
    #[error("invalid session file {path}: {reason}")]
    InvalidFile { path: PathBuf, reason: String },
    #[error("unsupported session version {0}")]
    UnsupportedVersion(u32),
    #[error(transparent)]
    Io(#[from] stdio::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Default)]
struct SessionState {
    messages: Vec<Message>,
    header_written: bool,
    persisted_len: usize,
    checkpoints: Vec<SessionCheckpoint>,
    pending_checkpoints: Vec<SessionCheckpoint>,
    active_turn_seq: Option<u64>,
    last_usage: Option<TokenUsage>,
    last_usage_history_len: usize,
}

#[derive(Debug)]
pub struct Session {
    pub(crate) meta: SessionMeta,
    path: Option<PathBuf>,
    state: Mutex<SessionState>,
}

impl Session {
    pub(crate) fn new_backed(meta: SessionMeta, path: PathBuf) -> Self {
        Self {
            meta,
            path: Some(path),
            state: Mutex::new(SessionState::default()),
        }
    }

    pub fn in_memory() -> Self {
        let id = Uuid::new_v4().to_string();
        let meta = SessionMeta {
            version: SESSION_VERSION,
            id,
            cwd: String::new(),
            model: String::new(),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        Self {
            meta,
            path: None,
            state: Mutex::new(SessionState::default()),
        }
    }

    pub(crate) fn from_disk(
        meta: SessionMeta,
        path: PathBuf,
        messages: Vec<Message>,
        checkpoints: Vec<SessionCheckpoint>,
    ) -> Self {
        let persisted_len = messages.len();
        Self {
            meta,
            path: Some(path),
            state: Mutex::new(SessionState {
                messages,
                header_written: true,
                persisted_len,
                checkpoints,
                pending_checkpoints: Vec::new(),
                active_turn_seq: None,
                last_usage: None,
                last_usage_history_len: 0,
            }),
        }
    }

    pub fn id(&self) -> &str {
        &self.meta.id
    }

    pub fn model(&self) -> &str {
        &self.meta.model
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn messages(&self) -> Vec<Message> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .messages
            .clone()
    }

    pub fn last_usage(&self) -> Option<TokenUsage> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .last_usage
    }

    pub fn push(&self, message: Message) -> Result<(), SessionError> {
        self.append(&[message])
    }

    pub fn append(&self, messages: &[Message]) -> Result<(), SessionError> {
        if messages.is_empty() {
            return Ok(());
        }
        let mut state = self.state.lock().expect("session state lock poisoned");
        state.messages.extend_from_slice(messages);
        self.flush_pending_locked(&mut state)
    }

    pub fn compact(
        &self,
        kind: CompactionKind,
        messages: Vec<Message>,
    ) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        self.apply_compaction_locked(&mut state, kind, messages)
    }

    pub fn rewind(&self, messages: Vec<Message>) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        state.messages = messages;
        state.last_usage = None;
        state.last_usage_history_len = 0;
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let mut buffer = String::new();
        if !state.header_written {
            buffer.push_str(&serde_json::to_string(&self.meta)?);
            buffer.push('\n');
        }
        for checkpoint in state.pending_checkpoints.drain(..) {
            let record = CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint,
            };
            buffer.push_str(&serde_json::to_string(&record)?);
            buffer.push('\n');
        }
        let record = RewindRecord {
            role: RewindTag::Rewind,
            messages: state.messages.clone(),
        };
        buffer.push_str(&serde_json::to_string(&record)?);
        buffer.push('\n');
        append_raw(path, &buffer)?;
        state.header_written = true;
        state.persisted_len = state.messages.len();
        Ok(())
    }

    pub fn checkpoints(&self) -> Vec<SessionCheckpoint> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .clone()
    }

    pub fn find_checkpoint(&self, id: &str) -> Option<SessionCheckpoint> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .iter()
            .find(|cp| cp.id == id)
            .cloned()
    }

    pub fn last_tree_hash(&self) -> Option<String> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .iter()
            .rev()
            .find_map(|cp| cp.tree_hash.clone())
    }

    pub fn next_turn_seq(&self) -> u64 {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .iter()
            .map(|cp| cp.turn_seq)
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn begin_turn_checkpoint(&self, checkpoint: SessionCheckpoint) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        state.active_turn_seq = Some(checkpoint.turn_seq);
        self.record_checkpoint_locked(&mut state, checkpoint)
    }

    pub fn take_active_turn_seq(&self) -> Option<u64> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .active_turn_seq
            .take()
    }

    pub fn record_checkpoint(&self, checkpoint: SessionCheckpoint) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        self.record_checkpoint_locked(&mut state, checkpoint)
    }

    pub fn history_at_checkpoint(&self, checkpoint_id: &str) -> Result<Vec<Message>, SessionError> {
        let state = self.state.lock().expect("session state lock poisoned");
        if state.header_written
            && let Some(path) = self.path.as_deref()
            && path.is_file()
            && let Some(replayed) = replay_history_until_checkpoint(path, checkpoint_id)?
        {
            return Ok(replayed);
        }
        let cp = state
            .checkpoints
            .iter()
            .find(|cp| cp.id == checkpoint_id)
            .ok_or_else(|| SessionError::NotFound(checkpoint_id.to_owned()))?;
        let end = cp.history_len.min(state.messages.len());
        Ok(state.messages[..end].to_vec())
    }

    fn record_checkpoint_locked(
        &self,
        state: &mut SessionState,
        checkpoint: SessionCheckpoint,
    ) -> Result<(), SessionError> {
        state.checkpoints.push(checkpoint.clone());
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        if !state.header_written {
            state.pending_checkpoints.push(checkpoint);
            return Ok(());
        }
        let record = CheckpointRecord {
            role: CheckpointTag::Checkpoint,
            checkpoint,
        };
        let mut line = serde_json::to_string(&record)?;
        line.push('\n');
        append_raw(path, &line)
    }

    fn flush_pending_locked(&self, state: &mut SessionState) -> Result<(), SessionError> {
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        if state.messages.len() <= state.persisted_len {
            return Ok(());
        }
        if !state.header_written
            && !state
                .messages
                .iter()
                .any(|message| matches!(message, Message::User(_)))
        {
            return Ok(());
        }

        let mut buffer = String::new();
        if !state.header_written {
            buffer.push_str(&serde_json::to_string(&self.meta)?);
            buffer.push('\n');
        }
        let split = state
            .pending_checkpoints
            .first()
            .map_or(state.persisted_len, |cp| {
                cp.history_len
                    .clamp(state.persisted_len, state.messages.len())
            });
        for message in &state.messages[state.persisted_len..split] {
            buffer.push_str(&serde_json::to_string(message)?);
            buffer.push('\n');
        }
        for checkpoint in state.pending_checkpoints.drain(..) {
            let record = CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint,
            };
            buffer.push_str(&serde_json::to_string(&record)?);
            buffer.push('\n');
        }
        for message in &state.messages[split..] {
            buffer.push_str(&serde_json::to_string(message)?);
            buffer.push('\n');
        }
        append_raw(path, &buffer)?;

        state.header_written = true;
        state.persisted_len = state.messages.len();
        Ok(())
    }

    fn apply_compaction_locked(
        &self,
        state: &mut SessionState,
        kind: CompactionKind,
        messages: Vec<Message>,
    ) -> Result<(), SessionError> {
        if messages.is_empty() {
            return Ok(());
        }
        state.messages = messages;
        state.last_usage = None;
        state.last_usage_history_len = 0;
        let Some(path) = self.path.as_deref() else {
            return Ok(());
        };
        let mut buffer = String::new();
        if !state.header_written {
            buffer.push_str(&serde_json::to_string(&self.meta)?);
            buffer.push('\n');
        }
        for checkpoint in state.pending_checkpoints.drain(..) {
            let record = CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint,
            };
            buffer.push_str(&serde_json::to_string(&record)?);
            buffer.push('\n');
        }
        let record = CompactionRecord {
            role: CompactionTag::Compaction,
            kind,
            messages: state.messages.clone(),
        };
        buffer.push_str(&serde_json::to_string(&record)?);
        buffer.push('\n');
        append_raw(path, &buffer)?;

        state.header_written = true;
        state.persisted_len = state.messages.len();
        Ok(())
    }
}

impl ConversationSession for Session {
    fn id(&self) -> Option<&str> {
        Some(self.id())
    }

    fn messages(&self) -> Vec<Message> {
        Session::messages(self)
    }

    fn append(&self, messages: &[Message]) {
        if let Err(error) = Session::append(self, messages) {
            warn!("failed to save session: {error}");
        }
    }

    fn replace(&self, messages: Vec<Message>) {
        let mut state = self.state.lock().expect("session state lock poisoned");
        state.messages = messages;
        state.last_usage = None;
        state.last_usage_history_len = 0;
        state.persisted_len = if state.header_written {
            state.messages.len()
        } else {
            0
        };
    }

    fn rewind(&self, messages: Vec<Message>) {
        if let Err(error) = Session::rewind(self, messages) {
            warn!("failed to record rewind: {error}");
        }
    }

    fn record_usage(&self, usage: TokenUsage, unmeasured_tail: usize) {
        let mut state = self.state.lock().expect("session state lock poisoned");
        state.last_usage = Some(usage);
        state.last_usage_history_len = state.messages.len().saturating_sub(unmeasured_tail);
    }

    fn last_usage(&self) -> Option<TokenUsage> {
        Session::last_usage(self)
    }

    fn estimated_tokens(
        &self,
        adapter: &dyn ModelAdapter,
        model: &str,
        options: &ModelOptions,
        system: Option<&str>,
    ) -> u64 {
        let state = self.state.lock().expect("session state lock poisoned");
        estimate_state_tokens(&state, adapter, model, options, system, &[])
    }

    fn compact_for_step<'a>(
        &'a self,
        ctx: StepCompactionContext<'a>,
    ) -> BoxFuture<'a, StepCompactionExit> {
        Box::pin(async move {
            let (work, current_tokens) = {
                let state = self.state.lock().expect("session state lock poisoned");
                let tokens = estimate_state_tokens(
                    &state,
                    ctx.adapter,
                    ctx.model,
                    ctx.options,
                    ctx.system,
                    ctx.pending_messages,
                );
                (state.messages.clone(), tokens)
            };
            let run = run_step_compaction(work, current_tokens, ctx).await;
            if let Some((kind, compacted)) = run.updated
                && let Err(error) = self.compact(kind, compacted)
            {
                warn!("failed to save compaction checkpoint: {error}");
            }
            run.exit
        })
    }

    fn compact_manual<'a>(
        &'a self,
        ctx: ManualCompactionContext<'a>,
    ) -> BoxFuture<'a, Result<CompactionOutcome, CompactError>> {
        Box::pin(async move {
            let (snapshot, before_tokens) = {
                let state = self.state.lock().expect("session state lock poisoned");
                let tokens = estimate_state_tokens(
                    &state,
                    ctx.adapter,
                    ctx.request.model.trim(),
                    &ctx.request.options,
                    ctx.system,
                    &[],
                );
                (state.messages.clone(), tokens)
            };
            let (compacted, outcome) = run_manual_compaction(snapshot, before_tokens, ctx).await?;
            if let Err(error) = self.compact(outcome.kind, compacted) {
                warn!("failed to save compaction checkpoint: {error}");
            }
            Ok(outcome)
        })
    }

    fn on_step_completed(&self, summary: &str, history_len: usize, snapshot: Option<&str>) {
        let Some(tree_hash) = snapshot else {
            return;
        };
        let mut state = self.state.lock().expect("session state lock poisoned");
        let Some(turn_seq) = state.active_turn_seq else {
            return;
        };
        let checkpoint = SessionCheckpoint {
            id: Uuid::new_v4().to_string(),
            kind: CheckpointKind::Step,
            turn_seq,
            history_len,
            tree_hash: Some(tree_hash.to_owned()),
            label: collapse_preview(summary),
            prompt: None,
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        if let Err(error) = self.record_checkpoint_locked(&mut state, checkpoint) {
            warn!("failed to record step checkpoint: {error}");
        }
    }
}

fn estimate_state_tokens(
    state: &SessionState,
    adapter: &dyn ModelAdapter,
    model: &str,
    options: &ModelOptions,
    system: Option<&str>,
    pending: &[Message],
) -> u64 {
    if let Some(usage) = state.last_usage {
        let extra_in_session: u64 = state
            .messages
            .get(state.last_usage_history_len..)
            .unwrap_or(&[])
            .iter()
            .map(|msg| adapter.estimate_message_tokens(model, options, msg))
            .sum();
        let extra_pending: u64 = pending
            .iter()
            .map(|msg| adapter.estimate_message_tokens(model, options, msg))
            .sum();
        usage
            .input_tokens
            .saturating_add(usage.output_tokens)
            .saturating_add(extra_in_session)
            .saturating_add(extra_pending)
    } else if pending.is_empty() {
        adapter.estimate_tokens(model, options, system, &state.messages)
    } else {
        let mut combined = Vec::with_capacity(state.messages.len() + pending.len());
        combined.extend(state.messages.iter().cloned());
        combined.extend(pending.iter().cloned());
        adapter.estimate_tokens(model, options, system, &combined)
    }
}

fn append_raw(path: &Path, buffer: &str) -> Result<(), SessionError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(buffer.as_bytes())?;
    file.flush()?;
    Ok(())
}

fn collapse_preview(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

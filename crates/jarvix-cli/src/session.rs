mod io;

#[cfg(test)]
mod tests;

use std::{
    env,
    fs::{self, OpenOptions},
    io::{self as stdio, Write},
    path::{Path, PathBuf},
};

use chrono::{DateTime, Local, SecondsFormat, Utc};
use jarvix_core::{CompactionKind, Message};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

use self::io::{
    delete_session_in_dir, display_path, exact_session_path, read_session_file,
    replay_history_until_checkpoint, resolve_session_path, summarize, workspace_key,
};
use crate::checkpoint::CheckpointKind;

const SESSION_VERSION: u32 = 1;
const SESSIONS_SUBDIR: &str = "sessions";
const ARCHIVE_SUBDIR: &str = "archive";
const JARVIX_DIR: &str = ".jarvix";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";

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
enum ArchiveTag {
    Archive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SessionCheckpoint {
    pub(crate) id: String,
    pub(crate) kind: CheckpointKind,
    pub(crate) turn_seq: u64,
    pub(crate) history_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tree_hash: Option<String>,
    pub(crate) label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) prompt: Option<String>,
    pub(crate) created_at: String,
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
struct ArchiveRecord {
    role: ArchiveTag,
    archived_at: String,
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
pub(crate) struct SessionMeta {
    pub(crate) version: u32,
    pub(crate) id: String,
    pub(crate) cwd: String,
    pub(crate) model: String,
    pub(crate) created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionSummary {
    pub(crate) id: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: DateTime<Utc>,
    pub(crate) turns: usize,
    pub(crate) preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ArchivedSessionSummary {
    pub(crate) id: String,
    pub(crate) archived_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
    pub(crate) turns: usize,
    pub(crate) preview: String,
}

#[derive(Debug, Error)]
pub(crate) enum SessionError {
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

#[derive(Debug, Clone)]
pub(crate) struct SessionStore {
    dir: PathBuf,
    archive_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) struct Session {
    meta: SessionMeta,
    path: PathBuf,
    header_written: bool,
    persisted_len: usize,
    pending_compaction: Option<CompactionKind>,
    checkpoints: Vec<SessionCheckpoint>,
    pending_checkpoints: Vec<SessionCheckpoint>,
}

impl SessionStore {
    pub(crate) fn default_location() -> Result<Self, SessionError> {
        let base = if let Some(home) = env::var_os(JARVIX_HOME_ENV)
            && !home.is_empty()
        {
            PathBuf::from(home)
        } else {
            env::home_dir()
                .ok_or(SessionError::NoHomeDir)?
                .join(JARVIX_DIR)
        };
        Ok(Self::new(
            base.join(SESSIONS_SUBDIR),
            base.join(ARCHIVE_SUBDIR),
        ))
    }

    pub(crate) fn new(dir: PathBuf, archive_dir: PathBuf) -> Self {
        Self { dir, archive_dir }
    }

    pub(crate) fn create(&self, cwd: &Path, model: impl Into<String>) -> Session {
        let id = Uuid::new_v4().to_string();
        let meta = SessionMeta {
            version: SESSION_VERSION,
            id: id.clone(),
            cwd: display_path(cwd),
            model: model.into(),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        let path = self.dir.join(format!("{id}.jsonl"));
        Session {
            meta,
            path,
            header_written: false,
            persisted_len: 0,
            pending_compaction: None,
            checkpoints: Vec::new(),
            pending_checkpoints: Vec::new(),
        }
    }

    pub(crate) fn open(&self, id_or_prefix: &str) -> Result<(Session, Vec<Message>), SessionError> {
        match resolve_session_path(&self.dir, id_or_prefix) {
            Ok(path) => read_session_file(&path).map(|parsed| (parsed.session, parsed.messages)),
            Err(SessionError::NotFound(missing)) => {
                if let Ok(archived_path) = resolve_session_path(&self.archive_dir, id_or_prefix) {
                    let archived_id = archived_path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or(&missing)
                        .to_owned();
                    return Err(SessionError::Archived(archived_id));
                }
                Err(SessionError::NotFound(missing))
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn open_latest_for_workspace(
        &self,
        cwd: &Path,
    ) -> Result<(Session, Vec<Message>), SessionError> {
        let summaries = self.list_for_workspace(cwd)?;
        let latest = summaries.first().ok_or(SessionError::NoWorkspaceSessions)?;
        self.open(&latest.id)
    }

    pub(crate) fn list_for_workspace(
        &self,
        cwd: &Path,
    ) -> Result<Vec<SessionSummary>, SessionError> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }

        let target = workspace_key(cwd);
        let mut summaries = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            match read_session_file(&path) {
                Ok(parsed) => {
                    if workspace_key(Path::new(&parsed.session.meta.cwd)) != target {
                        continue;
                    }
                    summaries.push(summarize(
                        &parsed.session.meta,
                        &parsed.messages,
                        parsed.initial_preview.as_deref(),
                        &path,
                    ));
                }
                Err(error) => {
                    warn!("skipping unreadable session {}: {error}", path.display());
                }
            }
        }

        summaries.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| right.created_at.cmp(&left.created_at))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(summaries)
    }

    pub(crate) fn list_archived_for_workspace(
        &self,
        cwd: &Path,
    ) -> Result<Vec<ArchivedSessionSummary>, SessionError> {
        if !self.archive_dir.exists() {
            return Ok(Vec::new());
        }

        let target = workspace_key(cwd);
        let mut summaries = Vec::new();
        for entry in fs::read_dir(&self.archive_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            match read_session_file(&path) {
                Ok(parsed) => {
                    if workspace_key(Path::new(&parsed.session.meta.cwd)) != target {
                        continue;
                    }
                    let summary = summarize(
                        &parsed.session.meta,
                        &parsed.messages,
                        parsed.initial_preview.as_deref(),
                        &path,
                    );
                    let archived_at = parsed.archived_at.unwrap_or(summary.updated_at);
                    summaries.push(ArchivedSessionSummary {
                        id: summary.id,
                        archived_at,
                        updated_at: summary.updated_at,
                        turns: summary.turns,
                        preview: summary.preview,
                    });
                }
                Err(error) => {
                    warn!(
                        "skipping unreadable archived session {}: {error}",
                        path.display()
                    );
                }
            }
        }

        summaries.sort_by(|left, right| {
            right
                .archived_at
                .cmp(&left.archived_at)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(summaries)
    }

    pub(crate) fn archive(&self, id: &str) -> Result<DateTime<Utc>, SessionError> {
        let src = exact_session_path(&self.dir, id)?;
        if !src.is_file() {
            return Err(SessionError::NotFound(id.to_owned()));
        }
        let archived_at = Utc::now();
        let record = ArchiveRecord {
            role: ArchiveTag::Archive,
            archived_at: archived_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        };
        let mut line = serde_json::to_string(&record)?;
        line.push('\n');
        let mut file = OpenOptions::new().append(true).open(&src)?;
        file.write_all(line.as_bytes())?;
        file.flush()?;
        drop(file);

        fs::create_dir_all(&self.archive_dir)?;
        let dst = exact_session_path(&self.archive_dir, id)?;
        fs::rename(&src, &dst)?;
        Ok(archived_at)
    }

    pub(crate) fn restore(&self, id: &str) -> Result<(), SessionError> {
        let src = exact_session_path(&self.archive_dir, id)?;
        if !src.is_file() {
            return Err(SessionError::NotFound(id.to_owned()));
        }
        fs::create_dir_all(&self.dir)?;
        let dst = exact_session_path(&self.dir, id)?;
        if dst.exists() {
            return Err(SessionError::AlreadyExists(id.to_owned()));
        }
        fs::rename(&src, &dst)?;
        Ok(())
    }

    pub(crate) fn delete_active(&self, id: &str) -> Result<(), SessionError> {
        delete_session_in_dir(&self.dir, id)
    }

    pub(crate) fn delete_archived(&self, id: &str) -> Result<(), SessionError> {
        delete_session_in_dir(&self.archive_dir, id)
    }
}

impl Session {
    pub(super) fn from_disk(
        meta: SessionMeta,
        path: PathBuf,
        persisted_len: usize,
        checkpoints: Vec<SessionCheckpoint>,
    ) -> Self {
        Self {
            meta,
            path,
            header_written: true,
            persisted_len,
            pending_compaction: None,
            checkpoints,
            pending_checkpoints: Vec::new(),
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.meta.id
    }

    pub(crate) fn model(&self) -> &str {
        &self.meta.model
    }

    pub(crate) fn checkpoints(&self) -> &[SessionCheckpoint] {
        &self.checkpoints
    }

    pub(crate) fn next_turn_seq(&self) -> u64 {
        self.checkpoints
            .iter()
            .map(|cp| cp.turn_seq)
            .max()
            .unwrap_or(0)
            + 1
    }

    pub(crate) fn record_checkpoint(
        &mut self,
        checkpoint: SessionCheckpoint,
    ) -> Result<(), SessionError> {
        self.checkpoints.push(checkpoint.clone());
        if !self.header_written {
            self.pending_checkpoints.push(checkpoint);
            return Ok(());
        }
        let record = CheckpointRecord {
            role: CheckpointTag::Checkpoint,
            checkpoint,
        };
        let mut line = serde_json::to_string(&record)?;
        line.push('\n');
        self.append_raw(&line)
    }

    pub(crate) fn record_rewind(&mut self, history: &[Message]) -> Result<(), SessionError> {
        let mut buffer = String::new();
        if !self.header_written {
            buffer.push_str(&serde_json::to_string(&self.meta)?);
            buffer.push('\n');
        }
        for checkpoint in self.pending_checkpoints.drain(..) {
            let record = CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint,
            };
            buffer.push_str(&serde_json::to_string(&record)?);
            buffer.push('\n');
        }
        let record = RewindRecord {
            role: RewindTag::Rewind,
            messages: history.to_vec(),
        };
        buffer.push_str(&serde_json::to_string(&record)?);
        buffer.push('\n');
        self.append_raw(&buffer)?;
        self.header_written = true;
        self.persisted_len = history.len();
        self.pending_compaction = None;
        Ok(())
    }

    pub(crate) fn history_at_checkpoint(
        &self,
        checkpoint_id: &str,
        current_history: &[Message],
    ) -> Result<Vec<Message>, SessionError> {
        if self.header_written
            && self.path.is_file()
            && let Some(replayed) = replay_history_until_checkpoint(&self.path, checkpoint_id)?
        {
            return Ok(replayed);
        }
        let cp = self
            .checkpoints
            .iter()
            .find(|cp| cp.id == checkpoint_id)
            .ok_or_else(|| SessionError::NotFound(checkpoint_id.to_owned()))?;
        let end = cp.history_len.min(current_history.len());
        Ok(current_history[..end].to_vec())
    }

    pub(crate) fn mark_compacted(&mut self, kind: CompactionKind) {
        if kind == CompactionKind::Drop || self.pending_compaction != Some(CompactionKind::Summary)
        {
            self.pending_compaction = Some(kind);
        }
    }

    pub(crate) fn sync(&mut self, history: &[Message]) -> Result<(), SessionError> {
        if let Some(kind) = self.pending_compaction.take() {
            return self.record_compaction(kind, history);
        }
        if history.len() <= self.persisted_len {
            return Ok(());
        }
        if !self.header_written
            && !history
                .iter()
                .any(|message| matches!(message, Message::User(_)))
        {
            return Ok(());
        }

        let mut buffer = String::new();
        if !self.header_written {
            buffer.push_str(&serde_json::to_string(&self.meta)?);
            buffer.push('\n');
        }
        let split = self
            .pending_checkpoints
            .first()
            .map_or(self.persisted_len, |cp| {
                cp.history_len.clamp(self.persisted_len, history.len())
            });
        for message in &history[self.persisted_len..split] {
            buffer.push_str(&serde_json::to_string(message)?);
            buffer.push('\n');
        }
        for checkpoint in self.pending_checkpoints.drain(..) {
            let record = CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint,
            };
            buffer.push_str(&serde_json::to_string(&record)?);
            buffer.push('\n');
        }
        for message in &history[split..] {
            buffer.push_str(&serde_json::to_string(message)?);
            buffer.push('\n');
        }
        self.append_raw(&buffer)?;

        self.header_written = true;
        self.persisted_len = history.len();
        Ok(())
    }

    pub(crate) fn record_compaction(
        &mut self,
        kind: CompactionKind,
        history: &[Message],
    ) -> Result<(), SessionError> {
        if history.is_empty() {
            return Ok(());
        }
        let mut buffer = String::new();
        if !self.header_written {
            buffer.push_str(&serde_json::to_string(&self.meta)?);
            buffer.push('\n');
        }
        for checkpoint in self.pending_checkpoints.drain(..) {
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
            messages: history.to_vec(),
        };
        buffer.push_str(&serde_json::to_string(&record)?);
        buffer.push('\n');
        self.append_raw(&buffer)?;

        self.header_written = true;
        self.persisted_len = history.len();
        self.pending_compaction = None;
        Ok(())
    }

    fn append_raw(&self, buffer: &str) -> Result<(), SessionError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(buffer.as_bytes())?;
        file.flush()?;
        Ok(())
    }
}

pub(crate) fn short_id(id: &str) -> &str {
    let end = id
        .char_indices()
        .nth(8)
        .map_or(id.len(), |(index, _)| index);
    &id[..end]
}

pub(crate) fn format_local_time(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

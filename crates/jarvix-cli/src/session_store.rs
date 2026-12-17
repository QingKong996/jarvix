mod io;
#[cfg(test)]
mod tests;

use std::{
    env,
    fs::{self, OpenOptions},
    io::{self as stdio, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use chrono::{DateTime, SecondsFormat, Utc};
use jarvix_core::Message;
use jarvix_session::{
    SESSION_VERSION, Session, SessionCheckpoint, SessionMeta, SessionPersistence,
    SubagentSessionMeta,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

use self::io::{
    display_path, exact_session_path, read_session_file, read_session_header,
    replay_history_until_checkpoint, resolve_session_path, summarize, workspace_key,
};

const SESSIONS_SUBDIR: &str = "sessions";
const ARCHIVE_SUBDIR: &str = "archive";
const JARVIX_DIR: &str = ".jarvix";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ReplaceTag {
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CompactionTag {
    Compaction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CheckpointTag {
    Checkpoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum RewindTag {
    Rewind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ArchiveTag {
    Archive,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct ReplaceRecord {
    pub(super) role: ReplaceTag,
    pub(super) messages: Vec<Message>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct CompactionRecord {
    pub(super) role: CompactionTag,
    pub(super) messages: Vec<Message>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct CheckpointRecord {
    pub(super) role: CheckpointTag,
    #[serde(flatten)]
    pub(super) checkpoint: SessionCheckpoint,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct RewindRecord {
    pub(super) role: RewindTag,
    pub(super) messages: Vec<Message>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct ArchiveRecord {
    pub(super) role: ArchiveTag,
    pub(super) archived_at: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum SessionRecord {
    Replace(ReplaceRecord),
    Compaction(CompactionRecord),
    Checkpoint(CheckpointRecord),
    Rewind(RewindRecord),
    Archive(ArchiveRecord),
    Message(Message),
}

#[derive(Debug, Error)]
pub(crate) enum SessionStoreError {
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

#[derive(Debug, Default)]
struct JsonlState {
    header_written: bool,
    pending_checkpoints: Vec<SessionCheckpoint>,
}

impl JsonlState {
    fn append(&mut self, path: &Path, buffer: &str) -> stdio::Result<()> {
        if !self.header_written
            && let Some(parent) = path.parent()
        {
            fs::create_dir_all(parent)?;
        }
        // A late write from a stopping agent must not recreate a deleted session.
        let mut file = OpenOptions::new()
            .create(!self.header_written)
            .append(true)
            .open(path)?;
        file.write_all(buffer.as_bytes())?;
        file.flush()?;
        self.header_written = true;
        Ok(())
    }
}

pub(super) struct JsonlPersistence {
    path: PathBuf,
    state: Mutex<JsonlState>,
}

impl JsonlPersistence {
    pub(super) fn fresh(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::new(JsonlState::default()),
        }
    }

    pub(super) fn opened(path: PathBuf) -> Self {
        Self {
            path,
            state: Mutex::new(JsonlState {
                header_written: true,
                pending_checkpoints: Vec::new(),
            }),
        }
    }
}

impl SessionPersistence for JsonlPersistence {
    fn on_append(
        &self,
        meta: &SessionMeta,
        all_messages: &[Message],
        appended: &[Message],
    ) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        if state.header_written {
            let mut buffer = String::new();
            for message in appended {
                buffer.push_str(&serde_json::to_string(message).map_err(|e| e.to_string())?);
                buffer.push('\n');
            }
            return state.append(&self.path, &buffer).map_err(|e| e.to_string());
        }
        if !all_messages
            .iter()
            .any(|message| matches!(message, Message::User(_)))
        {
            return Ok(());
        }

        let mut buffer = String::new();
        buffer.push_str(&serde_json::to_string(meta).map_err(|e| e.to_string())?);
        buffer.push('\n');
        let split = state
            .pending_checkpoints
            .first()
            .map_or(0, |cp| cp.history_len.min(all_messages.len()));
        for message in &all_messages[..split] {
            buffer.push_str(&serde_json::to_string(message).map_err(|e| e.to_string())?);
            buffer.push('\n');
        }
        for checkpoint in state.pending_checkpoints.drain(..) {
            let record = CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint,
            };
            buffer.push_str(&serde_json::to_string(&record).map_err(|e| e.to_string())?);
            buffer.push('\n');
        }
        for message in &all_messages[split..] {
            buffer.push_str(&serde_json::to_string(message).map_err(|e| e.to_string())?);
            buffer.push('\n');
        }
        state.append(&self.path, &buffer).map_err(|e| e.to_string())
    }

    fn on_replace(&self, meta: &SessionMeta, messages: &[Message]) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        let mut buffer = String::new();
        if !state.header_written {
            buffer.push_str(&serde_json::to_string(meta).map_err(|e| e.to_string())?);
            buffer.push('\n');
        }
        for checkpoint in state.pending_checkpoints.drain(..) {
            let record = CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint,
            };
            buffer.push_str(&serde_json::to_string(&record).map_err(|e| e.to_string())?);
            buffer.push('\n');
        }
        let record = ReplaceRecord {
            role: ReplaceTag::Replace,
            messages: messages.to_vec(),
        };
        buffer.push_str(&serde_json::to_string(&record).map_err(|e| e.to_string())?);
        buffer.push('\n');
        state.append(&self.path, &buffer).map_err(|e| e.to_string())
    }

    fn on_checkpoint(
        &self,
        _meta: &SessionMeta,
        checkpoint: &SessionCheckpoint,
    ) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        if !state.header_written {
            state.pending_checkpoints.push(checkpoint.clone());
            return Ok(());
        }
        let record = CheckpointRecord {
            role: CheckpointTag::Checkpoint,
            checkpoint: checkpoint.clone(),
        };
        let mut line = serde_json::to_string(&record).map_err(|e| e.to_string())?;
        line.push('\n');
        state.append(&self.path, &line).map_err(|e| e.to_string())
    }

    fn history_at_checkpoint(&self, checkpoint_id: &str) -> Result<Option<Vec<Message>>, String> {
        let state = self.state.lock().expect("jsonl persistence lock poisoned");
        if state.header_written && self.path.is_file() {
            return replay_history_until_checkpoint(&self.path, checkpoint_id)
                .map_err(|e| e.to_string());
        }
        Ok(None)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SessionStore {
    dir: PathBuf,
    archive_dir: PathBuf,
}

impl SessionStore {
    pub(crate) fn default_location() -> Result<Self, SessionStoreError> {
        let base = resolve_store_base(env::var_os(JARVIX_HOME_ENV), env::home_dir())?;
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
            subagent: None,
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        let path = self.dir.join(format!("{id}.jsonl"));
        Session::new(meta, Some(Arc::new(JsonlPersistence::fresh(path))))
    }

    pub(crate) fn create_subagent(
        &self,
        cwd: &Path,
        model: &str,
        parent_id: &str,
        agent_id: &str,
        name: Option<String>,
    ) -> Result<Session, SessionStoreError> {
        let id = format!("{parent_id}--{agent_id}");
        let path = exact_session_path(&self.dir, &id)?;
        let meta = SessionMeta {
            version: SESSION_VERSION,
            id,
            cwd: display_path(cwd),
            model: model.to_owned(),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            subagent: Some(SubagentSessionMeta {
                parent_session_id: parent_id.to_owned(),
                agent_id: agent_id.to_owned(),
                name,
            }),
        };
        let header = format!("{}\n", serde_json::to_string(&meta)?);
        fs::create_dir_all(&self.dir)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        if let Err(error) = file
            .write_all(header.as_bytes())
            .and_then(|()| file.flush())
        {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error.into());
        }
        Ok(Session::new(
            meta,
            Some(Arc::new(JsonlPersistence::opened(path))),
        ))
    }

    fn child_paths(&self, parent: &str) -> Result<Vec<(u64, PathBuf)>, SessionStoreError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == stdio::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let prefix = format!("{parent}--sa-");
        let mut children = Vec::new();
        for entry in entries {
            let path = entry?.path();
            let Some(n) = path
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix(&prefix))
                .and_then(|s| s.strip_suffix(".jsonl"))
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            children.push((n, path));
        }
        children.sort_by_key(|(n, _)| *n);
        Ok(children)
    }

    pub(crate) fn children(&self, parent: &str) -> Result<Vec<Session>, SessionStoreError> {
        let mut children = Vec::new();
        for (n, path) in self.child_paths(parent)? {
            match read_session_file(&path) {
                Ok(parsed) if is_child_of(parsed.session.meta(), parent, n) => {
                    children.push(parsed.session)
                }
                Ok(_) => {}
                Err(error) => warn!("failed to read {}: {error}", path.display()),
            }
        }
        Ok(children)
    }

    pub(crate) fn open(&self, id_or_prefix: &str) -> Result<Session, SessionStoreError> {
        match resolve_session_path(&self.dir, id_or_prefix) {
            Ok(path) => read_session_file(&path).map(|parsed| parsed.session),
            Err(SessionStoreError::NotFound(missing)) => {
                if let Ok(archived_path) = resolve_session_path(&self.archive_dir, id_or_prefix) {
                    let archived_id = archived_path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or(&missing)
                        .to_owned();
                    return Err(SessionStoreError::Archived(archived_id));
                }
                Err(SessionStoreError::NotFound(missing))
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn open_latest_for_workspace(
        &self,
        cwd: &Path,
    ) -> Result<Session, SessionStoreError> {
        let summaries = self.list_for_workspace(cwd)?;
        let latest = summaries
            .first()
            .ok_or(SessionStoreError::NoWorkspaceSessions)?;
        self.open(&latest.id)
    }

    pub(crate) fn list_for_workspace(
        &self,
        cwd: &Path,
    ) -> Result<Vec<SessionSummary>, SessionStoreError> {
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
                    if parsed.session.meta().subagent.is_some()
                        || workspace_key(Path::new(&parsed.session.meta().cwd)) != target
                    {
                        continue;
                    }
                    let messages = parsed.session.messages();
                    summaries.push(summarize(
                        parsed.session.meta(),
                        &messages,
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
    ) -> Result<Vec<ArchivedSessionSummary>, SessionStoreError> {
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
                    if parsed.session.meta().subagent.is_some()
                        || workspace_key(Path::new(&parsed.session.meta().cwd)) != target
                    {
                        continue;
                    }
                    let messages = parsed.session.messages();
                    let summary = summarize(
                        parsed.session.meta(),
                        &messages,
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

    pub(crate) fn archive(&self, id: &str) -> Result<DateTime<Utc>, SessionStoreError> {
        let src = exact_session_path(&self.dir, id)?;
        if !src.is_file() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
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

    pub(crate) fn restore(&self, id: &str) -> Result<(), SessionStoreError> {
        let src = exact_session_path(&self.archive_dir, id)?;
        if !src.is_file() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        fs::create_dir_all(&self.dir)?;
        let dst = exact_session_path(&self.dir, id)?;
        if dst.exists() {
            return Err(SessionStoreError::AlreadyExists(id.to_owned()));
        }
        fs::rename(&src, &dst)?;
        Ok(())
    }

    pub(crate) fn delete_active(&self, id: &str) -> Result<(), SessionStoreError> {
        self.delete_session_in_dir(&self.dir, id)
    }

    pub(crate) fn delete_archived(&self, id: &str) -> Result<(), SessionStoreError> {
        self.delete_session_in_dir(&self.archive_dir, id)
    }

    fn delete_session_in_dir(&self, dir: &Path, id: &str) -> Result<(), SessionStoreError> {
        let path = exact_session_path(dir, id)?;
        if !path.is_file() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        // Archiving moves only the parent. Keep it available for retry until cleanup succeeds.
        let parent = id.trim();
        for (n, child) in self.child_paths(parent)? {
            let (meta, _) = read_session_header(&child)?;
            if is_child_of(&meta, parent, n) {
                fs::remove_file(child)?;
            }
        }
        fs::remove_file(path)?;
        Ok(())
    }
}

fn is_child_of(meta: &SessionMeta, parent: &str, n: u64) -> bool {
    meta.subagent
        .as_ref()
        .is_some_and(|m| m.parent_session_id == parent && m.agent_id == format!("sa-{n}"))
}

fn resolve_store_base(
    jarvix_home: Option<std::ffi::OsString>,
    home_dir: Option<PathBuf>,
) -> Result<PathBuf, SessionStoreError> {
    if let Some(home) = jarvix_home
        && !home.is_empty()
    {
        Ok(PathBuf::from(home))
    } else {
        Ok(home_dir
            .ok_or(SessionStoreError::NoHomeDir)?
            .join(JARVIX_DIR))
    }
}

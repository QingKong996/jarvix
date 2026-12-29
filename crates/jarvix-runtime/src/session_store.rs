mod index;
mod io;
pub mod migrate;
use crate::project::ProjectId;
pub use index::IndexedSession;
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
use jarvix_core::{GoalState, Message};
use jarvix_session::{
    SESSION_VERSION, Session, SessionCheckpoint, SessionMeta, SessionPersistence,
    SubagentSessionMeta,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

use self::io::{
    append_session_records, exact_session_path, read_session_file, read_session_header,
    replay_history_until_checkpoint, resolve_session_path,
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
#[serde(tag = "role", rename_all = "snake_case")]
pub(super) enum SessionUpdate {
    GoalChanged { goal: Option<GoalState> },
    ModelChanged { model: String, changed_at: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum SessionRecord {
    Message(Message),
    Replace(ReplaceRecord),
    Compaction(CompactionRecord),
    Checkpoint(CheckpointRecord),
    Rewind(RewindRecord),
    Archive(ArchiveRecord),
    Update(SessionUpdate),
}

#[derive(Debug, Error)]
pub enum SessionStoreError {
    #[error(transparent)]
    Registry(#[from] crate::project::RegistryError),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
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
pub struct SessionSummary {
    pub project_id: ProjectId,
    pub parent_session_id: Option<String>,
    pub id: String,
    pub created_at: String,
    pub updated_at: DateTime<Utc>,
    pub title: Option<String>,
    pub title_generating: bool,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedSessionSummary {
    pub parent_session_id: Option<String>,
    pub id: String,
    pub archived_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub title: Option<String>,
    pub title_generating: bool,
    pub preview: String,
}

#[derive(Debug, Default)]
struct JsonlState {
    header_written: bool,
    pending_records: Vec<(usize, String)>,
}

impl JsonlState {
    fn record(
        &mut self,
        persistence: &JsonlPersistence,
        history_len: usize,
        record: impl Serialize,
    ) -> Result<(), String> {
        let mut line = serde_json::to_string(&record).map_err(|e| e.to_string())?;
        line.push('\n');
        if self.header_written {
            return persistence.store.indexed(&persistence.path, || {
                self.append(&persistence.path, &line)
                    .map_err(|e| e.to_string())
            });
        }
        self.pending_records.push((history_len, line));
        Ok(())
    }

    fn append(&mut self, path: &Path, buffer: &str) -> Result<(), SessionStoreError> {
        if self.header_written {
            return append_session_records(path, buffer);
        }
        create_session_file(path, buffer)?;
        self.header_written = true;
        self.pending_records.clear();
        Ok(())
    }

    fn write_initial(
        &mut self,
        path: &Path,
        meta: &SessionMeta,
        all_messages: &[Message],
    ) -> Result<(), String> {
        let mut buffer = String::new();
        buffer.push_str(&serde_json::to_string(meta).map_err(|e| e.to_string())?);
        buffer.push('\n');
        let mut start = 0;
        for (position, line) in &self.pending_records {
            let end = (*position).clamp(start, all_messages.len());
            for message in &all_messages[start..end] {
                buffer.push_str(&serde_json::to_string(message).map_err(|e| e.to_string())?);
                buffer.push('\n');
            }
            buffer.push_str(line);
            start = end;
        }
        for message in &all_messages[start..] {
            buffer.push_str(&serde_json::to_string(message).map_err(|e| e.to_string())?);
            buffer.push('\n');
        }
        self.append(path, &buffer).map_err(|e| e.to_string())
    }
}

fn create_session_file(path: &Path, buffer: &str) -> stdio::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    if let Err(error) = file
        .lock()
        .and_then(|()| file.write_all(buffer.as_bytes()))
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

pub(super) struct JsonlPersistence {
    store: SessionStore,
    path: PathBuf,
    state: Mutex<JsonlState>,
}

impl JsonlPersistence {
    pub(super) fn fresh(store: &SessionStore, path: PathBuf) -> Self {
        Self {
            store: store.clone(),
            path,
            state: Mutex::new(JsonlState::default()),
        }
    }

    pub(super) fn opened(store: &SessionStore, path: PathBuf) -> Self {
        Self {
            store: store.clone(),
            path,
            state: Mutex::new(JsonlState {
                header_written: true,
                pending_records: Vec::new(),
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
            return self.store.indexed(&self.path, || {
                state.append(&self.path, &buffer).map_err(|e| e.to_string())
            });
        }
        if !all_messages
            .iter()
            .any(|message| matches!(message, Message::User(_)))
        {
            return Ok(());
        }
        self.store.indexed(&self.path, || {
            state.write_initial(&self.path, meta, all_messages)
        })
    }

    fn ensure_materialized(
        &self,
        meta: &SessionMeta,
        all_messages: &[Message],
    ) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        if state.header_written {
            if self.path.is_file() {
                return Ok(());
            }
            return Err(format!(
                "session file {} no longer exists",
                self.path.display()
            ));
        }
        self.store.indexed(&self.path, || {
            state.write_initial(&self.path, meta, all_messages)
        })
    }

    fn on_replace(&self, meta: &SessionMeta, messages: &[Message]) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        let mut buffer = String::new();
        if !state.header_written {
            buffer.push_str(&serde_json::to_string(meta).map_err(|e| e.to_string())?);
            buffer.push('\n');
        }
        for (_, line) in &state.pending_records {
            buffer.push_str(line);
        }
        let record = ReplaceRecord {
            role: ReplaceTag::Replace,
            messages: messages.to_vec(),
        };
        buffer.push_str(&serde_json::to_string(&record).map_err(|e| e.to_string())?);
        buffer.push('\n');
        self.store.indexed(&self.path, || {
            state.append(&self.path, &buffer).map_err(|e| e.to_string())
        })
    }

    fn on_checkpoint(
        &self,
        _meta: &SessionMeta,
        checkpoint: &SessionCheckpoint,
    ) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        state.record(
            self,
            checkpoint.history_len,
            CheckpointRecord {
                role: CheckpointTag::Checkpoint,
                checkpoint: checkpoint.clone(),
            },
        )
    }

    fn on_goal_changed(
        &self,
        meta: &SessionMeta,
        messages: &[Message],
        goal: Option<&GoalState>,
    ) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        state.record(
            self,
            messages.len(),
            SessionUpdate::GoalChanged {
                goal: goal.cloned(),
            },
        )?;
        if !state.header_written
            && let Err(error) = self.store.indexed(&self.path, || {
                state.write_initial(&self.path, meta, messages)
            })
        {
            state.pending_records.pop();
            return Err(error);
        }
        Ok(())
    }

    fn on_model_changed(&self, model: &str, history_len: usize) -> Result<(), String> {
        let mut state = self.state.lock().expect("jsonl persistence lock poisoned");
        state.record(
            self,
            history_len,
            SessionUpdate::ModelChanged {
                model: model.to_owned(),
                changed_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            },
        )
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
pub struct SessionStore {
    dir: PathBuf,
    archive_dir: PathBuf,
    writer: Option<(String, std::sync::Weak<crate::project::FileLock>)>,
}

pub(crate) fn entry_exists(path: &Path) -> stdio::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == stdio::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

impl SessionStore {
    pub fn default_location() -> Result<Self, SessionStoreError> {
        let base = resolve_store_base(env::var_os(JARVIX_HOME_ENV), env::home_dir())?;
        let base = crate::project::clean_path(&std::path::absolute(base)?);
        Ok(Self::new(
            base.join(SESSIONS_SUBDIR),
            base.join(ARCHIVE_SUBDIR),
        ))
    }

    pub fn new(dir: PathBuf, archive_dir: PathBuf) -> Self {
        Self {
            dir,
            archive_dir,
            writer: None,
        }
    }

    pub(crate) fn writer(&self, id: &str) -> stdio::Result<Arc<crate::project::FileLock>> {
        if let Some((owner, lease)) = &self.writer
            && owner == id
            && let Some(file) = lease.upgrade()
        {
            return Ok(file);
        }
        crate::project::lock_file(&self.registry().home, &format!("session-{id}")).map(Arc::new)
    }
    pub(crate) fn writer_for(
        &self,
        id: &str,
    ) -> stdio::Result<(Self, Arc<crate::project::FileLock>)> {
        let lease = self.writer(id)?;
        let mut store = self.clone();
        store.writer = Some((id.to_owned(), Arc::downgrade(&lease)));
        Ok((store, lease))
    }

    pub(crate) fn claim_writer(
        &mut self,
        id: &str,
    ) -> stdio::Result<Arc<crate::project::FileLock>> {
        let (store, lease) = self.writer_for(id)?;
        *self = store;
        Ok(lease)
    }

    pub(crate) fn claim(
        &mut self,
        session: Session,
    ) -> Result<(Session, Arc<crate::project::FileLock>), SessionStoreError> {
        let lease = self.claim_writer(session.id())?;
        let path = exact_session_path(&self.dir, session.id())?;
        let current = if path.is_file() {
            read_session_file(self, &path)?
        } else if session.message_count() == 0 && session.checkpoints().is_empty() {
            Session::new(
                session.meta(),
                Some(Arc::new(JsonlPersistence::fresh(self, path))),
            )
        } else {
            return Err(SessionStoreError::NotFound(session.id().into()));
        };
        Ok((current, lease))
    }
    fn lock_sessions(&self, shared: bool) -> stdio::Result<crate::project::FileLock> {
        let path = self.archive_dir.with_file_name(".session-move.lock");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        if shared {
            file.lock_shared()?;
        } else {
            file.lock()?;
        }
        Ok(crate::project::FileLock(file))
    }

    pub(crate) fn btw_dir(&self) -> PathBuf {
        self.dir.with_file_name("btw")
    }

    fn new_meta(
        project_id: &ProjectId,
        model: impl Into<String>,
        parent_session_id: Option<String>,
    ) -> SessionMeta {
        SessionMeta {
            version: SESSION_VERSION,
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            model: model.into(),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            parent_session_id,
            title: None,
            title_source: None,
            subagent: None,
        }
    }

    pub fn create(&self, project_id: &ProjectId, model: impl Into<String>) -> Session {
        let meta = Self::new_meta(project_id, model, None);
        let path = self.dir.join(format!("{}.jsonl", meta.id));
        Session::new(meta, Some(Arc::new(JsonlPersistence::fresh(self, path))))
    }

    pub fn create_fork(
        &self,
        project_id: &ProjectId,
        model: impl Into<String>,
        messages: Vec<Message>,
        parent_session_id: String,
    ) -> Result<Session, SessionStoreError> {
        let meta = Self::new_meta(project_id, model, Some(parent_session_id));
        let path = self.dir.join(format!("{}.jsonl", meta.id));
        let mut buffer = serde_json::to_string(&meta)?;
        buffer.push('\n');
        for message in &messages {
            buffer.push_str(&serde_json::to_string(message)?);
            buffer.push('\n');
        }
        let _lock = self.lock_sessions(false)?;
        self.mark_dirty(&meta.id)?;
        create_session_file(&path, &buffer)?;
        self.sync_index(&meta.id)?;
        Ok(Session::restore(
            meta,
            messages,
            Vec::new(),
            Some(Arc::new(JsonlPersistence::opened(self, path))),
        ))
    }

    pub fn create_subagent(
        &self,
        project_id: &ProjectId,
        model: &str,
        parent_id: &str,
        agent_id: &str,
        name: Option<String>,
    ) -> Result<Session, SessionStoreError> {
        self.create_subagent_with_effort(project_id, model, parent_id, agent_id, name, None)
    }

    pub(crate) fn create_subagent_with_effort(
        &self,
        project_id: &ProjectId,
        model: &str,
        parent_id: &str,
        agent_id: &str,
        name: Option<String>,
        reasoning_effort: Option<jarvix_core::ReasoningEffort>,
    ) -> Result<Session, SessionStoreError> {
        let id = format!("{parent_id}--{agent_id}");
        let path = exact_session_path(&self.dir, &id)?;
        let meta = SessionMeta {
            version: SESSION_VERSION,
            id,
            project_id: project_id.clone(),
            model: model.to_owned(),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
            parent_session_id: None,
            title: None,
            title_source: None,
            subagent: Some(SubagentSessionMeta {
                parent_session_id: parent_id.to_owned(),
                agent_id: agent_id.to_owned(),
                name,
                reasoning_effort,
            }),
        };
        let header = format!("{}\n", serde_json::to_string(&meta)?);
        let _lock = self.lock_sessions(true)?;
        create_session_file(&path, &header)?;
        Ok(Session::new(
            meta,
            Some(Arc::new(JsonlPersistence::opened(self, path))),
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

    pub fn children(&self, parent: &str) -> Result<Vec<Session>, SessionStoreError> {
        let mut children = Vec::new();
        for (n, path) in self.child_paths(parent)? {
            match read_session_file(self, &path) {
                Ok(session) if is_child_of(&session.meta(), parent, n) => children.push(session),
                Ok(_) => {}
                Err(error) => warn!("failed to read {}: {error}", path.display()),
            }
        }
        Ok(children)
    }

    pub fn open(&self, id_or_prefix: &str) -> Result<Session, SessionStoreError> {
        read_session_file(self, &self.active_path(id_or_prefix)?)
    }

    pub(crate) fn resume_meta(&self, id_or_prefix: &str) -> Result<SessionMeta, SessionStoreError> {
        let path = self.active_path(id_or_prefix)?;
        let (meta, _) = read_session_header(&path)?;
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(meta.id.as_str()) {
            return Err(SessionStoreError::NotFound(id_or_prefix.to_owned()));
        }
        Ok(meta)
    }

    fn active_path(&self, id_or_prefix: &str) -> Result<PathBuf, SessionStoreError> {
        match resolve_session_path(&self.dir, id_or_prefix) {
            Ok(path) => Ok(path),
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

    pub fn open_latest_for_workspace(&self, cwd: &Path) -> Result<Session, SessionStoreError> {
        self.open(&self.latest_id(cwd)?)
    }

    pub(crate) fn latest_id(&self, cwd: &Path) -> Result<String, SessionStoreError> {
        self.list_for_workspace(cwd)?
            .into_iter()
            .next()
            .map(|summary| summary.id)
            .ok_or(SessionStoreError::NoWorkspaceSessions)
    }

    pub fn archive(&self, id: &str) -> Result<DateTime<Utc>, SessionStoreError> {
        self.move_session(id, &self.dir, &self.archive_dir, |src| {
            let archived_at = Utc::now();
            let record = ArchiveRecord {
                role: ArchiveTag::Archive,
                archived_at: archived_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            };
            let mut line = serde_json::to_string(&record)?;
            line.push('\n');
            append_session_records(src, &line)?;
            Ok(archived_at)
        })
    }

    pub fn restore(&self, id: &str) -> Result<(), SessionStoreError> {
        self.move_session(id, &self.archive_dir, &self.dir, |_| Ok(()))
    }

    fn move_session<T>(
        &self,
        id: &str,
        from: &Path,
        to: &Path,
        prepare: impl FnOnce(&Path) -> Result<T, SessionStoreError>,
    ) -> Result<T, SessionStoreError> {
        let _lock = self.lock_sessions(false)?;

        let src = exact_session_path(from, id)?;
        if !src.is_file() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        fs::create_dir_all(to)?;
        let dst = exact_session_path(to, id)?;
        if entry_exists(&dst)? {
            return Err(SessionStoreError::AlreadyExists(id.to_owned()));
        }
        let _writer = self.writer(id.trim())?;
        self.mark_dirty(id.trim())?;
        let result = prepare(&src)?;
        fs::rename(&src, &dst)?;
        self.sync_index(id.trim())?;
        Ok(result)
    }

    pub(crate) fn ensure_active_exists(&self, id: &str) -> Result<(), SessionStoreError> {
        let path = exact_session_path(&self.dir, id)?;
        if !path.is_file() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        Ok(())
    }

    pub(crate) fn ensure_archived_exists(&self, id: &str) -> Result<(), SessionStoreError> {
        let path = exact_session_path(&self.archive_dir, id)?;
        if !path.is_file() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        Ok(())
    }

    pub fn delete_active(&self, id: &str) -> Result<(), SessionStoreError> {
        self.delete_session_in_dir(&self.dir, id)
    }

    pub fn delete_archived(&self, id: &str) -> Result<(), SessionStoreError> {
        self.delete_session_in_dir(&self.archive_dir, id)
    }

    fn delete_session_in_dir(&self, dir: &Path, id: &str) -> Result<(), SessionStoreError> {
        let _lock = self.lock_sessions(false)?;
        let path = exact_session_path(dir, id)?;
        if !path.is_file() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        // Archiving moves only the parent. Keep it available for retry until cleanup succeeds.
        let parent = id.trim();
        let _writer = self.writer(parent)?;
        self.mark_dirty(parent)?;
        for (n, child) in self.child_paths(parent)? {
            let (meta, _) = read_session_header(&child)?;
            if is_child_of(&meta, parent, n) {
                fs::remove_file(child)?;
            }
        }
        fs::remove_file(path)?;
        self.sync_index(parent)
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

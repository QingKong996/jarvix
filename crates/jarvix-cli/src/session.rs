#[cfg(test)]
mod tests;

use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

use chrono::{DateTime, Local, SecondsFormat, Utc};
use jarvix_core::{Message, UserContent};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

const SESSION_VERSION: u32 = 1;
const SESSIONS_SUBDIR: &str = "sessions";
const JARVIX_DIR: &str = ".jarvix";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";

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

#[derive(Debug, Error)]
pub(crate) enum SessionError {
    #[error("could not determine home directory for sessions")]
    NoHomeDir,
    #[error("no sessions found for this workspace")]
    NoWorkspaceSessions,
    #[error("session not found: {0}")]
    NotFound(String),
    #[error("session id prefix is ambiguous: {0}")]
    AmbiguousId(String),
    #[error("invalid session file {path}: {reason}")]
    InvalidFile { path: PathBuf, reason: String },
    #[error("unsupported session version {0}")]
    UnsupportedVersion(u32),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub(crate) struct SessionStore {
    dir: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) struct Session {
    meta: SessionMeta,
    path: PathBuf,
    header_written: bool,
    persisted_len: usize,
}

impl SessionStore {
    pub(crate) fn default_location() -> Result<Self, SessionError> {
        if let Some(home) = env::var_os(JARVIX_HOME_ENV)
            && !home.is_empty()
        {
            return Ok(Self::new(PathBuf::from(home).join(SESSIONS_SUBDIR)));
        }
        let home = env::home_dir().ok_or(SessionError::NoHomeDir)?;
        Ok(Self::new(home.join(JARVIX_DIR).join(SESSIONS_SUBDIR)))
    }

    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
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
        }
    }

    pub(crate) fn open(&self, id_or_prefix: &str) -> Result<(Session, Vec<Message>), SessionError> {
        let query = id_or_prefix.trim();
        if query.is_empty() || query.contains('/') || query.contains('\\') || query.contains("..") {
            return Err(SessionError::NotFound(id_or_prefix.to_owned()));
        }

        let exact = self.dir.join(format!("{query}.jsonl"));
        if exact.is_file() {
            return read_session_file(&exact);
        }

        if !self.dir.exists() {
            return Err(SessionError::NotFound(query.to_owned()));
        }

        let mut matches = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if stem.starts_with(query) {
                matches.push(path);
            }
        }

        match matches.as_slice() {
            [] => Err(SessionError::NotFound(query.to_owned())),
            [path] => read_session_file(path),
            _ => Err(SessionError::AmbiguousId(query.to_owned())),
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
                Ok((session, messages)) => {
                    if workspace_key(Path::new(&session.meta.cwd)) != target {
                        continue;
                    }
                    summaries.push(summarize(&session.meta, &messages, &path));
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
}

impl Session {
    pub(crate) fn id(&self) -> &str {
        &self.meta.id
    }

    pub(crate) fn model(&self) -> &str {
        &self.meta.model
    }

    pub(crate) fn sync(&mut self, history: &[Message]) -> Result<(), SessionError> {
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
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut buffer = String::new();
        if !self.header_written {
            buffer.push_str(&serde_json::to_string(&self.meta)?);
            buffer.push('\n');
        }
        for message in &history[self.persisted_len..] {
            buffer.push_str(&serde_json::to_string(message)?);
            buffer.push('\n');
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(buffer.as_bytes())?;
        file.flush()?;

        self.header_written = true;
        self.persisted_len = history.len();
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

fn read_session_file(path: &Path) -> Result<(Session, Vec<Message>), SessionError> {
    let file = File::open(path)?;
    let mut lines = BufReader::new(file).lines();
    let header_line = lines
        .next()
        .transpose()?
        .ok_or_else(|| SessionError::InvalidFile {
            path: path.to_path_buf(),
            reason: "empty session file".into(),
        })?;
    let meta: SessionMeta =
        serde_json::from_str(&header_line).map_err(|error| SessionError::InvalidFile {
            path: path.to_path_buf(),
            reason: format!("invalid header: {error}"),
        })?;
    if meta.version != SESSION_VERSION {
        return Err(SessionError::UnsupportedVersion(meta.version));
    }

    let mut messages = Vec::new();
    for (index, line) in lines.enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let message: Message =
            serde_json::from_str(&line).map_err(|error| SessionError::InvalidFile {
                path: path.to_path_buf(),
                reason: format!("invalid message at line {}: {error}", index + 2),
            })?;
        messages.push(message);
    }

    let session = Session {
        meta,
        path: path.to_path_buf(),
        header_written: true,
        persisted_len: messages.len(),
    };
    Ok((session, messages))
}

fn summarize(meta: &SessionMeta, messages: &[Message], path: &Path) -> SessionSummary {
    let created = DateTime::parse_from_rfc3339(&meta.created_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(DateTime::UNIX_EPOCH);
    let updated_at = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map(DateTime::<Utc>::from)
        .unwrap_or(created);

    let mut turns = 0;
    let mut preview = String::new();
    for message in messages {
        if let Message::User(user) = message {
            turns += 1;
            if preview.is_empty() {
                preview = first_line_preview(user);
            }
        }
    }

    SessionSummary {
        id: meta.id.clone(),
        created_at: meta.created_at.clone(),
        updated_at,
        turns,
        preview,
    }
}

fn first_line_preview(user: &jarvix_core::UserMessage) -> String {
    let mut text = String::new();
    for part in &user.content {
        match part {
            UserContent::Text(content) => {
                if !text.is_empty() && !content.text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&content.text);
            }
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn display_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(&resolved).display().to_string()
}

fn workspace_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cleaned = strip_verbatim_prefix(&resolved);
    let text = cleaned.to_string_lossy();
    #[cfg(windows)]
    {
        text.replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        if text == "/" {
            "/".into()
        } else {
            text.trim_end_matches('/').to_owned()
        }
    }
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

use std::{
    fs::{self, File},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use jarvix_core::Message;
use jarvix_session::{SESSION_VERSION, Session, SessionMeta};

use super::{JsonlPersistence, SessionRecord, SessionStoreError, SessionSummary};

pub(super) struct ParsedSession {
    pub(super) session: Session,
    pub(super) initial_preview: Option<String>,
    pub(super) archived_at: Option<DateTime<Utc>>,
}

pub(super) fn exact_session_path(dir: &Path, id: &str) -> Result<PathBuf, SessionStoreError> {
    let query = id.trim();
    if query.is_empty() || query.contains('/') || query.contains('\\') || query.contains("..") {
        return Err(SessionStoreError::NotFound(id.to_owned()));
    }
    Ok(dir.join(format!("{query}.jsonl")))
}

pub(super) fn resolve_session_path(
    dir: &Path,
    id_or_prefix: &str,
) -> Result<PathBuf, SessionStoreError> {
    let exact = exact_session_path(dir, id_or_prefix)?;
    if exact.is_file() {
        return Ok(exact);
    }
    let query = id_or_prefix.trim();
    if !dir.exists() {
        return Err(SessionStoreError::NotFound(query.to_owned()));
    }

    let mut matches = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !stem.contains("--sa-") && stem.starts_with(query) {
            matches.push(path);
        }
    }

    match matches.as_slice() {
        [] => Err(SessionStoreError::NotFound(query.to_owned())),
        [path] => Ok(path.clone()),
        _ => Err(SessionStoreError::AmbiguousId(query.to_owned())),
    }
}

pub(super) fn delete_session_in_dir(dir: &Path, id: &str) -> Result<(), SessionStoreError> {
    let path = exact_session_path(dir, id)?;
    if !path.is_file() {
        return Err(SessionStoreError::NotFound(id.to_owned()));
    }
    fs::remove_file(&path)?;
    Ok(())
}

pub(super) fn read_session_file(path: &Path) -> Result<ParsedSession, SessionStoreError> {
    let file = File::open(path)?;
    let mut lines = BufReader::new(file).lines();
    let header_line = lines
        .next()
        .transpose()?
        .ok_or_else(|| SessionStoreError::InvalidFile {
            path: path.to_path_buf(),
            reason: "empty session file".into(),
        })?;
    let meta: SessionMeta =
        serde_json::from_str(&header_line).map_err(|error| SessionStoreError::InvalidFile {
            path: path.to_path_buf(),
            reason: format!("invalid header: {error}"),
        })?;
    if meta.version != SESSION_VERSION {
        return Err(SessionStoreError::UnsupportedVersion(meta.version));
    }

    let mut messages = Vec::new();
    let mut checkpoints = Vec::new();
    let mut initial_preview: Option<String> = None;
    let mut archived_at: Option<DateTime<Utc>> = None;
    for (index, line) in lines.enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let record: SessionRecord =
            serde_json::from_str(&line).map_err(|error| SessionStoreError::InvalidFile {
                path: path.to_path_buf(),
                reason: format!("invalid message at line {}: {error}", index + 2),
            })?;
        match record {
            SessionRecord::Replace(record) => {
                if initial_preview.is_none() {
                    initial_preview = first_user_preview(&record.messages);
                }
                messages = record.messages;
            }
            SessionRecord::Compaction(record) => {
                if initial_preview.is_none() {
                    initial_preview = first_user_preview(&record.messages);
                }
                messages = record.messages;
            }
            SessionRecord::Checkpoint(record) => {
                checkpoints.push(record.checkpoint);
            }
            SessionRecord::Rewind(record) => {
                messages = record.messages;
            }
            SessionRecord::Archive(record) => {
                archived_at = DateTime::parse_from_rfc3339(&record.archived_at)
                    .ok()
                    .map(|dt| dt.with_timezone(&Utc));
            }
            SessionRecord::Message(message) => {
                if initial_preview.is_none()
                    && let Message::User(user) = &message
                {
                    let text = first_line_preview(user);
                    if !text.is_empty() {
                        initial_preview = Some(text);
                    }
                }
                messages.push(message);
            }
        }
    }

    let persistence = Arc::new(JsonlPersistence::opened(path.to_path_buf()));
    let session = Session::restore(meta, messages, checkpoints, Some(persistence));
    Ok(ParsedSession {
        session,
        initial_preview,
        archived_at,
    })
}

pub(super) fn replay_history_until_checkpoint(
    path: &Path,
    checkpoint_id: &str,
) -> Result<Option<Vec<Message>>, SessionStoreError> {
    let file = File::open(path)?;
    let mut lines = BufReader::new(file).lines();
    let _ = lines.next().transpose()?;
    let mut messages = Vec::new();
    for (index, line) in lines.enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let record: SessionRecord =
            serde_json::from_str(&line).map_err(|error| SessionStoreError::InvalidFile {
                path: path.to_path_buf(),
                reason: format!("invalid message at line {}: {error}", index + 2),
            })?;
        match record {
            SessionRecord::Replace(record) => messages = record.messages,
            SessionRecord::Compaction(record) => messages = record.messages,
            SessionRecord::Rewind(record) => messages = record.messages,
            SessionRecord::Checkpoint(record) => {
                if record.checkpoint.id == checkpoint_id {
                    return Ok(Some(messages));
                }
            }
            SessionRecord::Archive(_) => {}
            SessionRecord::Message(message) => messages.push(message),
        }
    }
    Ok(None)
}

pub(super) fn summarize(
    meta: &SessionMeta,
    messages: &[Message],
    initial_preview: Option<&str>,
    path: &Path,
) -> SessionSummary {
    let created = DateTime::parse_from_rfc3339(&meta.created_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(DateTime::UNIX_EPOCH);
    let updated_at = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map(DateTime::<Utc>::from)
        .unwrap_or(created);

    let mut turns = 0;
    let mut preview = initial_preview.unwrap_or_default().to_owned();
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

fn first_user_preview(messages: &[Message]) -> Option<String> {
    messages.iter().find_map(|msg| match msg {
        Message::User(user) => {
            let text = first_line_preview(user);
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    })
}

fn first_line_preview(user: &jarvix_core::UserMessage) -> String {
    user.inline_text(|idx| format!("[Image #{idx}]"))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn display_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(&resolved).display().to_string()
}

pub(super) fn workspace_key(path: &Path) -> String {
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

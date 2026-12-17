use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use jarvix_core::Message;
use jarvix_session::{SESSION_VERSION, Session, SessionMeta};
use tracing::warn;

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

pub(super) fn read_session_header(
    path: &Path,
) -> Result<(SessionMeta, SessionRecords<'_>), SessionStoreError> {
    let file = File::open(path)?;
    file.lock_shared()?;
    SessionRecords::new(path, file)
}

pub(super) struct SessionRecords<'a> {
    path: &'a Path,
    reader: BufReader<File>,
    line: Vec<u8>,
    line_number: usize,
    valid_len: u64,
}

impl<'a> SessionRecords<'a> {
    fn new(path: &'a Path, file: File) -> Result<(SessionMeta, Self), SessionStoreError> {
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        let header_len = reader.read_until(b'\n', &mut line)?;
        if header_len == 0 {
            return Err(SessionStoreError::InvalidFile {
                path: path.to_path_buf(),
                reason: "empty session file".into(),
            });
        }
        let meta: SessionMeta =
            serde_json::from_slice(&line).map_err(|error| SessionStoreError::InvalidFile {
                path: path.to_path_buf(),
                reason: format!("invalid header: {error}"),
            })?;
        if meta.version != SESSION_VERSION {
            return Err(SessionStoreError::UnsupportedVersion(meta.version));
        }
        let records = Self {
            path,
            reader,
            line,
            line_number: 1,
            valid_len: header_len as u64,
        };
        Ok((meta, records))
    }

    fn next_record(&mut self) -> Result<Option<SessionRecord>, SessionStoreError> {
        loop {
            self.line.clear();
            let len = self.reader.read_until(b'\n', &mut self.line)?;
            if len == 0 {
                return Ok(None);
            }
            self.line_number += 1;
            if self.line.trim_ascii().is_empty() {
                self.valid_len += len as u64;
                continue;
            }
            match serde_json::from_slice(&self.line) {
                Ok(record) => {
                    self.valid_len += len as u64;
                    return Ok(Some(record));
                }
                Err(error) if error.is_eof() && !self.line.ends_with(b"\n") => {
                    warn!(
                        "ignoring incomplete session record at {}:{}",
                        self.path.display(),
                        self.line_number
                    );
                    return Ok(None);
                }
                Err(error) => {
                    return Err(SessionStoreError::InvalidFile {
                        path: self.path.to_path_buf(),
                        reason: format!("invalid message at line {}: {error}", self.line_number),
                    });
                }
            }
        }
    }
}

pub(super) fn append_session_records(path: &Path, buffer: &str) -> Result<(), SessionStoreError> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    file.lock()?;
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    if last[0] != b'\n' {
        // Recheck under the write lock. Another session handle may have appended since open.
        file.rewind()?;
        let (_, mut records) = SessionRecords::new(path, file)?;
        while records.next_record()?.is_some() {}
        file = records.reader.into_inner();
        if records.valid_len < file.metadata()?.len() {
            file.set_len(records.valid_len)?;
            file.seek(SeekFrom::Start(records.valid_len))?;
        } else {
            file.write_all(b"\n")?;
        }
    }
    file.write_all(buffer.as_bytes())?;
    file.flush()?;
    Ok(())
}

pub(super) fn read_session_file(path: &Path) -> Result<ParsedSession, SessionStoreError> {
    let (meta, mut records) = read_session_header(path)?;
    let mut messages = Vec::new();
    let mut checkpoints = Vec::new();
    let mut initial_preview: Option<String> = None;
    let mut archived_at: Option<DateTime<Utc>> = None;
    while let Some(record) = records.next_record()? {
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
    let (_, mut records) = read_session_header(path)?;
    let mut messages = Vec::new();
    while let Some(record) = records.next_record()? {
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

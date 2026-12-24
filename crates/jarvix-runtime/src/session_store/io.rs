use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use jarvix_core::Message;
use jarvix_session::{SESSION_VERSION, Session, SessionMeta, TitleSource};
use tracing::warn;

use super::{
    JsonlPersistence, ModelRecord, SessionRecord, SessionStore, SessionStoreError, SessionSummary,
};

pub(super) fn exact_session_path(dir: &Path, id: &str) -> Result<PathBuf, SessionStoreError> {
    let query = id.trim();
    if query.is_empty() || query.contains('/') || query.contains('\\') || query.contains("..") {
        return Err(SessionStoreError::NotFound(id.to_owned()));
    }
    let name = format!("{query}.jsonl");
    let path = dir.join(&name);
    // Case-insensitive filesystems can resolve a different session ID.
    if path.is_file() {
        for entry in fs::read_dir(dir)? {
            if entry?.file_name() == name.as_str() {
                return Ok(path);
            }
        }
        return Err(SessionStoreError::NotFound(query.to_owned()));
    }
    Ok(path)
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

pub(super) fn read_session_file(
    store: &SessionStore,
    path: &Path,
) -> Result<Session, SessionStoreError> {
    let (meta, mut records) = read_session_header(path)?;
    let mut messages = Vec::new();
    let mut checkpoints = Vec::new();
    let mut model = meta.model.clone();
    while let Some(record) = records.next_record()? {
        match record {
            SessionRecord::Replace(record) => messages = record.messages,
            SessionRecord::Compaction(record) => messages = record.messages,
            SessionRecord::Rewind(record) => messages = record.messages,
            SessionRecord::Checkpoint(record) => checkpoints.push(record.checkpoint),
            SessionRecord::Model(ModelRecord::ModelChanged {
                model: selected, ..
            }) => model = selected,
            SessionRecord::Archive(_) => {}
            SessionRecord::Message(message) => messages.push(message),
        }
    }
    let persistence = Arc::new(JsonlPersistence::opened(store, path.to_path_buf()));
    Ok(Session::restore_with_model(
        meta,
        model,
        messages,
        checkpoints,
        Some(persistence),
    ))
}

impl SessionStore {
    fn title_path(&self, id: &str) -> Result<PathBuf, SessionStoreError> {
        for dir in [&self.dir, &self.archive_dir] {
            let path = exact_session_path(dir, id)?;
            if path.is_file() {
                return Ok(path);
            }
        }
        Err(SessionStoreError::NotFound(id.to_owned()))
    }

    pub(crate) fn open_for_title(&self, id: &str) -> Result<Session, SessionStoreError> {
        let _lock = self.lock_sessions(true)?;
        let session = read_session_file(self, &self.title_path(id)?)?;
        if session.id() != id || session.meta().subagent.is_some() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        Ok(session)
    }

    pub(crate) fn write_title(
        &self,
        id: &str,
        title: String,
        force: bool,
    ) -> Result<SessionMeta, SessionStoreError> {
        let _lock = self.lock_sessions(false)?;
        let path = self.title_path(id)?;
        let (mut meta, mut records) = read_session_header(&path)?;
        if meta.id != id || meta.subagent.is_some() {
            return Err(SessionStoreError::NotFound(id.to_owned()));
        }
        if !force && meta.title_source == Some(TitleSource::Manual) {
            return Ok(meta);
        }
        meta.title = Some(title);
        meta.title_source = Some(TitleSource::Auto);
        let directory = path.parent().expect("session file has a parent");
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut temp, &meta)?;
        temp.write_all(b"\n")?;
        std::io::copy(&mut records.reader, &mut temp)?;
        temp.flush()?;
        let original = records.reader.get_ref().metadata()?;
        temp.as_file().set_modified(original.modified()?)?;
        temp.as_file().sync_all()?;
        drop(records);
        temp.persist(&path).map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(directory)?.sync_all()?;
        Ok(meta)
    }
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
            SessionRecord::Model(_) | SessionRecord::Archive(_) => {}
            SessionRecord::Message(message) => messages.push(message),
        }
    }
    Ok(None)
}

pub(super) struct SessionListing {
    pub(super) summary: SessionSummary,
    pub(super) archived_at: Option<DateTime<Utc>>,
}

pub(super) fn read_summary(
    path: &Path,
    target: &str,
    archived: bool,
) -> Result<Option<SessionListing>, SessionStoreError> {
    let (meta, mut records) = read_session_header(path)?;
    if meta.subagent.is_some() || workspace_key(Path::new(&meta.cwd)) != target {
        return Ok(None);
    }

    let preview = match records.read_preview() {
        Err(SessionStoreError::InvalidFile { .. }) => String::new(),
        result => result?,
    };
    let archived_at = if archived {
        records.archive_time()?
    } else {
        None
    };
    let created = DateTime::parse_from_rfc3339(&meta.created_at)
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(DateTime::UNIX_EPOCH);
    let updated_at = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map(DateTime::<Utc>::from)
        .unwrap_or(created);

    let summary = SessionSummary {
        id: meta.id,
        parent_session_id: meta.parent_session_id,
        created_at: meta.created_at,
        title: meta.title,
        title_generating: false,
        updated_at,
        preview,
    };
    Ok(Some(SessionListing {
        summary,
        archived_at,
    }))
}

impl SessionRecords<'_> {
    fn read_preview(&mut self) -> Result<String, SessionStoreError> {
        let mut fallback = None;
        while let Some(record) = self.next_record()? {
            let preview = match record {
                SessionRecord::Message(message) => first_user_preview(&[message]),
                SessionRecord::Replace(record) => {
                    fallback = None;
                    first_user_preview(&record.messages)
                }
                SessionRecord::Compaction(record) => {
                    fallback = None;
                    first_user_preview(&record.messages)
                }
                SessionRecord::Rewind(record) => {
                    fallback = first_user_preview(&record.messages);
                    continue;
                }
                SessionRecord::Checkpoint(_)
                | SessionRecord::Model(_)
                | SessionRecord::Archive(_) => continue,
            };
            if let Some(preview) = preview {
                return Ok(preview);
            }
        }
        Ok(fallback.unwrap_or_default())
    }

    fn archive_time(&mut self) -> Result<Option<DateTime<Utc>>, SessionStoreError> {
        // archive() appends a short timestamp record immediately before moving the file.
        let len = self.reader.get_ref().metadata()?.len();
        self.reader.seek(SeekFrom::Start(len.saturating_sub(256)))?;
        self.line.clear();
        self.reader.read_to_end(&mut self.line)?;
        let last = self
            .line
            .trim_ascii_end()
            .rsplit(|byte| *byte == b'\n')
            .next()
            .unwrap_or_default();
        let Ok(SessionRecord::Archive(record)) = serde_json::from_slice(last) else {
            return Ok(None);
        };
        Ok(DateTime::parse_from_rfc3339(&record.archived_at)
            .ok()
            .map(|dt| dt.with_timezone(&Utc)))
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

use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use chrono::{DateTime, SecondsFormat, Utc};
use tracing::warn;
use uuid::Uuid;

use crate::{
    ArchiveRecord, ArchiveTag, SESSION_VERSION, Session, SessionError, SessionMeta,
    io::{
        delete_session_in_dir, display_path, exact_session_path, read_session_file,
        resolve_session_path, summarize, workspace_key,
    },
};

const SESSIONS_SUBDIR: &str = "sessions";
const ARCHIVE_SUBDIR: &str = "archive";
const JARVIX_DIR: &str = ".jarvix";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub created_at: String,
    pub updated_at: DateTime<Utc>,
    pub turns: usize,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedSessionSummary {
    pub id: String,
    pub archived_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub turns: usize,
    pub preview: String,
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    dir: PathBuf,
    archive_dir: PathBuf,
}

impl SessionStore {
    pub fn default_location() -> Result<Self, SessionError> {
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

    pub fn new(dir: PathBuf, archive_dir: PathBuf) -> Self {
        Self { dir, archive_dir }
    }

    pub fn create(&self, cwd: &Path, model: impl Into<String>) -> Session {
        let id = Uuid::new_v4().to_string();
        let meta = SessionMeta {
            version: SESSION_VERSION,
            id: id.clone(),
            cwd: display_path(cwd),
            model: model.into(),
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        let path = self.dir.join(format!("{id}.jsonl"));
        Session::new_backed(meta, path)
    }

    pub fn open(&self, id_or_prefix: &str) -> Result<Session, SessionError> {
        match resolve_session_path(&self.dir, id_or_prefix) {
            Ok(path) => read_session_file(&path).map(|parsed| parsed.session),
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

    pub fn open_latest_for_workspace(&self, cwd: &Path) -> Result<Session, SessionError> {
        let summaries = self.list_for_workspace(cwd)?;
        let latest = summaries.first().ok_or(SessionError::NoWorkspaceSessions)?;
        self.open(&latest.id)
    }

    pub fn list_for_workspace(&self, cwd: &Path) -> Result<Vec<SessionSummary>, SessionError> {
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
                    let messages = parsed.session.messages();
                    summaries.push(summarize(
                        &parsed.session.meta,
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

    pub fn list_archived_for_workspace(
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
                    let messages = parsed.session.messages();
                    let summary = summarize(
                        &parsed.session.meta,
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

    pub fn archive(&self, id: &str) -> Result<DateTime<Utc>, SessionError> {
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

    pub fn restore(&self, id: &str) -> Result<(), SessionError> {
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

    pub fn delete_active(&self, id: &str) -> Result<(), SessionError> {
        delete_session_in_dir(&self.dir, id)
    }

    pub fn delete_archived(&self, id: &str) -> Result<(), SessionError> {
        delete_session_in_dir(&self.archive_dir, id)
    }
}

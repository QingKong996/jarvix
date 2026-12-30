use std::sync::{Arc, Mutex};
use thiserror::Error;
pub const DEFAULT_WHITEBOARD_APPEND_LIMIT_BYTES: usize = 32 * 1024;
pub const DEFAULT_WHITEBOARD_HARD_LIMIT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhiteboardLimits {
    pub append_limit_bytes: usize,
    pub hard_limit_bytes: usize,
}

impl Default for WhiteboardLimits {
    fn default() -> Self {
        Self {
            append_limit_bytes: DEFAULT_WHITEBOARD_APPEND_LIMIT_BYTES,
            hard_limit_bytes: DEFAULT_WHITEBOARD_HARD_LIMIT_BYTES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhiteboardReadResult {
    pub version: u64,
    pub bytes: usize,
    pub append_limit_bytes: usize,
    pub hard_limit_bytes: usize,
    pub total_lines: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub last_updated_by: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhiteboardWriteResult {
    pub version: u64,
    pub bytes: usize,
    pub append_limit_bytes: usize,
    pub hard_limit_bytes: usize,
    pub total_lines: usize,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WhiteboardError {
    #[error("content must not be empty")]
    EmptyContent,
    #[error("invalid line range: {0}")]
    InvalidLineRange(String),
    #[error(
        "whiteboard append limit exceeded ({attempted_bytes} bytes > {append_limit_bytes} bytes limit; current {current_bytes} bytes). Use whiteboard_patch to compact or clean up outdated entries instead of appending"
    )]
    AppendLimitExceeded {
        current_bytes: usize,
        attempted_bytes: usize,
        append_limit_bytes: usize,
    },
    #[error(
        "whiteboard hard limit exceeded ({attempted_bytes} bytes > {hard_limit_bytes} bytes hard limit). Remove or compact entries before applying this patch"
    )]
    HardLimitExceeded {
        attempted_bytes: usize,
        hard_limit_bytes: usize,
    },
    #[error(
        "whiteboard conflict: expected version {expected}, but current version is {current}. Re-read the whiteboard and retry"
    )]
    VersionConflict { expected: u64, current: u64 },
    #[error(
        "whiteboard conflict (current version {current_version}): {reason}. Re-read the whiteboard and retry"
    )]
    PatchConflict {
        reason: String,
        current_version: u64,
    },
    #[error("invalid whiteboard patch: {0}")]
    InvalidPatch(String),
    #[error("failed to persist whiteboard: {0}")]
    Persistence(String),
}

pub trait WhiteboardBackend: Send + Sync {
    fn load(&self, session_id: &str) -> (String, u64);
    fn save(&self, session_id: &str, content: &str) -> Result<(), WhiteboardError>;
    fn delete(&self, session_id: &str) -> Result<(), WhiteboardError>;
    fn apply_patch(
        &self,
        content: &str,
        patch: &str,
        version: u64,
    ) -> Result<String, WhiteboardError>;
}
struct WhiteboardState {
    session_id: String,
    content: Arc<str>,
    version: u64,
    last_updated_by: Option<String>,
}

pub struct Whiteboard {
    backend: Box<dyn WhiteboardBackend>,
    limits: WhiteboardLimits,
    state: Mutex<WhiteboardState>,
}

impl Whiteboard {
    pub fn new(
        backend: Box<dyn WhiteboardBackend>,
        session_id: impl Into<String>,
        limits: WhiteboardLimits,
    ) -> Self {
        let session_id = session_id.into();
        let (content, version) = backend.load(&session_id);
        Self {
            backend,
            limits,
            state: Mutex::new(WhiteboardState {
                session_id,
                content: content.into(),
                version,
                last_updated_by: None,
            }),
        }
    }

    pub fn switch_session(&self, session_id: impl Into<String>) {
        let session_id = session_id.into();
        let (content, version) = self.backend.load(&session_id);
        let mut state = self.state.lock().expect("whiteboard lock poisoned");
        state.session_id = session_id;
        state.content = content.into();
        state.version = version;
        state.last_updated_by = None;
    }

    pub fn delete_session(&self, session_id: &str) -> Result<(), WhiteboardError> {
        self.backend.delete(session_id)
    }

    pub fn snapshot(&self) -> Arc<str> {
        self.state
            .lock()
            .expect("whiteboard lock poisoned")
            .content
            .clone()
    }

    pub fn read(
        &self,
        start_line: Option<usize>,
        end_line: Option<usize>,
    ) -> Result<WhiteboardReadResult, WhiteboardError> {
        if start_line == Some(0) || end_line == Some(0) {
            return Err(WhiteboardError::InvalidLineRange(
                "start_line and end_line are 1-based and must be >= 1".into(),
            ));
        }
        if let (Some(start), Some(end)) = (start_line, end_line)
            && end < start
        {
            return Err(WhiteboardError::InvalidLineRange(format!(
                "end_line ({end}) must be >= start_line ({start})"
            )));
        }

        let state = self.state.lock().expect("whiteboard lock poisoned");
        let lines: Vec<&str> = state.content.lines().collect();
        let total_lines = lines.len();
        let (shown_start, shown_end, content) = if total_lines == 0 {
            (0, 0, String::new())
        } else {
            let from = start_line.unwrap_or(1);
            let to = end_line.unwrap_or(total_lines).min(total_lines);
            if from > total_lines {
                (0, 0, String::new())
            } else {
                (from, to, lines[(from - 1)..to].join("\n"))
            }
        };

        Ok(WhiteboardReadResult {
            version: state.version,
            bytes: state.content.len(),
            append_limit_bytes: self.limits.append_limit_bytes,
            hard_limit_bytes: self.limits.hard_limit_bytes,
            total_lines,
            start_line: shown_start,
            end_line: shown_end,
            last_updated_by: state.last_updated_by.clone(),
            content,
        })
    }

    pub fn append(
        &self,
        author: &str,
        text: &str,
    ) -> Result<WhiteboardWriteResult, WhiteboardError> {
        if text.trim().is_empty() {
            return Err(WhiteboardError::EmptyContent);
        }

        let mut state = self.state.lock().expect("whiteboard lock poisoned");
        let mut next = state.content.to_string();
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(text);
        if !next.ends_with('\n') {
            next.push('\n');
        }

        if next.len() > self.limits.append_limit_bytes {
            return Err(WhiteboardError::AppendLimitExceeded {
                current_bytes: state.content.len(),
                attempted_bytes: next.len(),
                append_limit_bytes: self.limits.append_limit_bytes,
            });
        }

        self.backend.save(&state.session_id, &next)?;
        state.content = next.into();
        state.version += 1;
        state.last_updated_by = Some(author.to_owned());

        Ok(WhiteboardWriteResult {
            version: state.version,
            bytes: state.content.len(),
            append_limit_bytes: self.limits.append_limit_bytes,
            hard_limit_bytes: self.limits.hard_limit_bytes,
            total_lines: state.content.lines().count(),
        })
    }

    pub fn patch(
        &self,
        author: &str,
        patch: &str,
        expected_version: Option<u64>,
    ) -> Result<WhiteboardWriteResult, WhiteboardError> {
        let mut state = self.state.lock().expect("whiteboard lock poisoned");
        if let Some(expected) = expected_version
            && expected != state.version
        {
            return Err(WhiteboardError::VersionConflict {
                expected,
                current: state.version,
            });
        }

        let next = self
            .backend
            .apply_patch(&state.content, patch, state.version)?;
        if next.len() > self.limits.hard_limit_bytes {
            return Err(WhiteboardError::HardLimitExceeded {
                attempted_bytes: next.len(),
                hard_limit_bytes: self.limits.hard_limit_bytes,
            });
        }

        self.backend.save(&state.session_id, &next)?;
        state.content = next.into();
        state.version += 1;
        state.last_updated_by = Some(author.to_owned());

        Ok(WhiteboardWriteResult {
            version: state.version,
            bytes: state.content.len(),
            append_limit_bytes: self.limits.append_limit_bytes,
            hard_limit_bytes: self.limits.hard_limit_bytes,
            total_lines: state.content.lines().count(),
        })
    }
}

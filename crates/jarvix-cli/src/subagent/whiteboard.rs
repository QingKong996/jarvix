use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

use crate::apply_patch::{ApplyPatchError, apply_patch_to_text};

pub(crate) const DEFAULT_WHITEBOARD_APPEND_LIMIT_BYTES: usize = 32 * 1024;
pub(crate) const DEFAULT_WHITEBOARD_HARD_LIMIT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WhiteboardLimits {
    pub(crate) append_limit_bytes: usize,
    pub(crate) hard_limit_bytes: usize,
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
pub(crate) struct WhiteboardReadResult {
    pub(crate) version: u64,
    pub(crate) bytes: usize,
    pub(crate) append_limit_bytes: usize,
    pub(crate) hard_limit_bytes: usize,
    pub(crate) total_lines: usize,
    pub(crate) start_line: usize,
    pub(crate) end_line: usize,
    pub(crate) last_updated_by: Option<String>,
    pub(crate) content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WhiteboardWriteResult {
    pub(crate) version: u64,
    pub(crate) bytes: usize,
    pub(crate) append_limit_bytes: usize,
    pub(crate) hard_limit_bytes: usize,
    pub(crate) total_lines: usize,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub(crate) enum WhiteboardError {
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

struct WhiteboardState {
    session_id: String,
    content: String,
    version: u64,
    last_updated_by: Option<String>,
}

pub(crate) struct Whiteboard {
    dir: Option<PathBuf>,
    limits: WhiteboardLimits,
    state: Mutex<WhiteboardState>,
}

impl Whiteboard {
    pub(crate) fn new(
        dir: Option<PathBuf>,
        session_id: impl Into<String>,
        limits: WhiteboardLimits,
    ) -> Self {
        let session_id = session_id.into();
        let (content, version) = load_from_disk(dir.as_deref(), &session_id);
        Self {
            dir,
            limits,
            state: Mutex::new(WhiteboardState {
                session_id,
                content,
                version,
                last_updated_by: None,
            }),
        }
    }

    pub(crate) fn switch_session(&self, session_id: impl Into<String>) {
        let session_id = session_id.into();
        let (content, version) = load_from_disk(self.dir.as_deref(), &session_id);
        let mut state = self.state.lock().expect("whiteboard lock poisoned");
        state.session_id = session_id;
        state.content = content;
        state.version = version;
        state.last_updated_by = None;
    }

    pub(crate) fn delete_session(&self, session_id: &str) -> Result<(), WhiteboardError> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        let path = whiteboard_path(dir, session_id)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(WhiteboardError::Persistence(error.to_string())),
        }
    }

    pub(crate) fn read(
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

    pub(crate) fn append(
        &self,
        author: &str,
        text: &str,
    ) -> Result<WhiteboardWriteResult, WhiteboardError> {
        if text.trim().is_empty() {
            return Err(WhiteboardError::EmptyContent);
        }

        let mut state = self.state.lock().expect("whiteboard lock poisoned");
        let mut next = state.content.clone();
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

        persist_to_disk(self.dir.as_deref(), &state.session_id, &next)?;
        state.content = next;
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

    pub(crate) fn patch(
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

        let next = match apply_patch_to_text(&state.content, "whiteboard", patch) {
            Ok(updated) => updated,
            Err(ApplyPatchError::ComputeReplacements(reason)) => {
                return Err(WhiteboardError::PatchConflict {
                    reason,
                    current_version: state.version,
                });
            }
            Err(ApplyPatchError::ParseError(err)) => {
                return Err(WhiteboardError::InvalidPatch(err.to_string()));
            }
            Err(ApplyPatchError::EmptyPatch) => {
                return Err(WhiteboardError::InvalidPatch("patch is empty".into()));
            }
            Err(ApplyPatchError::IoError(err)) => {
                return Err(WhiteboardError::InvalidPatch(err.to_string()));
            }
        };

        if next.len() > self.limits.hard_limit_bytes {
            return Err(WhiteboardError::HardLimitExceeded {
                attempted_bytes: next.len(),
                hard_limit_bytes: self.limits.hard_limit_bytes,
            });
        }

        persist_to_disk(self.dir.as_deref(), &state.session_id, &next)?;
        state.content = next;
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

fn whiteboard_path(dir: &Path, session_id: &str) -> Result<PathBuf, WhiteboardError> {
    let id = session_id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(WhiteboardError::Persistence(format!(
            "invalid session id `{session_id}`"
        )));
    }
    Ok(dir.join(format!("{id}.md")))
}

fn load_from_disk(dir: Option<&Path>, session_id: &str) -> (String, u64) {
    let Some(dir) = dir else {
        return (String::new(), 0);
    };
    let Ok(path) = whiteboard_path(dir, session_id) else {
        return (String::new(), 0);
    };
    if !path.is_file() {
        return (String::new(), 0);
    }
    match fs::read_to_string(&path) {
        Ok(content) => {
            let version = u64::from(!content.is_empty());
            (content, version)
        }
        Err(error) => {
            warn!("failed to read whiteboard {}: {error}", path.display());
            (String::new(), 0)
        }
    }
}

fn persist_to_disk(
    dir: Option<&Path>,
    session_id: &str,
    content: &str,
) -> Result<(), WhiteboardError> {
    let Some(dir) = dir else {
        return Ok(());
    };
    let target = whiteboard_path(dir, session_id)?;
    fs::create_dir_all(dir).map_err(|error| WhiteboardError::Persistence(error.to_string()))?;
    let temp = dir.join(format!(".{}.{}.tmp", session_id.trim(), Uuid::new_v4()));
    if let Err(error) = fs::write(&temp, content.as_bytes()) {
        let _ = fs::remove_file(&temp);
        return Err(WhiteboardError::Persistence(error.to_string()));
    }
    if let Err(error) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(WhiteboardError::Persistence(error.to_string()));
    }
    Ok(())
}

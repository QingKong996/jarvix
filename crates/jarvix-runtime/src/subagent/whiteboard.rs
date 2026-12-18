use std::{
    fs,
    path::{Path, PathBuf},
};

use tracing::warn;
use uuid::Uuid;

use crate::apply_patch::{ApplyPatchError, apply_patch_to_text};

use jarvix_core::subagent::{Whiteboard, WhiteboardBackend, WhiteboardError, WhiteboardLimits};

pub fn open_whiteboard(
    dir: Option<PathBuf>,
    session_id: impl Into<String>,
    limits: WhiteboardLimits,
) -> Whiteboard {
    Whiteboard::new(Box::new(FileWhiteboard { dir }), session_id, limits)
}

struct FileWhiteboard {
    dir: Option<PathBuf>,
}

impl WhiteboardBackend for FileWhiteboard {
    fn load(&self, session_id: &str) -> (String, u64) {
        load_from_disk(self.dir.as_deref(), session_id)
    }

    fn save(&self, session_id: &str, content: &str) -> Result<(), WhiteboardError> {
        persist_to_disk(self.dir.as_deref(), session_id, content)
    }

    fn delete(&self, session_id: &str) -> Result<(), WhiteboardError> {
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

    fn apply_patch(
        &self,
        content: &str,
        patch: &str,
        version: u64,
    ) -> Result<String, WhiteboardError> {
        let next = match apply_patch_to_text(content, "whiteboard", patch) {
            Ok(updated) => updated,
            Err(ApplyPatchError::ComputeReplacements(reason)) => {
                return Err(WhiteboardError::PatchConflict {
                    reason,
                    current_version: version,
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

        Ok(next)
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

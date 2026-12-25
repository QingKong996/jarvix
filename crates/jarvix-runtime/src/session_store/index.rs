use super::{
    ArchivedSessionSummary, SessionStore, SessionStoreError, SessionSummary, io::read_summary,
};
use crate::project::{ProjectId, Registry};
use chrono::{DateTime, Utc};
use rusqlite::params;
use std::path::Path;

type Result<T> = std::result::Result<T, SessionStoreError>;

#[derive(Debug, Clone)]
pub struct IndexedSession {
    pub summary: SessionSummary,
    pub archived_at: Option<DateTime<Utc>>,
}

impl SessionStore {
    pub fn registry(&self) -> Registry {
        Registry::new(
            self.archive_dir
                .parent()
                .expect("archive parent")
                .to_owned(),
        )
    }
    pub(super) fn mark_dirty(&self, id: &str) -> Result<()> {
        self.registry()
            .connect()?
            .execute("INSERT OR IGNORE INTO dirty_sessions VALUES(?)", [id])?;
        Ok(())
    }
    pub(super) fn sync_index(&self, id: &str) -> Result<()> {
        let mut db = self.registry().connect()?;
        let mut listing = None;
        for (dir, archived) in [(&self.dir, false), (&self.archive_dir, true)] {
            let path = dir.join(format!("{id}.jsonl"));
            if path.try_exists()? {
                if let Some(item) = read_summary(&path, archived)? {
                    if item.summary.id != id {
                        return Err(SessionStoreError::InvalidFile {
                            path,
                            reason: "session ID mismatch".into(),
                        });
                    }
                    listing = Some(item);
                }
                break;
            }
        }
        let tx = db.transaction()?;
        if let Some(item) = listing {
            let s = item.summary;
            tx.execute(
                "INSERT OR REPLACE INTO sessions
                 (id, project_id, parent_session_id, created_at, updated_at, title, preview, archived_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    s.id, s.project_id.as_str(), s.parent_session_id, s.created_at,
                    s.updated_at, s.title, s.preview, item.archived_at
                ],
            )?;
        } else {
            tx.execute("DELETE FROM sessions WHERE id=?", [id])?;
        }
        tx.execute("DELETE FROM dirty_sessions WHERE id=?", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn indexed(
        &self,
        path: &Path,
        write: impl FnOnce() -> std::result::Result<(), String>,
    ) -> std::result::Result<(), String> {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("Invalid session path")?;
        let _lock = self.lock_sessions(false).map_err(|e| e.to_string())?;
        let _writer = self.writer(id).map_err(|e| e.to_string())?;
        self.mark_dirty(id).map_err(|e| e.to_string())?;
        write()?;
        if let Err(error) = self.sync_index(id) {
            tracing::warn!("Session {id} saved with pending index update: {error}");
        }
        Ok(())
    }

    pub fn page(
        &self,
        project: &ProjectId,
        archived: bool,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<IndexedSession>> {
        let db = self.registry().connect()?;
        let _lock = self.lock_sessions(false)?;
        let dirty = db
            .prepare("SELECT id FROM dirty_sessions")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in dirty {
            if let Err(error) = self.sync_index(&id) {
                tracing::warn!("Cannot index {id}: {error}");
            }
        }
        let condition = if archived { "IS NOT NULL" } else { "IS NULL" };
        let mut stmt = db.prepare(&format!(
            "SELECT id, parent_session_id, created_at, updated_at, title, preview, archived_at
             FROM sessions WHERE project_id = ? AND archived_at {condition}
             ORDER BY archived_at DESC, updated_at DESC, created_at DESC, id
             LIMIT ? OFFSET ?"
        ))?;
        let rows = stmt.query_map(params![project.as_str(), limit, offset], |row| {
            Ok(IndexedSession {
                summary: SessionSummary {
                    project_id: project.clone(),
                    id: row.get(0)?,
                    parent_session_id: row.get(1)?,
                    created_at: row.get(2)?,
                    updated_at: row.get(3)?,
                    title: row.get(4)?,
                    preview: row.get(5)?,
                    title_generating: false,
                },
                archived_at: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn list_for_workspace(&self, cwd: &Path) -> Result<Vec<SessionSummary>> {
        let Some(info) = self.registry().find(cwd)? else {
            return Ok(vec![]);
        };
        self.list_project(&info.project.id)
    }
    pub fn list_project(&self, id: &ProjectId) -> Result<Vec<SessionSummary>> {
        Ok(self
            .page(id, false, u32::MAX, 0)?
            .into_iter()
            .map(|item| item.summary)
            .collect())
    }
    pub fn list_archived_for_workspace(&self, cwd: &Path) -> Result<Vec<ArchivedSessionSummary>> {
        let Some(info) = self.registry().find(cwd)? else {
            return Ok(vec![]);
        };
        self.list_archived_project(&info.project.id)
    }
    pub fn list_archived_project(&self, id: &ProjectId) -> Result<Vec<ArchivedSessionSummary>> {
        Ok(self
            .page(id, true, u32::MAX, 0)?
            .into_iter()
            .map(|item| {
                let s = item.summary;
                ArchivedSessionSummary {
                    parent_session_id: s.parent_session_id,
                    id: s.id,
                    archived_at: item.archived_at.unwrap_or(s.updated_at),
                    updated_at: s.updated_at,
                    title: s.title,
                    title_generating: false,
                    preview: s.preview,
                }
            })
            .collect())
    }
}

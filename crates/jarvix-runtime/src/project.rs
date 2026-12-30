pub(crate) mod config_file;

use chrono::Utc;
pub use jarvix_core::{ProjectId, WorkspaceId, WorkspaceRoots, within_workspace};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

pub(crate) const DELEGATION_DIR: &str = "delegation";

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error("{0}")]
    Invalid(String),
}
type Result<T> = std::result::Result<T, RegistryError>;
use RegistryError::Invalid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub primary_workspace_id: WorkspaceId,
    pub created_at: String,
    pub updated_at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub project_id: ProjectId,
    pub name: String,
    pub path: PathBuf,
    pub is_primary: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectInfo {
    pub project: Project,
    pub workspaces: Vec<Workspace>,
}
impl ProjectInfo {
    pub fn primary(&self) -> &Path {
        &self.workspaces[0].path
    }
    pub fn read_only_reason(&self) -> Option<String> {
        (!live(self.primary())).then(|| {
            format!(
                "Primary workspace unavailable: {}",
                self.primary().display()
            )
        })
    }
    pub fn live_paths(&self) -> Vec<PathBuf> {
        self.workspaces
            .iter()
            .filter(|w| live(&w.path))
            .map(|w| w.path.clone())
            .collect()
    }
}
pub fn live(path: &Path) -> bool {
    path.is_dir() && dunce::canonicalize(path).is_ok_and(|resolved| resolved == path)
}
pub fn clean_path(path: &Path) -> PathBuf {
    for parent in path.ancestors() {
        if let Ok(root) = dunce::canonicalize(parent) {
            return if parent == path {
                root
            } else {
                root.join(path.strip_prefix(parent).unwrap())
            };
        }
    }
    path.to_owned()
}
pub fn resolve_path(roots: &[PathBuf], path: &Path) -> std::result::Result<PathBuf, String> {
    let primary = roots.first().ok_or("No available workspace")?;
    let path = primary.join(path);
    let mut parent = path.as_path();
    while let Err(error) = fs::symlink_metadata(parent) {
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error.to_string());
        }
        parent = parent.parent().ok_or("Invalid file path")?;
    }
    let mut resolved = dunce::canonicalize(parent).map_err(|e| e.to_string())?;
    if path != parent {
        resolved.push(path.strip_prefix(parent).unwrap());
    }
    if roots
        .iter()
        .any(|root| live(root) && within_workspace(&resolved, root))
    {
        Ok(resolved)
    } else {
        Err(format!("Outside project workspaces: {}", path.display()))
    }
}
#[derive(Debug)]
pub struct FileLock(pub(crate) File);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub fn lock_file(home: &Path, name: &str) -> io::Result<FileLock> {
    let file = open_lock(home, name)?;
    file.try_lock()
        .map_err(|_| io::Error::other(format!("{name} is busy")))?;
    Ok(FileLock(file))
}

fn open_lock(home: &Path, name: &str) -> io::Result<File> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err(io::Error::other("Invalid lock name"));
    }
    let dir = home.join("locks");
    fs::create_dir_all(&dir)?;
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(format!("{name}.lock")))
}
fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
fn directory(path: &Path) -> Result<PathBuf> {
    let path = dunce::canonicalize(path)?;
    if !path.is_dir() || path.to_str().is_none() {
        return Err(Invalid("Expected a UTF-8 directory path".into()));
    }
    Ok(path)
}
pub fn repository_root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(cwd)
        .to_owned()
}

#[derive(Debug, Clone)]
pub struct Registry {
    pub(crate) home: PathBuf,
}
impl Registry {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }
    pub(crate) fn connect(&self) -> Result<Connection> {
        fs::create_dir_all(&self.home)?;
        let db = Connection::open(self.home.join("state.sqlite"))?;
        db.busy_timeout(Duration::from_secs(10))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS projects(
                id TEXT PRIMARY KEY, name TEXT NOT NULL, primary_workspace_id TEXT NOT NULL,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS workspaces(
                id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                name TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS workspace_project ON workspaces(project_id);
            CREATE TABLE IF NOT EXISTS sessions(
                id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
                parent_session_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
                title TEXT, preview TEXT NOT NULL, archived_at TEXT
            );
            CREATE INDEX IF NOT EXISTS session_page
                ON sessions(project_id, archived_at DESC, updated_at DESC, created_at DESC, id);
            CREATE TABLE IF NOT EXISTS dirty_sessions(id TEXT PRIMARY KEY);"
        )?;
        Ok(db)
    }
    fn load(db: &Connection, id: &str) -> Result<ProjectInfo> {
        let (name, primary, created_at, updated_at): (String, String, String, String) = db
            .query_row(
                "SELECT name,primary_workspace_id,created_at,updated_at FROM projects WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        let project = Project {
            id: id.to_owned().try_into().map_err(Invalid)?,
            name,
            primary_workspace_id: primary.clone().try_into().map_err(Invalid)?,
            created_at,
            updated_at,
        };
        let mut stmt = db.prepare(
            "SELECT id,name,path,created_at,updated_at FROM workspaces
             WHERE project_id=? ORDER BY id=? DESC,id",
        )?;
        let mut rows = stmt.query(params![id, primary])?;
        let mut workspaces = Vec::new();
        while let Some(row) = rows.next()? {
            let wid: String = row.get(0)?;
            workspaces.push(Workspace {
                is_primary: wid == primary,
                id: wid.try_into().map_err(Invalid)?,
                project_id: project.id.clone(),
                name: row.get(1)?,
                path: PathBuf::from(row.get::<_, String>(2)?),
                created_at: row.get(3)?,
                updated_at: row.get(4)?,
            });
        }
        if !workspaces.first().is_some_and(|w| w.is_primary) {
            return Err(Invalid("Missing primary workspace".into()));
        }
        Ok(ProjectInfo {
            project,
            workspaces,
        })
    }
    fn all(db: &Connection) -> Result<Vec<ProjectInfo>> {
        let mut stmt = db.prepare("SELECT id FROM projects ORDER BY name,id")?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .map(|row| Self::load(db, &row?))
            .collect()
    }
    pub fn list(&self) -> Result<Vec<ProjectInfo>> {
        Self::all(&self.connect()?)
    }
    pub fn get(&self, id: &str) -> Result<ProjectInfo> {
        let mut db = self.connect()?;
        let tx = db.transaction()?;
        Self::load(&tx, id)
    }
    fn commit(&self, tx: rusqlite::Transaction<'_>) -> Result<()> {
        let mut backup = tempfile::NamedTempFile::new_in(&self.home)?;
        let snapshot = Self::all(&tx)?;
        serde_json::to_writer_pretty(&mut backup, &snapshot).map_err(io::Error::other)?;
        backup.as_file().sync_all()?;
        tx.commit()?;
        // Serialize export with the next registry writer, even across processes.
        let mut db = self.connect()?;
        let guard = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if Self::all(&guard)? == snapshot {
            backup
                .persist(self.home.join("registry.json"))
                .map_err(|e| e.error)?;
        }
        Ok(())
    }
    fn check_path(db: &Connection, path: &Path, except: Option<&str>) -> Result<()> {
        let mut stmt = db.prepare("SELECT id,path FROM workspaces")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if Some(row.get::<_, String>(0)?.as_str()) == except {
                continue;
            }
            let existing = PathBuf::from(row.get::<_, String>(1)?);
            if within_workspace(path, &existing) || within_workspace(&existing, path) {
                return Err(Invalid(format!(
                    "Workspace overlaps {}",
                    existing.display()
                )));
            }
        }
        Ok(())
    }
    fn find_in(db: &Connection, path: &Path) -> Result<Option<ProjectInfo>> {
        let mut stmt = db.prepare("SELECT project_id,path FROM workspaces ORDER BY path=? DESC")?;
        let mut rows = stmt.query([path.to_string_lossy().as_ref()])?;
        while let Some(row) = rows.next()? {
            if within_workspace(path, Path::new(&row.get::<_, String>(1)?)) {
                return Self::load(db, &row.get::<_, String>(0)?).map(Some);
            }
        }
        Ok(None)
    }
    pub fn find(&self, cwd: &Path) -> Result<Option<ProjectInfo>> {
        Self::find_in(&self.connect()?, &clean_path(cwd))
    }
    pub fn resolve(&self, cwd: &Path) -> Result<ProjectInfo> {
        self.register(directory(cwd)?, None, true)
    }
    pub fn create(&self, path: &Path, name: Option<&str>) -> Result<ProjectInfo> {
        self.register(directory(path)?, name, false)
    }
    pub(crate) fn import_named_path(
        &self,
        path: PathBuf,
        name: Option<&str>,
    ) -> Result<ProjectInfo> {
        self.register(path, name, true)
    }
    fn register(&self, path: PathBuf, name: Option<&str>, auto: bool) -> Result<ProjectInfo> {
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if auto && let Some(found) = Self::find_in(&tx, &path)? {
            return Ok(found);
        }
        let path = if auto { repository_root(&path) } else { path };
        Self::check_path(&tx, &path, None)?;
        let id = Uuid::new_v4().to_string();
        let wid = Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let label = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| name_of(&path));
        tx.execute(
            "INSERT INTO projects VALUES(?,?,?,?,?)",
            params![id, label, wid, now, now],
        )?;
        tx.execute(
            "INSERT INTO workspaces VALUES(?,?,?,?,?,?)",
            params![wid, id, name_of(&path), path.to_string_lossy(), now, now],
        )?;
        let result = Self::load(&tx, &id)?;
        self.commit(tx)?;
        Ok(result)
    }
    fn update(
        &self,
        id: &str,
        modify: impl FnOnce(&Connection, &ProjectInfo, &str) -> Result<()>,
    ) -> Result<ProjectInfo> {
        let _lease = self.project_lock(id)?;
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let info = Self::load(&tx, id)?;
        let now = Utc::now().to_rfc3339();
        modify(&tx, &info, &now)?;
        tx.execute(
            "UPDATE projects SET updated_at=? WHERE id=?",
            params![now, id],
        )?;
        let info = Self::load(&tx, id)?;
        self.commit(tx)?;
        Ok(info)
    }
    pub fn project_lock(&self, id: &str) -> io::Result<FileLock> {
        lock_file(&self.home, &format!("project-{id}"))
    }
    pub(crate) fn shared_project_lock(&self, id: &str) -> io::Result<FileLock> {
        let file = open_lock(&self.home, &format!("project-{id}"))?;
        file.try_lock_shared()
            .map_err(|_| io::Error::other(format!("project-{id} is busy")))?;
        Ok(FileLock(file))
    }
    pub fn add(&self, id: &str, path: &Path) -> Result<ProjectInfo> {
        let path = directory(path)?;
        self.update(id, |tx, _, now| {
            Self::check_path(tx, &path, None)?;
            tx.execute(
                "INSERT INTO workspaces VALUES(?,?,?,?,?,?)",
                params![
                    Uuid::new_v4().to_string(),
                    id,
                    name_of(&path),
                    path.to_string_lossy(),
                    now,
                    now
                ],
            )?;
            Ok(())
        })
    }
    pub fn repoint(&self, id: &str, path: &Path) -> Result<ProjectInfo> {
        let path = directory(path)?;
        self.update(id, |tx, info, now| {
            let wid = info.project.primary_workspace_id.as_str();
            Self::check_path(tx, &path, Some(wid))?;
            tx.execute(
                "UPDATE workspaces SET path=?,updated_at=? WHERE id=?",
                params![path.to_string_lossy(), now, wid],
            )?;
            Ok(())
        })
    }
    pub fn remove(&self, id: &str, wid: &str) -> Result<ProjectInfo> {
        self.update(id, |tx, info, _| {
            if wid == info.project.primary_workspace_id.as_str() {
                return Err(Invalid("Cannot remove the primary workspace".into()));
            }
            if tx.execute(
                "DELETE FROM workspaces WHERE id=? AND project_id=?",
                params![wid, id],
            )? == 0
            {
                return Err(Invalid("Unknown workspace".into()));
            }
            Ok(())
        })
    }
    pub fn rename(&self, id: &str, workspace: Option<&str>, name: &str) -> Result<ProjectInfo> {
        self.update(id, |tx, _, now| {
            let name = name.trim();
            if name.is_empty() {
                return Err(Invalid("Name is required".into()));
            }
            if let Some(wid) = workspace {
                if tx.execute(
                    "UPDATE workspaces SET name=?,updated_at=? WHERE id=? AND project_id=?",
                    params![name, now, wid, id],
                )? == 0
                {
                    return Err(Invalid("Unknown workspace".into()));
                }
            } else {
                tx.execute("UPDATE projects SET name=? WHERE id=?", params![name, id])?;
            }
            Ok(())
        })
    }
    pub fn delete(&self, id: &str) -> Result<()> {
        let _lease = self.project_lock(id)?;
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM dirty_sessions)", [], |r| {
            r.get::<_, bool>(0)
        })? {
            return Err(Invalid("Session index needs synchronization".into()));
        }
        if tx.execute("DELETE FROM projects WHERE id=?", [id])? == 0 {
            return Err(Invalid("Unknown project".into()));
        }
        self.commit(tx)
    }
}

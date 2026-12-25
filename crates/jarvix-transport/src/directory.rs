use jarvix_runtime::session_store::{SessionStore, SessionStoreError};
pub use jarvix_runtime::{
    project::{
        ProjectId, ProjectInfo, Registry, RegistryError, WorkspaceId, clean_path, resolve_path,
    },
    session_store::{IndexedSession, migrate::Migration},
};

#[derive(Clone)]
pub struct Directory(pub(crate) SessionStore);

impl Directory {
    pub fn open() -> Result<Self, SessionStoreError> {
        SessionStore::default_location().map(Self)
    }
    pub fn registry(&self) -> Registry {
        self.0.registry()
    }
    pub fn sessions(
        &self,
        project_id: &str,
        archived: bool,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<IndexedSession>, SessionStoreError> {
        let info = self.registry().get(project_id)?;
        self.0.page(&info.project.id, archived, limit, offset)
    }
    pub fn migrate(&self, dry_run: bool) -> Result<Migration, SessionStoreError> {
        self.0.migrate(dry_run)
    }
}

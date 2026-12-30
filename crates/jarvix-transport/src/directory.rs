use crate::{InteractionMode, ReasoningEffort};
use jarvix_runtime::session_store::{SessionStore, SessionStoreError};
pub use jarvix_runtime::{
    ProjectDefaults,
    project::{
        ProjectId, ProjectInfo, Registry, RegistryError, WorkspaceId, clean_path, resolve_path,
    },
    session_store::{IndexedSession, migrate::Migration},
};

#[derive(Clone)]
pub struct Directory(pub(crate) SessionStore);

impl Directory {
    pub fn at(home: &std::path::Path) -> Self {
        Self(SessionStore::at(home, InteractionMode::Normal))
    }
    pub fn for_mode(&self, mode: InteractionMode) -> Self {
        Self(SessionStore::at(self.0.home(), mode))
    }
    pub fn mode(&self) -> InteractionMode {
        self.0.mode()
    }
    pub fn client(
        &self,
        cwd: std::path::PathBuf,
        start: crate::SessionStart,
    ) -> Result<crate::Client, String> {
        self.client_with_options(cwd, start, None, None)
    }
    pub fn client_with_options(
        &self,
        cwd: std::path::PathBuf,
        start: crate::SessionStart,
        model: Option<String>,
        effort: Option<ReasoningEffort>,
    ) -> Result<crate::Client, String> {
        crate::Runtime::open_store(self.0.clone(), cwd, start, model, effort)
            .map(crate::Client::connect)
            .map_err(|error| error.to_string())
    }
    pub fn settings_client(&self) -> Result<crate::Client, String> {
        crate::Runtime::open_settings(self.0.clone())
            .map(crate::Client::connect)
            .map_err(|error| error.to_string())
    }
    pub fn project_defaults(&self, info: &ProjectInfo) -> ProjectDefaults {
        ProjectDefaults::load(&self.0, info)
    }
    pub fn open() -> Result<Self, SessionStoreError> {
        SessionStore::default_location().map(Self)
    }
    pub fn registry(&self) -> Registry {
        self.0.registry()
    }
    pub fn resolve_session_id(&self, id_or_prefix: &str) -> Result<String, SessionStoreError> {
        self.0.resolve_session_id(id_or_prefix)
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

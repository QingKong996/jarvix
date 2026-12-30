use super::{SessionStore, SessionStoreError, resolve_store_base};
use crate::project::{DELEGATION_DIR, clean_path};
use jarvix_core::InteractionMode;
use std::{
    env,
    path::{Path, PathBuf},
};

impl SessionStore {
    pub fn default_location() -> Result<Self, SessionStoreError> {
        let home = resolve_store_base(env::var_os("JARVIX_HOME"), env::home_dir())?;
        Ok(Self::at(
            &clean_path(&std::path::absolute(home)?),
            InteractionMode::Normal,
        ))
    }

    pub fn at(home: &Path, mode: InteractionMode) -> Self {
        let data = match mode {
            InteractionMode::Normal => home.to_owned(),
            InteractionMode::Delegation => home.join(DELEGATION_DIR),
        };
        Self {
            home: home.to_owned(),
            mode,
            dir: data.join("sessions"),
            archive_dir: data.join("archive"),
            writer: None,
        }
    }

    pub fn new(dir: PathBuf, archive_dir: PathBuf) -> Self {
        Self {
            home: archive_dir.parent().expect("archive parent").to_owned(),
            mode: InteractionMode::Normal,
            dir,
            archive_dir,
            writer: None,
        }
    }

    pub fn mode(&self) -> InteractionMode {
        self.mode
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub(crate) fn data_home(&self) -> &Path {
        self.archive_dir.parent().expect("archive parent")
    }
}

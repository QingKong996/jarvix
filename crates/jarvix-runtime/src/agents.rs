#[cfg(test)]
mod tests;

use std::{
    env, fs,
    path::{Component, Path, PathBuf},
};

use jarvix_core::agents::{InstructionSource, strip_verbatim_prefix};
use serde_json::Value;
use tracing::warn;

use crate::{
    apply_patch::{APPLY_PATCH_TOOL, patch_target_paths},
    shell::EXEC_COMMAND_TOOL,
};

const AGENTS_HOME_ENV: &str = "AGENTS_HOME";
const JARVIX_HOME_ENV: &str = "JARVIX_HOME";
const AGENTS_DIR: &str = ".agents";
const JARVIX_DIR: &str = ".jarvix";

#[derive(Debug, Clone, Default)]
pub struct AgentsDirs {
    pub agents_home: Option<PathBuf>,
    pub jarvix_home: Option<PathBuf>,
}

impl AgentsDirs {
    pub fn default_locations() -> Self {
        let home = env::home_dir();
        let agents_home = env::var_os(AGENTS_HOME_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|dir| dir.join(AGENTS_DIR)));
        let jarvix_home = env::var_os(JARVIX_HOME_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.map(|dir| dir.join(JARVIX_DIR)));
        Self {
            agents_home,
            jarvix_home,
        }
    }
}

pub type AgentsTracker = jarvix_core::agents::AgentsTracker<AgentsDirs>;

impl InstructionSource for AgentsDirs {
    fn global_dirs(&self) -> Vec<&Path> {
        [self.agents_home.as_deref(), self.jarvix_home.as_deref()]
            .into_iter()
            .flatten()
            .collect()
    }

    fn resolve(&self, path: &Path) -> PathBuf {
        clean_path(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn tool_paths(&self, name: &str, arguments: &Value) -> Vec<(PathBuf, bool)> {
        match name {
            APPLY_PATCH_TOOL => arguments
                .get("input")
                .and_then(Value::as_str)
                .map(|input| {
                    patch_target_paths(input)
                        .into_iter()
                        .map(|path| (path, false))
                        .collect()
                })
                .unwrap_or_default(),
            EXEC_COMMAND_TOOL => arguments
                .get("working_dir")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|dir| !dir.is_empty())
                .map(|dir| vec![(PathBuf::from(dir), true)])
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn read(&self, path: &Path) -> Option<String> {
        if !path.is_file() {
            return None;
        }
        match fs::read_to_string(path) {
            Ok(content) if !content.trim().is_empty() => Some(content),
            Ok(_) => None,
            Err(error) => {
                warn!("failed to read {}: {error}", path.display());
                None
            }
        }
    }
}

fn clean_path(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cursor = path;
    let resolved_base = loop {
        if cursor.exists() {
            let canonical = fs::canonicalize(cursor).unwrap_or_else(|_| cursor.to_path_buf());
            break strip_verbatim_prefix(&canonical);
        }
        if let Some(name) = cursor.file_name() {
            tail.push(name.to_os_string());
        }
        match cursor.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => cursor = parent,
            _ => break strip_verbatim_prefix(path),
        }
    };
    let mut out = resolved_base;
    for part in tail.into_iter().rev() {
        out.push(part);
    }
    normalize_lexically(&out)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

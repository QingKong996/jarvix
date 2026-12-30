use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

macro_rules! identifier {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl TryFrom<String> for $name {
            type Error = String;
            fn try_from(value: String) -> Result<Self, String> {
                if value.is_empty()
                    || !value
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                {
                    return Err(format!("Invalid {}", stringify!($name)));
                }
                Ok(Self(value))
            }
        }
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}
identifier!(ProjectId);
identifier!(WorkspaceId);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum InteractionMode {
    #[default]
    Normal,
    Delegation,
}

impl std::str::FromStr for InteractionMode {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "normal" => Ok(Self::Normal),
            "delegation" => Ok(Self::Delegation),
            _ => Err("expected normal or delegation".into()),
        }
    }
}

pub fn within_workspace(path: &Path, root: &Path) -> bool {
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        Path::new(&path.to_string_lossy().to_lowercase())
            .starts_with(root.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
}

pub fn descendant_components(base: &Path, target: &Path) -> Option<Vec<std::ffi::OsString>> {
    if !within_workspace(target, base) {
        return None;
    }
    let children: Vec<_> = target
        .components()
        .skip(base.components().count())
        .map(|part| part.as_os_str().to_os_string())
        .collect();
    (!children.is_empty()).then_some(children)
}

pub type WorkspaceRoots = BTreeMap<WorkspaceId, PathBuf>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepSnapshot {
    pub tree_hash: String,
    pub project_id: ProjectId,
    pub roots: WorkspaceRoots,
}

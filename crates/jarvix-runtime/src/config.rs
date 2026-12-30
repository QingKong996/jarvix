mod file;

#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

use jarvix_adapter::ProviderProtocol;
use jarvix_core::ReasoningEffort;
use serde::{Deserialize, Serialize};
use tracing::warn;

const JARVIX_HOME_ENV: &str = "JARVIX_HOME";
const MODELS_DEV_URL_ENV: &str = "JARVIX_MODELS_DEV_URL";
const JARVIX_DIR: &str = ".jarvix";
const CONFIG_FILE: &str = "config.toml";
const HISTORY_FILE: &str = "history.jsonl";
const CACHE_DIR: &str = "cache";
const MODELS_DEV_CACHE_FILE: &str = "models-dev.json";

#[derive(Debug, Clone, Default)]
pub struct ConfigPaths {
    pub jarvix_home: Option<PathBuf>,
    pub models_dev_url: Option<String>,
}

impl ConfigPaths {
    pub fn default_locations() -> Self {
        let jarvix_home = env::var_os(JARVIX_HOME_ENV)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::home_dir().map(|dir| dir.join(JARVIX_DIR)));
        let models_dev_url = env::var(MODELS_DEV_URL_ENV)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        Self {
            jarvix_home,
            models_dev_url,
        }
    }

    pub fn global_config_file(&self) -> Option<PathBuf> {
        self.jarvix_home.as_ref().map(|dir| dir.join(CONFIG_FILE))
    }

    pub fn history_file(&self) -> Option<PathBuf> {
        self.jarvix_home.as_ref().map(|dir| dir.join(HISTORY_FILE))
    }

    pub fn models_dev_cache_file(&self) -> Option<PathBuf> {
        self.jarvix_home
            .as_ref()
            .map(|dir| dir.join(CACHE_DIR).join(MODELS_DEV_CACHE_FILE))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    #[default]
    AutoReview,
    FullAccess,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AutoReview => "auto-review",
            Self::FullAccess => "full-access",
        }
    }
}

impl std::str::FromStr for PermissionMode {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto-review" => Ok(Self::AutoReview),
            "full-access" => Ok(Self::FullAccess),
            _ => Err("expected auto-review or full-access".into()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_prediction: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utility: Option<RoleConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ProviderConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleConfig {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "is_auto_protocol")]
    pub protocol: ProviderProtocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, ModelConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
    Pdf,
    Audio,
    Video,
}

impl Modality {
    pub const ALL: [Self; 5] = [Self::Text, Self::Image, Self::Pdf, Self::Audio, Self::Video];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Pdf => "pdf",
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "text" => Some(Self::Text),
            "image" | "vision" => Some(Self::Image),
            "pdf" | "file" => Some(Self::Pdf),
            "audio" => Some(Self::Audio),
            "video" => Some(Self::Video),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelCost {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
}

impl ModelCost {
    pub fn is_empty(&self) -> bool {
        self.input.is_none() && self.output.is_none() && self.cache_read.is_none()
    }

    pub fn merge_from(&mut self, overlay: Self) {
        if overlay.input.is_some() {
            self.input = overlay.input;
        }
        if overlay.output.is_some() {
            self.output = overlay.output;
        }
        if overlay.cache_read.is_some() {
            self.cache_read = overlay.cache_read;
        }
    }

    pub fn merge_discovered(&mut self, discovered: Self) {
        if self.input.is_none() {
            self.input = discovered.input;
        }
        if self.output.is_none() {
            self.output = discovered.output;
        }
        if self.cache_read.is_none() {
            self.cache_read = discovered.cache_read;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<ReasoningEffort>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<Modality>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<ModelCost>,
}

fn is_sensitive_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "authorization"
            | "host"
            | "forwarded"
            | "x-forwarded-host"
            | "proxy-authorization"
            | "x-api-key"
            | "api-key"
            | "x-goog-api-key"
            | "cookie"
    )
}

fn is_auto_protocol(protocol: &ProviderProtocol) -> bool {
    *protocol == ProviderProtocol::Auto
}

pub const LAST_SUBAGENT_MODEL: &str =
    "Allowlist another model before removing the last Subagent model.";
pub const DUPLICATE_PROVIDER_ID: &str = "This provider ID is already in use.";
pub const DUPLICATE_MODEL_ID: &str = "This model ID is already in use by this provider.";

impl AppConfig {
    pub(crate) fn provider_id(&self, id: &str) -> Option<&str> {
        self.providers
            .keys()
            .find(|key| key.eq_ignore_ascii_case(id))
            .map(String::as_str)
    }

    pub(crate) fn model_config(&self, provider: &str, id: &str) -> Option<&ModelConfig> {
        self.providers.get(provider)?.models.get(id)
    }

    pub(crate) fn subagent_models(&self) -> impl Iterator<Item = (&str, &str)> {
        self.providers.iter().flat_map(|(provider, config)| {
            config.models.iter().filter_map(move |(model, detail)| {
                (detail.subagent == Some(true)).then_some((provider.as_str(), model.as_str()))
            })
        })
    }

    fn validate_subagent_update(&self, updated: &Self) -> Result<(), String> {
        if self.subagent_models().next().is_some() && updated.subagent_models().next().is_none() {
            return Err(LAST_SUBAGENT_MODEL.into());
        }
        Ok(())
    }

    pub fn merge_from(&mut self, overlay: Self) {
        // Only the user's global configuration can grant full shell access.
        if overlay.model.is_some() {
            self.model = overlay.model;
        }
        if overlay.reasoning_effort.is_some() {
            self.reasoning_effort = overlay.reasoning_effort;
        }
        if overlay.utility.is_some() {
            self.utility = overlay.utility;
        }
        for (id, provider) in overlay.providers {
            let has_safe = provider.has_project_safe_fields();
            if !has_safe && !self.providers.contains_key(&id) {
                provider.warn_ignored_project_fields(&id);
                continue;
            }
            self.providers
                .entry(id.clone())
                .or_default()
                .merge_project_from(&id, provider);
        }
    }
}

impl ProviderConfig {
    fn has_project_safe_fields(&self) -> bool {
        self.name.is_some()
            || !self.models.is_empty()
            || self.headers.keys().any(|key| !is_sensitive_header(key))
    }

    fn warn_ignored_project_fields(&self, provider_id: &str) {
        if self.protocol != ProviderProtocol::Auto {
            warn!("ignoring `providers.{provider_id}.protocol` in project config");
        }
        if self.base_url.is_some() {
            warn!("ignoring `providers.{provider_id}.base_url` in project config");
        }
        if self.api_key.is_some() {
            warn!("ignoring `providers.{provider_id}.api_key` in project config");
        }
        if self.api_key_env.is_some() {
            warn!("ignoring `providers.{provider_id}.api_key_env` in project config");
        }
        for key in self.headers.keys() {
            if is_sensitive_header(key) {
                warn!(
                    "ignoring sensitive header `{key}` for provider `{provider_id}` in project config"
                );
            }
        }
    }

    pub fn merge_project_from(&mut self, provider_id: &str, overlay: Self) {
        overlay.warn_ignored_project_fields(provider_id);
        if overlay.name.is_some() {
            self.name = overlay.name;
        }
        for (key, value) in overlay.headers {
            if !is_sensitive_header(&key) {
                self.headers.insert(key, value);
            }
        }
        for (id, model) in overlay.models {
            self.models.entry(id).or_default().merge_from(model);
        }
    }

    pub fn merge_discovered_model(&mut self, id: String, discovered: ModelConfig) {
        let entry = self.models.entry(id).or_default();
        if entry.name.is_none() {
            entry.name = discovered.name;
        }
        if entry.context_window.is_none() {
            entry.context_window = discovered.context_window;
        }
        if entry.max_output_tokens.is_none() {
            entry.max_output_tokens = discovered.max_output_tokens;
        }
        if entry.reasoning.is_none() {
            entry.reasoning = discovered.reasoning;
        }
        if entry.reasoning_efforts.is_none() {
            entry.reasoning_efforts = discovered.reasoning_efforts;
        }
        if entry.input_modalities.is_none() {
            entry.input_modalities = discovered.input_modalities;
        }
        if let Some(discovered_cost) = discovered.cost {
            match &mut entry.cost {
                Some(existing) => existing.merge_discovered(discovered_cost),
                None => entry.cost = Some(discovered_cost),
            }
        }
    }
}

impl ModelConfig {
    pub fn merge_from(&mut self, overlay: Self) {
        if overlay.subagent.is_some() {
            self.subagent = overlay.subagent;
        }
        if overlay.name.is_some() {
            self.name = overlay.name;
        }
        if overlay.context_window.is_some() {
            self.context_window = overlay.context_window;
        }
        if overlay.max_output_tokens.is_some() {
            self.max_output_tokens = overlay.max_output_tokens;
        }
        if overlay.reasoning.is_some() {
            self.reasoning = overlay.reasoning;
        }
        if overlay.reasoning_efforts.is_some() {
            self.reasoning_efforts = overlay.reasoning_efforts;
        }
        if overlay.input_modalities.is_some() {
            self.input_modalities = overlay.input_modalities;
        }
        if let Some(overlay_cost) = overlay.cost {
            match &mut self.cost {
                Some(existing) => existing.merge_from(overlay_cost),
                None => self.cost = Some(overlay_cost),
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    paths: ConfigPaths,
    project_files: Vec<PathBuf>,
    global: AppConfig,
    effective: AppConfig,
}

impl ConfigStore {
    pub fn load(cwd: &Path, paths: ConfigPaths) -> Self {
        Self::load_roots(&[cwd.to_owned()], paths)
    }
    pub(crate) fn load_roots(roots: &[std::path::PathBuf], paths: ConfigPaths) -> Self {
        let global = paths
            .global_config_file()
            .map(|path| file::load(&path))
            .unwrap_or_default();
        let project_files: Vec<_> = roots
            .iter()
            .rev()
            .flat_map(|root| find_project_config_files(root, paths.global_config_file().as_deref()))
            .collect();
        let effective = compose_effective(&global, &project_files);
        Self {
            paths,
            project_files,
            global,
            effective,
        }
    }

    pub fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    pub fn effective(&self) -> &AppConfig {
        &self.effective
    }

    pub fn update_global(&mut self, mutate: impl FnOnce(&mut AppConfig)) -> Result<(), String> {
        self.try_update_global(|config| {
            mutate(config);
            Ok(())
        })
    }

    pub(crate) fn try_update_global(
        &mut self,
        mutate: impl FnOnce(&mut AppConfig) -> Result<(), String>,
    ) -> Result<(), String> {
        self.global = if let Some(path) = self.paths.global_config_file() {
            file::update(&path, mutate)?
        } else {
            let mut config = self.global.clone();
            mutate(&mut config)?;
            config
        };
        self.effective = compose_effective(&self.global, &self.project_files);
        Ok(())
    }

    pub(crate) fn update_global_then(
        &mut self,
        mutate: impl FnOnce(&mut AppConfig) -> Result<(), String>,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let mut previous = None;
        let project_files = self.project_files.clone();
        self.try_update_global(|config| {
            let before = config.clone();
            mutate(config)?;
            if before.subagent_models().ne(config.subagent_models()) {
                before.validate_subagent_update(config)?;
                if !project_files.is_empty() {
                    let effective = compose_effective(&before, &project_files);
                    effective
                        .validate_subagent_update(&compose_effective(config, &project_files))?;
                }
            }
            previous = Some(before);
            Ok(())
        })?;
        let Err(error) = commit() else { return Ok(()) };
        let previous = previous.expect("config update applied");
        if previous != self.global {
            let saved = self.global.clone();
            let mut restored = false;
            self.update_global(|config| {
                if *config == saved {
                    *config = previous;
                    restored = true;
                }
            })
            .map_err(|rollback| format!("{error}; config rollback failed: {rollback}"))?;
            if !restored {
                return Err(format!(
                    "{error}; config changed concurrently, skipped rollback"
                ));
            }
        }
        Err(error)
    }

    pub fn resolve_api_key(&self, provider_id: &str, env_fallbacks: &[String]) -> Option<String> {
        if let Some(provider) = self.effective.providers.get(provider_id) {
            if let Some(key) = provider
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                return Some(key.to_owned());
            }
            if let Some(env_name) = provider
                .api_key_env
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                && let Ok(value) = env::var(env_name)
                && !value.trim().is_empty()
            {
                return Some(value);
            }
        }
        for env_name in env_fallbacks {
            if let Ok(value) = env::var(env_name)
                && !value.trim().is_empty()
            {
                return Some(value);
            }
        }
        None
    }
}

fn compose_effective(global: &AppConfig, project_files: &[PathBuf]) -> AppConfig {
    let mut merged = global.clone();
    for path in project_files {
        merged.merge_from(file::load(path));
    }
    merged
}

fn find_project_config_files(cwd: &Path, global_path: Option<&Path>) -> Vec<PathBuf> {
    let candidate = cwd.join(JARVIX_DIR).join(CONFIG_FILE);
    if !candidate.is_file()
        || crate::project::resolve_path(&[crate::project::clean_path(cwd)], &candidate).is_err()
    {
        return Vec::new();
    }
    let global_canon = global_path.and_then(|path| fs::canonicalize(path).ok());
    if let Some(global) = &global_canon
        && fs::canonicalize(&candidate).ok().as_ref() == Some(global)
    {
        return Vec::new();
    }
    vec![candidate]
}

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
pub(crate) struct ConfigPaths {
    pub(crate) jarvix_home: Option<PathBuf>,
    pub(crate) models_dev_url: Option<String>,
}

impl ConfigPaths {
    pub(crate) fn default_locations() -> Self {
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

    pub(crate) fn global_config_file(&self) -> Option<PathBuf> {
        self.jarvix_home.as_ref().map(|dir| dir.join(CONFIG_FILE))
    }

    pub(crate) fn history_file(&self) -> Option<PathBuf> {
        self.jarvix_home.as_ref().map(|dir| dir.join(HISTORY_FILE))
    }

    pub(crate) fn models_dev_cache_file(&self) -> Option<PathBuf> {
        self.jarvix_home
            .as_ref()
            .map(|dir| dir.join(CACHE_DIR).join(MODELS_DEV_CACHE_FILE))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AppConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) providers: BTreeMap<String, ProviderConfig>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ProviderConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(default, skip_serializing_if = "is_auto_protocol")]
    pub(crate) protocol: ProviderProtocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) models: BTreeMap<String, ModelConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Modality {
    Text,
    Image,
    Pdf,
    Audio,
    Video,
}

impl Modality {
    pub(crate) const ALL: [Self; 5] =
        [Self::Text, Self::Image, Self::Pdf, Self::Audio, Self::Video];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Pdf => "pdf",
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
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
pub(crate) struct ModelCost {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) input: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cache_read: Option<f64>,
}

impl ModelCost {
    pub(crate) fn is_empty(&self) -> bool {
        self.input.is_none() && self.output.is_none() && self.cache_read.is_none()
    }

    pub(crate) fn merge_from(&mut self, overlay: Self) {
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

    pub(crate) fn merge_discovered(&mut self, discovered: Self) {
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
pub(crate) struct ModelConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) reasoning_efforts: Option<Vec<ReasoningEffort>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) input_modalities: Option<Vec<Modality>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cost: Option<ModelCost>,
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

impl AppConfig {
    pub(crate) fn merge_from(&mut self, overlay: Self) {
        if overlay.model.is_some() {
            self.model = overlay.model;
        }
        if overlay.reasoning_effort.is_some() {
            self.reasoning_effort = overlay.reasoning_effort;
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

    pub(crate) fn merge_project_from(&mut self, provider_id: &str, overlay: Self) {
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

    pub(crate) fn merge_discovered_model(&mut self, id: String, discovered: ModelConfig) {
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
    pub(crate) fn merge_from(&mut self, overlay: Self) {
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
pub(crate) struct ConfigStore {
    paths: ConfigPaths,
    project_files: Vec<PathBuf>,
    global: AppConfig,
    effective: AppConfig,
}

impl ConfigStore {
    pub(crate) fn load(cwd: &Path, paths: ConfigPaths) -> Self {
        let global = paths
            .global_config_file()
            .and_then(|path| read_config_file(&path))
            .unwrap_or_default();
        let project_files = find_project_config_files(cwd, paths.global_config_file().as_deref());
        let effective = compose_effective(&global, &project_files);
        Self {
            paths,
            project_files,
            global,
            effective,
        }
    }

    pub(crate) fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    pub(crate) fn effective(&self) -> &AppConfig {
        &self.effective
    }

    pub(crate) fn update_global(
        &mut self,
        mutate: impl FnOnce(&mut AppConfig),
    ) -> Result<(), String> {
        let mut next = self.global.clone();
        mutate(&mut next);
        if let Some(path) = self.paths.global_config_file() {
            write_config_file(&path, &next)?;
        }
        self.global = next;
        self.effective = compose_effective(&self.global, &self.project_files);
        Ok(())
    }

    pub(crate) fn resolve_api_key(
        &self,
        provider_id: &str,
        env_fallbacks: &[String],
    ) -> Option<String> {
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
        if let Some(overlay) = read_config_file(path) {
            merged.merge_from(overlay);
        }
    }
    merged
}

fn read_config_file(path: &Path) -> Option<AppConfig> {
    if !path.is_file() {
        return None;
    }
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) => {
            warn!("failed to read {}: {error}", path.display());
            return None;
        }
    };
    match toml::from_str::<AppConfig>(&raw) {
        Ok(config) => Some(config),
        Err(error) => {
            warn!("failed to parse {}: {error}", path.display());
            None
        }
    }
}

fn write_config_file(path: &Path, config: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("failed to create {}: {error}", parent.display()))?;
    }
    let serialized = toml::to_string_pretty(config)
        .map_err(|error| format!("failed to serialize config: {error}"))?;
    fs::write(path, serialized)
        .map_err(|error| format!("failed to write {}: {error}", path.display()))
}

fn find_project_config_files(cwd: &Path, global_path: Option<&Path>) -> Vec<PathBuf> {
    let candidate = cwd.join(JARVIX_DIR).join(CONFIG_FILE);
    if !candidate.is_file() {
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

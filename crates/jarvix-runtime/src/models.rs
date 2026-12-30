pub mod catalog;
mod format;
pub mod openai;
mod roles;

pub use roles::{ModelRole, ModelRoles, RoleSelection};

#[cfg(test)]
mod tests;

pub use self::format::{format_cost, format_modalities, format_token_count, format_usd};

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use jarvix_adapter::{ProviderProtocol, ProviderRoute, ProviderRouter};
use jarvix_core::{CompactionConfig, ModelOptions, ReasoningEffort};

use self::{
    catalog::{
        CatalogProvider, DEFAULT_MODELS_DEV_URL, ModelsCatalog, fetch_and_cache_catalog,
        load_cached_catalog,
    },
    openai::fetch_openai_models,
};
use crate::config::{
    self, ConfigPaths, ConfigStore, Modality, ModelConfig, ModelCost, PermissionMode,
    ProviderConfig, RoleConfig,
};

pub const FALLBACK_DEFAULT_MODEL: &str = "deepseek::deepseek-flash";

#[derive(Debug, Clone, PartialEq)]
pub struct ModelChoice {
    pub provider_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub display_name: String,
    pub spec: String,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub subagent: bool,
    pub reasoning: bool,
    pub reasoning_efforts: Vec<ReasoningEffort>,
    pub input_modalities: Vec<Modality>,
    pub cost: Option<ModelCost>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderListItem {
    pub id: String,
    pub name: String,
    pub protocol: ProviderProtocol,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    pub configured: bool,
    pub has_credentials: bool,
    pub model_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDraft {
    pub original_id: Option<String>,
    pub id: String,
    pub name: String,
    pub protocol: ProviderProtocol,
    pub base_url: String,
    pub api_key: String,
    pub api_key_env: String,
}

#[derive(Debug, Clone)]
pub struct ModelsSnapshot {
    pub roles: ModelRoles,
    pub models: Vec<ModelChoice>,
    pub providers: Vec<ProviderListItem>,
    pub catalog_stale: bool,
}

pub struct CatalogRefreshJob {
    client: reqwest::Client,
    url: String,
    cache_file: Option<PathBuf>,
}

impl CatalogRefreshJob {
    pub async fn run(self) -> Result<ModelsCatalog, String> {
        fetch_and_cache_catalog(&self.client, &self.url, self.cache_file.as_deref()).await
    }
}

pub struct ProviderSyncJob {
    client: reqwest::Client,
    source: ProviderSyncSource,
    catalog: Arc<ModelsCatalog>,
}

#[derive(PartialEq)]
struct ProviderSyncSource {
    provider_id: String,
    name: Option<String>,
    protocol: ProviderProtocol,
    base_url: String,
    api_key: Option<String>,
    api_key_env: Option<String>,
    headers: BTreeMap<String, String>,
}

pub struct FetchedProviderModels {
    source: ProviderSyncSource,
    models: Vec<(String, ModelConfig)>,
}

impl ProviderSyncJob {
    pub fn provider_id(&self) -> &str {
        &self.source.provider_id
    }

    pub async fn run(self) -> Result<FetchedProviderModels, String> {
        let source = self.source;
        let models = fetch_openai_models(
            &self.client,
            &source.base_url,
            source.api_key.as_deref(),
            &source.headers,
            &self.catalog,
            &source.provider_id,
        )
        .await?;
        Ok(FetchedProviderModels { source, models })
    }
}

pub struct ModelManager {
    config: ConfigStore,
    utility: Option<RoleConfig>,
    catalog: Arc<ModelsCatalog>,
    catalog_stale: bool,
    router: ProviderRouter,
    http: reqwest::Client,
    models_dev_url: String,
}

impl ModelManager {
    pub(crate) fn for_project(roots: &[PathBuf], home: PathBuf) -> ModelManager {
        ModelManager::load_roots(
            roots,
            ConfigPaths {
                jarvix_home: Some(home),
                ..ConfigPaths::default_locations()
            },
        )
    }
    pub fn load(cwd: &Path, paths: ConfigPaths) -> Self {
        Self::load_roots(&[cwd.to_owned()], paths)
    }
    pub(crate) fn load_roots(roots: &[std::path::PathBuf], paths: ConfigPaths) -> Self {
        let models_dev_url = paths
            .models_dev_url
            .clone()
            .unwrap_or_else(|| DEFAULT_MODELS_DEV_URL.to_owned());
        let config = ConfigStore::load_roots(roots, paths);
        let (catalog, catalog_stale) =
            load_cached_catalog(config.paths().models_dev_cache_file().as_deref());
        let http = reqwest::Client::builder()
            .user_agent(concat!("jarvix/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default();
        let mut manager = Self {
            utility: config.effective().utility.clone(),
            config,
            catalog: Arc::new(catalog),
            catalog_stale,
            router: ProviderRouter::default(),
            http,
            models_dev_url,
        };
        manager.refresh_router();
        manager
    }

    pub fn router(&self) -> ProviderRouter {
        self.router.clone()
    }

    pub(crate) fn permission_mode(&self) -> PermissionMode {
        self.config.effective().permission_mode.unwrap_or_default()
    }

    pub(crate) fn prompt_prediction_enabled(&self) -> bool {
        self.config.effective().prompt_prediction.unwrap_or(true)
    }

    pub(crate) fn save_prompt_prediction(&mut self, enabled: bool) -> Result<(), String> {
        self.config
            .update_global(|config| config.prompt_prediction = Some(enabled))
    }

    pub(crate) fn save_permission_mode(&mut self, mode: PermissionMode) -> Result<(), String> {
        self.config
            .update_global(|config| config.permission_mode = Some(mode))
    }
    pub(crate) fn reload(&mut self, roots: &[PathBuf]) {
        self.config = ConfigStore::load_roots(roots, self.config.paths().clone());
        self.utility = self.config.effective().utility.clone();
        let (catalog, stale) =
            load_cached_catalog(self.config.paths().models_dev_cache_file().as_deref());
        self.catalog = Arc::new(catalog);
        self.catalog_stale = stale;
        self.refresh_router();
    }

    pub fn default_model(&self, cli_override: Option<&str>) -> String {
        cli_override
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| {
                self.config
                    .effective()
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or(FALLBACK_DEFAULT_MODEL)
            .to_owned()
    }

    pub fn default_reasoning_effort(
        &self,
        cli_override: Option<ReasoningEffort>,
    ) -> Option<ReasoningEffort> {
        cli_override.or(self.config.effective().reasoning_effort)
    }

    pub fn model_options(&self, model_spec: &str, effort: Option<ReasoningEffort>) -> ModelOptions {
        let Some((provider_id, model_id)) = split_model_spec(model_spec) else {
            return ModelOptions {
                reasoning_effort: effort,
                ..ModelOptions::default()
            };
        };
        let cfg = self.config.effective().model_config(provider_id, model_id);
        let cat = self
            .catalog
            .providers
            .get(provider_id)
            .and_then(|entry| entry.models.get(model_id))
            .or_else(|| self.catalog.find_model_metadata(provider_id, model_id));
        let max_output_tokens = cfg
            .and_then(|model| model.max_output_tokens)
            .and_then(|value| u32::try_from(value).ok());
        let supports_images = cfg
            .and_then(|model| model.input_modalities.as_deref())
            .or_else(|| {
                cat.map(|model| model.input_modalities.as_slice())
                    .filter(|modalities| !modalities.is_empty())
            })
            .is_some_and(|modalities| modalities.contains(&Modality::Image));
        ModelOptions {
            reasoning_effort: effort
                .filter(|_| cfg.and_then(|model| model.reasoning) != Some(false)),
            max_output_tokens,
            supports_images,
            ..ModelOptions::default()
        }
    }

    pub fn compaction_config(&self, model_spec: &str) -> CompactionConfig {
        let Some((provider_id, model_id)) = split_model_spec(model_spec) else {
            return CompactionConfig::default();
        };
        let cfg = self
            .config
            .effective()
            .providers
            .get(provider_id)
            .and_then(|provider| provider.models.get(model_id));
        let cat = self
            .catalog
            .providers
            .get(provider_id)
            .and_then(|entry| entry.models.get(model_id))
            .or_else(|| self.catalog.find_model_metadata(provider_id, model_id));
        let context_window = cfg
            .and_then(|model| model.context_window)
            .or_else(|| cat.and_then(|model| model.context_window));
        let max_output_tokens = cfg
            .and_then(|model| model.max_output_tokens)
            .or_else(|| cat.and_then(|model| model.max_output_tokens))
            .and_then(|value| u32::try_from(value).ok());
        CompactionConfig {
            context_window,
            max_output_tokens,
        }
    }

    pub fn model_display_name(&self, model_spec: &str) -> String {
        let Some((provider_id, model_id)) = split_model_spec(model_spec) else {
            return model_spec.to_owned();
        };
        let cfg_name = self
            .config
            .effective()
            .providers
            .get(provider_id)
            .and_then(|provider| provider.models.get(model_id))
            .and_then(|model| model.name.as_deref())
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if let Some(name) = cfg_name {
            return name.to_owned();
        }
        let cat_name = self
            .catalog
            .providers
            .get(provider_id)
            .and_then(|entry| entry.models.get(model_id))
            .or_else(|| self.catalog.find_model_metadata(provider_id, model_id))
            .map(|model| model.name.trim())
            .filter(|name| !name.is_empty());
        cat_name.unwrap_or(model_id).to_owned()
    }

    pub fn snapshot(&self, active_model: &str) -> ModelsSnapshot {
        self.snapshot_with_effort(active_model, self.default_reasoning_effort(None))
    }

    pub(crate) fn snapshot_with_effort(
        &self,
        active_model: &str,
        effort: Option<ReasoningEffort>,
    ) -> ModelsSnapshot {
        let effective = self.config.effective();
        let roles = self.roles(active_model, effort);
        let active: Vec<_> = [&roles.main, &roles.utility]
            .into_iter()
            .filter_map(|selection| split_model_spec(&selection.spec))
            .collect();
        let mut provider_ids = BTreeSet::new();
        provider_ids.extend(active.iter().map(|(id, _)| (*id).to_owned()));
        for id in effective.providers.keys() {
            provider_ids.insert(id.clone());
        }
        for id in self.catalog.providers.keys() {
            provider_ids.insert(id.clone());
        }

        let mut configured_providers = Vec::new();
        let mut catalog_providers = Vec::new();
        let mut models = Vec::new();

        for id in provider_ids {
            let configured = effective.providers.get(&id);
            let catalog_entry = self.catalog.providers.get(&id);
            let env_fallbacks = catalog_entry
                .map(|entry| entry.env.as_slice())
                .unwrap_or(&[]);
            let has_credentials = self.config.resolve_api_key(&id, env_fallbacks).is_some();
            let is_configured = configured.is_some();
            let provider_name = configured
                .and_then(|cfg| cfg.name.clone())
                .or_else(|| catalog_entry.map(|entry| entry.name.clone()))
                .unwrap_or_else(|| id.clone());
            let protocol = configured
                .map(|cfg| cfg.protocol)
                .filter(|protocol| *protocol != ProviderProtocol::Auto)
                .or_else(|| catalog_entry.map(|entry| entry.protocol))
                .unwrap_or(ProviderProtocol::Auto);
            let base_url = configured
                .and_then(|cfg| cfg.base_url.clone())
                .or_else(|| catalog_entry.and_then(|entry| entry.base_url.clone()));
            let api_key = configured.and_then(|cfg| cfg.api_key.clone());
            let api_key_env = configured
                .and_then(|cfg| cfg.api_key_env.clone())
                .or_else(|| catalog_entry.and_then(|entry| entry.env.first().cloned()));

            let active_models = active
                .iter()
                .filter_map(|&(provider, model)| (provider == id).then_some(model));
            let include_models = is_configured
                || has_credentials
                || active.iter().any(|&(provider, _)| provider == id);
            let model_count = if include_models {
                let provider_models = self.collect_provider_models(
                    &id,
                    &provider_name,
                    configured,
                    catalog_entry,
                    active_models,
                );
                let count = provider_models.len();
                models.extend(provider_models);
                count
            } else {
                catalog_entry.map_or(0, |entry| entry.models.len())
            };
            let item = ProviderListItem {
                id,
                name: provider_name,
                protocol,
                base_url,
                api_key,
                api_key_env,
                configured: is_configured,
                has_credentials,
                model_count,
            };
            if is_configured || has_credentials {
                configured_providers.push(item);
            } else {
                catalog_providers.push(item);
            }
        }

        configured_providers.extend(catalog_providers);
        ModelsSnapshot {
            roles,
            models,
            providers: configured_providers,
            catalog_stale: self.catalog_stale,
        }
    }

    pub fn provider_models(&self, provider_id: &str) -> Vec<ModelChoice> {
        let effective = self.config.effective();
        let configured = effective.providers.get(provider_id);
        let catalog_entry = self.catalog.providers.get(provider_id);
        let provider_name = configured
            .and_then(|cfg| cfg.name.clone())
            .or_else(|| catalog_entry.map(|entry| entry.name.clone()))
            .unwrap_or_else(|| provider_id.to_owned());
        let utility = self
            .utility
            .as_ref()
            .and_then(|role| split_model_spec(&role.model))
            .and_then(|(provider, id)| (provider == provider_id).then_some(id));
        self.collect_provider_models(
            provider_id,
            &provider_name,
            configured,
            catalog_entry,
            utility,
        )
    }

    fn collect_provider_models<'a>(
        &self,
        provider_id: &str,
        provider_name: &str,
        configured: Option<&ProviderConfig>,
        catalog_entry: Option<&CatalogProvider>,
        active: impl IntoIterator<Item = &'a str>,
    ) -> Vec<ModelChoice> {
        let mut model_ids: BTreeSet<_> = active.into_iter().map(str::to_owned).collect();
        if let Some(cfg) = configured {
            for id in cfg.models.keys() {
                model_ids.insert(id.clone());
            }
        }
        if let Some(entry) = catalog_entry {
            for (id, model) in &entry.models {
                if !model.deprecated || configured.is_some_and(|cfg| cfg.models.contains_key(id)) {
                    model_ids.insert(id.clone());
                }
            }
        }

        let mut choices = Vec::with_capacity(model_ids.len());
        for model_id in model_ids {
            let cfg_model = configured.and_then(|cfg| cfg.models.get(&model_id));
            let cat_model = catalog_entry
                .and_then(|entry| entry.models.get(&model_id))
                .or_else(|| self.catalog.find_model_metadata(provider_id, &model_id));
            let display_name = cfg_model
                .and_then(|model| model.name.clone())
                .or_else(|| cat_model.map(|model| model.name.clone()))
                .unwrap_or_else(|| model_id.clone());
            let context_window = cfg_model
                .and_then(|model| model.context_window)
                .or_else(|| cat_model.and_then(|model| model.context_window));
            let max_output_tokens = cfg_model
                .and_then(|model| model.max_output_tokens)
                .or_else(|| cat_model.and_then(|model| model.max_output_tokens));
            let (reasoning, reasoning_efforts) = roles::reasoning(cfg_model, cat_model);
            let input_modalities = cfg_model
                .and_then(|model| model.input_modalities.clone())
                .or_else(|| {
                    cat_model
                        .filter(|model| !model.input_modalities.is_empty())
                        .map(|model| model.input_modalities.clone())
                })
                .unwrap_or_default();
            let cost = match (
                cfg_model.and_then(|model| model.cost.clone()),
                cat_model.and_then(|model| model.cost.clone()),
            ) {
                (Some(mut cfg_cost), Some(cat_cost)) => {
                    cfg_cost.merge_discovered(cat_cost);
                    (!cfg_cost.is_empty()).then_some(cfg_cost)
                }
                (Some(cfg_cost), None) => (!cfg_cost.is_empty()).then_some(cfg_cost),
                (None, Some(cat_cost)) => (!cat_cost.is_empty()).then_some(cat_cost),
                (None, None) => None,
            };
            choices.push(ModelChoice {
                provider_id: provider_id.to_owned(),
                provider_name: provider_name.to_owned(),
                spec: format!("{provider_id}::{model_id}"),
                model_id,
                display_name,
                subagent: cfg_model
                    .and_then(|model| model.subagent)
                    .unwrap_or_default(),
                context_window,
                max_output_tokens,
                reasoning,
                reasoning_efforts,
                input_modalities,
                cost,
            });
        }
        choices
    }

    pub fn save_provider(&mut self, draft: ProviderDraft) -> Result<String, String> {
        let mut id = draft.id.trim().to_ascii_lowercase();
        if id.is_empty()
            || !id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        {
            return Err("provider ID must use letters, digits, '-' or '_'".into());
        }
        let name = clean_opt(&draft.name);
        let base_url = clean_opt(&draft.base_url);
        let api_key = clean_opt(&draft.api_key);
        let api_key_env = clean_opt(&draft.api_key_env);
        let protocol = draft.protocol;

        let existing = self.config.effective().provider_id(&id).map(str::to_owned);
        self.config.try_update_global(|config| {
            if let Some(key) = config.provider_id(&id).or(existing.as_deref()) {
                if !draft
                    .original_id
                    .as_deref()
                    .is_some_and(|old| old.trim().eq_ignore_ascii_case(key))
                {
                    return Err(config::DUPLICATE_PROVIDER_ID.into());
                }
                id = key.to_owned();
            }
            let entry = config.providers.entry(id.clone()).or_default();
            entry.name = name;
            entry.protocol = protocol;
            entry.base_url = base_url;
            entry.api_key = api_key;
            entry.api_key_env = api_key_env;
            Ok(())
        })?;
        self.refresh_router();
        Ok(id)
    }

    pub fn save_model_detail(
        &mut self,
        provider_id: &str,
        original_model_id: Option<&str>,
        model_id: &str,
        detail: ModelConfig,
    ) -> Result<(), String> {
        self.save_model_detail_with(provider_id, original_model_id, model_id, detail, || Ok(()))
    }

    pub(crate) fn save_model_detail_with(
        &mut self,
        provider_id: &str,
        original_model_id: Option<&str>,
        model_id: &str,
        mut detail: ModelConfig,
        commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let provider_id = provider_id.trim().to_owned();
        let model_id = model_id.trim().to_owned();
        if provider_id.is_empty() || model_id.is_empty() {
            return Err("provider and model ID cannot be empty".into());
        }
        if provider_id.contains("::") {
            return Err("provider ID cannot contain '::'".into());
        }
        let original = original_model_id.map(str::trim);
        let renamed_from = original
            .filter(|old| !old.is_empty() && *old != model_id)
            .map(ToOwned::to_owned);
        let new_spec = format!("{provider_id}::{model_id}");
        let old_spec = renamed_from
            .as_ref()
            .map(|old| format!("{provider_id}::{old}"));
        if detail.reasoning == Some(false) {
            detail.reasoning_efforts = None;
        }
        let occupied = self
            .config
            .effective()
            .model_config(&provider_id, &model_id)
            .is_some();
        self.config.update_global_then(
            |config| {
                if original != Some(model_id.as_str())
                    && (occupied || config.model_config(&provider_id, &model_id).is_some())
                {
                    return Err(config::DUPLICATE_MODEL_ID.into());
                }
                if let Some(old) = &old_spec {
                    if config.model.as_deref().map(str::trim) == Some(old.as_str()) {
                        config.model = Some(new_spec.clone());
                    }
                    roles::rename_utility(&mut config.utility, old, &new_spec);
                }
                let provider = config.providers.entry(provider_id).or_default();
                let previous = renamed_from
                    .as_ref()
                    .and_then(|old| provider.models.remove(old));
                if detail.subagent.is_none() {
                    detail.subagent = previous
                        .as_ref()
                        .or_else(|| provider.models.get(&model_id))
                        .and_then(|model| model.subagent);
                }
                provider.models.insert(model_id, detail);
                Ok(())
            },
            commit,
        )?;
        if let Some(old) = old_spec {
            roles::rename_utility(&mut self.utility, &old, &new_spec);
        }
        self.refresh_router();
        Ok(())
    }

    pub fn apply_fetched_provider_models(
        &mut self,
        fetched: FetchedProviderModels,
    ) -> Result<usize, String> {
        let FetchedProviderModels { source, models } = fetched;
        if self.provider_sync_source(&source.provider_id).as_ref() != Ok(&source) {
            return Err("Provider configuration changed during sync".into());
        }
        let count = models.len();
        self.config.update_global(|config| {
            let provider = config.providers.entry(source.provider_id).or_default();
            for (model_id, model_cfg) in models {
                provider.merge_discovered_model(model_id, model_cfg);
            }
        })?;
        self.refresh_router();
        Ok(count)
    }

    pub fn apply_refreshed_catalog(&mut self, catalog: ModelsCatalog) {
        self.catalog = Arc::new(catalog);
        self.catalog_stale = false;
        self.refresh_router();
    }

    pub fn prepare_catalog_refresh(&self) -> CatalogRefreshJob {
        CatalogRefreshJob {
            client: self.http.clone(),
            url: self.models_dev_url.clone(),
            cache_file: self.config.paths().models_dev_cache_file(),
        }
    }

    pub fn prepare_provider_sync(&self, provider_id: &str) -> Result<ProviderSyncJob, String> {
        Ok(ProviderSyncJob {
            client: self.http.clone(),
            source: self.provider_sync_source(provider_id)?,
            catalog: Arc::clone(&self.catalog),
        })
    }

    fn provider_sync_source(&self, provider_id: &str) -> Result<ProviderSyncSource, String> {
        let configured = self.config.effective().providers.get(provider_id);
        let catalog_entry = self.catalog.providers.get(provider_id);
        let base_url = configured
            .and_then(|cfg| cfg.base_url.clone())
            .or_else(|| catalog_entry.and_then(|entry| entry.base_url.clone()))
            .or_else(|| default_openai_sync_url(provider_id))
            .ok_or_else(|| format!("provider `{provider_id}` has no base_url configured"))?;
        let env_fallbacks = catalog_entry
            .map(|entry| entry.env.as_slice())
            .unwrap_or(&[]);
        let api_key = self.config.resolve_api_key(provider_id, env_fallbacks);
        let headers = configured
            .map(|cfg| cfg.headers.clone())
            .unwrap_or_default();
        Ok(ProviderSyncSource {
            provider_id: provider_id.to_owned(),
            name: configured.and_then(|cfg| cfg.name.clone()),
            protocol: configured
                .map(|cfg| cfg.protocol)
                .filter(|protocol| *protocol != ProviderProtocol::Auto)
                .or_else(|| catalog_entry.map(|entry| entry.protocol))
                .unwrap_or(ProviderProtocol::Auto),
            base_url,
            api_key,
            api_key_env: configured.and_then(|cfg| cfg.api_key_env.clone()),
            headers,
        })
    }

    fn refresh_router(&mut self) {
        let effective = self.config.effective();
        let mut ids = BTreeSet::new();
        for id in effective.providers.keys() {
            ids.insert(id.clone());
        }
        for id in self.catalog.providers.keys() {
            ids.insert(id.clone());
        }

        let mut routes = Vec::with_capacity(ids.len());
        for id in ids {
            let configured = effective.providers.get(&id);
            let catalog_entry = self.catalog.providers.get(&id);
            let protocol = configured
                .map(|cfg| cfg.protocol)
                .filter(|protocol| *protocol != ProviderProtocol::Auto)
                .or_else(|| catalog_entry.map(|entry| entry.protocol))
                .unwrap_or(ProviderProtocol::Auto);
            let base_url = configured
                .and_then(|cfg| cfg.base_url.clone())
                .or_else(|| catalog_entry.and_then(|entry| entry.base_url.clone()));
            let api_key = configured.and_then(|cfg| cfg.api_key.clone());
            let api_key_env = configured.and_then(|cfg| cfg.api_key_env.clone());
            let env_fallbacks = catalog_entry
                .map(|entry| entry.env.clone())
                .unwrap_or_default();
            let headers = configured
                .map(|cfg| {
                    cfg.headers
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                })
                .unwrap_or_default();
            routes.push(ProviderRoute {
                id,
                protocol,
                base_url,
                api_key,
                api_key_env,
                env_fallbacks,
                headers,
            });
        }
        self.router.replace(routes);
    }
}

pub fn split_model_spec(spec: &str) -> Option<(&str, &str)> {
    let (provider, model) = spec.trim().split_once("::")?;
    let provider = provider.trim();
    let model = model.trim();
    if provider.is_empty() || model.is_empty() {
        None
    } else {
        Some((provider, model))
    }
}

fn clean_opt(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn default_openai_sync_url(provider_id: &str) -> Option<String> {
    match provider_id.to_ascii_lowercase().as_str() {
        "openai" => Some("https://api.openai.com/v1".into()),
        "deepseek" => Some("https://api.deepseek.com".into()),
        "openrouter" => Some("https://openrouter.ai/api/v1".into()),
        "groq" => Some("https://api.groq.com/openai/v1".into()),
        "xai" => Some("https://api.x.ai/v1".into()),
        "mistral" => Some("https://api.mistral.ai/v1".into()),
        "together" | "togetherai" => Some("https://api.together.xyz/v1".into()),
        "ollama" => Some("http://localhost:11434/v1".into()),
        _ => None,
    }
}

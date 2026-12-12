use std::{
    collections::{BTreeMap, HashMap},
    error::Error as _,
    fs,
    path::Path,
    time::{Duration, SystemTime},
};

use jarvix_adapter::ProviderProtocol;
use jarvix_core::ReasoningEffort;
use serde::Deserialize;
use tracing::warn;

use crate::config::{Modality, ModelCost};

pub(crate) const DEFAULT_MODELS_DEV_URL: &str = "https://models.dev/api.json";
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default)]
pub(crate) struct ModelsCatalog {
    pub(crate) providers: BTreeMap<String, CatalogProvider>,
}

#[derive(Debug, Clone)]
pub(crate) struct CatalogProvider {
    pub(crate) name: String,
    pub(crate) protocol: ProviderProtocol,
    pub(crate) base_url: Option<String>,
    pub(crate) env: Vec<String>,
    pub(crate) models: BTreeMap<String, CatalogModel>,
}

#[derive(Debug, Clone)]
pub(crate) struct CatalogModel {
    pub(crate) name: String,
    pub(crate) context_window: Option<u64>,
    pub(crate) max_output_tokens: Option<u64>,
    pub(crate) reasoning: bool,
    pub(crate) reasoning_efforts: Vec<ReasoningEffort>,
    pub(crate) input_modalities: Vec<Modality>,
    pub(crate) cost: Option<ModelCost>,
    pub(crate) deprecated: bool,
}

#[derive(Deserialize)]
struct RawProvider {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    npm: Option<String>,
    #[serde(default)]
    api: Option<String>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    models: HashMap<String, RawModel>,
}

#[derive(Deserialize)]
struct RawModel {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    reasoning_options: Vec<RawReasoningOption>,
    #[serde(default)]
    limit: Option<RawLimit>,
    #[serde(default)]
    modalities: Option<RawModalities>,
    #[serde(default)]
    cost: Option<RawCost>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Deserialize)]
struct RawModalities {
    #[serde(default)]
    input: Vec<String>,
}

#[derive(Deserialize)]
struct RawCost {
    #[serde(default)]
    input: Option<f64>,
    #[serde(default)]
    output: Option<f64>,
    #[serde(default)]
    cache_read: Option<f64>,
}

#[derive(Deserialize)]
struct RawReasoningOption {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    values: Vec<String>,
}

#[derive(Deserialize)]
struct RawLimit {
    #[serde(default)]
    context: Option<u64>,
    #[serde(default)]
    output: Option<u64>,
}

impl ModelsCatalog {
    pub(crate) fn find_model_metadata(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Option<&CatalogModel> {
        if let Some(provider) = self.providers.get(provider_id)
            && let Some(model) = provider.models.get(model_id)
        {
            return Some(model);
        }
        let stripped = model_id.rsplit_once('/').map_or(model_id, |(_, tail)| tail);
        for provider in self.providers.values() {
            if let Some(model) = provider
                .models
                .get(model_id)
                .or_else(|| provider.models.get(stripped))
            {
                return Some(model);
            }
        }
        None
    }
}

pub(crate) fn load_cached_catalog(cache_file: Option<&Path>) -> (ModelsCatalog, bool) {
    let Some(path) = cache_file else {
        return (ModelsCatalog::default(), true);
    };
    if !path.is_file() {
        return (ModelsCatalog::default(), true);
    }
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) => {
            warn!("failed to read {}: {error}", path.display());
            return (ModelsCatalog::default(), true);
        }
    };
    let catalog = match parse_models_dev_json(&raw) {
        Ok(catalog) => catalog,
        Err(error) => {
            warn!("failed to parse {}: {error}", path.display());
            return (ModelsCatalog::default(), true);
        }
    };
    let stale = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_none_or(|age| age >= CACHE_TTL);
    (catalog, stale)
}

pub(crate) async fn fetch_and_cache_catalog(
    client: &reqwest::Client,
    url: &str,
    cache_file: Option<&Path>,
) -> Result<ModelsCatalog, String> {
    let response = client
        .get(url)
        .timeout(FETCH_TIMEOUT)
        .send()
        .await
        .map_err(|error| {
            let detail = format_http_error(&error);
            warn!("models.dev request failed for {url}: {detail}");
            format!("models.dev request failed: {detail}")
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("models.dev returned HTTP {status}"));
    }
    let body = response.text().await.map_err(|error| {
        let detail = format_http_error(&error);
        warn!("failed to read models.dev response from {url}: {detail}");
        format!("failed to read models.dev response: {detail}")
    })?;
    let catalog = parse_models_dev_json(&body)?;
    if let Some(path) = cache_file {
        if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            warn!("failed to create {}: {error}", parent.display());
        } else if let Err(error) = fs::write(path, &body) {
            warn!("failed to cache {}: {error}", path.display());
        }
    }
    Ok(catalog)
}

pub(crate) fn parse_models_dev_json(raw: &str) -> Result<ModelsCatalog, String> {
    let parsed: HashMap<String, RawProvider> =
        serde_json::from_str(raw).map_err(|error| format!("invalid models.dev JSON: {error}"))?;
    let mut providers = BTreeMap::new();
    for (key, raw_provider) in parsed {
        let id = if raw_provider.id.trim().is_empty() {
            key
        } else {
            raw_provider.id.trim().to_owned()
        };
        if id.is_empty() {
            continue;
        }
        let name = if raw_provider.name.trim().is_empty() {
            id.clone()
        } else {
            raw_provider.name.trim().to_owned()
        };
        let protocol = infer_protocol(&id, raw_provider.npm.as_deref());
        let base_url = raw_provider
            .api
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty());
        let env: Vec<String> = raw_provider
            .env
            .into_iter()
            .map(|var| var.trim().to_owned())
            .filter(|var| !var.is_empty())
            .collect();
        let mut models = BTreeMap::new();
        for (model_key, raw_model) in raw_provider.models {
            let model_id = if raw_model.id.trim().is_empty() {
                model_key
            } else {
                raw_model.id.trim().to_owned()
            };
            if model_id.is_empty() {
                continue;
            }
            let model_name = if raw_model.name.trim().is_empty() {
                model_id.clone()
            } else {
                raw_model.name.trim().to_owned()
            };
            let reasoning_efforts =
                parse_reasoning_options(raw_model.reasoning, &raw_model.reasoning_options);
            let input_modalities = parse_modalities(raw_model.modalities.as_ref());
            let cost = parse_cost(raw_model.cost.as_ref());
            let deprecated = raw_model
                .status
                .as_deref()
                .is_some_and(|status| status.eq_ignore_ascii_case("deprecated"));
            models.insert(
                model_id,
                CatalogModel {
                    name: model_name,
                    context_window: raw_model.limit.as_ref().and_then(|limit| limit.context),
                    max_output_tokens: raw_model.limit.as_ref().and_then(|limit| limit.output),
                    reasoning: raw_model.reasoning || !reasoning_efforts.is_empty(),
                    reasoning_efforts,
                    input_modalities,
                    cost,
                    deprecated,
                },
            );
        }
        providers.insert(
            id,
            CatalogProvider {
                name,
                protocol,
                base_url,
                env,
                models,
            },
        );
    }
    Ok(ModelsCatalog { providers })
}

fn infer_protocol(provider_id: &str, npm: Option<&str>) -> ProviderProtocol {
    if matches!(
        provider_id.to_ascii_lowercase().as_str(),
        "openai"
            | "anthropic"
            | "deepseek"
            | "google"
            | "gemini"
            | "openrouter"
            | "groq"
            | "mistral"
            | "xai"
            | "togetherai"
            | "fireworks-ai"
            | "ollama"
            | "moonshotai"
            | "kimi"
            | "zai"
            | "alibaba"
            | "baidu"
            | "cohere"
            | "nebius"
    ) {
        return ProviderProtocol::Auto;
    }
    match npm.unwrap_or_default().to_ascii_lowercase().as_str() {
        value if value.contains("anthropic") => ProviderProtocol::Anthropic,
        value if value.contains("google") || value.contains("gemini") => ProviderProtocol::Gemini,
        _ => ProviderProtocol::OpenAi,
    }
}

fn parse_reasoning_options(
    reasoning: bool,
    options: &[RawReasoningOption],
) -> Vec<ReasoningEffort> {
    let mut efforts = Vec::new();
    let mut has_toggle = false;
    for option in options {
        if option.kind.eq_ignore_ascii_case("toggle") {
            has_toggle = true;
            continue;
        }
        if option.kind.eq_ignore_ascii_case("effort") {
            for value in &option.values {
                if let Some(effort) = ReasoningEffort::parse(value)
                    && !efforts.contains(&effort)
                {
                    efforts.push(effort);
                }
            }
        }
    }
    if has_toggle && !efforts.contains(&ReasoningEffort::Off) {
        efforts.insert(0, ReasoningEffort::Off);
    }
    if efforts.is_empty() && reasoning {
        return vec![
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ];
    }
    efforts
}

fn parse_modalities(raw: Option<&RawModalities>) -> Vec<Modality> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let parsed: Vec<Modality> = raw
        .input
        .iter()
        .filter_map(|item| Modality::parse(item))
        .collect();
    Modality::ALL
        .into_iter()
        .filter(|modality| parsed.contains(modality))
        .collect()
}

fn parse_cost(raw: Option<&RawCost>) -> Option<ModelCost> {
    let raw = raw?;
    let cost = ModelCost {
        input: raw.input.filter(|v| v.is_finite() && *v >= 0.0),
        output: raw.output.filter(|v| v.is_finite() && *v >= 0.0),
        cache_read: raw.cache_read.filter(|v| v.is_finite() && *v >= 0.0),
    };
    (!cost.is_empty()).then_some(cost)
}

pub(super) fn format_http_error(error: &reqwest::Error) -> String {
    let mut causes = Vec::new();
    let mut current = error.source();
    while let Some(source) = current {
        let text = source.to_string();
        if !text.is_empty() && causes.last().is_none_or(|prev| prev != &text) {
            causes.push(text);
        }
        current = source.source();
    }
    if causes.is_empty() {
        error.to_string()
    } else {
        causes.join(": ")
    }
}

#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    env, fmt,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU64, Ordering},
    },
};

use ::genai::{
    self, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    resolver::{AuthData, Endpoint},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    #[default]
    Auto,
    #[serde(
        rename = "openai",
        alias = "open_ai",
        alias = "openai-compatible",
        alias = "openai_compatible"
    )]
    OpenAi,
    #[serde(
        rename = "openai_responses",
        alias = "open_ai_responses",
        alias = "openai-responses"
    )]
    OpenAiResponses,
    Anthropic,
    Gemini,
}

impl ProviderProtocol {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::OpenAi,
        Self::OpenAiResponses,
        Self::Anthropic,
        Self::Gemini,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::OpenAi => "openai",
            Self::OpenAiResponses => "openai_responses",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }

    pub fn next(self) -> Self {
        let index = Self::ALL.iter().position(|item| *item == self).unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }

    pub fn prev(self) -> Self {
        let index = Self::ALL.iter().position(|item| *item == self).unwrap_or(0);
        Self::ALL[(index + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

impl fmt::Display for ProviderProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRoute {
    pub id: String,
    pub protocol: ProviderProtocol,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
    pub env_fallbacks: Vec<String>,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, Default)]
pub struct ProviderRouter {
    routes: Arc<RwLock<HashMap<String, ProviderRoute>>>,
    revision: Arc<AtomicU64>,
}

impl ProviderRouter {
    pub fn new(routes: impl IntoIterator<Item = ProviderRoute>) -> Self {
        let router = Self::default();
        router.replace(routes);
        router
    }

    pub fn replace(&self, routes: impl IntoIterator<Item = ProviderRoute>) {
        let map = routes
            .into_iter()
            .map(|route| (route.id.to_ascii_lowercase(), route))
            .collect();
        let mut routes = self.routes.write().expect("provider router lock poisoned");
        *routes = map;
        self.revision.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn get(&self, provider_id: &str) -> Option<ProviderRoute> {
        self.routes
            .read()
            .expect("provider router lock poisoned")
            .get(&provider_id.to_ascii_lowercase())
            .cloned()
    }

    pub(crate) fn resolve_adapter_kind(
        &self,
        client: &genai::Client,
        model_spec: &str,
    ) -> Option<AdapterKind> {
        let Some((provider_id, model_name)) = model_spec.split_once("::") else {
            return client
                .default_model(model_spec)
                .ok()
                .map(|m| m.adapter_kind);
        };
        let Some(route) = self.get(provider_id) else {
            let spec = genai_namespace_for(provider_id)
                .map(|ns| format!("{ns}::{model_name}"))
                .unwrap_or_else(|| model_spec.to_owned());
            return client.default_model(&spec).ok().map(|m| m.adapter_kind);
        };
        if route.protocol == ProviderProtocol::Auto
            && let Some(ns) = genai_namespace_for(provider_id)
        {
            return client
                .default_model(&format!("{ns}::{model_name}"))
                .ok()
                .map(|m| m.adapter_kind);
        }
        Some(adapter_kind_for_protocol(route.protocol))
    }

    pub(crate) async fn resolve_target(
        &self,
        client: &genai::Client,
        model_spec: &str,
    ) -> genai::Result<(ServiceTarget, Vec<(String, String)>)> {
        let Some((provider_id, model_name)) = model_spec.split_once("::") else {
            let target = client.resolve_service_target(model_spec).await?;
            return Ok((target, Vec::new()));
        };
        let Some(route) = self.get(provider_id) else {
            if let Some(ns) = genai_namespace_for(provider_id)
                && !ns.eq_ignore_ascii_case(provider_id)
            {
                let target = client
                    .resolve_service_target(&format!("{ns}::{model_name}"))
                    .await?;
                return Ok((target, Vec::new()));
            }
            let target = client.resolve_service_target(model_spec).await?;
            return Ok((target, Vec::new()));
        };

        let headers = route.headers.clone();
        if route.protocol == ProviderProtocol::Auto
            && let Some(ns) = genai_namespace_for(provider_id)
        {
            let mut target = client
                .resolve_service_target(&format!("{ns}::{model_name}"))
                .await?;
            if let Some(url) = normalized_base_url(route.base_url.as_deref()) {
                target.endpoint = Endpoint::from_owned(url);
            }
            if let Some(auth) = explicit_or_present_auth(&route) {
                target.auth = auth;
            }
            return Ok((target, headers));
        }

        let adapter_kind = adapter_kind_for_protocol(route.protocol);
        let endpoint = match normalized_base_url(route.base_url.as_deref()) {
            Some(url) => Endpoint::from_owned(url),
            None => default_endpoint_for(adapter_kind),
        };
        let auth = resolve_auth(&route, adapter_kind);
        let model = ModelIden::new(adapter_kind, model_name.to_owned());
        Ok((
            ServiceTarget {
                endpoint,
                auth,
                model,
            },
            headers,
        ))
    }
}

fn adapter_kind_for_protocol(protocol: ProviderProtocol) -> AdapterKind {
    match protocol {
        ProviderProtocol::Auto | ProviderProtocol::OpenAi => AdapterKind::OpenAI,
        ProviderProtocol::OpenAiResponses => AdapterKind::OpenAIResp,
        ProviderProtocol::Anthropic => AdapterKind::Anthropic,
        ProviderProtocol::Gemini => AdapterKind::Gemini,
    }
}

fn normalized_base_url(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.ends_with('/') {
        Some(trimmed.to_owned())
    } else {
        Some(format!("{trimmed}/"))
    }
}

fn explicit_or_present_auth(route: &ProviderRoute) -> Option<AuthData> {
    if let Some(key) = route
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(AuthData::from_single(key));
    }
    if let Some(env_name) = route
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(AuthData::from_env(env_name));
    }
    for env_name in &route.env_fallbacks {
        if env::var_os(env_name).is_some_and(|value| !value.is_empty()) {
            return Some(AuthData::from_env(env_name.as_str()));
        }
    }
    None
}

fn resolve_auth(route: &ProviderRoute, adapter_kind: AdapterKind) -> AuthData {
    if let Some(auth) = explicit_or_present_auth(route) {
        return auth;
    }
    if let Some(first_env) = route
        .env_fallbacks
        .iter()
        .find(|name| !name.trim().is_empty())
    {
        return AuthData::from_env(first_env.as_str());
    }
    match adapter_kind {
        AdapterKind::Anthropic => AuthData::from_env("ANTHROPIC_API_KEY"),
        AdapterKind::Gemini => AuthData::from_env("GEMINI_API_KEY"),
        _ => AuthData::from_env("OPENAI_API_KEY"),
    }
}

fn default_endpoint_for(adapter_kind: AdapterKind) -> Endpoint {
    match adapter_kind {
        AdapterKind::Anthropic => Endpoint::from_static("https://api.anthropic.com/v1/"),
        AdapterKind::Gemini => {
            Endpoint::from_static("https://generativelanguage.googleapis.com/v1beta/")
        }
        _ => Endpoint::from_static("https://api.openai.com/v1/"),
    }
}

fn genai_namespace_for(provider_id: &str) -> Option<&'static str> {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "openai" => Some("openai"),
        "anthropic" => Some("anthropic"),
        "deepseek" => Some("deepseek"),
        "google" | "gemini" => Some("gemini"),
        "openrouter" | "open_router" => Some("open_router"),
        "groq" => Some("groq"),
        "mistral" => Some("mistral"),
        "xai" => Some("xai"),
        "together" | "togetherai" => Some("together"),
        "fireworks" | "fireworks-ai" => Some("fireworks"),
        "ollama" => Some("ollama"),
        "moonshot" | "moonshotai" => Some("moonshot"),
        "kimi" => Some("kimi"),
        "zai" | "zhipuai" => Some("zai"),
        "bigmodel" => Some("bigmodel"),
        "aliyun" | "alibaba" => Some("aliyun"),
        "baidu" => Some("baidu"),
        "cohere" => Some("cohere"),
        "nebius" => Some("nebius"),
        _ => None,
    }
}

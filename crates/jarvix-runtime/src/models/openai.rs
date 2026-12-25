use std::{collections::BTreeMap, time::Duration};

use jarvix_core::ReasoningEffort;
use serde_json::Value;

use super::catalog::{ModelsCatalog, format_http_error};
use crate::config::{Modality, ModelConfig, ModelCost};

const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

pub async fn fetch_openai_models(
    client: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    headers: &BTreeMap<String, String>,
    catalog: &ModelsCatalog,
    provider_id: &str,
) -> Result<Vec<(String, ModelConfig)>, String> {
    let urls = candidate_models_urls(base_url);
    if urls.is_empty() {
        return Err("provider base_url is required to fetch OpenAI models".into());
    }
    let mut last_error = String::new();
    for url in urls {
        let mut request = client.get(&url).timeout(FETCH_TIMEOUT);
        if let Some(key) = api_key.map(str::trim).filter(|value| !value.is_empty()) {
            request = request.bearer_auth(key);
        }
        for (name, value) in headers {
            request = request.header(name, value);
        }
        match request.send().await {
            Ok(response) if response.status().is_success() => {
                let body = response.text().await.map_err(|error| {
                    format!("failed to read {url}: {}", format_http_error(&error))
                })?;
                return parse_openai_models_json(&body, catalog, provider_id);
            }
            Ok(response) => {
                last_error = format!("{url} returned HTTP {}", response.status());
            }
            Err(error) => {
                last_error = format!("{url} failed: {}", format_http_error(&error));
            }
        }
    }
    Err(last_error)
}

pub fn candidate_models_urls(base_url: &str) -> Vec<String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.ends_with("/models") {
        return vec![trimmed.to_owned()];
    }
    let has_version_suffix = trimmed
        .rsplit_once('/')
        .is_some_and(|(_, segment)| is_version_segment(segment));
    if has_version_suffix {
        vec![format!("{trimmed}/models")]
    } else {
        vec![format!("{trimmed}/v1/models"), format!("{trimmed}/models")]
    }
}

fn is_version_segment(segment: &str) -> bool {
    let Some(rest) = segment.strip_prefix('v') else {
        return false;
    };
    !rest.is_empty() && rest.chars().next().is_some_and(|ch| ch.is_ascii_digit())
}

pub fn parse_openai_models_json(
    raw: &str,
    catalog: &ModelsCatalog,
    provider_id: &str,
) -> Result<Vec<(String, ModelConfig)>, String> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| format!("invalid OpenAI models JSON: {error}"))?;
    let items = value
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| value.get("models").and_then(Value::as_array))
        .or_else(|| value.as_array())
        .ok_or_else(|| "OpenAI models response missing `data` array".to_owned())?;

    let mut by_id = BTreeMap::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let fallback = catalog.find_model_metadata(provider_id, id);
        let name = extract_string(item, &["name", "display_name"])
            .filter(|label| label != id)
            .or_else(|| {
                fallback
                    .map(|meta| meta.name.clone())
                    .filter(|label| label != id)
            });
        let context_window =
            extract_context_window(item).or_else(|| fallback.and_then(|meta| meta.context_window));
        let max_output_tokens =
            extract_max_output(item).or_else(|| fallback.and_then(|meta| meta.max_output_tokens));
        let reasoning_efforts = extract_reasoning_efforts(item).or_else(|| {
            fallback
                .filter(|meta| !meta.reasoning_efforts.is_empty())
                .map(|meta| meta.reasoning_efforts.clone())
        });
        let reasoning = extract_reasoning(item)
            .or_else(|| {
                reasoning_efforts
                    .as_ref()
                    .map(|efforts| !efforts.is_empty())
            })
            .or_else(|| fallback.map(|meta| meta.reasoning));
        let input_modalities = extract_input_modalities(item).or_else(|| {
            fallback
                .filter(|meta| !meta.input_modalities.is_empty())
                .map(|meta| meta.input_modalities.clone())
        });
        let cost = extract_cost(item).or_else(|| fallback.and_then(|meta| meta.cost.clone()));

        by_id.insert(
            id.to_owned(),
            ModelConfig {
                subagent: None,
                name,
                context_window,
                max_output_tokens,
                reasoning,
                reasoning_efforts,
                input_modalities,
                cost,
            },
        );
    }
    Ok(by_id.into_iter().collect())
}

fn extract_string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(ToOwned::to_owned)
    })
}

fn extract_u64(value: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_u64))
        .filter(|number| *number > 0)
}

fn extract_context_window(value: &Value) -> Option<u64> {
    extract_u64(
        value,
        &[
            "context_length",
            "context_window",
            "max_model_len",
            "input_token_limit",
            "max_context_length",
            "max_input_tokens",
        ],
    )
    .or_else(|| {
        value
            .get("limit")
            .or_else(|| value.get("limits"))
            .and_then(|obj| extract_u64(obj, &["context", "context_length", "input"]))
    })
    .or_else(|| {
        value
            .get("top_provider")
            .and_then(|obj| extract_u64(obj, &["context_length"]))
    })
}

fn extract_max_output(value: &Value) -> Option<u64> {
    extract_u64(
        value,
        &[
            "max_output_tokens",
            "max_completion_tokens",
            "output_token_limit",
            "max_tokens",
        ],
    )
    .or_else(|| {
        value
            .get("limit")
            .or_else(|| value.get("limits"))
            .and_then(|obj| extract_u64(obj, &["output", "max_output_tokens"]))
    })
    .or_else(|| {
        value
            .get("top_provider")
            .and_then(|obj| extract_u64(obj, &["max_completion_tokens"]))
    })
}

fn extract_reasoning(value: &Value) -> Option<bool> {
    value
        .get("reasoning")
        .and_then(Value::as_bool)
        .or_else(|| {
            value
                .get("capabilities")
                .and_then(|caps| caps.get("reasoning"))
                .and_then(Value::as_bool)
        })
        .or_else(|| {
            value
                .get("supported_parameters")
                .and_then(Value::as_array)
                .map(|params| {
                    params.iter().filter_map(Value::as_str).any(|param| {
                        param.eq_ignore_ascii_case("reasoning")
                            || param.eq_ignore_ascii_case("reasoning_effort")
                            || param.eq_ignore_ascii_case("include_reasoning")
                    })
                })
                .filter(|supported| *supported)
        })
}

fn extract_reasoning_efforts(value: &Value) -> Option<Vec<ReasoningEffort>> {
    let raw = value
        .get("reasoning_efforts")
        .or_else(|| value.get("supported_reasoning_efforts"))
        .and_then(Value::as_array)?;
    let mut out = Vec::new();
    for item in raw {
        if let Some(effort) = item.as_str().and_then(ReasoningEffort::parse)
            && !out.contains(&effort)
        {
            out.push(effort);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn extract_input_modalities(value: &Value) -> Option<Vec<Modality>> {
    let raw = value
        .get("input_modalities")
        .or_else(|| value.get("modalities").and_then(|m| m.get("input")))
        .or_else(|| {
            value
                .get("architecture")
                .and_then(|arch| arch.get("input_modalities"))
        })
        .and_then(Value::as_array)?;
    let parsed: Vec<Modality> = raw
        .iter()
        .filter_map(|item| item.as_str().and_then(Modality::parse))
        .collect();
    let ordered: Vec<Modality> = Modality::ALL
        .into_iter()
        .filter(|modality| parsed.contains(modality))
        .collect();
    (!ordered.is_empty()).then_some(ordered)
}

fn extract_cost(value: &Value) -> Option<ModelCost> {
    let raw = value.get("cost")?;
    let cost = ModelCost {
        input: extract_non_negative_f64(raw.get("input")),
        output: extract_non_negative_f64(raw.get("output")),
        cache_read: extract_non_negative_f64(raw.get("cache_read")),
    };
    (!cost.is_empty()).then_some(cost)
}

fn extract_non_negative_f64(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    let parsed = value.as_f64().or_else(|| {
        value
            .as_str()
            .and_then(|text| text.trim().parse::<f64>().ok())
    })?;
    (parsed.is_finite() && parsed >= 0.0).then_some(parsed)
}

use std::time::Duration;

use ::genai::{self};
use chrono::{DateTime, Utc};
use jarvix_core::ModelError;
use serde_json::Value;

pub(super) const MAX_PROVIDER_ERROR_CHARS: usize = 240;
const MAX_PARSED_RETRY_AFTER_SECS: f64 = 86_400.0;

pub(super) fn extract_provider_message_value(value: &Value) -> Option<&str> {
    let root = match value {
        Value::Array(items) => items.first()?,
        other => other,
    };
    let candidate = root
        .get("error")
        .and_then(|err| {
            err.get("message")
                .and_then(Value::as_str)
                .or_else(|| err.as_str())
        })
        .or_else(|| root.get("message").and_then(Value::as_str))
        .or_else(|| root.get("detail").and_then(Value::as_str))?;
    let trimmed = candidate.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

pub(super) fn clean_error_snippet(raw: &str) -> String {
    let mut out = String::new();
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    let mut chars = out.chars();
    let truncated: String = chars.by_ref().take(MAX_PROVIDER_ERROR_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

pub(super) fn is_retryable_status(status: u16) -> bool {
    matches!(status, 408 | 409 | 429 | 500..=599)
}

pub(super) fn parse_should_retry(raw: &str) -> Option<bool> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        Some(true)
    } else if trimmed.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub(super) fn parse_retry_after_ms(raw: &str) -> Option<Duration> {
    let ms: f64 = raw.trim().parse().ok()?;
    if !ms.is_finite() || ms <= 0.0 {
        return None;
    }
    let secs = (ms / 1_000.0).min(MAX_PARSED_RETRY_AFTER_SECS);
    Duration::try_from_secs_f64(secs).ok()
}

pub(super) fn parse_retry_after_value(raw: &str, now: DateTime<Utc>) -> Option<Duration> {
    let trimmed = raw.trim();
    if let Ok(secs) = trimmed.parse::<f64>() {
        if !secs.is_finite() || secs <= 0.0 {
            return None;
        }
        return Duration::try_from_secs_f64(secs.min(MAX_PARSED_RETRY_AFTER_SECS)).ok();
    }
    let date = DateTime::parse_from_rfc2822(trimmed).ok()?;
    let delta = date.with_timezone(&Utc).signed_duration_since(now);
    delta.to_std().ok().filter(|duration| !duration.is_zero())
}

fn is_retryable_stream_error_body(body: &Value) -> bool {
    let root = match body {
        Value::Array(items) => match items.first() {
            Some(first) => first,
            None => return false,
        },
        other => other,
    };
    let kind = root
        .get("error")
        .and_then(|err| {
            err.get("type")
                .and_then(Value::as_str)
                .or_else(|| err.get("code").and_then(Value::as_str))
        })
        .or_else(|| root.get("type").and_then(Value::as_str));
    let Some(kind) = kind else {
        return false;
    };
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "overloaded_error"
            | "rate_limit_error"
            | "api_error"
            | "server_error"
            | "internal_error"
            | "service_unavailable"
            | "timeout"
    )
}

fn header_str<'a>(error: &'a genai::Error, name: &str) -> Option<&'a str> {
    error
        .headers()?
        .get(name)?
        .to_str()
        .ok()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn extract_retry_after(error: &genai::Error) -> Option<Duration> {
    if let Some(raw_ms) = header_str(error, "retry-after-ms")
        && let Some(delay) = parse_retry_after_ms(raw_ms)
    {
        return Some(delay);
    }
    header_str(error, "retry-after").and_then(|raw| parse_retry_after_value(raw, Utc::now()))
}

fn format_http_error(
    status: u16,
    body: &str,
    retryable: bool,
    retry_after: Option<Duration>,
) -> ModelError {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| extract_provider_message_value(&value).map(clean_error_snippet));
    let message = match detail {
        Some(message) => format!("model request failed with HTTP {status}: {message}"),
        None => format!("model request failed with HTTP {status}"),
    };
    ModelError {
        message,
        retryable,
        retry_after: retryable.then_some(retry_after).flatten(),
    }
}

pub(super) fn format_genai_error(error: &genai::Error) -> ModelError {
    if let genai::Error::WebStream { error: inner, .. } = error
        && let Some(boxed) = inner.downcast_ref::<genai::Error>()
    {
        return format_genai_error(boxed);
    }
    match error {
        genai::Error::HttpError { status, body, .. }
        | genai::Error::WebModelCall {
            webc_error: genai::webc::Error::ResponseFailedStatus { status, body, .. },
            ..
        }
        | genai::Error::WebAdapterCall {
            webc_error: genai::webc::Error::ResponseFailedStatus { status, body, .. },
            ..
        } => {
            let status_code = status.as_u16();
            let retryable = header_str(error, "x-should-retry")
                .and_then(parse_should_retry)
                .unwrap_or_else(|| is_retryable_status(status_code));
            let retry_after = extract_retry_after(error);
            format_http_error(status_code, body, retryable, retry_after)
        }
        genai::Error::StreamResponseNotSse { status, body, .. } => {
            let status_code = status.as_u16();
            format_http_error(status_code, body, is_retryable_status(status_code), None)
        }
        genai::Error::WebModelCall {
            webc_error: genai::webc::Error::Reqwest(req_err),
            ..
        }
        | genai::Error::WebAdapterCall {
            webc_error: genai::webc::Error::Reqwest(req_err),
            ..
        } => {
            if let Some(status) = req_err.status() {
                let code = status.as_u16();
                format_http_error(code, "", is_retryable_status(code), None)
            } else if req_err.is_timeout() {
                ModelError::retryable("model request timed out")
            } else if req_err.is_connect() || req_err.is_request() || req_err.is_body() {
                ModelError::retryable("model connection was interrupted")
            } else {
                ModelError::permanent("model request failed")
            }
        }
        genai::Error::RequiresApiKey { .. }
        | genai::Error::NoAuthResolver { .. }
        | genai::Error::NoAuthData { .. }
        | genai::Error::Resolver { .. } => {
            ModelError::permanent("could not resolve model provider configuration")
        }
        genai::Error::ChatResponse { body, .. } => {
            let retryable = is_retryable_stream_error_body(body);
            let message = match extract_provider_message_value(body) {
                Some(msg) => format!("model request failed: {}", clean_error_snippet(msg)),
                None => "model provider returned an invalid response".into(),
            };
            ModelError {
                message,
                retryable,
                retry_after: None,
            }
        }
        genai::Error::StreamParse { .. } => {
            ModelError::permanent("model provider returned an invalid response")
        }
        genai::Error::WebStream { .. } => ModelError::retryable("model connection was interrupted"),
        _ => ModelError::permanent("model request failed"),
    }
}

pub(super) fn model_error(error: genai::Error) -> ModelError {
    format_genai_error(&error)
}

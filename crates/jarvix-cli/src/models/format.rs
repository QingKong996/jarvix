use crate::config::{Modality, ModelCost};

pub(crate) fn format_token_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

pub(crate) fn format_modalities(modalities: &[Modality]) -> Option<String> {
    if modalities.is_empty() {
        return None;
    }
    let joined = modalities
        .iter()
        .map(|modality| modality.as_str())
        .collect::<Vec<_>>()
        .join(",");
    Some(format!("[{joined}]"))
}

pub(crate) fn format_cost(cost: &ModelCost) -> Option<String> {
    match (cost.input, cost.output) {
        (Some(input), Some(output)) => {
            Some(format!("${}/${}", format_usd(input), format_usd(output)))
        }
        (Some(input), None) => Some(format!("${}/-", format_usd(input))),
        (None, Some(output)) => Some(format!("-/${}", format_usd(output))),
        (None, None) => None,
    }
}

pub(crate) fn format_usd(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let raw = format!("{value:.4}");
    raw.trim_end_matches('0').trim_end_matches('.').to_owned()
}

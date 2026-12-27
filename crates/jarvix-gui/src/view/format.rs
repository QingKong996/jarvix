use crate::state::{Block, Locale, Slash, ToolCard};
use jarvix_transport::{
    ForkPoint, ReasoningEffort,
    apply_patch::APPLY_PATCH_TOOL,
    ask_user::{ASK_USER_TOOL, Response as AskUserResponse},
    config::{Modality, ModelConfig, ModelCost},
    models::{ModelChoice, format_cost, format_modalities, format_token_count, format_usd},
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
    subagent::{
        KILL_SUBAGENT_TOOL, LIST_SUBAGENTS_TOOL, SEND_MESSAGE_TOOL, SPAWN_SUBAGENT_TOOL,
        SubagentListItem, SubagentStatus, WAIT_SUBAGENT_TOOL, WHITEBOARD_APPEND_TOOL,
        WHITEBOARD_PATCH_TOOL, WHITEBOARD_READ_TOOL,
    },
    view_image::VIEW_IMAGE_TOOL,
};
use nsh_ui::chrono::{DateTime, Local, Utc};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffLineKind {
    Added,
    Removed,
    Hunk,
    FileHeader,
    Context,
}

pub(super) fn classify_diff_line(line: &str) -> DiffLineKind {
    if line.starts_with("+++") || line.starts_with("---") || line.starts_with("*** ") {
        DiffLineKind::FileHeader
    } else if line.starts_with("@@") {
        DiffLineKind::Hunk
    } else if line.starts_with('+') {
        DiffLineKind::Added
    } else if line.starts_with('-') {
        DiffLineKind::Removed
    } else {
        DiffLineKind::Context
    }
}

pub(super) fn truncate_line(text: &str, max_chars: usize) -> String {
    let first = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or("");
    if first.chars().count() <= max_chars {
        first.to_owned()
    } else {
        let take = max_chars.saturating_sub(1);
        format!("{}…", first.chars().take(take).collect::<String>())
    }
}

pub(super) fn format_context_usage(tokens: u64, context_window: Option<u64>) -> Option<String> {
    if tokens == 0 {
        return None;
    }
    let used = format_token_count(tokens);
    match context_window.filter(|&w| w > 0) {
        Some(window) => Some(format!("{used} / {}", format_token_count(window))),
        None => Some(format!("{used} tok")),
    }
}

pub(super) fn context_usage_ratio(tokens: u64, context_window: Option<u64>) -> Option<f32> {
    let window = context_window.filter(|&w| w > 0)?;
    Some((tokens as f64 / window as f64).clamp(0.0, 1.0) as f32)
}

pub(super) fn format_context_tooltip(tokens: u64, context_window: Option<u64>) -> Option<String> {
    let window = context_window.filter(|&w| w > 0);
    if tokens == 0 {
        return window.map(|w| format!("0 / {}", format_token_count(w)));
    }
    let base = format_context_usage(tokens, window)?;
    match window {
        Some(w) => {
            let pct = (tokens as f64 / w as f64) * 100.0;
            if pct < 10.0 {
                Some(format!("{base} ({pct:.1}%)"))
            } else {
                Some(format!("{base} ({pct:.0}%)"))
            }
        }
        None => Some(base),
    }
}

pub(super) fn format_timestamp(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

pub(super) fn utf16_to_byte_offset(text: &str, utf16_units: u32) -> usize {
    let mut seen = 0u32;
    for (byte_idx, ch) in text.char_indices() {
        if seen >= utf16_units {
            return byte_idx;
        }
        seen = seen.saturating_add(ch.len_utf16() as u32);
    }
    text.len()
}

pub(super) fn next_cursor_byte_offset(
    prev: &str,
    next: &str,
    prev_caret_utf16: Option<u32>,
) -> usize {
    let prev_len = prev.encode_utf16().count() as isize;
    let next_len = next.encode_utf16().count() as isize;
    let Some(caret) = prev_caret_utf16 else {
        return next.len();
    };
    if caret as isize >= prev_len {
        return next.len();
    }
    let delta = next_len - prev_len;
    let adjusted = (caret as isize + delta).clamp(0, next_len) as u32;
    utf16_to_byte_offset(next, adjusted)
}

pub(super) fn queued_slash_summary(queued: &VecDeque<Slash>, locale: Locale) -> Option<String> {
    let first = queued.front()?;
    let label = match first {
        Slash::Archive => "/archive",
        Slash::Btw(_) => "/btw",
        Slash::Compact(_) => "/compact",
        Slash::Exit => "/exit",
        Slash::Fork => "/fork",
        Slash::Goal(_) => "/goal",
        Slash::Settings(_) => "/settings",
        Slash::New => "/new",
        Slash::Rewind => "/rewind",
        Slash::Sessions(_) => "/sessions",
        Slash::Subagents => "/subagents",
    };
    Some(locale.queued_slash(label, queued.len().saturating_sub(1)))
}

pub(super) fn subagent_meta(item: &SubagentListItem, locale: Locale) -> String {
    subagent_meta_parts(
        item.status,
        item.current_activity.as_deref(),
        item.last_error.as_deref(),
        item.turns_completed,
        locale,
    )
}

pub(super) fn subagent_meta_parts(
    status: SubagentStatus,
    current_activity: Option<&str>,
    last_error: Option<&str>,
    turns_completed: u64,
    locale: Locale,
) -> String {
    match status {
        SubagentStatus::Running => current_activity
            .filter(|s| !s.trim().is_empty())
            .map(|s| truncate_line(s, 36))
            .unwrap_or_else(|| locale.strings().status_running.to_owned()),
        SubagentStatus::Failed => match last_error {
            Some(err) if !err.trim().is_empty() => {
                locale.failed_with_error(&truncate_line(err, 28))
            }
            _ => locale.strings().status_failed.to_owned(),
        },
        other => locale.turns_meta(other, turns_completed),
    }
}

pub(super) fn supports_reasoning(choice: &ModelChoice) -> bool {
    choice.reasoning || !choice.reasoning_efforts.is_empty()
}

pub(super) fn effort_choices(
    choice: Option<&ModelChoice>,
) -> impl Iterator<Item = Option<ReasoningEffort>> {
    let efforts = match choice {
        Some(c) if !c.reasoning_efforts.is_empty() => c.reasoning_efforts.as_slice(),
        Some(c) if !c.reasoning => &[],
        _ => &ReasoningEffort::ALL,
    };
    std::iter::once(None).chain(efforts.iter().copied().map(Some))
}

pub(super) fn clean_model_name(choice: &ModelChoice) -> String {
    let raw = choice.display_name.trim();
    if raw.is_empty() {
        return choice.model_id.clone();
    }
    let suffix = format!(" ({})", choice.model_id);
    raw.strip_suffix(&suffix).unwrap_or(raw).trim().to_owned()
}

pub(super) fn model_meta(choice: &ModelChoice, locale: Locale) -> String {
    let mut parts = Vec::new();
    if let Some(ctx) = choice.context_window {
        parts.push(format!("{} ctx", format_token_count(ctx)));
    }
    if let Some(mods) = format_modalities(&choice.input_modalities) {
        parts.push(mods);
    }
    if let Some(cost) = choice.cost.as_ref().and_then(format_cost) {
        parts.push(cost);
    }
    if choice.reasoning {
        parts.push(locale.strings().reasoning.to_owned());
    }
    parts.join(" · ")
}

pub(super) fn tool_summary(name: &str, args: &Value) -> (String, Option<String>) {
    let str_arg = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    match name {
        EXEC_COMMAND_TOOL => (
            "shell".into(),
            str_arg("cmd")
                .or_else(|| str_arg("command"))
                .map(|s| truncate_line(s, 72)),
        ),
        WRITE_STDIN_TOOL => {
            let sid = args
                .get("session_id")
                .and_then(Value::as_u64)
                .map(|id| format!("shell #{id}"))
                .unwrap_or_else(|| "shell stdin".into());
            (sid, str_arg("chars").map(|s| truncate_line(s, 48)))
        }
        APPLY_PATCH_TOOL => ("apply_patch".into(), patch_files_preview(str_arg("input"))),
        VIEW_IMAGE_TOOL => (
            "view_image".into(),
            str_arg("path").map(|s| truncate_line(s, 64)),
        ),
        ASK_USER_TOOL => {
            let first = args
                .get("questions")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|q| q.get("question"))
                .and_then(Value::as_str)
                .map(|s| truncate_line(s, 64));
            ("ask_user".into(), first)
        }
        SPAWN_SUBAGENT_TOOL => {
            let detail = str_arg("name")
                .or_else(|| str_arg("task"))
                .map(|s| truncate_line(s, 64));
            ("spawn_subagent".into(), detail)
        }
        SEND_MESSAGE_TOOL => {
            let label = str_arg("to")
                .map(|to| format!("send_message → {to}"))
                .unwrap_or_else(|| "send_message".into());
            (label, str_arg("content").map(|s| truncate_line(s, 56)))
        }
        WAIT_SUBAGENT_TOOL => {
            let targets = args
                .get("ids")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty())
                .or_else(|| str_arg("id").map(str::to_owned));
            ("wait_subagent".into(), targets)
        }
        KILL_SUBAGENT_TOOL => ("kill_subagent".into(), str_arg("id").map(str::to_owned)),
        LIST_SUBAGENTS_TOOL => ("list_subagents".into(), None),
        WHITEBOARD_READ_TOOL => ("whiteboard_read".into(), None),
        WHITEBOARD_APPEND_TOOL => (
            "whiteboard_append".into(),
            str_arg("text").map(|s| truncate_line(s, 56)),
        ),
        WHITEBOARD_PATCH_TOOL => ("whiteboard_patch".into(), None),
        other => {
            let preview = args.as_object().and_then(|map| {
                map.values()
                    .find_map(Value::as_str)
                    .map(|s| truncate_line(s, 56))
                    .filter(|s| !s.is_empty())
            });
            (other.to_owned(), preview)
        }
    }
}

pub(super) fn format_ask_user_result(
    tool: &ToolCard,
    locale: Locale,
) -> (Option<String>, Option<String>) {
    let s = locale.strings();
    let raw = if !tool.output.trim().is_empty() {
        Some(tool.output.trim())
    } else {
        tool.result.as_deref().map(str::trim)
    };
    if let Some(json_str) = raw
        && let Ok(response) = serde_json::from_str::<AskUserResponse>(json_str)
    {
        if response.cancelled {
            return (Some(s.status_cancelled.to_owned()), None);
        }
        let sep = match locale {
            Locale::En => ", ",
            Locale::ZhCn => "、",
        };
        let per_answer: Vec<String> = response
            .answers
            .iter()
            .map(|ans| {
                let mut parts: Vec<&str> = ans
                    .selected
                    .iter()
                    .map(String::as_str)
                    .filter(|v| !v.trim().is_empty())
                    .collect();
                if let Some(custom) = ans
                    .custom
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                {
                    parts.push(custom);
                }
                parts.join(sep)
            })
            .collect();
        let non_empty: Vec<&str> = per_answer
            .iter()
            .map(String::as_str)
            .filter(|v| !v.is_empty())
            .collect();
        let summary = if non_empty.is_empty() {
            s.status_answered.to_owned()
        } else {
            truncate_line(&non_empty.join(" · "), 36)
        };
        let questions = tool.arguments.get("questions").and_then(Value::as_array);
        let detail = if per_answer.len() <= 1 {
            non_empty.first().map(|v| (*v).to_owned())
        } else {
            let lines: Vec<String> = per_answer
                .iter()
                .enumerate()
                .filter(|(_, ans)| !ans.is_empty())
                .map(|(idx, ans)| {
                    let q = questions
                        .and_then(|arr| arr.get(idx))
                        .and_then(|item| item.get("question"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty());
                    match q {
                        Some(question) => format!("{}. {question}\n{ans}", idx + 1),
                        None => format!("{}. {ans}", idx + 1),
                    }
                })
                .collect();
            (!lines.is_empty()).then(|| lines.join("\n\n"))
        };
        return (Some(summary), detail);
    }
    let summary = tool
        .result
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|res| match res {
            "answered" => s.status_answered.to_owned(),
            "cancelled" => s.status_cancelled.to_owned(),
            "interrupted" => s.status_interrupted.to_owned(),
            other => truncate_line(other, 36),
        });
    (summary, None)
}

fn is_turn_boundary(block: &Block) -> bool {
    match block {
        Block::User(_) => true,
        Block::Notice(body) => {
            matches!(body.as_str(), "· Goal started" | "· Continuing goal")
                || body.starts_with("· Message from ")
                || body.starts_with("· Subagent ")
                || (body.starts_with("· ") && body.ends_with(" updates from subagents"))
        }
        _ => false,
    }
}

struct TurnCandidate {
    block_idx: usize,
    preview: String,
    aborted: bool,
}

fn match_candidates_reverse(
    candidates: &[&TurnCandidate],
    points: &[(usize, &str)],
) -> (BTreeMap<usize, usize>, usize) {
    let mut matched = BTreeMap::new();
    let mut cursor = candidates.len();
    for &(msg_idx, preview) in points.iter().rev() {
        if let Some(pos) = candidates[..cursor]
            .iter()
            .rposition(|candidate| candidate.preview == preview)
        {
            matched.insert(candidates[pos].block_idx, msg_idx);
            cursor = pos;
        }
    }
    let count = matched.len();
    (matched, count)
}

pub(super) fn assistant_fork_indices(
    blocks: &[Arc<Block>],
    fork_points: &[ForkPoint],
) -> BTreeMap<usize, usize> {
    let points: Vec<(usize, &str)> = fork_points
        .iter()
        .filter_map(|point| Some((point.message_index?, point.preview.as_str())))
        .collect();
    if points.is_empty() {
        return BTreeMap::new();
    }

    let mut candidates = Vec::new();
    let mut turn_start = 0usize;
    while turn_start < blocks.len() {
        let mut turn_end = turn_start + 1;
        while turn_end < blocks.len() && !is_turn_boundary(blocks[turn_end].as_ref()) {
            turn_end += 1;
        }
        let slice = &blocks[turn_start..turn_end];
        let after_tool = slice
            .iter()
            .rposition(|b| matches!(b.as_ref(), Block::Tool(_)))
            .map_or(0, |pos| pos + 1);
        let mut words = Vec::new();
        let mut last_md = None;
        for (offset, block) in slice[after_tool..].iter().enumerate() {
            if let Block::Markdown(body) = block.as_ref() {
                let before = words.len();
                words.extend(body.split_whitespace());
                if words.len() > before {
                    last_md = Some(after_tool + offset);
                }
            }
        }
        if let Some(rel_md) = last_md {
            let aborted = slice[rel_md + 1..].iter().any(|b| {
                matches!(b.as_ref(), Block::Error(_))
                    || matches!(b.as_ref(), Block::Notice(s) if s == "Interrupted")
            });
            candidates.push(TurnCandidate {
                block_idx: turn_start + rel_md,
                preview: words.join(" "),
                aborted,
            });
        }
        turn_start = turn_end;
    }

    if candidates.len() != points.len() {
        let clean: Vec<&TurnCandidate> = candidates.iter().filter(|c| !c.aborted).collect();
        let (matched, count) = match_candidates_reverse(&clean, &points);
        if count == points.len() {
            return matched;
        }
    }
    let all: Vec<&TurnCandidate> = candidates.iter().collect();
    match_candidates_reverse(&all, &points).0
}

fn patch_files_preview(input: Option<&str>) -> Option<String> {
    let input = input?;
    let mut files = Vec::new();
    for line in input.lines() {
        let path = line
            .strip_prefix("*** Update File: ")
            .or_else(|| line.strip_prefix("*** Add File: "))
            .or_else(|| line.strip_prefix("*** Delete File: "));
        if let Some(p) = path {
            let trimmed = p.trim();
            if !trimmed.is_empty() && !files.contains(&trimmed) {
                files.push(trimmed);
            }
        }
    }
    if files.is_empty() {
        None
    } else if files.len() <= 2 {
        Some(files.join(", "))
    } else {
        Some(format!("{}, {} +{}", files[0], files[1], files.len() - 2))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModelFormDraft {
    pub(super) provider_id: String,
    pub(super) original_model_id: Option<String>,
    pub(super) model_id: String,
    pub(super) name: String,
    pub(super) context_window: String,
    pub(super) max_output_tokens: String,
    pub(super) input_modalities: Vec<Modality>,
    pub(super) cost_input: String,
    pub(super) cost_output: String,
    pub(super) cost_cache_read: String,
    pub(super) subagent: bool,
    pub(super) reasoning: bool,
    pub(super) reasoning_efforts: Vec<ReasoningEffort>,
}

impl ModelFormDraft {
    pub(super) fn new(provider_id: String) -> Self {
        Self {
            provider_id,
            original_model_id: None,
            model_id: String::new(),
            name: String::new(),
            context_window: String::new(),
            max_output_tokens: String::new(),
            input_modalities: vec![Modality::Text],
            cost_input: String::new(),
            cost_output: String::new(),
            cost_cache_read: String::new(),
            subagent: false,
            reasoning: false,
            reasoning_efforts: Vec::new(),
        }
    }

    pub(super) fn from_choice(choice: &ModelChoice) -> Self {
        let reasoning_efforts = ReasoningEffort::ALL
            .into_iter()
            .filter(|effort| choice.reasoning_efforts.contains(effort))
            .collect();
        let input_modalities = Modality::ALL
            .into_iter()
            .filter(|modality| choice.input_modalities.contains(modality))
            .collect();
        let fmt = |v: Option<f64>| v.map(format_usd).unwrap_or_default();
        Self {
            provider_id: choice.provider_id.clone(),
            original_model_id: Some(choice.model_id.clone()),
            model_id: choice.model_id.clone(),
            name: if choice.display_name != choice.model_id {
                choice.display_name.clone()
            } else {
                String::new()
            },
            context_window: choice
                .context_window
                .map(|v| v.to_string())
                .unwrap_or_default(),
            max_output_tokens: choice
                .max_output_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
            input_modalities,
            cost_input: fmt(choice.cost.as_ref().and_then(|c| c.input)),
            cost_output: fmt(choice.cost.as_ref().and_then(|c| c.output)),
            cost_cache_read: fmt(choice.cost.as_ref().and_then(|c| c.cache_read)),
            subagent: choice.subagent,
            reasoning: choice.reasoning,
            reasoning_efforts,
        }
    }

    pub(super) fn toggle_modality(&mut self, modality: Modality) {
        if let Some(pos) = self.input_modalities.iter().position(|m| *m == modality) {
            self.input_modalities.remove(pos);
        } else {
            self.input_modalities.push(modality);
            self.input_modalities = Modality::ALL
                .into_iter()
                .filter(|m| self.input_modalities.contains(m))
                .collect();
        }
    }

    pub(super) fn toggle_effort(&mut self, effort: ReasoningEffort) {
        if let Some(pos) = self.reasoning_efforts.iter().position(|e| *e == effort) {
            self.reasoning_efforts.remove(pos);
        } else {
            self.reasoning_efforts.push(effort);
            self.reasoning_efforts = ReasoningEffort::ALL
                .into_iter()
                .filter(|e| self.reasoning_efforts.contains(e))
                .collect();
            self.reasoning = true;
        }
    }

    pub(super) fn to_config(&self, locale: Locale) -> Result<(String, ModelConfig), String> {
        let s = locale.strings();
        let model_id = self.model_id.trim().to_owned();
        if model_id.is_empty() {
            return Err(s.model_id_required.to_owned());
        }
        let name = (!self.name.trim().is_empty()).then(|| self.name.trim().to_owned());
        let context_window = parse_opt_u64(&self.context_window, s.field_context_window, locale)?;
        let max_output_tokens = parse_opt_u64(&self.max_output_tokens, s.field_max_output, locale)?;
        let input = parse_opt_cost(&self.cost_input, s.field_input_cost, locale)?;
        let output = parse_opt_cost(&self.cost_output, s.field_output_cost, locale)?;
        let cache_read = parse_opt_cost(&self.cost_cache_read, s.field_cache_cost, locale)?;
        let cost_val = ModelCost {
            input,
            output,
            cache_read,
        };
        let cost = (!cost_val.is_empty()).then_some(cost_val);
        let input_modalities =
            (!self.input_modalities.is_empty()).then(|| self.input_modalities.clone());
        let reasoning_efforts =
            (!self.reasoning_efforts.is_empty()).then(|| self.reasoning_efforts.clone());
        Ok((
            model_id,
            ModelConfig {
                name,
                context_window,
                max_output_tokens,
                subagent: Some(self.subagent),
                reasoning: Some(self.reasoning),
                reasoning_efforts,
                input_modalities,
                cost,
            },
        ))
    }
}

fn parse_opt_u64(raw: &str, label: &str, locale: Locale) -> Result<Option<u64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u64>()
        .map(Some)
        .map_err(|_| locale.invalid_field(label))
}

fn parse_opt_cost(raw: &str, label: &str, locale: Locale) -> Result<Option<f64>, String> {
    let trimmed = raw.trim().trim_start_matches('$');
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value = trimmed
        .parse::<f64>()
        .map_err(|_| locale.invalid_field(label))?;
    if !value.is_finite() || value < 0.0 {
        return Err(locale.invalid_field(label));
    }
    Ok(Some(value))
}

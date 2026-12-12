#[cfg(test)]
mod tests;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    TURN_CANCELLED_NOTICE,
    model::{
        AssistantContent, AssistantMessage, Message, ModelAdapter, ModelEvent, ModelOptions,
        ModelRequest, SystemMessage, TextContent, ToolResultContent, ToolResultMessage,
        UserMessage,
    },
};

pub const COMPACTION_SUMMARY_PREFIX: &str = "<compaction_summary>\n";
const COMPACTION_SUMMARY_SUFFIX: &str = "\n</compaction_summary>";
const OMITTED_TOOL_OUTPUT_PREFIX: &str = "[omitted earlier ";

const DEFAULT_OUTPUT_RESERVE: u64 = 16_384;
const MIN_PRUNE_THRESHOLD: u64 = 4_000;
const MIN_SUMMARY_THRESHOLD: u64 = 6_000;
const MAX_PRUNE_THRESHOLD: u64 = 140_000;
const MAX_SUMMARY_THRESHOLD: u64 = 200_000;
const MAX_TAIL_BUDGET: u64 = 20_000;
const MAX_DIRECTION_BUDGET: u64 = 6_000;
const PRUNE_KEEP_RECENT_TOOL_RESULTS: usize = 4;
const PRUNE_MIN_TOOL_RESULT_CHARS: usize = 1_000;
const SUMMARIZER_MAX_TOOL_RESULT_CHARS: usize = 24_000;
const SUMMARY_MAX_OUTPUT_TOKENS: u32 = 4_096;

const SUMMARY_SYSTEM_PROMPT: &str = "You are compacting a coding-assistant conversation so work can continue seamlessly in a shorter context window. Write a concise, factual handoff summary in plain text or short bullets covering: the user's goal and constraints, work completed so far, key files/symbols/decisions and current workspace state, and remaining issues or next steps. Do not call tools, do not invent facts, and do not add boilerplate headings for empty topics.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactionConfig {
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionThresholds {
    pub usable: u64,
    pub prune_at: u64,
    pub summary_at: u64,
    pub tail_budget: u64,
}

impl CompactionConfig {
    pub fn thresholds(&self) -> Option<CompactionThresholds> {
        let ctx = self.context_window.filter(|&value| value > 0)?;
        let reserve = self
            .max_output_tokens
            .map(u64::from)
            .unwrap_or(DEFAULT_OUTPUT_RESERVE)
            .min(ctx / 4);
        let usable = ctx.saturating_sub(reserve).max(1);
        let summary_at = (usable.saturating_mul(85) / 100)
            .min(MAX_SUMMARY_THRESHOLD)
            .max(MIN_SUMMARY_THRESHOLD.min(usable));
        let prune_at = (usable.saturating_mul(70) / 100)
            .min(MAX_PRUNE_THRESHOLD)
            .max(MIN_PRUNE_THRESHOLD.min(usable))
            .min(summary_at.saturating_sub(1).max(1));
        let tail_budget = (usable.saturating_mul(20) / 100).min(MAX_TAIL_BUDGET);
        Some(CompactionThresholds {
            usable,
            prune_at,
            summary_at,
            tail_budget,
        })
    }

    pub fn manual_tail_budget(&self) -> u64 {
        self.thresholds().map_or(MAX_TAIL_BUDGET, |t| t.tail_budget)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionKind {
    Prune,
    Summary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionOutcome {
    pub kind: CompactionKind,
    pub before_tokens: u64,
    pub after_tokens: u64,
}

#[derive(Debug, Clone)]
pub struct CompactRequest {
    pub model: String,
    pub options: ModelOptions,
    pub config: CompactionConfig,
    pub focus: Option<String>,
    pub preserved_systems: Vec<SystemMessage>,
}

impl CompactRequest {
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            options: ModelOptions::default(),
            config: CompactionConfig::default(),
            focus: None,
            preserved_systems: Vec::new(),
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CompactError {
    #[error("conversation history is empty")]
    EmptyHistory,
    #[error("model must contain text")]
    EmptyModel,
    #[error("a turn or compaction is already running")]
    Busy,
    #[error("compacting requires a Tokio runtime")]
    NoRuntime,
    #[error("{0}")]
    Model(String),
}

pub fn is_compaction_summary(text: &str) -> bool {
    text.starts_with(COMPACTION_SUMMARY_PREFIX) && text.ends_with(COMPACTION_SUMMARY_SUFFIX)
}

pub fn format_compaction_summary(summary: &str) -> String {
    format!(
        "{COMPACTION_SUMMARY_PREFIX}{}{COMPACTION_SUMMARY_SUFFIX}",
        summary.trim()
    )
}

pub fn estimate_text_tokens(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut non_ascii = 0u64;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    ascii.div_ceil(4) + (non_ascii * 2).div_ceil(3)
}

pub fn estimate_message_tokens(message: &Message) -> u64 {
    let content = match message {
        Message::System(system) => estimate_text_tokens(&system.text),
        Message::User(user) => user
            .content
            .iter()
            .map(|part| match part {
                crate::model::UserContent::Text(TextContent { text }) => estimate_text_tokens(text),
            })
            .sum(),
        Message::Assistant(assistant) => assistant
            .content
            .iter()
            .map(|part| match part {
                AssistantContent::Thinking(thinking) => {
                    thinking.text.as_deref().map_or(0, estimate_text_tokens)
                }
                AssistantContent::Text(TextContent { text }) => estimate_text_tokens(text),
                AssistantContent::ToolCall(call) => {
                    estimate_text_tokens(&call.name)
                        + estimate_text_tokens(&call.arguments.to_string())
                        + 8
                }
            })
            .sum(),
        Message::ToolResult(result) => {
            estimate_text_tokens(&result.tool_name) + estimate_text_tokens(&result.text_body()) + 6
        }
    };
    content + 4
}

pub fn estimate_tokens(system: Option<&str>, messages: &[Message]) -> u64 {
    let base = system.map_or(0, |text| estimate_text_tokens(text) + 4);
    base + messages.iter().map(estimate_message_tokens).sum::<u64>()
}

pub fn prune_tool_outputs(messages: &mut [Message]) -> usize {
    prune_tool_outputs_keeping(messages, PRUNE_KEEP_RECENT_TOOL_RESULTS)
}

fn prune_tool_outputs_keeping(messages: &mut [Message], keep_recent: usize) -> usize {
    let tool_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, message)| matches!(message, Message::ToolResult(_)).then_some(idx))
        .collect();
    if tool_indices.len() <= keep_recent {
        return 0;
    }
    let cutoff = tool_indices.len() - keep_recent;
    let mut pruned = 0;
    for &idx in &tool_indices[..cutoff] {
        let Message::ToolResult(result) = &mut messages[idx] else {
            continue;
        };
        let body = result.text_body();
        if body.starts_with(OMITTED_TOOL_OUTPUT_PREFIX) {
            continue;
        }
        let char_count = body.chars().count();
        if char_count <= PRUNE_MIN_TOOL_RESULT_CHARS {
            continue;
        }
        result.content = vec![ToolResultContent::Text(TextContent {
            text: format_omitted_tool_output(&result.tool_name, char_count),
        })];
        pruned += 1;
    }
    pruned
}

fn format_omitted_tool_output(tool_name: &str, chars: usize) -> String {
    let size = if chars >= 1_000 {
        format!("{:.1}k", chars as f64 / 1_000.0)
    } else {
        chars.to_string()
    };
    format!("{OMITTED_TOOL_OUTPUT_PREFIX}{tool_name} output ({size} chars)]")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactionSplit {
    pub(crate) to_summarize: Vec<Message>,
    pub(crate) tail: Vec<Message>,
}

pub(crate) fn split_between_turns(messages: &[Message], tail_budget: u64) -> CompactionSplit {
    let turn_starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, message)| matches!(message, Message::User(_)).then_some(idx))
        .collect();
    if turn_starts.is_empty() {
        return CompactionSplit {
            to_summarize: Vec::new(),
            tail: Vec::new(),
        };
    }

    if turn_starts.len() == 1 {
        let user_msg = &messages[turn_starts[0]];
        let tail = if estimate_message_tokens(user_msg) <= tail_budget {
            vec![user_msg.clone()]
        } else {
            Vec::new()
        };
        return CompactionSplit {
            to_summarize: messages.to_vec(),
            tail,
        };
    }

    let mut kept_turns: Vec<Vec<Message>> = Vec::new();
    let mut kept_tokens = 0u64;
    let mut split_turn_index = turn_starts.len();

    for turn_idx in (1..turn_starts.len()).rev() {
        let start = turn_starts[turn_idx];
        let end = turn_starts
            .get(turn_idx + 1)
            .copied()
            .unwrap_or(messages.len());
        let distilled = distill_completed_turn(&messages[start..end]);
        let tokens: u64 = distilled.iter().map(estimate_message_tokens).sum();
        if kept_tokens + tokens <= tail_budget {
            kept_tokens += tokens;
            kept_turns.push(distilled);
            split_turn_index = turn_idx;
        } else {
            break;
        }
    }

    if kept_turns.is_empty() {
        let last_user = &messages[*turn_starts.last().unwrap()];
        let tail = if estimate_message_tokens(last_user) <= tail_budget {
            vec![last_user.clone()]
        } else {
            Vec::new()
        };
        return CompactionSplit {
            to_summarize: messages.to_vec(),
            tail,
        };
    }

    kept_turns.reverse();
    let split_msg_index = turn_starts[split_turn_index];
    let to_summarize = messages[..split_msg_index].to_vec();
    let tail = kept_turns.into_iter().flatten().collect();
    CompactionSplit { to_summarize, tail }
}

pub(crate) fn split_mid_turn(
    prior_history: &[Message],
    current_turn: &[Message],
    tail_budget: u64,
) -> CompactionSplit {
    let mut tail = Vec::new();
    let mut used = 0u64;

    let direction_budget = (tail_budget / 3).min(MAX_DIRECTION_BUDGET);
    let prior_users = select_direction_users(prior_history, direction_budget);
    for user in prior_users {
        used += estimate_message_tokens(&user);
        tail.push(user);
    }

    let mut to_summarize = prior_history.to_vec();
    let Some((first, rest)) = current_turn.split_first() else {
        return CompactionSplit { to_summarize, tail };
    };

    let first_tokens = estimate_message_tokens(first);
    if matches!(first, Message::User(_)) {
        used += first_tokens;
        tail.push(first.clone());
    }

    let steps = collect_tool_steps(rest);
    let remaining_budget = tail_budget.saturating_sub(used);
    let mut kept_steps: Vec<Vec<Message>> = Vec::new();
    let mut step_tokens = 0u64;
    let mut split_step = steps.len();

    for step_idx in (0..steps.len()).rev() {
        let mut step = steps[step_idx].clone();
        let mut cost: u64 = step.iter().map(estimate_message_tokens).sum();
        if kept_steps.is_empty() && cost > remaining_budget {
            prune_tool_outputs_keeping(&mut step, 0);
            cost = step.iter().map(estimate_message_tokens).sum();
        }
        if step_tokens + cost <= remaining_budget {
            step_tokens += cost;
            kept_steps.push(step);
            split_step = step_idx;
        } else {
            break;
        }
    }

    if split_step > 0 {
        to_summarize.push(first.clone());
        for step in &steps[..split_step] {
            to_summarize.extend(step.iter().cloned());
        }
    } else if to_summarize.is_empty() {
        to_summarize.extend(current_turn.iter().cloned());
    }

    kept_steps.reverse();
    for step in kept_steps {
        tail.extend(step);
    }

    CompactionSplit { to_summarize, tail }
}

pub(crate) fn collect_pinned_systems(messages: &[Message]) -> Vec<SystemMessage> {
    let mut out: Vec<SystemMessage> = Vec::new();
    for message in messages {
        let Message::System(system) = message else {
            continue;
        };
        if system.text == TURN_CANCELLED_NOTICE || is_compaction_summary(&system.text) {
            continue;
        }
        if let Some(pos) = out.iter().position(|existing| existing.text == system.text) {
            out.remove(pos);
        }
        out.push(system.clone());
    }
    out
}

pub(crate) fn assemble_compacted_history(
    preserved_systems: Vec<SystemMessage>,
    summary: &str,
    tail: Vec<Message>,
) -> Vec<Message> {
    let mut out = Vec::with_capacity(preserved_systems.len() + 1 + tail.len());
    for system in preserved_systems {
        if !system.text.trim().is_empty() {
            out.push(Message::System(system));
        }
    }
    out.push(Message::System(SystemMessage::text(
        format_compaction_summary(summary),
    )));
    out.extend(tail);
    out
}

pub(crate) async fn generate_summary(
    adapter: &dyn ModelAdapter,
    model: &str,
    options: &ModelOptions,
    messages: &[Message],
    focus: Option<&str>,
) -> Result<String, String> {
    let mut input = sanitize_for_summarizer(messages);
    let mut instruction =
        String::from("Summarize the conversation above into a concise handoff note.");
    if let Some(focus) = focus.map(str::trim).filter(|text| !text.is_empty()) {
        instruction.push_str("\nPay special attention to preserving: ");
        instruction.push_str(focus);
    }
    input.push(Message::User(UserMessage::text(instruction)));

    let request = ModelRequest {
        model: model.to_owned(),
        options: ModelOptions {
            reasoning_effort: None,
            max_output_tokens: Some(
                options
                    .max_output_tokens
                    .map_or(SUMMARY_MAX_OUTPUT_TOKENS, |cap| {
                        cap.min(SUMMARY_MAX_OUTPUT_TOKENS)
                    }),
            ),
        },
        system: Some(SUMMARY_SYSTEM_PROMPT.to_owned()),
        messages: input,
        tools: Vec::new(),
    };

    let mut stream = adapter.stream(request);
    let mut completed: Option<AssistantMessage> = None;
    let mut streamed = String::new();
    while let Some(event) = stream.next().await {
        match event {
            Ok(ModelEvent::TextDelta(delta)) => streamed.push_str(&delta),
            Ok(ModelEvent::Completed(message)) => {
                completed = Some(message);
                break;
            }
            Ok(ModelEvent::ThinkingDelta(_) | ModelEvent::Usage(_)) => {}
            Err(error) => return Err(error.to_string()),
        }
    }

    let text = completed
        .as_ref()
        .map(extract_assistant_text)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| streamed.trim().to_owned());
    if text.is_empty() {
        return Err("compaction summary returned empty text".into());
    }
    Ok(text)
}

fn distill_completed_turn(slice: &[Message]) -> Vec<Message> {
    let mut out = Vec::new();
    for message in slice {
        match message {
            Message::User(user) => out.push(Message::User(user.clone())),
            Message::System(system) if system.text == TURN_CANCELLED_NOTICE => {
                out.push(Message::System(system.clone()));
            }
            Message::Assistant(assistant) => {
                let text = extract_assistant_text(assistant);
                if !text.is_empty() {
                    out.push(Message::Assistant(AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent { text })],
                    }));
                }
            }
            Message::System(_) | Message::ToolResult(_) => {}
        }
    }
    out
}

fn select_direction_users(prior_history: &[Message], budget: u64) -> Vec<Message> {
    let users: Vec<&Message> = prior_history
        .iter()
        .filter(|message| matches!(message, Message::User(_)))
        .collect();
    if users.is_empty() || budget == 0 {
        return Vec::new();
    }

    let mut chosen_indices = Vec::new();
    let mut used = 0u64;

    let first_cost = estimate_message_tokens(users[0]);
    if first_cost <= budget {
        chosen_indices.push(0);
        used += first_cost;
    }

    let mut recent_indices = Vec::new();
    for idx in (1..users.len()).rev() {
        let cost = estimate_message_tokens(users[idx]);
        if used + cost <= budget {
            used += cost;
            recent_indices.push(idx);
        } else {
            break;
        }
    }
    recent_indices.reverse();
    chosen_indices.extend(recent_indices);

    chosen_indices
        .into_iter()
        .map(|idx| users[idx].clone())
        .collect()
}

fn collect_tool_steps(messages: &[Message]) -> Vec<Vec<Message>> {
    let mut steps = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        match &messages[i] {
            Message::Assistant(assistant) if assistant.has_tool_calls() => {
                let stripped = strip_thinking(assistant);
                let mut step = vec![Message::Assistant(stripped)];
                i += 1;
                while i < messages.len() && matches!(messages[i], Message::ToolResult(_)) {
                    step.push(messages[i].clone());
                    i += 1;
                }
                steps.push(step);
            }
            _ => i += 1,
        }
    }
    steps
}

fn sanitize_for_summarizer(messages: &[Message]) -> Vec<Message> {
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        match message {
            Message::Assistant(assistant) => {
                let stripped = strip_thinking(assistant);
                if !stripped.content.is_empty() {
                    out.push(Message::Assistant(stripped));
                }
            }
            Message::ToolResult(result) => {
                out.push(Message::ToolResult(truncate_tool_result_for_summary(
                    result,
                )));
            }
            Message::User(_) | Message::System(_) => out.push(message.clone()),
        }
    }
    out
}

fn strip_thinking(assistant: &AssistantMessage) -> AssistantMessage {
    let content = assistant
        .content
        .iter()
        .filter(|part| !matches!(part, AssistantContent::Thinking(_)))
        .cloned()
        .collect();
    AssistantMessage { content }
}

fn truncate_tool_result_for_summary(result: &ToolResultMessage) -> ToolResultMessage {
    let body = result.text_body();
    let chars: Vec<char> = body.chars().collect();
    if chars.len() <= SUMMARIZER_MAX_TOOL_RESULT_CHARS {
        return result.clone();
    }
    let keep = SUMMARIZER_MAX_TOOL_RESULT_CHARS / 2;
    let omitted = chars.len() - keep * 2;
    let head: String = chars[..keep].iter().collect();
    let tail: String = chars[chars.len() - keep..].iter().collect();
    ToolResultMessage::text(
        result.call_id.clone(),
        result.tool_name.clone(),
        format!("{head}\n… [{omitted} chars omitted] …\n{tail}"),
        result.is_error,
    )
}

fn extract_assistant_text(assistant: &AssistantMessage) -> String {
    let mut parts = Vec::new();
    for content in &assistant.content {
        if let AssistantContent::Text(TextContent { text }) = content {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    parts.join("\n")
}

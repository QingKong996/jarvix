mod engine;
mod messages;
#[cfg(test)]
mod tests;

use std::sync::{Arc, Weak};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use self::engine::prune_tool_outputs;
pub(crate) use self::engine::{run_manual_compaction, run_step_compaction};
use crate::{
    Core, GoalState, goal,
    model::{
        AssistantContent, ImageContent, Message, ModelAdapter, ModelOptions, SystemMessage,
        TextContent, TokenUsage, ToolResultContent, UserContent,
    },
    retry::RetryPolicy,
};

pub(crate) struct StepCompactionContext<'a> {
    pub(crate) adapter: &'a dyn ModelAdapter,
    pub(crate) model: &'a str,
    pub(crate) options: &'a ModelOptions,
    pub(crate) system: Option<&'a str>,
    pub(crate) thresholds: CompactionThresholds,
    pub(crate) retry_policy: RetryPolicy,
    pub(crate) cancellation: &'a CancellationToken,
    pub(crate) user_committed: bool,
    pub(crate) last_usage: Option<(TokenUsage, usize)>,
}

pub(crate) enum StepCompactionExit {
    Done(Vec<CompactionOutcome>),
    Cancelled,
    Failed(String),
}

pub(crate) struct ManualCompactionContext<'a> {
    pub(crate) adapter: &'a dyn ModelAdapter,
    pub(crate) system: Option<&'a str>,
    pub(crate) request: CompactRequest,
    pub(crate) retry_policy: RetryPolicy,
}

pub const COMPACTION_SUMMARY_PREFIX: &str = "<compaction_summary>\n";
const COMPACTION_SUMMARY_SUFFIX: &str = "\n</compaction_summary>";

const DEFAULT_OUTPUT_RESERVE: u64 = 16_384;
const MAX_OUTPUT_RESERVE: u64 = 32_768;
const MIN_PRUNE_HEADROOM: u64 = 8_000;
const MAX_PRUNE_HEADROOM: u64 = 128_000;
const MIN_SUMMARY_HEADROOM: u64 = 4_000;
const MAX_SUMMARY_HEADROOM: u64 = 64_000;
const MAX_TAIL_BUDGET: u64 = 20_000;

pub const DEFAULT_IMAGE_TOKENS: u64 = 1_200;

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
            .min(MAX_OUTPUT_RESERVE)
            .min(ctx / 4);
        let usable = ctx.saturating_sub(reserve).max(1);
        let summary_headroom = (usable.saturating_mul(15) / 100)
            .clamp(MIN_SUMMARY_HEADROOM.min(usable / 5), MAX_SUMMARY_HEADROOM);
        let prune_headroom = (usable.saturating_mul(30) / 100).clamp(
            MIN_PRUNE_HEADROOM.min(usable.saturating_mul(35) / 100),
            MAX_PRUNE_HEADROOM,
        );
        let summary_at = usable.saturating_sub(summary_headroom).max(1);
        let prune_at = usable
            .saturating_sub(prune_headroom)
            .max(1)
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
    Drop,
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
    if text.is_ascii() {
        return (text.len() as u64).div_ceil(4);
    }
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

pub fn estimate_message_tokens_with_image(
    message: &Message,
    image_cost: impl Fn(&ImageContent) -> u64,
) -> u64 {
    let content = match message {
        Message::System(system) => estimate_text_tokens(&system.text),
        Message::User(user) => user
            .content
            .iter()
            .map(|part| match part {
                UserContent::Text(TextContent { text }) => estimate_text_tokens(text),
                UserContent::Image(image) => image_cost(image),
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
            let image_tokens: u64 = result.images().map(&image_cost).sum();
            let text_tokens = match result.content.as_slice() {
                [ToolResultContent::Text(text)] => estimate_text_tokens(&text.text),
                _ => estimate_text_tokens(&result.text_body()),
            };
            estimate_text_tokens(&result.tool_name) + text_tokens + image_tokens + 6
        }
    };
    content + 4
}

pub fn estimate_message_tokens(message: &Message) -> u64 {
    estimate_message_tokens_with_image(message, |_| DEFAULT_IMAGE_TOKENS)
}

pub fn estimate_tokens(system: Option<&str>, messages: &[Message]) -> u64 {
    let base = system.map_or(0, |text| estimate_text_tokens(text) + 4);
    base + messages.iter().map(estimate_message_tokens).sum::<u64>()
}

pub(super) struct ContextEstimate {
    // A weak reference preserves allocation identity without forcing copies on append.
    messages: Weak<Vec<Message>>,
    model: String,
    options: ModelOptions,
    goal: Option<GoalState>,
    baseline: Option<(TokenUsage, usize)>,
    revision: u64,
    tokens: u64,
}

impl Core {
    pub fn estimated_context_tokens(&self, model: &str, options: &ModelOptions) -> u64 {
        let (session, baseline) = {
            let state = self.state.lock().expect("core state lock poisoned");
            (Arc::clone(&state.session), state.usage_baseline())
        };
        let messages = session.message_snapshot();
        if let Some((usage, covered)) = baseline
            && covered == messages.len()
        {
            return usage.input_tokens.saturating_add(usage.output_tokens);
        }
        let goal = session.goal();
        let revision = self.adapter.token_estimate_revision();
        if let Some(revision) = revision
            && let Some(cached) = self
                .context_estimate
                .lock()
                .expect("estimate lock poisoned")
                .as_ref()
            && cached.messages.as_ptr() == Arc::as_ptr(&messages)
            && cached.revision == revision
            && cached.baseline == baseline
            && cached.model == model
            && cached.options == *options
            && cached.goal == goal
        {
            return cached.tokens;
        }
        let system = goal::anchored_system(self.system.as_deref(), goal.as_ref());
        let tokens = estimate_context_tokens(
            self.adapter.as_ref(),
            model,
            options,
            system.as_deref(),
            &messages,
            baseline,
        );
        if let Some(revision) = revision
            && self.adapter.token_estimate_revision() == Some(revision)
        {
            *self
                .context_estimate
                .lock()
                .expect("estimate lock poisoned") = Some(ContextEstimate {
                messages: Arc::downgrade(&messages),
                model: model.to_owned(),
                options: options.clone(),
                goal,
                baseline,
                revision,
                tokens,
            });
        }
        tokens
    }
}

pub(crate) fn estimate_context_tokens(
    adapter: &dyn ModelAdapter,
    model: &str,
    options: &ModelOptions,
    system: Option<&str>,
    messages: &[Message],
    last_usage: Option<(TokenUsage, usize)>,
) -> u64 {
    if let Some((usage, covered)) = last_usage
        && covered <= messages.len()
    {
        messages[covered..]
            .iter()
            .map(|msg| adapter.estimate_message_tokens(model, options, msg))
            .fold(
                usage.input_tokens.saturating_add(usage.output_tokens),
                u64::saturating_add,
            )
    } else {
        adapter.estimate_tokens(model, options, system, messages)
    }
}

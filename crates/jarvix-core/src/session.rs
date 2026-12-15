use std::sync::Mutex;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::{
    CompactError, CompactRequest, CompactionConfig, CompactionOutcome, Message, ModelAdapter,
    ModelOptions, RetryPolicy, TokenUsage,
};

pub struct StepCompactionContext<'a> {
    pub adapter: &'a dyn ModelAdapter,
    pub model: &'a str,
    pub options: &'a ModelOptions,
    pub system: Option<&'a str>,
    pub config: CompactionConfig,
    pub retry_policy: RetryPolicy,
    pub cancellation: &'a CancellationToken,
    pub user_committed: bool,
    pub pending_messages: &'a [Message],
}

pub enum StepCompactionExit {
    Done(Vec<CompactionOutcome>),
    Cancelled,
    Failed(String),
}

pub struct ManualCompactionContext<'a> {
    pub adapter: &'a dyn ModelAdapter,
    pub system: Option<&'a str>,
    pub request: CompactRequest,
    pub retry_policy: RetryPolicy,
}

pub trait ConversationSession: Send + Sync {
    fn id(&self) -> Option<&str> {
        None
    }

    fn messages(&self) -> Vec<Message>;

    fn append(&self, messages: &[Message]);

    fn replace(&self, messages: Vec<Message>);

    fn rewind(&self, messages: Vec<Message>);

    fn record_usage(&self, usage: TokenUsage, unmeasured_tail: usize);

    fn last_usage(&self) -> Option<TokenUsage>;

    fn estimated_tokens(
        &self,
        adapter: &dyn ModelAdapter,
        model: &str,
        options: &ModelOptions,
        system: Option<&str>,
    ) -> u64;

    fn compact_for_step<'a>(
        &'a self,
        _ctx: StepCompactionContext<'a>,
    ) -> BoxFuture<'a, StepCompactionExit> {
        Box::pin(async { StepCompactionExit::Done(Vec::new()) })
    }

    fn compact_manual<'a>(
        &'a self,
        _ctx: ManualCompactionContext<'a>,
    ) -> BoxFuture<'a, Result<CompactionOutcome, CompactError>> {
        Box::pin(async { Err(CompactError::EmptyHistory) })
    }

    fn on_step_completed(&self, _summary: &str, _history_len: usize, _snapshot: Option<&str>) {}
}

#[derive(Default)]
struct MemorySessionState {
    messages: Vec<Message>,
    last_usage: Option<TokenUsage>,
    last_usage_history_len: usize,
}

#[derive(Default)]
pub(crate) struct MemorySession {
    state: Mutex<MemorySessionState>,
}

impl ConversationSession for MemorySession {
    fn messages(&self) -> Vec<Message> {
        self.state
            .lock()
            .expect("memory session lock poisoned")
            .messages
            .clone()
    }

    fn append(&self, messages: &[Message]) {
        if messages.is_empty() {
            return;
        }
        self.state
            .lock()
            .expect("memory session lock poisoned")
            .messages
            .extend_from_slice(messages);
    }

    fn replace(&self, messages: Vec<Message>) {
        let mut state = self.state.lock().expect("memory session lock poisoned");
        state.messages = messages;
        state.last_usage = None;
        state.last_usage_history_len = 0;
    }

    fn rewind(&self, messages: Vec<Message>) {
        self.replace(messages);
    }

    fn record_usage(&self, usage: TokenUsage, unmeasured_tail: usize) {
        let mut state = self.state.lock().expect("memory session lock poisoned");
        state.last_usage = Some(usage);
        state.last_usage_history_len = state.messages.len().saturating_sub(unmeasured_tail);
    }

    fn last_usage(&self) -> Option<TokenUsage> {
        self.state
            .lock()
            .expect("memory session lock poisoned")
            .last_usage
    }

    fn estimated_tokens(
        &self,
        adapter: &dyn ModelAdapter,
        model: &str,
        options: &ModelOptions,
        system: Option<&str>,
    ) -> u64 {
        let state = self.state.lock().expect("memory session lock poisoned");
        if let Some(usage) = state.last_usage {
            let extra: u64 = state
                .messages
                .get(state.last_usage_history_len..)
                .unwrap_or(&[])
                .iter()
                .map(|msg| adapter.estimate_message_tokens(model, options, msg))
                .sum();
            usage
                .input_tokens
                .saturating_add(usage.output_tokens)
                .saturating_add(extra)
        } else {
            adapter.estimate_tokens(model, options, system, &state.messages)
        }
    }
}

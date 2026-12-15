mod compact;
mod model;
mod retry;
mod tool;
mod turn;

use std::sync::{Arc, Mutex};

use thiserror::Error;
use tokio::{runtime::Handle, sync::broadcast};

pub use compact::{
    COMPACTION_SUMMARY_PREFIX, CompactError, CompactRequest, CompactionConfig, CompactionKind,
    CompactionOutcome, CompactionThresholds, DEFAULT_IMAGE_TOKENS, estimate_message_tokens,
    estimate_message_tokens_with_image, estimate_text_tokens, estimate_tokens,
    is_compaction_summary, prune_tool_outputs,
};
pub use model::{
    AssistantContent, AssistantMessage, ImageContent, Message, ModelAdapter, ModelError,
    ModelEvent, ModelOptions, ModelRequest, ModelStream, ReasoningEffort, SystemMessage,
    TextContent, ThinkingContent, TokenUsage, ToolCallContent, ToolResultContent,
    ToolResultMessage, UserContent, UserMessage,
};
pub use retry::{
    DEFAULT_BASE_DELAY, DEFAULT_MAX_DELAY, DEFAULT_MAX_RETRIES, DEFAULT_MAX_RETRY_AFTER,
    RetryPolicy,
};
pub use tool::{Tool, ToolContext, ToolDefinition, ToolExecution};
pub use turn::{TurnEvent, TurnEventKind, TurnExitReason, TurnId, TurnRequest};

use crate::{
    compact::{
        assemble_compacted_history, collect_pinned_systems, generate_summary, split_between_turns,
    },
    turn::{Turn, TurnRun},
};

const EVENT_CAPACITY: usize = 1024;
pub const TURN_CANCELLED_NOTICE: &str = "<turn_aborted>\nThe user interrupted and stopped the previous turn on purpose. Any aborted tools or commands may have partially executed, and background processes may still be running.\n</turn_aborted>";

#[derive(Debug, Error)]
pub enum TakeTurnError {
    #[error("prompt must contain text or images")]
    EmptyPrompt,
    #[error("model must contain text")]
    EmptyModel,
    #[error("current model does not support image inputs")]
    ImagesUnsupported,
    #[error("a turn is already running")]
    Busy,
    #[error("taking a turn requires a Tokio runtime")]
    NoRuntime,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InjectSystemError {
    #[error("system prompt must contain text")]
    EmptyPrompt,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SteerTurnError {
    #[error("prompt must contain text or images")]
    EmptyPrompt,
    #[error("current model does not support image inputs")]
    ImagesUnsupported,
    #[error("no matching turn is currently running")]
    NotRunning,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ReplaceHistoryError {
    #[error("a turn is already running")]
    Busy,
}

type StepSnapshotHook = Arc<dyn Fn() -> Option<String> + Send + Sync>;

pub struct Core {
    adapter: Arc<dyn ModelAdapter>,
    system: Option<String>,
    tools: Arc<Vec<Arc<dyn Tool>>>,
    step_hook: Option<StepSnapshotHook>,
    retry_policy: RetryPolicy,
    events: broadcast::Sender<TurnEvent>,
    state: Arc<Mutex<CoreState>>,
}

#[derive(Default)]
struct CoreState {
    history: Vec<Message>,
    pending_systems: Vec<SystemMessage>,
    pending_steers: Vec<UserMessage>,
    active_turn: Option<Arc<Turn>>,
    accepting_steers: bool,
    active_turn_supports_images: bool,
    compacting: bool,
    last_turn_id: u64,
    last_usage: Option<TokenUsage>,
    last_usage_history_len: usize,
}

struct CompactGuard {
    state: Arc<Mutex<CoreState>>,
}

impl Drop for CompactGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.compacting = false;
        }
    }
}

struct ActiveTurnGuard {
    state: Arc<Mutex<CoreState>>,
    turn: Option<Arc<Turn>>,
}

impl ActiveTurnGuard {
    fn disarm(&mut self) {
        self.turn = None;
    }
}

impl Drop for ActiveTurnGuard {
    fn drop(&mut self) {
        if let Some(turn) = self.turn.take() {
            if let Ok(mut state) = self.state.lock() {
                state.active_turn = None;
                state.accepting_steers = false;
                state.pending_steers.clear();
            }
            turn.finish(TurnExitReason::Failed("turn aborted unexpectedly".into()));
        }
    }
}

impl Core {
    pub fn new(adapter: impl ModelAdapter + 'static) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            adapter: Arc::new(adapter),
            system: None,
            tools: Arc::new(Vec::new()),
            step_hook: None,
            retry_policy: RetryPolicy::default(),
            events,
            state: Arc::default(),
        }
    }

    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        let system = system.into();
        self.system = (!system.trim().is_empty()).then_some(system);
        self
    }

    pub fn with_tool(mut self, tool: impl Tool + 'static) -> Self {
        Arc::make_mut(&mut self.tools).push(Arc::new(tool));
        self
    }

    pub fn with_tools(mut self, tools: impl IntoIterator<Item = Arc<dyn Tool>>) -> Self {
        Arc::make_mut(&mut self.tools).extend(tools);
        self
    }

    pub fn with_history(self, history: Vec<Message>) -> Self {
        self.state.lock().expect("core state lock poisoned").history = history;
        self
    }

    pub fn with_step_hook(
        mut self,
        hook: impl Fn() -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.step_hook = Some(Arc::new(hook));
        self
    }

    pub fn with_retry_policy(mut self, retry_policy: RetryPolicy) -> Self {
        self.retry_policy = retry_policy;
        self
    }

    pub fn history(&self) -> Vec<Message> {
        self.state
            .lock()
            .expect("core state lock poisoned")
            .history
            .clone()
    }

    pub fn replace_history(&self, history: Vec<Message>) -> Result<(), ReplaceHistoryError> {
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() || state.compacting {
            return Err(ReplaceHistoryError::Busy);
        }
        state.history = history;
        state.pending_systems.clear();
        state.last_usage = None;
        state.last_usage_history_len = 0;
        Ok(())
    }

    pub fn last_usage(&self) -> Option<TokenUsage> {
        self.state
            .lock()
            .expect("core state lock poisoned")
            .last_usage
    }

    pub fn estimated_context_tokens(&self, model: &str, options: &ModelOptions) -> u64 {
        let state = self.state.lock().expect("core state lock poisoned");
        known_tokens(
            self.adapter.as_ref(),
            model,
            options,
            &state,
            self.system.as_deref(),
        )
    }

    pub async fn compact(
        &self,
        request: CompactRequest,
    ) -> Result<CompactionOutcome, CompactError> {
        let (snapshot, before_tokens) = self.begin_compact(&request)?;
        let _guard = CompactGuard {
            state: Arc::clone(&self.state),
        };
        run_compact_inner(
            self.adapter.as_ref(),
            self.system.as_deref(),
            &self.state,
            request,
            snapshot,
            before_tokens,
            self.retry_policy,
        )
        .await
    }

    pub fn spawn_compact(
        &self,
        request: CompactRequest,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<CompactionOutcome, CompactError>>, CompactError>
    {
        let runtime = Handle::try_current().map_err(|_| CompactError::NoRuntime)?;
        let (snapshot, before_tokens) = self.begin_compact(&request)?;
        let adapter = Arc::clone(&self.adapter);
        let system = self.system.clone();
        let state = Arc::clone(&self.state);
        let retry_policy = self.retry_policy;
        let (tx, rx) = tokio::sync::oneshot::channel();
        runtime.spawn(async move {
            let _guard = CompactGuard {
                state: Arc::clone(&state),
            };
            let result = run_compact_inner(
                adapter.as_ref(),
                system.as_deref(),
                &state,
                request,
                snapshot,
                before_tokens,
                retry_policy,
            )
            .await;
            let _ = tx.send(result);
        });
        Ok(rx)
    }

    fn begin_compact(&self, request: &CompactRequest) -> Result<(Vec<Message>, u64), CompactError> {
        if request.model.trim().is_empty() {
            return Err(CompactError::EmptyModel);
        }
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() || state.compacting {
            return Err(CompactError::Busy);
        }
        if !state
            .history
            .iter()
            .any(|message| matches!(message, Message::User(_)))
        {
            return Err(CompactError::EmptyHistory);
        }
        state.compacting = true;
        let tokens = known_tokens(
            self.adapter.as_ref(),
            request.model.trim(),
            &request.options,
            &state,
            self.system.as_deref(),
        );
        Ok((state.history.clone(), tokens))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TurnEvent> {
        self.events.subscribe()
    }

    pub fn inject_system(&self, prompt: impl Into<String>) -> Result<(), InjectSystemError> {
        let prompt = prompt.into();
        if prompt.trim().is_empty() {
            return Err(InjectSystemError::EmptyPrompt);
        }
        let message = SystemMessage::text(prompt);
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() {
            state.pending_systems.push(message);
        } else {
            state.history.push(Message::System(message));
        }
        Ok(())
    }

    pub fn take_turn(&self, request: TurnRequest) -> Result<TurnId, TakeTurnError> {
        let (user_content, has_text, has_images) = if request.content.is_empty() {
            let has_text = !request.prompt.trim().is_empty();
            (
                vec![UserContent::Text(TextContent {
                    text: request.prompt,
                })],
                has_text,
                false,
            )
        } else {
            let has_text = request.content.iter().any(|part| {
                matches!(part, UserContent::Text(TextContent { text }) if !text.trim().is_empty())
            });
            let has_images = request
                .content
                .iter()
                .any(|part| matches!(part, UserContent::Image(_)));
            (request.content, has_text, has_images)
        };
        if !has_text && !has_images {
            return Err(TakeTurnError::EmptyPrompt);
        }
        if request.model.trim().is_empty() {
            return Err(TakeTurnError::EmptyModel);
        }
        if has_images && !request.options.supports_images {
            return Err(TakeTurnError::ImagesUnsupported);
        }

        let runtime = Handle::try_current().map_err(|_| TakeTurnError::NoRuntime)?;
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() || state.compacting {
            return Err(TakeTurnError::Busy);
        }

        let known_tokens_before_turn = state.last_usage.map(|usage| {
            let extra: u64 = state
                .history
                .get(state.last_usage_history_len..)
                .unwrap_or(&[])
                .iter()
                .map(|msg| {
                    self.adapter
                        .estimate_message_tokens(&request.model, &request.options, msg)
                })
                .sum();
            usage
                .input_tokens
                .saturating_add(usage.output_tokens)
                .saturating_add(extra)
        });
        let user_message = Message::User(UserMessage {
            content: user_content,
        });
        let turn_supports_images = request.options.supports_images;
        let turn_run = TurnRun {
            model: request.model,
            options: request.options,
            compaction: request.compaction,
            retry_policy: self.retry_policy,
            known_tokens_before_turn,
            system: self.system.clone(),
            history: state.history.clone(),
            user_message: user_message.clone(),
        };

        state.last_turn_id += 1;
        let id = TurnId(state.last_turn_id);
        let turn = Arc::new(Turn::new(id, self.events.clone()));
        state.active_turn = Some(Arc::clone(&turn));
        state.accepting_steers = true;
        state.active_turn_supports_images = turn_supports_images;
        state.pending_steers.clear();
        turn.start();
        drop(state);

        let adapter = Arc::clone(&self.adapter);
        let tools = Arc::clone(&self.tools);
        let step_hook = self.step_hook.clone();
        let state = Arc::clone(&self.state);
        runtime.spawn(async move {
            let mut turn_guard = ActiveTurnGuard {
                state: Arc::clone(&state),
                turn: Some(Arc::clone(&turn)),
            };
            let drain_state = Arc::clone(&state);
            let steer_state = Arc::clone(&state);
            let step_state = Arc::clone(&state);
            let outcome = turn
                .run(
                    adapter.as_ref(),
                    &tools,
                    turn_run,
                    move || {
                        let mut state = drain_state.lock().expect("core state lock poisoned");
                        std::mem::take(&mut state.pending_systems)
                    },
                    move |close_if_empty| {
                        let mut state = steer_state.lock().expect("core state lock poisoned");
                        if state.pending_steers.is_empty() {
                            if close_if_empty {
                                state.accepting_steers = false;
                            }
                            Vec::new()
                        } else {
                            std::mem::take(&mut state.pending_steers)
                        }
                    },
                    move |prior, committed, usage| {
                        let mut next_history = Vec::with_capacity(prior.len() + committed.len());
                        next_history.extend(prior.iter().cloned());
                        next_history.extend(committed.iter().cloned());
                        let mut state = step_state.lock().expect("core state lock poisoned");
                        state.history = next_history;
                        if let Some(usage) = usage {
                            state.last_usage = Some(usage);
                            state.last_usage_history_len = state.history.len();
                        }
                    },
                    step_hook,
                )
                .await;
            let mut state = state.lock().expect("core state lock poisoned");
            if let Some(base) = outcome.base_history {
                state.history = base;
            }
            if outcome.history_replaced {
                state.last_usage = None;
                state.last_usage_history_len = 0;
            }
            let new_messages = outcome.committed;
            let reason = if turn.is_cancelled() {
                TurnExitReason::Cancelled
            } else {
                outcome.reason
            };
            if reason == TurnExitReason::Completed {
                state.history.extend(new_messages);
            } else {
                let keep = match new_messages.last() {
                    Some(Message::Assistant(assistant)) if !assistant.has_tool_calls() => {
                        new_messages.len() - 1
                    }
                    _ => new_messages.len(),
                };
                let kept = &new_messages[..keep];
                if reason == TurnExitReason::Cancelled {
                    if outcome.user_in_base
                        || kept
                            .iter()
                            .any(|message| matches!(message, Message::User(_)))
                    {
                        state.history.extend_from_slice(kept);
                    } else {
                        state.history.push(user_message);
                        state.history.extend(
                            kept.iter()
                                .filter(|message| matches!(message, Message::System(_)))
                                .cloned(),
                        );
                    }
                } else if kept
                    .iter()
                    .any(|message| matches!(message, Message::Assistant(_)))
                {
                    state.history.extend_from_slice(kept);
                } else {
                    state.history.extend(
                        kept.iter()
                            .filter(|message| matches!(message, Message::System(_)))
                            .cloned(),
                    );
                }
            }
            let pending = std::mem::take(&mut state.pending_systems);
            for system in pending {
                state.history.push(Message::System(system));
            }
            if reason == TurnExitReason::Cancelled {
                state
                    .history
                    .push(Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)));
            }
            if let Some(usage) = outcome.last_usage {
                state.last_usage = Some(usage);
                state.last_usage_history_len = state.history.len();
            }
            state.active_turn = None;
            state.accepting_steers = false;
            state.pending_steers.clear();
            turn_guard.disarm();
            turn.finish(reason);
        });

        Ok(id)
    }

    pub fn steer_turn(&self, id: TurnId, message: UserMessage) -> Result<(), SteerTurnError> {
        let has_text = message.content.iter().any(|part| {
            matches!(part, UserContent::Text(TextContent { text }) if !text.trim().is_empty())
        });
        let has_images = message.has_images();
        if !has_text && !has_images {
            return Err(SteerTurnError::EmptyPrompt);
        }
        let mut state = self.state.lock().expect("core state lock poisoned");
        if !state.accepting_steers || !state.active_turn.as_ref().is_some_and(|turn| turn.id == id)
        {
            return Err(SteerTurnError::NotRunning);
        }
        if has_images && !state.active_turn_supports_images {
            return Err(SteerTurnError::ImagesUnsupported);
        }
        state.pending_steers.push(message);
        Ok(())
    }

    pub fn cancel_turn(&self, id: TurnId) -> bool {
        let state = self.state.lock().expect("core state lock poisoned");
        let Some(turn) = state.active_turn.as_ref().filter(|turn| turn.id == id) else {
            return false;
        };
        turn.cancel();
        true
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Ok(state) = self.state.lock()
            && let Some(turn) = &state.active_turn
        {
            turn.cancel();
        }
    }
}

fn known_tokens(
    adapter: &dyn ModelAdapter,
    model: &str,
    options: &ModelOptions,
    state: &CoreState,
    system: Option<&str>,
) -> u64 {
    if let Some(usage) = state.last_usage {
        let extra: u64 = state
            .history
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
        adapter.estimate_tokens(model, options, system, &state.history)
    }
}

async fn run_compact_inner(
    adapter: &dyn ModelAdapter,
    system: Option<&str>,
    state: &Arc<Mutex<CoreState>>,
    request: CompactRequest,
    snapshot: Vec<Message>,
    before_tokens: u64,
    retry_policy: RetryPolicy,
) -> Result<CompactionOutcome, CompactError> {
    let model = request.model.trim();
    let tail_budget = request.config.manual_tail_budget();
    let split = split_between_turns(&snapshot, tail_budget, &|msg| {
        adapter.estimate_message_tokens(model, &request.options, msg)
    });
    if split.to_summarize.is_empty() {
        return Err(CompactError::EmptyHistory);
    }
    let preserved = if request.preserved_systems.is_empty() {
        collect_pinned_systems(&snapshot)
    } else {
        request.preserved_systems
    };
    let summary = generate_summary(
        adapter,
        model,
        &request.options,
        &split.to_summarize,
        request.focus.as_deref(),
        request.config.thresholds().map(|t| t.usable),
        retry_policy,
        None,
    )
    .await
    .map_err(CompactError::Model)?;

    let mut compacted = assemble_compacted_history(preserved, &summary, split.tail);
    let after_tokens = adapter.estimate_tokens(model, &request.options, system, &compacted);
    let mut guard = state.lock().expect("core state lock poisoned");
    let pending = std::mem::take(&mut guard.pending_systems);
    for pending_sys in pending {
        compacted.push(Message::System(pending_sys));
    }
    guard.history = compacted;
    guard.last_usage = None;
    guard.last_usage_history_len = 0;

    Ok(CompactionOutcome {
        kind: CompactionKind::Summary,
        before_tokens,
        after_tokens,
    })
}

#[cfg(test)]
mod tests;

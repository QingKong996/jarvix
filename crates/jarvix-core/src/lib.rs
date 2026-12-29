mod agent;
pub use agent::{AgentLifecycle, AgentRunner, TitleAgent, TitleContext, review_shell};
pub mod agents;
mod compact;
mod goal;
pub use goal::{GoalDecision, GoalReview, GoalVerdict, goal_prompt};
mod model;
mod retry;
mod session;
pub mod subagent;
mod text;
pub use text::truncate_middle_out;
mod tool;
mod turn;

use std::sync::{Arc, Mutex};

use thiserror::Error;
use tokio::{runtime::Handle, sync::broadcast};

pub use compact::{
    COMPACTION_SUMMARY_PREFIX, CompactError, CompactRequest, CompactionConfig, CompactionKind,
    CompactionOutcome, CompactionThresholds, DEFAULT_IMAGE_TOKENS, estimate_message_tokens,
    estimate_message_tokens_with_image, estimate_text_tokens, estimate_tokens,
    format_compaction_summary, is_compaction_summary, prune_tool_outputs,
};
pub use model::{
    AssistantContent, AssistantMessage, ImageContent, JsonSchema, Message, ModelAdapter,
    ModelError, ModelEvent, ModelOptions, ModelRequest, ModelStream, ReasoningEffort,
    SystemMessage, TextContent, ThinkingContent, TokenUsage, ToolCallContent, ToolResultContent,
    ToolResultMessage, UserContent, UserMessage,
};
pub use retry::{
    DEFAULT_BASE_DELAY, DEFAULT_MAX_DELAY, DEFAULT_MAX_RETRIES, DEFAULT_MAX_RETRY_AFTER,
    RetryPolicy,
};
mod project;
pub use project::*;
pub use session::{ConversationSession, GoalState, GoalStatus, SubagentSessionMeta};
pub use tool::{Tool, ToolContext, ToolDefinition, ToolExecution, ask_user};
pub use turn::{TurnEvent, TurnEventKind, TurnExitReason, TurnId, TurnRequest};

use crate::{
    compact::{
        ManualCompactionContext, estimate_context_tokens_with_pending, run_manual_compaction,
    },
    session::MemorySession,
    turn::{ToolPolicy, Turn, TurnRun},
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
pub enum DeliverWakeupError {
    #[error("prompt must contain text or images")]
    EmptyPrompt,
    #[error("current model does not support image inputs")]
    ImagesUnsupported,
    #[error("no turn is currently running")]
    NotRunning,
    #[error("active turn is finishing")]
    TurnClosing,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ReplaceHistoryError {
    #[error("a turn is already running")]
    Busy,
}

type StepSnapshotHook = Arc<dyn Fn() -> Option<StepSnapshot> + Send + Sync>;

#[derive(Clone)]
struct EventSender {
    broadcast: broadcast::Sender<TurnEvent>,
    observer: Option<Arc<dyn Fn(TurnEvent) + Send + Sync>>,
}

impl EventSender {
    fn send(&self, event: TurnEvent) {
        if let Some(observer) = &self.observer {
            if self.broadcast.receiver_count() > 0 {
                let _ = self.broadcast.send(event.clone());
            }
            observer(event);
        } else {
            let _ = self.broadcast.send(event);
        }
    }
}

pub struct Core {
    adapter: Arc<dyn ModelAdapter>,
    system: Option<String>,
    tools: Arc<Vec<Arc<dyn Tool>>>,
    tool_policy: ToolPolicy,
    step_hook: Option<StepSnapshotHook>,
    retry_policy: RetryPolicy,
    events: EventSender,
    state: Arc<Mutex<CoreState>>,
}

pub(crate) struct CoreState {
    session: Arc<dyn ConversationSession>,
    last_usage: Option<TokenUsage>,
    last_usage_history_len: usize,
    pending_systems: Vec<SystemMessage>,
    pending_steers: Vec<UserMessage>,
    pending_wakeups: Vec<UserMessage>,
    active_turn: Option<Arc<Turn>>,
    accepting_steers: bool,
    active_turn_supports_images: bool,
    compacting: bool,
    last_turn_id: u64,
    goal: goal::GoalRun,
}

impl CoreState {
    pub(crate) fn drain_pending_systems(&mut self) -> Vec<SystemMessage> {
        std::mem::take(&mut self.pending_systems)
    }

    pub(crate) fn drain_pending_steers_and_wakeups(
        &mut self,
        close_if_empty: bool,
    ) -> (Vec<UserMessage>, Vec<UserMessage>) {
        if self.pending_steers.is_empty() && self.pending_wakeups.is_empty() {
            if close_if_empty {
                self.accepting_steers = false;
            }
            (Vec::new(), Vec::new())
        } else {
            (
                std::mem::take(&mut self.pending_steers),
                std::mem::take(&mut self.pending_wakeups),
            )
        }
    }

    pub(crate) fn usage_baseline(&self) -> Option<(TokenUsage, usize)> {
        self.last_usage
            .map(|usage| (usage, self.last_usage_history_len))
    }

    pub(crate) fn record_usage(
        &mut self,
        usage: TokenUsage,
        history_len: usize,
        unmeasured_tail: usize,
    ) {
        self.last_usage = Some(usage);
        self.last_usage_history_len = history_len.saturating_sub(unmeasured_tail);
    }

    pub(crate) fn clear_usage(&mut self) {
        self.last_usage = None;
        self.last_usage_history_len = 0;
    }
}

impl Default for CoreState {
    fn default() -> Self {
        Self {
            session: Arc::new(MemorySession::default()),
            last_usage: None,
            last_usage_history_len: 0,
            pending_systems: Vec::new(),
            pending_steers: Vec::new(),
            pending_wakeups: Vec::new(),
            active_turn: None,
            accepting_steers: false,
            active_turn_supports_images: false,
            compacting: false,
            last_turn_id: 0,
            goal: goal::GoalRun::default(),
        }
    }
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
                state.pending_wakeups.clear();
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
            tool_policy: ToolPolicy::AllowAll,
            step_hook: None,
            retry_policy: RetryPolicy::default(),
            events: EventSender {
                broadcast: events,
                observer: None,
            },
            state: Arc::default(),
        }
    }

    pub fn without_tool_execution(mut self) -> Self {
        self.tool_policy = ToolPolicy::IgnoreCalls;
        self
    }

    fn reject_tool_calls(mut self) -> Self {
        self.tool_policy = ToolPolicy::RejectCalls;
        self
    }

    pub fn fork_without_tool_execution<S: ConversationSession + 'static>(
        &self,
        session: Arc<S>,
    ) -> Self {
        self.fork_with_tool_allowlist(session, &[], "")
    }

    pub fn fork_with_tool_allowlist<S: ConversationSession + 'static>(
        &self,
        session: Arc<S>,
        names: &'static [&'static str],
        error: &'static str,
    ) -> Self {
        let mut fork = Core::new(Arc::clone(&self.adapter))
            .with_retry_policy(self.retry_policy)
            .with_session(session);
        fork.tool_policy = if names.is_empty() {
            ToolPolicy::IgnoreCalls
        } else {
            ToolPolicy::AllowOnly { names, error }
        };
        fork.system.clone_from(&self.system);
        fork.tools = Arc::clone(&self.tools);
        fork
    }

    pub fn fork_without_tool_execution_history(&self, history: Vec<Message>) -> Self {
        let id = self.current_session().id().map(str::to_owned);
        self.fork_without_tool_execution(Arc::new(MemorySession::with_id(id, history)))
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
        let session = {
            let mut state = self.state.lock().expect("core state lock poisoned");
            state.clear_usage();
            Arc::clone(&state.session)
        };
        session.replace(history);
        self
    }

    pub fn with_session<S: ConversationSession + 'static>(self, session: Arc<S>) -> Self {
        self.with_shared_session(session)
    }

    fn with_shared_session(self, session: Arc<dyn ConversationSession>) -> Self {
        let mut state = self.state.lock().expect("core state lock poisoned");
        state.session = session;
        state.clear_usage();
        drop(state);
        self
    }

    pub fn with_step_hook(
        mut self,
        hook: impl Fn() -> Option<StepSnapshot> + Send + Sync + 'static,
    ) -> Self {
        self.step_hook = Some(Arc::new(hook));
        self
    }

    pub fn with_retry_policy(mut self, retry_policy: RetryPolicy) -> Self {
        self.retry_policy = retry_policy;
        self
    }

    fn current_session(&self) -> Arc<dyn ConversationSession> {
        Arc::clone(&self.state.lock().expect("core state lock poisoned").session)
    }

    pub fn history(&self) -> Vec<Message> {
        self.current_session().messages()
    }

    pub fn replace_history(&self, history: Vec<Message>) -> Result<(), ReplaceHistoryError> {
        let session = {
            let mut state = self.state.lock().expect("core state lock poisoned");
            if state.active_turn.is_some() || state.compacting {
                return Err(ReplaceHistoryError::Busy);
            }
            state.pending_systems.clear();
            state.clear_usage();
            Arc::clone(&state.session)
        };
        session.replace(history);
        Ok(())
    }

    pub fn set_session<S: ConversationSession + 'static>(
        &self,
        session: Arc<S>,
    ) -> Result<(), ReplaceHistoryError> {
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() || state.compacting {
            return Err(ReplaceHistoryError::Busy);
        }
        state.goal = goal::GoalRun::default();
        state.session = session;
        state.pending_systems.clear();
        state.clear_usage();
        Ok(())
    }

    pub fn rewind_history(
        &self,
        mut history: Vec<Message>,
        notice: Option<String>,
    ) -> Result<Vec<Message>, ReplaceHistoryError> {
        if let Some(text) = notice
            && !text.trim().is_empty()
        {
            history.push(Message::System(SystemMessage::text(text)));
        }
        let session = {
            let mut state = self.state.lock().expect("core state lock poisoned");
            if state.active_turn.is_some() || state.compacting {
                return Err(ReplaceHistoryError::Busy);
            }
            state.pending_systems.clear();
            state.clear_usage();
            Arc::clone(&state.session)
        };
        session.replace(history.clone());
        Ok(history)
    }

    pub fn last_usage(&self) -> Option<TokenUsage> {
        self.state
            .lock()
            .expect("core state lock poisoned")
            .last_usage
    }

    pub fn estimated_context_tokens(&self, model: &str, options: &ModelOptions) -> u64 {
        let (session, baseline) = {
            let state = self.state.lock().expect("core state lock poisoned");
            (Arc::clone(&state.session), state.usage_baseline())
        };
        let messages = session.messages();
        estimate_context_tokens_with_pending(
            self.adapter.as_ref(),
            model,
            options,
            goal::anchored_system(self.system.as_deref(), session.goal()).as_deref(),
            &messages,
            baseline,
            &[],
        )
    }

    pub async fn compact(
        &self,
        mut request: CompactRequest,
    ) -> Result<CompactionOutcome, CompactError> {
        let session = self.begin_compact(&mut request)?;
        let _guard = CompactGuard {
            state: Arc::clone(&self.state),
        };
        run_compact_inner(
            self.adapter.as_ref(),
            self.system.as_deref(),
            &self.state,
            session.as_ref(),
            request,
            self.retry_policy,
        )
        .await
    }

    pub fn spawn_compact(
        &self,
        mut request: CompactRequest,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<CompactionOutcome, CompactError>>, CompactError>
    {
        let runtime = Handle::try_current().map_err(|_| CompactError::NoRuntime)?;
        let session = self.begin_compact(&mut request)?;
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
                session.as_ref(),
                request,
                retry_policy,
            )
            .await;
            let _ = tx.send(result);
        });
        Ok(rx)
    }

    fn begin_compact(
        &self,
        request: &mut CompactRequest,
    ) -> Result<Arc<dyn ConversationSession>, CompactError> {
        if request.model.trim().is_empty() {
            return Err(CompactError::EmptyModel);
        }
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() || state.compacting {
            return Err(CompactError::Busy);
        }
        let session = Arc::clone(&state.session);
        if !session
            .messages()
            .iter()
            .any(|message| matches!(message, Message::User(_)))
        {
            return Err(CompactError::EmptyHistory);
        }
        if request.options.prompt_cache_key.is_none()
            && let Some(id) = session.id()
        {
            request.options.prompt_cache_key = Some(id.to_owned());
        }
        state.compacting = true;
        Ok(session)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TurnEvent> {
        self.events.broadcast.subscribe()
    }

    pub fn inject_system(&self, prompt: impl Into<String>) -> Result<(), InjectSystemError> {
        let prompt = prompt.into();
        if prompt.trim().is_empty() {
            return Err(InjectSystemError::EmptyPrompt);
        }
        let message = SystemMessage::text(prompt);
        let session = {
            let mut state = self.state.lock().expect("core state lock poisoned");
            if state.active_turn.is_some() || state.compacting {
                state.pending_systems.push(message);
                return Ok(());
            }
            Arc::clone(&state.session)
        };
        session.append(&[Message::System(message)]);
        Ok(())
    }

    pub fn take_turn(&self, request: TurnRequest) -> Result<TurnId, TakeTurnError> {
        self.start_turn(request, self.events.clone())
    }

    pub fn take_turn_observed(
        &self,
        request: TurnRequest,
        observer: impl Fn(TurnEvent) + Send + Sync + 'static,
    ) -> Result<TurnId, TakeTurnError> {
        let mut events = self.events.clone();
        events.observer = Some(Arc::new(observer));
        self.start_turn(request, events)
    }

    fn start_turn(
        &self,
        request: TurnRequest,
        events: EventSender,
    ) -> Result<TurnId, TakeTurnError> {
        request.validate()?;
        let user_content = if request.content.is_empty() {
            vec![UserContent::Text(TextContent {
                text: request.prompt,
            })]
        } else {
            request.content
        };

        let runtime = Handle::try_current().map_err(|_| TakeTurnError::NoRuntime)?;
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() || state.compacting {
            return Err(TakeTurnError::Busy);
        }

        let session = Arc::clone(&state.session);
        let mut options = request.options;
        if options.prompt_cache_key.is_none()
            && let Some(id) = session.id()
        {
            options.prompt_cache_key = Some(id.to_owned());
        }
        let user_message = Message::User(UserMessage {
            content: user_content,
        });
        let turn_supports_images = options.supports_images;
        let turn_run = TurnRun {
            model: request.model,
            options,
            compaction: request.compaction,
            retry_policy: self.retry_policy,
            system: self.system.clone(),
            user_message: user_message.clone(),
            max_steps: request.max_steps,
            tool_policy: self.tool_policy,
        };

        state.goal.end_review();
        state.last_turn_id += 1;
        let id = TurnId(state.last_turn_id);
        let turn = Arc::new(Turn::new(id, events));
        state.active_turn = Some(Arc::clone(&turn));
        state.accepting_steers = true;
        state.active_turn_supports_images = turn_supports_images;
        state.pending_steers.clear();
        state.pending_wakeups.clear();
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
            let outcome = turn
                .run(
                    adapter.as_ref(),
                    &tools,
                    session.as_ref(),
                    &state,
                    turn_run,
                    step_hook,
                )
                .await;

            let reason = if turn.is_cancelled() {
                TurnExitReason::Cancelled
            } else {
                outcome.reason
            };
            let mut trailing = Vec::new();
            if reason == TurnExitReason::Cancelled && !outcome.user_committed {
                trailing.push(user_message);
            }
            trailing.extend(outcome.unrecorded_systems);
            {
                let mut state = state.lock().expect("core state lock poisoned");
                state.accepting_steers = false;
                state.pending_steers.clear();
                state.pending_wakeups.clear();
                trailing.extend(
                    std::mem::take(&mut state.pending_systems)
                        .into_iter()
                        .map(Message::System),
                );
            }
            if reason == TurnExitReason::Cancelled {
                trailing.push(Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)));
            }
            if !trailing.is_empty() {
                session.append(&trailing);
            }
            loop {
                let extra: Vec<Message> = {
                    let mut state = state.lock().expect("core state lock poisoned");
                    let next = std::mem::take(&mut state.pending_systems);
                    if next.is_empty() {
                        state.active_turn = None;
                        if reason == TurnExitReason::Completed
                            && session
                                .goal()
                                .is_some_and(|goal| goal.status == GoalStatus::Active)
                        {
                            state.goal.completed = Some(turn.cancellation.clone());
                        }
                        turn_guard.disarm();
                        break;
                    }
                    next.into_iter().map(Message::System).collect()
                };
                session.append(&extra);
            }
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

    pub fn deliver_wakeup(&self, message: UserMessage) -> Result<(), DeliverWakeupError> {
        let has_text = message.content.iter().any(|part| {
            matches!(part, UserContent::Text(TextContent { text }) if !text.trim().is_empty())
        });
        let has_images = message.has_images();
        if !has_text && !has_images {
            return Err(DeliverWakeupError::EmptyPrompt);
        }
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_none() {
            return Err(DeliverWakeupError::NotRunning);
        }
        if !state.accepting_steers {
            return Err(DeliverWakeupError::TurnClosing);
        }
        if has_images && !state.active_turn_supports_images {
            return Err(DeliverWakeupError::ImagesUnsupported);
        }
        state.pending_wakeups.push(message);
        Ok(())
    }

    pub fn cancel_turn(&self, id: TurnId) -> bool {
        let mut state = self.state.lock().expect("core state lock poisoned");
        state.last_turn_id == id.0 && state.cancel()
    }

    pub fn cancel_active_turn(&self) -> bool {
        self.state
            .lock()
            .expect("core state lock poisoned")
            .cancel()
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.cancel();
        }
    }
}

async fn run_compact_inner(
    adapter: &dyn ModelAdapter,
    system: Option<&str>,
    state: &Arc<Mutex<CoreState>>,
    session: &dyn ConversationSession,
    request: CompactRequest,
    retry_policy: RetryPolicy,
) -> Result<CompactionOutcome, CompactError> {
    let snapshot = session.messages();
    let baseline = state
        .lock()
        .expect("core state lock poisoned")
        .usage_baseline();
    let before_tokens = estimate_context_tokens_with_pending(
        adapter,
        request.model.trim(),
        &request.options,
        system,
        &snapshot,
        baseline,
        &[],
    );
    let (compacted, outcome) = run_manual_compaction(
        snapshot,
        before_tokens,
        ManualCompactionContext {
            adapter,
            system,
            request,
            retry_policy,
        },
    )
    .await?;
    session.replace(compacted);
    let trailing: Vec<Message> = {
        let mut guard = state.lock().expect("core state lock poisoned");
        guard.clear_usage();
        std::mem::take(&mut guard.pending_systems)
            .into_iter()
            .map(Message::System)
            .collect()
    };
    if !trailing.is_empty() {
        session.append(&trailing);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests;

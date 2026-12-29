use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{EventSender, TakeTurnError};
use futures_util::future::join_all;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    CoreState,
    compact::{
        CompactionConfig, CompactionOutcome, StepCompactionContext, StepCompactionExit,
        estimate_context_tokens_with_pending, run_step_compaction,
    },
    model::{
        ImageContent, Message, ModelAdapter, ModelOptions, ModelRequest, TokenUsage,
        ToolCallContent, ToolResultMessage, UserContent, UserMessage,
    },
    retry::{RetryPolicy, stream_step_with_retry},
    session::ConversationSession,
    tool::{Tool, ToolContext, ToolDefinition, ToolExecution},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnId(pub(crate) u64);

impl std::fmt::Display for TurnId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Default)]
pub struct TurnRequest {
    pub model: String,
    pub prompt: String,
    pub content: Vec<UserContent>,
    pub options: ModelOptions,
    pub max_steps: Option<usize>,
    pub compaction: Option<CompactionConfig>,
}

impl TurnRequest {
    pub fn new(model: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            prompt: prompt.into(),
            content: Vec::new(),
            options: ModelOptions::default(),
            max_steps: None,
            compaction: None,
        }
    }

    pub fn validate(&self) -> Result<(), TakeTurnError> {
        let has_text = if self.content.is_empty() {
            !self.prompt.trim().is_empty()
        } else {
            self.content
                .iter()
                .any(|part| matches!(part, UserContent::Text(text) if !text.text.trim().is_empty()))
        };
        let has_images = self
            .content
            .iter()
            .any(|part| matches!(part, UserContent::Image(_)));
        if !has_text && !has_images {
            return Err(TakeTurnError::EmptyPrompt);
        }
        if self.model.trim().is_empty() {
            return Err(TakeTurnError::EmptyModel);
        }
        if has_images && !self.options.supports_images {
            return Err(TakeTurnError::ImagesUnsupported);
        }
        Ok(())
    }

    pub fn with_content(mut self, content: Vec<UserContent>) -> Self {
        self.content = content;
        self
    }

    pub fn with_images(mut self, images: Vec<ImageContent>) -> Self {
        if images.is_empty() {
            return self;
        }
        let mut content = Vec::with_capacity(images.len() + 1);
        if !self.prompt.trim().is_empty() {
            content.push(UserContent::Text(crate::TextContent {
                text: self.prompt.clone(),
            }));
        }
        content.extend(images.into_iter().map(UserContent::Image));
        self.content = content;
        self
    }

    pub fn with_options(mut self, options: ModelOptions) -> Self {
        self.options = options;
        self
    }

    pub fn with_max_steps(mut self, limit: usize) -> Self {
        self.max_steps = Some(limit);
        self
    }

    pub fn with_compaction(mut self, compaction: CompactionConfig) -> Self {
        self.compaction = Some(compaction);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnExitReason {
    Completed,
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnEventKind {
    Started,
    ThinkingDelta(String),
    TextDelta(String),
    AskUserChanged(Option<crate::ask_user::Prompt>),
    ToolCallStarted {
        call_id: String,
        name: String,
        arguments: Value,
    },
    ToolCallOutput {
        call_id: String,
        delta: String,
    },
    ToolCallFinished {
        call_id: String,
        summary: String,
        is_error: bool,
    },
    StepCompleted {
        summary: String,
        history_len: usize,
        snapshot: Option<String>,
    },
    Usage(TokenUsage),
    Compacted(CompactionOutcome),
    Retrying {
        attempt: u32,
        max_attempts: u32,
        delay: Duration,
        reason: String,
    },
    UserSteered(UserMessage),
    WakeupDelivered(UserMessage),
    Exited(TurnExitReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEvent {
    pub turn_id: TurnId,
    pub kind: TurnEventKind,
}

#[derive(Clone, Copy)]
pub(crate) enum ToolPolicy {
    AllowAll,
    AllowOnly {
        names: &'static [&'static str],
        error: &'static str,
    },
    IgnoreCalls,
    RejectCalls,
}

pub(crate) struct TurnRun {
    pub(crate) model: String,
    pub(crate) options: ModelOptions,
    pub(crate) compaction: Option<CompactionConfig>,
    pub(crate) retry_policy: RetryPolicy,
    pub(crate) system: Option<String>,
    pub(crate) user_message: Message,
    pub(crate) max_steps: Option<usize>,
    pub(crate) tool_policy: ToolPolicy,
}

pub(crate) struct TurnOutcome {
    pub(crate) reason: TurnExitReason,
    pub(crate) user_committed: bool,
    pub(crate) unrecorded_systems: Vec<Message>,
}

const MAX_PARALLEL_CALLS: usize = 4;
const MAX_BLOCKED_TOOL_RETRIES: usize = 2;

struct ScheduledCall<'a> {
    call: &'a ToolCallContent,
    tool: Option<&'a dyn Tool>,
    parallel: bool,
    blocked: Option<&'static str>,
}

pub(crate) struct Turn {
    pub(crate) id: TurnId,
    pub(crate) cancellation: CancellationToken,
    events: EventSender,
}

impl Turn {
    pub(crate) fn new(id: TurnId, events: EventSender) -> Self {
        Self {
            id,
            cancellation: CancellationToken::new(),
            events,
        }
    }

    pub(crate) fn start(&self) {
        self.emit(TurnEventKind::Started);
    }

    pub(crate) async fn run(
        &self,
        adapter: &dyn ModelAdapter,
        tools: &[Arc<dyn Tool>],
        session: &dyn ConversationSession,
        state: &Arc<Mutex<CoreState>>,
        run: TurnRun,
        step_hook: Option<Arc<dyn Fn() -> Option<crate::StepSnapshot> + Send + Sync>>,
    ) -> TurnOutcome {
        let TurnRun {
            model,
            options,
            compaction,
            retry_policy,
            system,
            user_message,
            max_steps,
            tool_policy,
        } = run;

        let available_tools: Vec<Arc<dyn Tool>> = tools
            .iter()
            .filter(|tool| options.supports_images || !tool.requires_image_input())
            .cloned()
            .collect();
        let definitions: Vec<ToolDefinition> = available_tools
            .iter()
            .map(|tool| tool.definition())
            .collect();
        let mut user_committed = false;
        let mut unrecorded_systems: Vec<Message> = Vec::new();
        let mut blocked_tool_steps = 0_usize;
        let mut steps = 0;

        loop {
            if max_steps.is_some_and(|limit| steps >= limit) {
                return TurnOutcome {
                    reason: TurnExitReason::Completed,
                    user_committed,
                    unrecorded_systems,
                };
            }
            if self.cancellation.is_cancelled() {
                return TurnOutcome {
                    reason: TurnExitReason::Cancelled,
                    user_committed,
                    unrecorded_systems,
                };
            }

            let drained_systems = state
                .lock()
                .expect("core state lock poisoned")
                .drain_pending_systems();
            if user_committed {
                if !drained_systems.is_empty() {
                    let msgs: Vec<Message> =
                        drained_systems.into_iter().map(Message::System).collect();
                    session.append(&msgs);
                }
                let (steered, wakeups) = state
                    .lock()
                    .expect("core state lock poisoned")
                    .drain_pending_steers_and_wakeups(false);
                if !steered.is_empty() || !wakeups.is_empty() {
                    let msgs: Vec<Message> = steered
                        .iter()
                        .chain(wakeups.iter())
                        .cloned()
                        .map(Message::User)
                        .collect();
                    session.append(&msgs);
                    for user in steered {
                        self.emit(TurnEventKind::UserSteered(user));
                    }
                    for wakeup in wakeups {
                        self.emit(TurnEventKind::WakeupDelivered(wakeup));
                    }
                }
            } else {
                unrecorded_systems.extend(drained_systems.into_iter().map(Message::System));
            }

            let pending_messages = if user_committed {
                Vec::new()
            } else {
                let mut pending = Vec::with_capacity(1 + unrecorded_systems.len());
                pending.push(user_message.clone());
                pending.extend(unrecorded_systems.iter().cloned());
                pending
            };

            let system = crate::goal::anchored_system(system.as_deref(), session.goal());
            if let Some(config) = compaction {
                let work = session.messages();
                let baseline = state
                    .lock()
                    .expect("core state lock poisoned")
                    .usage_baseline();
                let current_tokens = estimate_context_tokens_with_pending(
                    adapter,
                    &model,
                    &options,
                    system.as_deref(),
                    &work,
                    baseline,
                    &pending_messages,
                );
                let compacted = run_step_compaction(
                    work,
                    current_tokens,
                    StepCompactionContext {
                        adapter,
                        model: &model,
                        options: &options,
                        system: system.as_deref(),
                        config,
                        retry_policy,
                        cancellation: &self.cancellation,
                        user_committed,
                        pending_messages: &pending_messages,
                    },
                )
                .await;
                if let Some(updated) = compacted.updated {
                    session.replace(updated);
                    state
                        .lock()
                        .expect("core state lock poisoned")
                        .clear_usage();
                }
                match compacted.exit {
                    StepCompactionExit::Done(outcomes) => {
                        for outcome in outcomes {
                            self.emit(TurnEventKind::Compacted(outcome));
                        }
                    }
                    StepCompactionExit::Cancelled => {
                        return TurnOutcome {
                            reason: TurnExitReason::Cancelled,
                            user_committed,
                            unrecorded_systems,
                        };
                    }
                    StepCompactionExit::Failed(error) => {
                        return TurnOutcome {
                            reason: TurnExitReason::Failed(error),
                            user_committed,
                            unrecorded_systems,
                        };
                    }
                }
            }

            let mut request_messages = session.messages();
            request_messages.extend(pending_messages);

            let request = ModelRequest {
                model: model.clone(),
                options: options.clone(),
                system: system.map(|text| text.into_owned()),
                messages: request_messages,
                tools: definitions.clone(),
            };
            let (mut assistant, step_usage) = match stream_step_with_retry(
                adapter,
                request,
                retry_policy,
                &self.cancellation,
                |kind| self.emit(kind),
            )
            .await
            {
                Ok(result) => result,
                Err(reason) => {
                    return TurnOutcome {
                        reason,
                        user_committed,
                        unrecorded_systems,
                    };
                }
            };

            steps += 1;
            match tool_policy {
                ToolPolicy::RejectCalls if assistant.has_tool_calls() => {
                    return TurnOutcome {
                        reason: TurnExitReason::Failed("Unexpected tool call".into()),
                        user_committed,
                        unrecorded_systems,
                    };
                }
                ToolPolicy::IgnoreCalls => assistant
                    .content
                    .retain(|part| !matches!(part, crate::AssistantContent::ToolCall(_))),
                _ => {}
            }
            if !assistant.has_tool_calls() {
                let (steered, wakeups) = state
                    .lock()
                    .expect("core state lock poisoned")
                    .drain_pending_steers_and_wakeups(true);
                let has_follow_up = !steered.is_empty() || !wakeups.is_empty();
                let mut batch = Vec::new();
                if assistant.has_text() || has_follow_up {
                    if !user_committed {
                        batch.push(user_message.clone());
                        user_committed = true;
                    }
                    batch.append(&mut unrecorded_systems);
                    if assistant.has_text() {
                        batch.push(Message::Assistant(assistant));
                    }
                } else {
                    batch.append(&mut unrecorded_systems);
                }
                if !batch.is_empty() {
                    session.append(&batch);
                }
                if let Some(usage) = step_usage {
                    let history_len = session.messages().len();
                    state
                        .lock()
                        .expect("core state lock poisoned")
                        .record_usage(usage, history_len, 0);
                }
                if !has_follow_up {
                    return TurnOutcome {
                        reason: TurnExitReason::Completed,
                        user_committed,
                        unrecorded_systems,
                    };
                }
                let mut follow_up: Vec<Message> = state
                    .lock()
                    .expect("core state lock poisoned")
                    .drain_pending_systems()
                    .into_iter()
                    .map(Message::System)
                    .collect();
                follow_up.extend(
                    steered
                        .iter()
                        .chain(wakeups.iter())
                        .cloned()
                        .map(Message::User),
                );
                session.append(&follow_up);
                for user in steered {
                    self.emit(TurnEventKind::UserSteered(user));
                }
                for wakeup in wakeups {
                    self.emit(TurnEventKind::WakeupDelivered(wakeup));
                }
                continue;
            }

            let calls: Vec<_> = assistant
                .tool_calls()
                .map(|call| {
                    let blocked = match tool_policy {
                        ToolPolicy::AllowOnly { names, error }
                            if !names.contains(&call.name.as_str()) =>
                        {
                            Some(error)
                        }
                        _ => None,
                    };
                    let tool = definitions
                        .iter()
                        .position(|definition| definition.name == call.name)
                        .map(|index| available_tools[index].as_ref());
                    ScheduledCall {
                        call,
                        tool,
                        blocked,
                        parallel: blocked.is_none()
                            && tool.is_some_and(|tool| tool.supports_parallel(&call.arguments)),
                    }
                })
                .collect();
            let mut results = Vec::with_capacity(calls.len());
            let mut blocked_error = None;
            let mut step_summaries = Vec::with_capacity(calls.len());
            let batches = calls
                .chunk_by(|left, right| left.parallel && right.parallel)
                .flat_map(|group| group.chunks(MAX_PARALLEL_CALLS));
            for batch in batches {
                if let Some(error) = batch[0].blocked {
                    blocked_error = Some(error);
                    let call = batch[0].call;
                    results.push(Message::ToolResult(ToolResultMessage::text(
                        call.call_id.clone(),
                        call.name.clone(),
                        error,
                        true,
                    )));
                    continue;
                }
                let pending = batch
                    .iter()
                    .map(|item| self.execute_tool_call(item.tool, item.call));
                for outcome in join_all(pending).await {
                    let Some((result, summary)) = outcome else {
                        return TurnOutcome {
                            reason: TurnExitReason::Cancelled,
                            user_committed,
                            unrecorded_systems,
                        };
                    };
                    results.push(Message::ToolResult(result));
                    step_summaries.push(summary);
                }
            }

            if self.cancellation.is_cancelled() {
                return TurnOutcome {
                    reason: TurnExitReason::Cancelled,
                    user_committed,
                    unrecorded_systems,
                };
            }

            let results_len = results.len();
            let mut batch = Vec::with_capacity(2 + unrecorded_systems.len() + results_len);
            if !user_committed {
                batch.push(user_message.clone());
                user_committed = true;
            }
            batch.append(&mut unrecorded_systems);
            batch.push(Message::Assistant(assistant));
            batch.extend(results);
            session.append(&batch);
            let history_len = session.messages().len();
            if let Some(usage) = step_usage {
                state
                    .lock()
                    .expect("core state lock poisoned")
                    .record_usage(usage, history_len, results_len);
            }

            if let Some(error) = blocked_error {
                blocked_tool_steps += 1;
                if blocked_tool_steps > MAX_BLOCKED_TOOL_RETRIES {
                    return TurnOutcome {
                        reason: TurnExitReason::Failed(error.into()),
                        user_committed,
                        unrecorded_systems,
                    };
                }
                if step_summaries.is_empty() {
                    continue;
                }
            }

            let snapshot = match &step_hook {
                Some(hook) => {
                    let hook = Arc::clone(hook);
                    tokio::task::spawn_blocking(move || hook())
                        .await
                        .ok()
                        .flatten()
                }
                None => None,
            };
            let summary = step_summaries.join("; ");
            session.on_step_completed(&summary, history_len, snapshot.as_ref());
            self.emit(TurnEventKind::StepCompleted {
                summary,
                history_len,
                snapshot: snapshot.map(|s| s.tree_hash),
            });
        }
    }

    pub(crate) fn finish(&self, reason: TurnExitReason) {
        self.emit(TurnEventKind::Exited(reason));
    }

    pub(crate) fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    async fn execute_tool_call(
        &self,
        tool: Option<&dyn Tool>,
        call: &ToolCallContent,
    ) -> Option<(ToolResultMessage, String)> {
        if self.cancellation.is_cancelled() {
            return None;
        }
        self.emit(TurnEventKind::ToolCallStarted {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });

        let execution = match tool {
            Some(tool) => {
                let context = ToolContext::new(
                    self.id,
                    call.call_id.clone(),
                    self.cancellation.clone(),
                    self.events.clone(),
                );
                let mut future = tool.execute(call.arguments.clone(), context);
                tokio::select! {
                    biased;
                    _ = self.cancellation.cancelled() => return None,
                    result = &mut future => result,
                }
            }
            None => {
                let message = format!("unknown tool: {}", call.name);
                ToolExecution {
                    output: message.clone(),
                    summary: message,
                    is_error: true,
                    images: Vec::new(),
                }
            }
        };

        if self.cancellation.is_cancelled() {
            return None;
        }

        let summary = execution.summary;
        self.emit(TurnEventKind::ToolCallFinished {
            call_id: call.call_id.clone(),
            summary: summary.clone(),
            is_error: execution.is_error,
        });

        Some((
            ToolResultMessage::with_images(
                call.call_id.clone(),
                call.name.clone(),
                execution.output,
                execution.images,
                execution.is_error,
            ),
            summary,
        ))
    }

    fn emit(&self, kind: TurnEventKind) {
        self.events.send(TurnEvent {
            turn_id: self.id,
            kind,
        });
    }
}

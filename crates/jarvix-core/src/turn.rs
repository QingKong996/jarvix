use std::{sync::Arc, time::Duration};

use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::{
    compact::{
        CompactionConfig, CompactionKind, CompactionOutcome, assemble_compacted_history,
        collect_pinned_systems, drop_oldest_exponential, generate_summary, prune_tool_outputs,
        split_between_turns, split_mid_turn,
    },
    model::{
        ImageContent, Message, ModelAdapter, ModelOptions, ModelRequest, SystemMessage, TokenUsage,
        ToolCallContent, ToolResultMessage, UserContent, UserMessage,
    },
    retry::{RetryPolicy, stream_step_with_retry},
    tool::{Tool, ToolContext, ToolDefinition, ToolExecution},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnId(pub(crate) u64);

#[derive(Debug, Clone, Default)]
pub struct TurnRequest {
    pub model: String,
    pub prompt: String,
    pub content: Vec<UserContent>,
    pub options: ModelOptions,
    pub compaction: Option<CompactionConfig>,
}

impl TurnRequest {
    pub fn new(model: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            prompt: prompt.into(),
            content: Vec::new(),
            options: ModelOptions::default(),
            compaction: None,
        }
    }

    pub fn with_content(mut self, content: Vec<UserContent>) -> Self {
        self.content = content;
        self
    }

    pub fn with_images(mut self, images: Vec<ImageContent>) -> Self {
        if !images.is_empty() {
            self.content = UserMessage::with_images(self.prompt.clone(), images).content;
        }
        self
    }

    pub fn with_options(mut self, options: ModelOptions) -> Self {
        self.options = options;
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
    Exited(TurnExitReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEvent {
    pub turn_id: TurnId,
    pub kind: TurnEventKind,
}

pub(crate) struct TurnRun {
    pub(crate) model: String,
    pub(crate) options: ModelOptions,
    pub(crate) compaction: Option<CompactionConfig>,
    pub(crate) retry_policy: RetryPolicy,
    pub(crate) known_tokens_before_turn: Option<u64>,
    pub(crate) system: Option<String>,
    pub(crate) history: Vec<Message>,
    pub(crate) user_message: Message,
}

pub(crate) struct TurnOutcome {
    pub(crate) reason: TurnExitReason,
    pub(crate) base_history: Option<Vec<Message>>,
    pub(crate) history_replaced: bool,
    pub(crate) user_in_base: bool,
    pub(crate) committed: Vec<Message>,
    pub(crate) last_usage: Option<TokenUsage>,
}

pub(crate) struct Turn {
    pub(crate) id: TurnId,
    cancellation: CancellationToken,
    events: broadcast::Sender<TurnEvent>,
}

impl Turn {
    pub(crate) fn new(id: TurnId, events: broadcast::Sender<TurnEvent>) -> Self {
        Self {
            id,
            cancellation: CancellationToken::new(),
            events,
        }
    }

    pub(crate) fn start(&self) {
        self.emit(TurnEventKind::Started);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run(
        &self,
        adapter: &dyn ModelAdapter,
        tools: &[Arc<dyn Tool>],
        run: TurnRun,
        mut drain_pending_systems: impl FnMut() -> Vec<SystemMessage>,
        mut drain_pending_steers: impl FnMut(bool) -> Vec<UserMessage>,
        mut on_step_committed: impl FnMut(&[Message], &[Message], Option<TokenUsage>),
        step_hook: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    ) -> TurnOutcome {
        let TurnRun {
            model,
            options,
            compaction,
            retry_policy,
            known_tokens_before_turn,
            system,
            mut history,
            user_message,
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
        let estimate_msg = |msg: &Message| adapter.estimate_message_tokens(&model, &options, msg);
        let mut committed = Vec::new();
        let mut user_committed = false;
        let mut history_replaced = false;
        let mut step_synced = false;
        let mut user_in_base = false;
        let mut unrecorded_systems = Vec::new();
        let mut last_usage: Option<TokenUsage> = None;
        let mut known_input_tokens = known_tokens_before_turn;
        let mut delta_since_usage = estimate_msg(&user_message);

        let build_request_messages = |prior: &[Message],
                                      committed: &[Message],
                                      unrecorded: &[Message],
                                      user_committed: bool|
         -> Vec<Message> {
            let mut out = Vec::with_capacity(prior.len() + committed.len() + unrecorded.len() + 1);
            out.extend(prior.iter().cloned());
            if user_committed {
                out.extend(committed.iter().cloned());
            } else {
                out.push(user_message.clone());
            }
            out.extend(unrecorded.iter().cloned());
            out
        };

        let make_outcome =
            |reason: TurnExitReason,
             history: Vec<Message>,
             history_replaced: bool,
             step_synced: bool,
             user_in_base: bool,
             committed: Vec<Message>,
             last_usage: Option<TokenUsage>| TurnOutcome {
                reason,
                base_history: (history_replaced || step_synced).then_some(history),
                history_replaced,
                user_in_base,
                committed,
                last_usage,
            };

        loop {
            if self.cancellation.is_cancelled() {
                committed.append(&mut unrecorded_systems);
                return make_outcome(
                    TurnExitReason::Cancelled,
                    history,
                    history_replaced,
                    step_synced,
                    user_in_base,
                    committed,
                    last_usage,
                );
            }

            for injected in drain_pending_systems() {
                let message = Message::System(injected);
                delta_since_usage = delta_since_usage.saturating_add(estimate_msg(&message));
                unrecorded_systems.push(message);
            }
            if user_committed {
                let steered = drain_pending_steers(false);
                if !steered.is_empty() {
                    committed.append(&mut unrecorded_systems);
                    for user in steered {
                        let message = Message::User(user.clone());
                        delta_since_usage =
                            delta_since_usage.saturating_add(estimate_msg(&message));
                        committed.push(message);
                        self.emit(TurnEventKind::UserSteered(user));
                    }
                    on_step_committed(&history, &committed, last_usage);
                    step_synced = true;
                }
            }

            let mut request_messages =
                build_request_messages(&history, &committed, &unrecorded_systems, user_committed);

            if let Some(thresholds) = compaction.and_then(|cfg| cfg.thresholds()) {
                let est_now =
                    adapter.estimate_tokens(&model, &options, system.as_deref(), &request_messages);
                let mut current_tokens = known_input_tokens
                    .map_or(est_now, |base| base.saturating_add(delta_since_usage));

                if current_tokens >= thresholds.prune_at {
                    let prior_len = history.len();
                    let mut work = Vec::with_capacity(prior_len + committed.len());
                    work.append(&mut history);
                    work.append(&mut committed);
                    let pruned = prune_tool_outputs(&mut work);
                    committed = work.split_off(prior_len);
                    history = work;
                    if pruned > 0 {
                        history_replaced = true;
                        request_messages = build_request_messages(
                            &history,
                            &committed,
                            &unrecorded_systems,
                            user_committed,
                        );
                        let after_est = adapter.estimate_tokens(
                            &model,
                            &options,
                            system.as_deref(),
                            &request_messages,
                        );
                        let saved = est_now.saturating_sub(after_est);
                        let after_tokens = current_tokens.saturating_sub(saved);
                        self.emit(TurnEventKind::Compacted(CompactionOutcome {
                            kind: CompactionKind::Prune,
                            before_tokens: current_tokens,
                            after_tokens,
                        }));
                        current_tokens = after_tokens;
                        known_input_tokens = None;
                        delta_since_usage = 0;
                        last_usage = None;
                    }
                }

                if current_tokens >= thresholds.summary_at {
                    let before_tokens = current_tokens;
                    if !user_committed {
                        if !history.is_empty() {
                            let split = split_between_turns(
                                &history,
                                thresholds.tail_budget,
                                &estimate_msg,
                            );
                            if !split.to_summarize.is_empty() {
                                let pinned = collect_pinned_systems(&history);
                                let summary = tokio::select! {
                                    biased;
                                    _ = self.cancellation.cancelled() => {
                                        committed.append(&mut unrecorded_systems);
                                        return make_outcome(
                                            TurnExitReason::Cancelled,
                                            history,
                                            history_replaced,
                                            step_synced,
                                            user_in_base,
                                            committed,
                                            last_usage,
                                        );
                                    }
                                    res = generate_summary(
                                        adapter,
                                        &model,
                                        &options,
                                        &split.to_summarize,
                                        None,
                                        Some(thresholds.usable),
                                        retry_policy,
                                        Some(&self.cancellation),
                                    ) => res,
                                };
                                match summary {
                                    Ok(text) => {
                                        history =
                                            assemble_compacted_history(pinned, &text, split.tail);
                                        history_replaced = true;
                                        request_messages = build_request_messages(
                                            &history,
                                            &committed,
                                            &unrecorded_systems,
                                            user_committed,
                                        );
                                        let after_tokens = adapter.estimate_tokens(
                                            &model,
                                            &options,
                                            system.as_deref(),
                                            &request_messages,
                                        );
                                        current_tokens = after_tokens;
                                        known_input_tokens = None;
                                        delta_since_usage = 0;
                                        last_usage = None;
                                        self.emit(TurnEventKind::Compacted(CompactionOutcome {
                                            kind: CompactionKind::Summary,
                                            before_tokens,
                                            after_tokens,
                                        }));
                                    }
                                    Err(error) => {
                                        committed.append(&mut unrecorded_systems);
                                        return make_outcome(
                                            TurnExitReason::Failed(error),
                                            history,
                                            history_replaced,
                                            step_synced,
                                            user_in_base,
                                            committed,
                                            last_usage,
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        let mut all_msgs = Vec::with_capacity(
                            history.len() + committed.len() + unrecorded_systems.len(),
                        );
                        all_msgs.extend(history.iter().cloned());
                        all_msgs.extend(committed.iter().cloned());
                        all_msgs.extend(unrecorded_systems.iter().cloned());
                        if let Some(last_user_idx) = all_msgs
                            .iter()
                            .rposition(|message| matches!(message, Message::User(_)))
                        {
                            let split = split_mid_turn(
                                &all_msgs[..last_user_idx],
                                &all_msgs[last_user_idx..],
                                thresholds.tail_budget,
                                &estimate_msg,
                            );
                            if !split.to_summarize.is_empty() {
                                let pinned = collect_pinned_systems(&all_msgs);
                                let summary = tokio::select! {
                                    biased;
                                    _ = self.cancellation.cancelled() => {
                                        committed.append(&mut unrecorded_systems);
                                        return make_outcome(
                                            TurnExitReason::Cancelled,
                                            history,
                                            history_replaced,
                                            step_synced,
                                            user_in_base,
                                            committed,
                                            last_usage,
                                        );
                                    }
                                    res = generate_summary(
                                        adapter,
                                        &model,
                                        &options,
                                        &split.to_summarize,
                                        None,
                                        Some(thresholds.usable),
                                        retry_policy,
                                        Some(&self.cancellation),
                                    ) => res,
                                };
                                match summary {
                                    Ok(text) => {
                                        history =
                                            assemble_compacted_history(pinned, &text, split.tail);
                                        committed.clear();
                                        unrecorded_systems.clear();
                                        history_replaced = true;
                                        user_in_base = true;
                                        request_messages = build_request_messages(
                                            &history,
                                            &committed,
                                            &unrecorded_systems,
                                            user_committed,
                                        );
                                        let after_tokens = adapter.estimate_tokens(
                                            &model,
                                            &options,
                                            system.as_deref(),
                                            &request_messages,
                                        );
                                        current_tokens = after_tokens;
                                        known_input_tokens = None;
                                        delta_since_usage = 0;
                                        last_usage = None;
                                        self.emit(TurnEventKind::Compacted(CompactionOutcome {
                                            kind: CompactionKind::Summary,
                                            before_tokens,
                                            after_tokens,
                                        }));
                                    }
                                    Err(error) => {
                                        committed.append(&mut unrecorded_systems);
                                        return make_outcome(
                                            TurnExitReason::Failed(error),
                                            history,
                                            history_replaced,
                                            step_synced,
                                            user_in_base,
                                            committed,
                                            last_usage,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }

                if current_tokens >= thresholds.summary_at {
                    let est_before = adapter.estimate_tokens(
                        &model,
                        &options,
                        system.as_deref(),
                        &request_messages,
                    );
                    let res = drop_oldest_exponential(
                        &history,
                        current_tokens,
                        thresholds.summary_at,
                        user_committed,
                        &estimate_msg,
                    );
                    if res.dropped_units > 0 {
                        history = res.messages;
                        history_replaced = true;
                        request_messages = build_request_messages(
                            &history,
                            &committed,
                            &unrecorded_systems,
                            user_committed,
                        );
                        let after_est = adapter.estimate_tokens(
                            &model,
                            &options,
                            system.as_deref(),
                            &request_messages,
                        );
                        let saved = est_before.saturating_sub(after_est);
                        let after_tokens = current_tokens.saturating_sub(saved);
                        self.emit(TurnEventKind::Compacted(CompactionOutcome {
                            kind: CompactionKind::Drop,
                            before_tokens: current_tokens,
                            after_tokens,
                        }));
                        known_input_tokens = None;
                        delta_since_usage = 0;
                        last_usage = None;
                    }
                }
            }

            let request = ModelRequest {
                model: model.clone(),
                options: options.clone(),
                system: system.clone(),
                messages: request_messages,
                tools: definitions.clone(),
            };
            let (reason, assistant, step_usage) = stream_step_with_retry(
                adapter,
                request,
                retry_policy,
                &self.cancellation,
                |kind| self.emit(kind),
            )
            .await;
            if let Some(usage) = step_usage {
                last_usage = Some(usage);
                known_input_tokens = Some(usage.input_tokens.saturating_add(usage.output_tokens));
                delta_since_usage = 0;
            }

            let Some(assistant) = assistant else {
                committed.append(&mut unrecorded_systems);
                return make_outcome(
                    reason,
                    history,
                    history_replaced,
                    step_synced,
                    user_in_base,
                    committed,
                    last_usage,
                );
            };
            if reason != TurnExitReason::Completed {
                committed.append(&mut unrecorded_systems);
                return make_outcome(
                    reason,
                    history,
                    history_replaced,
                    step_synced,
                    user_in_base,
                    committed,
                    last_usage,
                );
            }

            if !assistant.has_tool_calls() {
                let steered = drain_pending_steers(true);
                if assistant.has_text() || !steered.is_empty() {
                    if !user_committed {
                        committed.push(user_message.clone());
                        user_committed = true;
                    }
                    committed.append(&mut unrecorded_systems);
                    if assistant.has_text() {
                        let assistant_msg = Message::Assistant(assistant);
                        if step_usage.is_none() {
                            delta_since_usage =
                                delta_since_usage.saturating_add(estimate_msg(&assistant_msg));
                        }
                        committed.push(assistant_msg);
                    }
                } else {
                    committed.append(&mut unrecorded_systems);
                }
                if steered.is_empty() {
                    return make_outcome(
                        TurnExitReason::Completed,
                        history,
                        history_replaced,
                        step_synced,
                        user_in_base,
                        committed,
                        last_usage,
                    );
                }
                for injected in drain_pending_systems() {
                    let message = Message::System(injected);
                    delta_since_usage = delta_since_usage.saturating_add(estimate_msg(&message));
                    committed.push(message);
                }
                for user in steered {
                    let message = Message::User(user.clone());
                    delta_since_usage = delta_since_usage.saturating_add(estimate_msg(&message));
                    committed.push(message);
                    self.emit(TurnEventKind::UserSteered(user));
                }
                on_step_committed(&history, &committed, last_usage);
                step_synced = true;
                continue;
            }

            let calls: Vec<ToolCallContent> = assistant.tool_calls().cloned().collect();
            let mut results = Vec::with_capacity(calls.len());
            let mut step_summaries = Vec::with_capacity(calls.len());
            for call in calls {
                if self.cancellation.is_cancelled() {
                    committed.append(&mut unrecorded_systems);
                    return make_outcome(
                        TurnExitReason::Cancelled,
                        history,
                        history_replaced,
                        step_synced,
                        user_in_base,
                        committed,
                        last_usage,
                    );
                }
                let Some((result, summary)) = self.execute_tool_call(&available_tools, &call).await
                else {
                    committed.append(&mut unrecorded_systems);
                    return make_outcome(
                        TurnExitReason::Cancelled,
                        history,
                        history_replaced,
                        step_synced,
                        user_in_base,
                        committed,
                        last_usage,
                    );
                };
                results.push(Message::ToolResult(result));
                step_summaries.push(summary);
            }

            if self.cancellation.is_cancelled() {
                committed.append(&mut unrecorded_systems);
                return make_outcome(
                    TurnExitReason::Cancelled,
                    history,
                    history_replaced,
                    step_synced,
                    user_in_base,
                    committed,
                    last_usage,
                );
            }

            let assistant_message = Message::Assistant(assistant);
            if !user_committed {
                committed.push(user_message.clone());
                user_committed = true;
            }
            committed.append(&mut unrecorded_systems);
            committed.push(assistant_message);
            for result in &results {
                delta_since_usage = delta_since_usage.saturating_add(estimate_msg(result));
            }
            committed.extend(results);
            on_step_committed(&history, &committed, last_usage);
            step_synced = true;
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
            self.emit(TurnEventKind::StepCompleted {
                summary: step_summaries.join("; "),
                history_len: history.len() + committed.len(),
                snapshot,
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
        tools: &[Arc<dyn Tool>],
        call: &ToolCallContent,
    ) -> Option<(ToolResultMessage, String)> {
        self.emit(TurnEventKind::ToolCallStarted {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });

        let execution = match tools
            .iter()
            .find(|tool| tool.definition().name == call.name)
        {
            Some(tool) => {
                let context = ToolContext::new(
                    self.id,
                    call.call_id.clone(),
                    self.cancellation.child_token(),
                    self.events.clone(),
                );
                tokio::select! {
                    biased;
                    _ = self.cancellation.cancelled() => return None,
                    execution = tool.execute(call.arguments.clone(), context) => execution,
                }
            }
            None => ToolExecution {
                output: format!("unknown tool: {}", call.name),
                summary: format!("unknown tool: {}", call.name),
                is_error: true,
                images: Vec::new(),
            },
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
        let _ = self.events.send(TurnEvent {
            turn_id: self.id,
            kind,
        });
    }
}

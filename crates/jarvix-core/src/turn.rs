use std::sync::Arc;

use futures_util::StreamExt;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::{
    model::{
        AssistantMessage, Message, ModelAdapter, ModelEvent, ModelOptions, ModelRequest,
        SystemMessage, ToolCallContent, ToolResultMessage,
    },
    tool::{Tool, ToolContext, ToolDefinition, ToolExecution},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnId(pub(crate) u64);

#[derive(Debug, Clone, Default)]
pub struct TurnRequest {
    pub model: String,
    pub prompt: String,
    pub options: ModelOptions,
}

impl TurnRequest {
    pub fn new(model: impl Into<String>, prompt: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            prompt: prompt.into(),
            options: ModelOptions::default(),
        }
    }

    pub fn with_options(mut self, options: ModelOptions) -> Self {
        self.options = options;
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
    pub(crate) system: Option<String>,
    pub(crate) history: Vec<Message>,
    pub(crate) user_message: Message,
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

    pub(crate) async fn run(
        &self,
        adapter: &dyn ModelAdapter,
        tools: &[Arc<dyn Tool>],
        run: TurnRun,
        mut drain_pending_systems: impl FnMut() -> Vec<SystemMessage>,
    ) -> (TurnExitReason, Vec<Message>) {
        let TurnRun {
            model,
            options,
            system,
            mut history,
            user_message,
        } = run;
        history.push(user_message.clone());

        let definitions: Vec<ToolDefinition> = tools.iter().map(|tool| tool.definition()).collect();
        let mut committed = Vec::new();
        let mut user_committed = false;
        let mut unrecorded_systems = Vec::new();

        loop {
            if self.cancellation.is_cancelled() {
                committed.append(&mut unrecorded_systems);
                return (TurnExitReason::Cancelled, committed);
            }

            for injected in drain_pending_systems() {
                let message = Message::System(injected);
                history.push(message.clone());
                unrecorded_systems.push(message);
            }

            let request = ModelRequest {
                model: model.clone(),
                options: options.clone(),
                system: system.clone(),
                messages: history.clone(),
                tools: definitions.clone(),
            };
            let (reason, assistant) = tokio::select! {
                biased;
                _ = self.cancellation.cancelled() => (TurnExitReason::Cancelled, None),
                outcome = self.consume_model_stream(adapter, request) => outcome,
            };

            let Some(assistant) = assistant else {
                committed.append(&mut unrecorded_systems);
                return (reason, committed);
            };
            if reason != TurnExitReason::Completed {
                committed.append(&mut unrecorded_systems);
                return (reason, committed);
            }

            if !assistant.has_tool_calls() {
                if assistant.has_text() {
                    if !user_committed {
                        committed.push(user_message);
                    }
                    committed.append(&mut unrecorded_systems);
                    committed.push(Message::Assistant(assistant));
                } else {
                    committed.append(&mut unrecorded_systems);
                }
                return (TurnExitReason::Completed, committed);
            }

            let calls: Vec<ToolCallContent> = assistant.tool_calls().cloned().collect();
            let mut results = Vec::with_capacity(calls.len());
            for call in calls {
                if self.cancellation.is_cancelled() {
                    committed.append(&mut unrecorded_systems);
                    return (TurnExitReason::Cancelled, committed);
                }
                let Some(result) = self.execute_tool_call(tools, &call).await else {
                    committed.append(&mut unrecorded_systems);
                    return (TurnExitReason::Cancelled, committed);
                };
                results.push(Message::ToolResult(result));
            }

            if self.cancellation.is_cancelled() {
                committed.append(&mut unrecorded_systems);
                return (TurnExitReason::Cancelled, committed);
            }

            let assistant_message = Message::Assistant(assistant);
            if !user_committed {
                committed.push(user_message.clone());
                user_committed = true;
            }
            committed.append(&mut unrecorded_systems);
            committed.push(assistant_message.clone());
            committed.extend(results.iter().cloned());
            history.push(assistant_message);
            history.extend(results);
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
    ) -> Option<ToolResultMessage> {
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
            },
        };

        if self.cancellation.is_cancelled() {
            return None;
        }

        self.emit(TurnEventKind::ToolCallFinished {
            call_id: call.call_id.clone(),
            summary: execution.summary,
            is_error: execution.is_error,
        });

        Some(ToolResultMessage::text(
            call.call_id.clone(),
            call.name.clone(),
            execution.output,
            execution.is_error,
        ))
    }

    async fn consume_model_stream(
        &self,
        adapter: &dyn ModelAdapter,
        request: ModelRequest,
    ) -> (TurnExitReason, Option<AssistantMessage>) {
        let mut events = adapter.stream(request);
        while let Some(event) = events.next().await {
            if self.cancellation.is_cancelled() {
                return (TurnExitReason::Cancelled, None);
            }
            match event {
                Ok(ModelEvent::ThinkingDelta(delta)) if !delta.is_empty() => {
                    self.emit(TurnEventKind::ThinkingDelta(delta));
                }
                Ok(ModelEvent::TextDelta(delta)) if !delta.is_empty() => {
                    self.emit(TurnEventKind::TextDelta(delta));
                }
                Ok(ModelEvent::ThinkingDelta(_) | ModelEvent::TextDelta(_)) => {}
                Ok(ModelEvent::Completed(message)) => {
                    return (TurnExitReason::Completed, Some(message));
                }
                Err(error) => return (TurnExitReason::Failed(error.to_string()), None),
            }
        }

        (
            TurnExitReason::Failed("model stream closed unexpectedly".into()),
            None,
        )
    }

    fn emit(&self, kind: TurnEventKind) {
        let _ = self.events.send(TurnEvent {
            turn_id: self.id,
            kind,
        });
    }
}

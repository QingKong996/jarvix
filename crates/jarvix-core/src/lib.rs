mod model;
mod tool;
mod turn;

use std::sync::{Arc, Mutex};

use thiserror::Error;
use tokio::{runtime::Handle, sync::broadcast};

pub use model::{
    AssistantContent, AssistantMessage, Message, ModelAdapter, ModelError, ModelEvent,
    ModelOptions, ModelRequest, ModelStream, ReasoningEffort, SystemMessage, TextContent,
    ThinkingContent, ToolCallContent, ToolResultContent, ToolResultMessage, UserContent,
    UserMessage,
};
pub use tool::{Tool, ToolContext, ToolDefinition, ToolExecution};
pub use turn::{TurnEvent, TurnEventKind, TurnExitReason, TurnId, TurnRequest};

use crate::turn::{Turn, TurnRun};

const EVENT_CAPACITY: usize = 1024;
pub const TURN_CANCELLED_NOTICE: &str = "<turn_aborted>\nThe user interrupted and stopped the previous turn on purpose. Any aborted tools or commands may have partially executed, and background processes may still be running.\n</turn_aborted>";

#[derive(Debug, Error)]
pub enum TakeTurnError {
    #[error("prompt must contain text")]
    EmptyPrompt,
    #[error("model must contain text")]
    EmptyModel,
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
pub enum ReplaceHistoryError {
    #[error("a turn is already running")]
    Busy,
}

pub struct Core {
    adapter: Arc<dyn ModelAdapter>,
    system: Option<String>,
    tools: Arc<Vec<Arc<dyn Tool>>>,
    events: broadcast::Sender<TurnEvent>,
    state: Arc<Mutex<CoreState>>,
}

#[derive(Default)]
struct CoreState {
    history: Vec<Message>,
    pending_systems: Vec<SystemMessage>,
    active_turn: Option<Arc<Turn>>,
    last_turn_id: u64,
}

impl Core {
    pub fn new(adapter: impl ModelAdapter + 'static) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            adapter: Arc::new(adapter),
            system: None,
            tools: Arc::new(Vec::new()),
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

    pub fn history(&self) -> Vec<Message> {
        self.state
            .lock()
            .expect("core state lock poisoned")
            .history
            .clone()
    }

    pub fn replace_history(&self, history: Vec<Message>) -> Result<(), ReplaceHistoryError> {
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() {
            return Err(ReplaceHistoryError::Busy);
        }
        state.history = history;
        state.pending_systems.clear();
        Ok(())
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
        if request.prompt.trim().is_empty() {
            return Err(TakeTurnError::EmptyPrompt);
        }
        if request.model.trim().is_empty() {
            return Err(TakeTurnError::EmptyModel);
        }

        let runtime = Handle::try_current().map_err(|_| TakeTurnError::NoRuntime)?;
        let mut state = self.state.lock().expect("core state lock poisoned");
        if state.active_turn.is_some() {
            return Err(TakeTurnError::Busy);
        }

        let user_message = Message::User(UserMessage::text(request.prompt));
        let turn_run = TurnRun {
            model: request.model,
            options: request.options,
            system: self.system.clone(),
            history: state.history.clone(),
            user_message: user_message.clone(),
        };

        state.last_turn_id += 1;
        let id = TurnId(state.last_turn_id);
        let turn = Arc::new(Turn::new(id, self.events.clone()));
        state.active_turn = Some(Arc::clone(&turn));
        turn.start();
        drop(state);

        let adapter = Arc::clone(&self.adapter);
        let tools = Arc::clone(&self.tools);
        let state = Arc::clone(&self.state);
        runtime.spawn(async move {
            let drain_state = Arc::clone(&state);
            let (reason, new_messages) = turn
                .run(adapter.as_ref(), &tools, turn_run, move || {
                    let mut state = drain_state.lock().expect("core state lock poisoned");
                    std::mem::take(&mut state.pending_systems)
                })
                .await;
            let mut state = state.lock().expect("core state lock poisoned");
            let reason = if turn.is_cancelled() {
                TurnExitReason::Cancelled
            } else {
                reason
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
                    if kept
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
            state.active_turn = None;
            turn.finish(reason);
        });

        Ok(id)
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

#[cfg(test)]
mod tests;

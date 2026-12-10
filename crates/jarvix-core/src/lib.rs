mod model;
mod turn;

use std::sync::{Arc, Mutex};

use thiserror::Error;
use tokio::{runtime::Handle, sync::broadcast};

pub use model::{
    AssistantContent, AssistantMessage, Message, ModelAdapter, ModelError, ModelEvent,
    ModelRequest, ModelStream, TextContent, ThinkingContent, UserContent, UserMessage,
};
pub use turn::{TurnEvent, TurnEventKind, TurnExitReason, TurnId, TurnRequest};

use crate::turn::Turn;

const EVENT_CAPACITY: usize = 1024;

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

pub struct Core {
    adapter: Arc<dyn ModelAdapter>,
    events: broadcast::Sender<TurnEvent>,
    state: Arc<Mutex<CoreState>>,
}

#[derive(Default)]
struct CoreState {
    history: Vec<Message>,
    active_turn: Option<Arc<Turn>>,
    last_turn_id: u64,
}

impl Core {
    pub fn new(adapter: impl ModelAdapter + 'static) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            adapter: Arc::new(adapter),
            events,
            state: Arc::default(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TurnEvent> {
        self.events.subscribe()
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
        let mut messages = state.history.clone();
        messages.push(user_message.clone());
        let request = ModelRequest {
            model: request.model,
            messages,
        };

        state.last_turn_id += 1;
        let id = TurnId(state.last_turn_id);
        let turn = Arc::new(Turn::new(id, self.events.clone()));
        state.active_turn = Some(Arc::clone(&turn));
        turn.start();
        drop(state);

        let adapter = Arc::clone(&self.adapter);
        let state = Arc::clone(&self.state);
        runtime.spawn(async move {
            let (reason, assistant) = turn.run(adapter.as_ref(), request).await;
            let mut state = state.lock().expect("core state lock poisoned");
            let reason = if turn.is_cancelled() {
                TurnExitReason::Cancelled
            } else {
                reason
            };
            if reason == TurnExitReason::Completed
                && let Some(assistant) = assistant
                && assistant.has_text()
            {
                state
                    .history
                    .extend([user_message, Message::Assistant(assistant)]);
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

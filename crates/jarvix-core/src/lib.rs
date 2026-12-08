mod model;
mod turn;

use std::sync::{Arc, Mutex};

use thiserror::Error;
use tokio::{runtime::Handle, sync::broadcast};

pub use model::{ModelAdapter, ModelError, ModelEvent, ModelRequest, ModelStream};
pub use turn::{TurnEvent, TurnEventKind, TurnExitReason, TurnId};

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
    latest: Mutex<Option<Arc<Turn>>>,
}

impl Core {
    pub fn new(adapter: impl ModelAdapter + 'static) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        Self {
            adapter: Arc::new(adapter),
            events,
            latest: Mutex::new(None),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<TurnEvent> {
        self.events.subscribe()
    }

    pub fn take_turn(&self, request: ModelRequest) -> Result<TurnId, TakeTurnError> {
        if request.prompt.trim().is_empty() {
            return Err(TakeTurnError::EmptyPrompt);
        }
        if request.model.trim().is_empty() {
            return Err(TakeTurnError::EmptyModel);
        }

        let runtime = Handle::try_current().map_err(|_| TakeTurnError::NoRuntime)?;
        let mut latest = self.latest.lock().expect("core state lock poisoned");
        let id = match latest.as_ref() {
            Some(turn) if turn.is_running() => return Err(TakeTurnError::Busy),
            Some(turn) => TurnId(turn.id.0 + 1),
            None => TurnId(1),
        };

        let turn = Arc::new(Turn::new(id, self.events.clone()));
        *latest = Some(Arc::clone(&turn));
        turn.start();
        let adapter = Arc::clone(&self.adapter);
        runtime.spawn(async move {
            turn.run(adapter.as_ref(), request).await;
        });

        Ok(id)
    }

    pub fn cancel_turn(&self, id: TurnId) -> bool {
        self.latest
            .lock()
            .expect("core state lock poisoned")
            .as_ref()
            .filter(|turn| turn.id == id)
            .is_some_and(|turn| turn.cancel_if_running())
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Ok(Some(turn)) = self.latest.get_mut() {
            turn.cancel();
        }
    }
}

#[cfg(test)]
mod tests;

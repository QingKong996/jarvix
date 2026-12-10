use futures_util::StreamExt;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::model::{AssistantMessage, ModelAdapter, ModelEvent, ModelRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnId(pub(crate) u64);

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub model: String,
    pub prompt: String,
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
    Exited(TurnExitReason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEvent {
    pub turn_id: TurnId,
    pub kind: TurnEventKind,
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
        request: ModelRequest,
    ) -> (TurnExitReason, Option<AssistantMessage>) {
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => (TurnExitReason::Cancelled, None),
            outcome = self.consume_model_stream(adapter, request) => outcome,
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

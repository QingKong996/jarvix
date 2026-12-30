pub mod ask_user;

use crate::EventSender;
use futures_util::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    model::ImageContent,
    turn::{TurnEvent, TurnEventKind, TurnId},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolExecution {
    pub output: String,
    pub summary: String,
    pub is_error: bool,
    pub images: Vec<ImageContent>,
}

#[derive(Clone)]
pub struct ToolContext {
    turn_id: TurnId,
    call_id: String,
    cancellation: CancellationToken,
    events: EventSender,
}

impl ToolContext {
    pub(crate) fn new(
        turn_id: TurnId,
        call_id: String,
        cancellation: CancellationToken,
        events: EventSender,
    ) -> Self {
        Self {
            turn_id,
            call_id,
            cancellation,
            events,
        }
    }

    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    pub fn emit_output(&self, delta: impl Into<String>) {
        let delta = delta.into();
        if delta.is_empty() {
            return;
        }
        self.events.send(TurnEvent {
            turn_id: self.turn_id,
            kind: TurnEventKind::ToolCallOutput {
                call_id: self.call_id.clone(),
                delta,
            },
        });
    }
}

pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;

    fn supports_parallel(&self, _arguments: &Value) -> bool {
        false
    }

    fn waits_for_input(&self, _arguments: &Value) -> bool {
        false
    }

    fn requires_image_input(&self) -> bool {
        false
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution>;
}

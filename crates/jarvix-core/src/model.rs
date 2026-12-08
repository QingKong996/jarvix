use futures_util::stream::BoxStream;
use thiserror::Error;

pub trait ModelAdapter: Send + Sync {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_>;
}

#[derive(Debug, Clone)]
pub struct ModelRequest {
    pub model: String,
    pub prompt: String,
}

pub type ModelStream<'a> = BoxStream<'a, Result<ModelEvent, ModelError>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelEvent {
    ThinkingDelta(String),
    TextDelta(String),
    Completed,
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct ModelError(pub String);

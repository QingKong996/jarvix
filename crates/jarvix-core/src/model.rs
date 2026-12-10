use futures_util::stream::BoxStream;
use thiserror::Error;

pub trait ModelAdapter: Send + Sync {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_>;
}

#[derive(Debug, Clone)]
pub struct ModelRequest {
    pub model: String,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    User(UserMessage),
    Assistant(AssistantMessage),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserMessage {
    pub content: Vec<UserContent>,
}

impl UserMessage {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![UserContent::Text(TextContent { text: text.into() })],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserContent {
    Text(TextContent),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssistantMessage {
    pub content: Vec<AssistantContent>,
}

impl AssistantMessage {
    pub(crate) fn has_text(&self) -> bool {
        self.content.iter().any(|content| {
            matches!(
                content,
                AssistantContent::Text(TextContent { text }) if !text.trim().is_empty()
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssistantContent {
    Thinking(ThinkingContent),
    Text(TextContent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextContent {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThinkingContent {
    pub text: Option<String>,
    pub signature: Option<String>,
}

pub type ModelStream<'a> = BoxStream<'a, Result<ModelEvent, ModelError>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelEvent {
    ThinkingDelta(String),
    TextDelta(String),
    Completed(AssistantMessage),
}

#[derive(Debug, Error)]
#[error("{0}")]
pub struct ModelError(pub String);

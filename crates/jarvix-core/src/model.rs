use std::{fmt, sync::Arc, time::Duration};

use futures_util::stream::BoxStream;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::tool::ToolDefinition;

pub trait ModelAdapter: Send + Sync {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_>;

    /// Return a stable revision to cache estimates. Change it when estimation rules change.
    fn token_estimate_revision(&self) -> Option<u64> {
        None
    }

    fn estimate_message_tokens(
        &self,
        _model: &str,
        _options: &ModelOptions,
        message: &Message,
    ) -> u64 {
        crate::compact::estimate_message_tokens(message)
    }

    fn estimate_tokens(
        &self,
        model: &str,
        options: &ModelOptions,
        system: Option<&str>,
        messages: &[Message],
    ) -> u64 {
        let base = system.map_or(0, |text| crate::compact::estimate_text_tokens(text) + 4);
        base + messages
            .iter()
            .map(|message| self.estimate_message_tokens(model, options, message))
            .sum::<u64>()
    }
}

impl<T: ModelAdapter + ?Sized> ModelAdapter for Arc<T> {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        (**self).stream(request)
    }

    fn token_estimate_revision(&self) -> Option<u64> {
        (**self).token_estimate_revision()
    }

    fn estimate_message_tokens(
        &self,
        model: &str,
        options: &ModelOptions,
        message: &Message,
    ) -> u64 {
        (**self).estimate_message_tokens(model, options, message)
    }

    fn estimate_tokens(
        &self,
        model: &str,
        options: &ModelOptions,
        system: Option<&str>,
        messages: &[Message],
    ) -> u64 {
        (**self).estimate_tokens(model, options, system, messages)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    #[serde(alias = "none", alias = "zero")]
    Off,
    #[serde(alias = "minimal")]
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningEffort {
    pub const ALL: [Self; 6] = [
        Self::Off,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::XHigh,
        Self::Max,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "zero" => Some(Self::Off),
            "minimal" | "low" => Some(Self::Low),
            "medium" | "med" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "extra_high" | "extra-high" => Some(Self::XHigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }
}

impl fmt::Display for ReasoningEffort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonSchema {
    pub name: String,
    pub description: Option<String>,
    pub schema: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelOptions {
    pub reasoning_effort: Option<ReasoningEffort>,
    pub max_output_tokens: Option<u32>,
    pub supports_images: bool,
    pub prompt_cache_key: Option<String>,
    pub response_format: Option<JsonSchema>,
}

#[derive(Debug, Clone)]
pub struct ModelRequest {
    pub model: String,
    pub options: ModelOptions,
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    System(SystemMessage),
    User(UserMessage),
    Assistant(AssistantMessage),
    ToolResult(ToolResultMessage),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemMessage {
    pub text: String,
}

impl SystemMessage {
    pub fn text(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMessage {
    pub content: Vec<UserContent>,
}

impl UserMessage {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![UserContent::Text(TextContent { text: text.into() })],
        }
    }

    pub fn with_images(text: impl Into<String>, images: Vec<ImageContent>) -> Self {
        let text = text.into();
        let mut content = Vec::with_capacity(1 + images.len());
        if !text.trim().is_empty() || images.is_empty() {
            content.push(UserContent::Text(TextContent { text }));
        }
        content.extend(images.into_iter().map(UserContent::Image));
        Self { content }
    }

    pub fn has_images(&self) -> bool {
        self.content
            .iter()
            .any(|part| matches!(part, UserContent::Image(_)))
    }

    pub fn images(&self) -> impl Iterator<Item = &ImageContent> {
        self.content.iter().filter_map(|part| match part {
            UserContent::Image(image) => Some(image),
            UserContent::Text(_) => None,
        })
    }

    pub fn text_body(&self) -> String {
        let mut out = String::new();
        for part in &self.content {
            if let UserContent::Text(TextContent { text }) = part {
                if !out.is_empty() && !text.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    pub fn inline_text(&self, mut image_label: impl FnMut(usize) -> String) -> String {
        let mut out = String::new();
        let mut image_index = 0_usize;
        let mut prev_was_image = false;
        for part in &self.content {
            match part {
                UserContent::Text(TextContent { text }) if !text.is_empty() => {
                    if prev_was_image && !text.starts_with(char::is_whitespace) {
                        out.push(' ');
                    }
                    out.push_str(text);
                    prev_was_image = false;
                }
                UserContent::Text(_) => {}
                UserContent::Image(_) => {
                    image_index += 1;
                    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
                        out.push(' ');
                    }
                    out.push_str(&image_label(image_index));
                    prev_was_image = true;
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UserContent {
    Text(TextContent),
    Image(ImageContent),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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

    pub fn tool_calls(&self) -> impl Iterator<Item = &ToolCallContent> {
        self.content.iter().filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(call),
            _ => None,
        })
    }

    pub fn has_tool_calls(&self) -> bool {
        self.tool_calls().next().is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AssistantContent {
    Thinking(ThinkingContent),
    Text(TextContent),
    ToolCall(ToolCallContent),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextContent {
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinkingContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallContent {
    pub call_id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageContent {
    pub media_type: String,
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResultMessage {
    pub call_id: String,
    pub tool_name: String,
    pub content: Vec<ToolResultContent>,
    pub is_error: bool,
}

impl ToolResultMessage {
    pub fn text(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        text: impl Into<String>,
        is_error: bool,
    ) -> Self {
        Self::with_images(call_id, tool_name, text, Vec::new(), is_error)
    }

    pub fn with_images(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        text: impl Into<String>,
        images: Vec<ImageContent>,
        is_error: bool,
    ) -> Self {
        let mut content = Vec::with_capacity(1 + images.len());
        content.push(ToolResultContent::Text(TextContent { text: text.into() }));
        content.extend(images.into_iter().map(ToolResultContent::Image));
        Self {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            content,
            is_error,
        }
    }

    pub fn has_images(&self) -> bool {
        self.content
            .iter()
            .any(|part| matches!(part, ToolResultContent::Image(_)))
    }

    pub fn images(&self) -> impl Iterator<Item = &ImageContent> {
        self.content.iter().filter_map(|part| match part {
            ToolResultContent::Image(image) => Some(image),
            ToolResultContent::Text(_) => None,
        })
    }

    pub fn text_body(&self) -> String {
        let mut out = String::new();
        for part in &self.content {
            if let ToolResultContent::Text(TextContent { text }) = part {
                if !out.is_empty() && !text.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolResultContent {
    Text(TextContent),
    Image(ImageContent),
}

pub type ModelStream<'a> = BoxStream<'a, Result<ModelEvent, ModelError>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelEvent {
    ThinkingDelta(String),
    TextDelta(String),
    Usage(TokenUsage),
    Completed(AssistantMessage),
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct ModelError {
    pub message: String,
    pub retryable: bool,
    pub retry_after: Option<Duration>,
}

impl ModelError {
    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            retry_after: None,
        }
    }

    pub fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            retry_after: None,
        }
    }

    pub fn with_retry_after(mut self, retry_after: Option<Duration>) -> Self {
        self.retry_after = retry_after;
        self
    }
}

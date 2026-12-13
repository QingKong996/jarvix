use ::genai::{
    self, ModelIden,
    adapter::AdapterKind,
    chat::{
        ChatMessage, ChatOptions, ChatRequest, ChatRole, ChatStreamEvent, ContentPart,
        MessageContent, ReasoningEffort as GenaiReasoningEffort, StopReason, StreamEnd, Tool,
        ToolCall, ToolResponse, Usage,
    },
};
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use jarvix_core::{
    AssistantContent, AssistantMessage, Message, ModelAdapter, ModelError, ModelEvent,
    ModelRequest, ModelStream, ReasoningEffort, TextContent, ThinkingContent, TokenUsage,
    ToolCallContent, ToolDefinition, UserContent,
};
use serde_json::Value;

use crate::routing::ProviderRouter;

#[cfg(test)]
mod tests;

pub struct GenaiAdapter {
    client: genai::Client,
    router: ProviderRouter,
}

impl GenaiAdapter {
    pub fn new() -> Result<Self, ModelError> {
        Self::with_router(ProviderRouter::default())
    }

    pub fn with_router(router: ProviderRouter) -> Result<Self, ModelError> {
        let client = genai::Client::builder()
            .build()
            .map_err(|_| ModelError("could not initialize the model client".into()))?;
        Ok(Self { client, router })
    }

    pub fn from_client_with_router(client: genai::Client, router: ProviderRouter) -> Self {
        Self { client, router }
    }
}

impl From<genai::Client> for GenaiAdapter {
    fn from(client: genai::Client) -> Self {
        Self {
            client,
            router: ProviderRouter::default(),
        }
    }
}

impl ModelAdapter for GenaiAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        stream::once(async move {
            let (target, extra_headers) = self
                .router
                .resolve_target(&self.client, request.model.trim())
                .await
                .map_err(model_error)?;
            let inline_system = supports_inline_system(&target.model);
            let messages = build_chat_messages(request.messages, inline_system);
            let mut chat = ChatRequest::from_messages(messages);
            if let Some(system) = request.system {
                chat = chat.with_system(system);
            }
            if !request.tools.is_empty() {
                chat = chat.with_tools(request.tools.into_iter().map(to_genai_tool));
            }
            let mut options = ChatOptions::default()
                .with_capture_usage(true)
                .with_capture_content(true)
                .with_capture_reasoning_content(true)
                .with_capture_tool_calls(true);
            if let Some(effort) = request.options.reasoning_effort {
                options = options.with_reasoning_effort(to_genai_reasoning_effort(effort));
            }
            if let Some(max_tokens) = request.options.max_output_tokens {
                options = options.with_max_tokens(max_tokens);
            }
            if !extra_headers.is_empty() {
                options = options.with_extra_headers(extra_headers);
            }
            let response = self
                .client
                .exec_chat_stream(target, chat, Some(&options))
                .await
                .map_err(model_error)?;
            Ok::<_, ModelError>(model_events(response.stream))
        })
        .try_flatten()
        .boxed()
    }
}

fn to_genai_reasoning_effort(effort: ReasoningEffort) -> GenaiReasoningEffort {
    match effort {
        ReasoningEffort::Off => GenaiReasoningEffort::Zero,
        ReasoningEffort::Low => GenaiReasoningEffort::Low,
        ReasoningEffort::Medium => GenaiReasoningEffort::Medium,
        ReasoningEffort::High => GenaiReasoningEffort::High,
        ReasoningEffort::XHigh => GenaiReasoningEffort::XHigh,
        ReasoningEffort::Max => GenaiReasoningEffort::Max,
    }
}

fn supports_inline_system(model: &ModelIden) -> bool {
    match model.adapter_kind {
        AdapterKind::Anthropic
        | AdapterKind::MiniMax
        | AdapterKind::Gemini
        | AdapterKind::GeminiIx
        | AdapterKind::Vertex
        | AdapterKind::BedrockApi
        | AdapterKind::Cohere => false,
        AdapterKind::Baidu => !model.model_name.namespace_is("baidu-coding-anthropic"),
        AdapterKind::OpenCodeGo => !model
            .model_name
            .namespace_and_name()
            .1
            .to_ascii_lowercase()
            .starts_with("minimax-"),
        AdapterKind::OpenAI
        | AdapterKind::OpenAIResp
        | AdapterKind::Fireworks
        | AdapterKind::Together
        | AdapterKind::Groq
        | AdapterKind::Aihubmix
        | AdapterKind::Kimi
        | AdapterKind::Mimo
        | AdapterKind::Moonshot
        | AdapterKind::Nebius
        | AdapterKind::Xai
        | AdapterKind::DeepSeek
        | AdapterKind::Mistral
        | AdapterKind::Zai
        | AdapterKind::BigModel
        | AdapterKind::Aliyun
        | AdapterKind::QwenCloud
        | AdapterKind::Ollama
        | AdapterKind::OllamaCloud
        | AdapterKind::Omlx
        | AdapterKind::GithubCopilot
        | AdapterKind::OpenRouter
        | AdapterKind::AtlasCloud
        | AdapterKind::Requesty
        | AdapterKind::ApiRoute
        | AdapterKind::Heabsy
        | AdapterKind::Runcrate
        | AdapterKind::CloudGpu
        | AdapterKind::Cheapaimodel
        | AdapterKind::StandardCompute
        | AdapterKind::UberLlm
        | AdapterKind::Llmtr
        | AdapterKind::Morse
        | AdapterKind::Custom(_) => true,
    }
}

fn build_chat_messages(messages: Vec<Message>, inline_system: bool) -> Vec<ChatMessage> {
    let mut out: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    for message in messages {
        let converted = to_chat_message(message, inline_system);
        if !inline_system
            && converted.role == ChatRole::User
            && let Some(last) = out.last_mut()
            && last.role == ChatRole::User
        {
            for part in converted.content.into_parts() {
                last.content.push(part);
            }
            continue;
        }
        out.push(converted);
    }
    out
}

fn to_genai_tool(definition: ToolDefinition) -> Tool {
    Tool::new(definition.name)
        .with_description(definition.description)
        .with_schema(definition.parameters)
}

fn to_chat_message(message: Message, inline_system: bool) -> ChatMessage {
    match message {
        Message::System(system) => {
            if inline_system {
                ChatMessage::system(system.text)
            } else {
                ChatMessage::user(format!(
                    "<system-reminder>\n{}\n</system-reminder>",
                    system.text.trim()
                ))
            }
        }
        Message::User(user) => {
            let content: MessageContent = user
                .content
                .into_iter()
                .map(|content| match content {
                    UserContent::Text(TextContent { text }) => ContentPart::Text(text),
                })
                .collect();
            ChatMessage::user(content)
        }
        Message::Assistant(assistant) => {
            let mut parts = Vec::new();
            for content in assistant.content {
                match content {
                    AssistantContent::Thinking(thinking) => {
                        if let Some(signature) = thinking.signature {
                            parts.push(ContentPart::ThoughtSignature(signature));
                        }
                        if let Some(text) = thinking.text {
                            parts.push(ContentPart::ReasoningContent(text));
                        }
                    }
                    AssistantContent::Text(TextContent { text }) if !text.is_empty() => {
                        parts.push(ContentPart::Text(text));
                    }
                    AssistantContent::Text(_) => {}
                    AssistantContent::ToolCall(call) => {
                        parts.push(ContentPart::ToolCall(ToolCall {
                            call_id: call.call_id,
                            fn_name: call.name,
                            fn_arguments: call.arguments,
                            thought_signatures: None,
                        }));
                    }
                }
            }
            ChatMessage::assistant(MessageContent::from_parts(parts))
        }
        Message::ToolResult(result) => {
            let body = result.text_body();
            let response = ToolResponse::new(result.call_id, body).with_fn_name(result.tool_name);
            ChatMessage::tool(MessageContent::from_tool_responses(vec![response]))
        }
    }
}

fn model_events(
    events: impl Stream<Item = genai::Result<ChatStreamEvent>>,
) -> impl Stream<Item = Result<ModelEvent, ModelError>> {
    let mut streamed_thinking = String::new();
    let mut streamed_text = String::new();
    events.flat_map(move |event| {
        let mut out = Vec::new();
        match event {
            Ok(ChatStreamEvent::Chunk(chunk)) => {
                streamed_text.push_str(&chunk.content);
                out.push(Ok(ModelEvent::TextDelta(chunk.content)));
            }
            Ok(ChatStreamEvent::ReasoningChunk(chunk)) => {
                streamed_thinking.push_str(&chunk.content);
                out.push(Ok(ModelEvent::ThinkingDelta(chunk.content)));
            }
            Ok(ChatStreamEvent::End(end)) => {
                if let Some(remaining) = end
                    .captured_reasoning_content
                    .as_deref()
                    .and_then(|text| text.strip_prefix(streamed_thinking.as_str()))
                    .filter(|text| !text.is_empty())
                {
                    streamed_thinking.push_str(remaining);
                    out.push(Ok(ModelEvent::ThinkingDelta(remaining.to_owned())));
                }
                if let Some(usage) = end.captured_usage.as_ref().and_then(to_token_usage) {
                    out.push(Ok(ModelEvent::Usage(usage)));
                }
                out.push(model_end(end, &streamed_thinking, &streamed_text));
            }
            Ok(
                ChatStreamEvent::Start
                | ChatStreamEvent::ToolCallChunk(_)
                | ChatStreamEvent::ThoughtSignatureChunk(_)
                | ChatStreamEvent::Heartbeat,
            ) => {}
            Err(error) => out.push(Err(model_error(error))),
        }
        stream::iter(out)
    })
}

fn assistant_message(
    end: &StreamEnd,
    streamed_thinking: &str,
    streamed_text: &str,
) -> AssistantMessage {
    let mut content = Vec::new();
    if let Some(captured) = &end.captured_content {
        let mut parts = captured.parts().iter().peekable();
        while let Some(part) = parts.next() {
            match part {
                ContentPart::ThoughtSignature(signature) => {
                    let text = match parts.peek() {
                        Some(ContentPart::ReasoningContent(text)) => {
                            parts.next();
                            Some(text.clone())
                        }
                        _ => None,
                    };
                    content.push(AssistantContent::Thinking(ThinkingContent {
                        text,
                        signature: Some(signature.clone()),
                    }));
                }
                ContentPart::ReasoningContent(text) if !text.is_empty() => {
                    content.push(AssistantContent::Thinking(ThinkingContent {
                        text: Some(text.clone()),
                        signature: None,
                    }));
                }
                ContentPart::Text(text) if !text.is_empty() => {
                    content.push(AssistantContent::Text(TextContent { text: text.clone() }));
                }
                ContentPart::ToolCall(call) => {
                    content.push(AssistantContent::ToolCall(ToolCallContent {
                        call_id: call.call_id.clone(),
                        name: call.fn_name.clone(),
                        arguments: call.fn_arguments.clone(),
                    }));
                }
                _ => {}
            }
        }
    }

    let reasoning = end
        .captured_reasoning_content
        .as_deref()
        .filter(|text| !text.is_empty())
        .or_else(|| (!streamed_thinking.is_empty()).then_some(streamed_thinking));

    if let Some(reasoning) = reasoning {
        let thinking_indices: Vec<_> = content
            .iter()
            .enumerate()
            .filter_map(|(index, part)| {
                matches!(part, AssistantContent::Thinking(_)).then_some(index)
            })
            .collect();

        match thinking_indices.as_slice() {
            [] => content.insert(
                0,
                AssistantContent::Thinking(ThinkingContent {
                    text: Some(reasoning.to_owned()),
                    signature: None,
                }),
            ),
            [index]
                if matches!(
                    &content[*index],
                    AssistantContent::Thinking(ThinkingContent { text: None, .. })
                ) =>
            {
                if let AssistantContent::Thinking(thinking) = &mut content[*index] {
                    thinking.text = Some(reasoning.to_owned());
                }
            }
            [.., last]
                if thinking_indices.iter().all(|&index| {
                    matches!(
                        &content[index],
                        AssistantContent::Thinking(ThinkingContent { text: None, .. })
                    )
                }) =>
            {
                content.insert(
                    last + 1,
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some(reasoning.to_owned()),
                        signature: None,
                    }),
                );
            }
            _ => {}
        }
    }

    let has_text = content
        .iter()
        .any(|part| matches!(part, AssistantContent::Text(_)));
    if !has_text && !streamed_text.is_empty() {
        content.push(AssistantContent::Text(TextContent {
            text: streamed_text.to_owned(),
        }));
    }

    AssistantMessage { content }
}

fn to_token_usage(usage: &Usage) -> Option<TokenUsage> {
    let input_tokens = usage
        .prompt_tokens
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0);
    let output_tokens = usage
        .completion_tokens
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or(0);
    let total_tokens = usage
        .total_tokens
        .and_then(|value| u64::try_from(value).ok())
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));
    if input_tokens == 0 && output_tokens == 0 && total_tokens == 0 {
        return None;
    }
    let cached_tokens = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.cached_tokens)
        .and_then(|value| u64::try_from(value).ok());
    Some(TokenUsage {
        input_tokens,
        output_tokens,
        total_tokens,
        cached_tokens,
    })
}

fn model_end(
    end: StreamEnd,
    streamed_thinking: &str,
    streamed_text: &str,
) -> Result<ModelEvent, ModelError> {
    match end.captured_stop_reason {
        Some(StopReason::Completed(_) | StopReason::StopSequence(_) | StopReason::ToolCall(_)) => {
            Ok(ModelEvent::Completed(assistant_message(
                &end,
                streamed_thinking,
                streamed_text,
            )))
        }
        Some(StopReason::MaxTokens(_)) => Err(ModelError("output token limit reached".into())),
        Some(StopReason::ContentFilter(_)) => {
            Err(ModelError("response filtered by the model provider".into()))
        }
        Some(StopReason::Other(_)) => Err(ModelError("model stopped for an unknown reason".into())),
        None => Err(ModelError(
            "model stream ended without a stop reason".into(),
        )),
    }
}

const MAX_PROVIDER_ERROR_CHARS: usize = 240;

fn extract_provider_message_value(value: &Value) -> Option<&str> {
    let root = match value {
        Value::Array(items) => items.first()?,
        other => other,
    };
    let candidate = root
        .get("error")
        .and_then(|err| {
            err.get("message")
                .and_then(Value::as_str)
                .or_else(|| err.as_str())
        })
        .or_else(|| root.get("message").and_then(Value::as_str))
        .or_else(|| root.get("detail").and_then(Value::as_str))?;
    let trimmed = candidate.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn clean_error_snippet(raw: &str) -> String {
    let mut out = String::new();
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    let mut chars = out.chars();
    let truncated: String = chars.by_ref().take(MAX_PROVIDER_ERROR_CHARS).collect();
    if chars.next().is_some() {
        format!("{truncated}…")
    } else {
        truncated
    }
}

fn format_http_error(status: u16, body: &str) -> ModelError {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| extract_provider_message_value(&value).map(clean_error_snippet));
    match detail {
        Some(message) => ModelError(format!(
            "model request failed with HTTP {status}: {message}"
        )),
        None => ModelError(format!("model request failed with HTTP {status}")),
    }
}

fn format_genai_error(error: &genai::Error) -> ModelError {
    if let genai::Error::WebStream { error: inner, .. } = error
        && let Some(boxed) = inner.downcast_ref::<genai::Error>()
    {
        return format_genai_error(boxed);
    }
    match error {
        genai::Error::HttpError { status, body, .. }
        | genai::Error::StreamResponseNotSse { status, body, .. }
        | genai::Error::WebModelCall {
            webc_error: genai::webc::Error::ResponseFailedStatus { status, body, .. },
            ..
        }
        | genai::Error::WebAdapterCall {
            webc_error: genai::webc::Error::ResponseFailedStatus { status, body, .. },
            ..
        } => format_http_error(status.as_u16(), body),
        genai::Error::RequiresApiKey { .. }
        | genai::Error::NoAuthResolver { .. }
        | genai::Error::NoAuthData { .. }
        | genai::Error::Resolver { .. } => {
            ModelError("could not resolve model provider configuration".into())
        }
        genai::Error::ChatResponse { body, .. } => match extract_provider_message_value(body) {
            Some(msg) => ModelError(format!(
                "model request failed: {}",
                clean_error_snippet(msg)
            )),
            None => ModelError("model provider returned an invalid response".into()),
        },
        genai::Error::StreamParse { .. } => {
            ModelError("model provider returned an invalid response".into())
        }
        genai::Error::WebStream { .. } => ModelError("model connection was interrupted".into()),
        _ => ModelError("model request failed".into()),
    }
}

fn model_error(error: genai::Error) -> ModelError {
    format_genai_error(&error)
}

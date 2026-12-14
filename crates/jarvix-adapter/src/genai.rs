use ::genai::{
    self, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{
        CacheControl, ChatMessage, ChatOptions, ChatRequest, ChatRole, ChatStreamEvent,
        ContentPart, MessageContent, MessageOptions, ReasoningEffort as GenaiReasoningEffort,
        StopReason, StreamEnd, Tool, ToolCall, ToolResponse, Usage,
    },
};
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use jarvix_core::{
    AssistantContent, AssistantMessage, DEFAULT_IMAGE_TOKENS, ImageContent, Message, ModelAdapter,
    ModelError, ModelEvent, ModelOptions, ModelRequest, ModelStream, ReasoningEffort, TextContent,
    ThinkingContent, TokenUsage, ToolCallContent, ToolDefinition, ToolResultContent,
    ToolResultMessage, UserContent, estimate_message_tokens_with_image,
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
            let cache_key = request
                .options
                .prompt_cache_key
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty());
            let anthropic_cache =
                cache_key.is_some() && supports_anthropic_prompt_cache(&target.model);
            let mut messages = build_chat_messages(
                request.messages,
                &target.model,
                request.options.supports_images,
            );
            if anthropic_cache {
                apply_anthropic_cache_breakpoints(&mut messages);
            }
            let mut tools: Vec<Tool> = request.tools.into_iter().map(to_genai_tool).collect();
            let mut chat = if anthropic_cache {
                if let Some(system) = request.system.filter(|text| !text.trim().is_empty()) {
                    messages.insert(
                        0,
                        ChatMessage::system(system).with_options(CacheControl::Ephemeral),
                    );
                } else if let Some(last_tool) = tools.last_mut() {
                    last_tool.cache_control = Some(CacheControl::Ephemeral);
                }
                ChatRequest::from_messages(messages)
            } else {
                let mut chat = ChatRequest::from_messages(messages);
                if let Some(system) = request.system {
                    chat = chat.with_system(system);
                }
                chat
            };
            if !tools.is_empty() {
                chat = chat.with_tools(tools);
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
            if let Some(key) = cache_key
                && supports_openai_prompt_cache_key(&target)
            {
                options = options.with_prompt_cache_key(key);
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

    fn estimate_message_tokens(
        &self,
        model: &str,
        options: &ModelOptions,
        message: &Message,
    ) -> u64 {
        if !options.supports_images {
            return estimate_message_tokens_with_image(message, |_| 0);
        }
        let adapter_kind = self.router.resolve_adapter_kind(&self.client, model.trim());
        estimate_message_tokens_with_image(message, |image| {
            estimate_image_tokens(adapter_kind, image)
        })
    }
}

fn estimate_image_tokens(adapter_kind: Option<AdapterKind>, image: &ImageContent) -> u64 {
    let (Some(width), Some(height)) = (image.width, image.height) else {
        return DEFAULT_IMAGE_TOKENS;
    };
    if width == 0 || height == 0 {
        return DEFAULT_IMAGE_TOKENS;
    }
    match adapter_kind {
        Some(AdapterKind::Anthropic | AdapterKind::MiniMax | AdapterKind::BedrockApi) => {
            let w = f64::from(width);
            let h = f64::from(height);
            let scale = 1.0_f64
                .min(1568.0 / w.max(h))
                .min((1_150_000.0 / (w * h)).sqrt());
            ((w * scale) * (h * scale) / 750.0).ceil() as u64
        }
        Some(AdapterKind::Gemini | AdapterKind::GeminiIx | AdapterKind::Vertex) => {
            u64::from(width.div_ceil(768)) * u64::from(height.div_ceil(768)) * 258
        }
        _ => {
            let w = f64::from(width);
            let h = f64::from(height);
            let s1 = 1.0_f64.min(2048.0 / w.max(h));
            let (w1, h1) = (w * s1, h * s1);
            let s2 = 1.0_f64.min(768.0 / w1.min(h1));
            let w2 = (w1 * s2).ceil() as u32;
            let h2 = (h1 * s2).ceil() as u32;
            u64::from(w2.div_ceil(512)) * u64::from(h2.div_ceil(512)) * 170 + 85
        }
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

fn supports_anthropic_prompt_cache(model: &ModelIden) -> bool {
    match model.adapter_kind {
        AdapterKind::Anthropic | AdapterKind::MiniMax => true,
        AdapterKind::Baidu => model.model_name.namespace_is("baidu-coding-anthropic"),
        AdapterKind::OpenCodeGo => model
            .model_name
            .namespace_and_name()
            .1
            .to_ascii_lowercase()
            .starts_with("minimax-"),
        _ => false,
    }
}

fn supports_openai_prompt_cache_key(target: &ServiceTarget) -> bool {
    match target.model.adapter_kind {
        AdapterKind::OpenAIResp => true,
        AdapterKind::OpenAI => is_openai_official_endpoint(target.endpoint.base_url()),
        _ => false,
    }
}

fn is_openai_official_endpoint(base_url: &str) -> bool {
    base_url
        .strip_prefix("https://api.openai.com")
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('/'))
}

fn apply_anthropic_cache_breakpoints(messages: &mut [ChatMessage]) {
    let mut marked = 0_usize;
    let mut armed = true;
    for msg in messages.iter_mut().rev() {
        match msg.role {
            ChatRole::User | ChatRole::Tool if armed => {
                msg.options =
                    Some(MessageOptions::default().with_cache_control(CacheControl::Ephemeral));
                marked += 1;
                armed = false;
                if marked == 2 {
                    break;
                }
            }
            ChatRole::Assistant => {
                armed = true;
            }
            _ => {}
        }
    }
}

struct ToolImageBatch {
    call_id: String,
    tool_name: String,
    images: Vec<ImageContent>,
}

fn push_or_merge(out: &mut Vec<ChatMessage>, converted: ChatMessage, inline_system: bool) {
    if !inline_system
        && converted.role == ChatRole::User
        && let Some(last) = out.last_mut()
        && last.role == ChatRole::User
    {
        for part in converted.content.into_parts() {
            last.content.push(part);
        }
        return;
    }
    out.push(converted);
}

fn split_tool_result(result: ToolResultMessage) -> (ToolResponse, ToolImageBatch) {
    let body = result.text_body();
    let images: Vec<ImageContent> = result
        .content
        .into_iter()
        .filter_map(|part| match part {
            ToolResultContent::Image(image) => Some(image),
            ToolResultContent::Text(_) => None,
        })
        .collect();
    let response =
        ToolResponse::new(result.call_id.clone(), body).with_fn_name(result.tool_name.clone());
    (
        response,
        ToolImageBatch {
            call_id: result.call_id,
            tool_name: result.tool_name,
            images,
        },
    )
}

fn append_tool_image_parts(parts: &mut Vec<ContentPart>, batch: ToolImageBatch) {
    if batch.images.is_empty() {
        return;
    }
    parts.push(ContentPart::Text(format!(
        "Image returned by {} ({}):",
        batch.tool_name, batch.call_id
    )));
    for image in batch.images {
        parts.push(ContentPart::from_binary_base64(
            image.media_type,
            image.data,
            None,
        ));
    }
}

fn build_chat_messages(
    messages: Vec<Message>,
    model: &ModelIden,
    supports_images: bool,
) -> Vec<ChatMessage> {
    let inline_system = supports_inline_system(model);
    let merge_tool_images = !inline_system && model.adapter_kind != AdapterKind::Cohere;
    let mut out: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    let mut iter = messages.into_iter().peekable();
    while let Some(message) = iter.next() {
        let Message::ToolResult(first) = message else {
            let converted = to_chat_message(message, inline_system, supports_images);
            push_or_merge(&mut out, converted, inline_system);
            continue;
        };
        let mut batch = vec![first];
        while let Some(next) = iter.next_if(|msg| matches!(msg, Message::ToolResult(_))) {
            if let Message::ToolResult(result) = next {
                batch.push(result);
            }
        }
        let has_images = supports_images && batch.iter().any(ToolResultMessage::has_images);
        if has_images && merge_tool_images {
            let mut parts = Vec::new();
            let mut image_parts = Vec::new();
            for result in batch {
                let (response, imgs) = split_tool_result(result);
                parts.push(ContentPart::ToolResponse(response));
                append_tool_image_parts(&mut image_parts, imgs);
            }
            parts.extend(image_parts);
            push_or_merge(
                &mut out,
                ChatMessage::user(MessageContent::from_parts(parts)),
                inline_system,
            );
            continue;
        }
        let mut image_parts = Vec::new();
        for result in batch {
            let (response, imgs) = split_tool_result(result);
            out.push(ChatMessage::tool(MessageContent::from_tool_responses(
                vec![response],
            )));
            if supports_images {
                append_tool_image_parts(&mut image_parts, imgs);
            }
        }
        if !image_parts.is_empty() {
            push_or_merge(
                &mut out,
                ChatMessage::user(MessageContent::from_parts(image_parts)),
                inline_system,
            );
        }
    }
    out
}

fn to_genai_tool(definition: ToolDefinition) -> Tool {
    Tool::new(definition.name)
        .with_description(definition.description)
        .with_schema(definition.parameters)
}

fn to_chat_message(message: Message, inline_system: bool, supports_images: bool) -> ChatMessage {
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
            let has_images = user.has_images();
            let mut parts = Vec::with_capacity(user.content.len());
            if supports_images {
                for content in user.content {
                    match content {
                        UserContent::Text(TextContent { text })
                            if !text.is_empty() && (!has_images || !text.trim().is_empty()) =>
                        {
                            parts.push(ContentPart::Text(text));
                        }
                        UserContent::Text(_) => {}
                        UserContent::Image(image) => {
                            parts.push(ContentPart::from_binary_base64(
                                image.media_type,
                                image.data,
                                None,
                            ));
                        }
                    }
                }
            } else {
                let text = user.inline_text(|idx| format!("[Image #{idx} omitted]"));
                if !text.is_empty() {
                    parts.push(ContentPart::Text(text));
                }
            }
            if parts.is_empty() {
                parts.push(ContentPart::Text(String::new()));
            }
            ChatMessage::user(MessageContent::from_parts(parts))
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
        Message::ToolResult(_) => unreachable!("tool results are batched in build_chat_messages"),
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

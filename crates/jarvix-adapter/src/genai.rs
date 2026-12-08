use ::genai::{
    self,
    chat::{ChatMessage, ChatOptions, ChatRequest, ChatStreamEvent, StopReason, StreamEnd},
};
use futures_util::{Stream, StreamExt, TryStreamExt, stream};
use jarvix_core::{ModelAdapter, ModelError, ModelEvent, ModelRequest, ModelStream};

#[cfg(test)]
mod tests;

pub struct GenaiAdapter {
    client: genai::Client,
}

impl GenaiAdapter {
    pub fn new() -> Result<Self, ModelError> {
        let client = genai::Client::builder()
            .build()
            .map_err(|_| ModelError("could not initialize the model client".into()))?;
        Ok(Self { client })
    }
}

impl ModelAdapter for GenaiAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        stream::once(async move {
            let chat = ChatRequest::from_messages(vec![ChatMessage::user(request.prompt)]);
            let options = ChatOptions::default().with_capture_reasoning_content(true);
            let response = self
                .client
                .exec_chat_stream(request.model.trim(), chat, Some(&options))
                .await
                .map_err(model_error)?;
            Ok::<_, ModelError>(model_events(response.stream))
        })
        .try_flatten()
        .boxed()
    }
}

fn model_events(
    events: impl Stream<Item = genai::Result<ChatStreamEvent>>,
) -> impl Stream<Item = Result<ModelEvent, ModelError>> {
    let mut streamed_thinking = String::new();
    events.flat_map(move |event| {
        let remaining_thinking = match &event {
            Ok(ChatStreamEvent::ReasoningChunk(chunk)) => {
                streamed_thinking.push_str(&chunk.content);
                None
            }
            Ok(ChatStreamEvent::End(end)) => end
                .captured_reasoning_content
                .as_deref()
                .and_then(|text| text.strip_prefix(streamed_thinking.as_str()))
                .filter(|text| !text.is_empty())
                .map(|text| Ok(ModelEvent::ThinkingDelta(text.to_owned()))),
            _ => None,
        };
        stream::iter(remaining_thinking.into_iter().chain(model_event(event)))
    })
}

fn model_event(event: genai::Result<ChatStreamEvent>) -> Option<Result<ModelEvent, ModelError>> {
    match event {
        Ok(ChatStreamEvent::Chunk(chunk)) => Some(Ok(ModelEvent::TextDelta(chunk.content))),
        Ok(ChatStreamEvent::ReasoningChunk(chunk)) => {
            Some(Ok(ModelEvent::ThinkingDelta(chunk.content)))
        }
        Ok(ChatStreamEvent::End(end)) => Some(model_end(end)),
        Ok(
            ChatStreamEvent::Start
            | ChatStreamEvent::ToolCallChunk(_)
            | ChatStreamEvent::ThoughtSignatureChunk(_)
            | ChatStreamEvent::Heartbeat,
        ) => None,
        Err(error) => Some(Err(model_error(error))),
    }
}

fn model_end(end: StreamEnd) -> Result<ModelEvent, ModelError> {
    match end.captured_stop_reason {
        Some(StopReason::Completed(_) | StopReason::StopSequence(_)) => Ok(ModelEvent::Completed),
        Some(StopReason::MaxTokens(_)) => Err(ModelError("output token limit reached".into())),
        Some(StopReason::ContentFilter(_)) => {
            Err(ModelError("response filtered by the model provider".into()))
        }
        Some(StopReason::ToolCall(_) | StopReason::Other(_)) => {
            Err(ModelError("model stopped for an unknown reason".into()))
        }
        None => Err(ModelError(
            "model stream ended without a stop reason".into(),
        )),
    }
}

fn model_error(error: genai::Error) -> ModelError {
    if let Some(status) = error.status() {
        return ModelError(format!(
            "model request failed with HTTP {}",
            status.as_u16()
        ));
    }
    let message = match error {
        genai::Error::RequiresApiKey { .. }
        | genai::Error::NoAuthResolver { .. }
        | genai::Error::NoAuthData { .. }
        | genai::Error::Resolver { .. } => "could not resolve model provider configuration",
        genai::Error::ChatResponse { .. } | genai::Error::StreamParse { .. } => {
            "model provider returned an invalid response"
        }
        genai::Error::WebStream { .. } => "model connection was interrupted",
        _ => "model request failed",
    };
    ModelError(message.into())
}

use ::genai::{
    ModelIden,
    adapter::AdapterKind,
    chat::{
        ChatStreamEvent, ContentPart, MessageContent, PromptTokensDetails, StopReason, StreamChunk,
        StreamEnd, Usage,
    },
};
use futures_util::{StreamExt, stream};
use jarvix_core::{
    AssistantContent, AssistantMessage, Message, TextContent, ThinkingContent, TokenUsage,
};
use serde_json::json;

use super::super::{assistant_message, model_error, model_events, to_chat_message, to_token_usage};

#[tokio::test]
async fn keeps_transport_frames_and_provider_error_details_in_the_adapter() {
    let events: Vec<_> = model_events(stream::iter([
        Ok(ChatStreamEvent::Start),
        Ok(ChatStreamEvent::Heartbeat),
        Ok(ChatStreamEvent::ThoughtSignatureChunk(StreamChunk {
            content: "opaque signature".into(),
        })),
    ]))
    .collect()
    .await;
    assert!(events.is_empty());

    for (stop_reason, expected) in [
        (
            Some(StopReason::MaxTokens("length".into())),
            "output token limit reached",
        ),
        (
            Some(StopReason::ContentFilter("safety".into())),
            "response filtered by the model provider",
        ),
        (
            Some(StopReason::Other("mystery".into())),
            "model stopped for an unknown reason",
        ),
        (None, "model stream ended without a stop reason"),
    ] {
        let end = StreamEnd {
            captured_stop_reason: stop_reason,
            ..StreamEnd::default()
        };
        let events: Vec<_> = model_events(stream::iter([Ok(ChatStreamEvent::End(end))]))
            .collect()
            .await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].as_ref().unwrap_err().0, expected);
    }

    assert_eq!(
        model_error(::genai::Error::ChatResponse {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "fixture"),
            body: json!({"error": "raw response body"}),
        })
        .0,
        "model provider returned an invalid response"
    );
    assert_eq!(
        model_error(::genai::Error::RequiresApiKey {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "gpt-4o"),
        })
        .0,
        "could not resolve model provider configuration"
    );
    assert_eq!(
        model_error(::genai::Error::WebStream {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "gpt-4o"),
            cause: "connection reset".into(),
            error: "eof".into(),
        })
        .0,
        "model connection was interrupted"
    );
}

#[test]
fn to_token_usage_filters_all_zero_and_preserves_partial_and_cached_counts() {
    assert_eq!(to_token_usage(&Usage::default()), None);

    let input_only = Usage {
        prompt_tokens: Some(12),
        completion_tokens: Some(0),
        total_tokens: Some(0),
        ..Usage::default()
    };
    assert_eq!(
        to_token_usage(&input_only),
        Some(TokenUsage {
            input_tokens: 12,
            output_tokens: 0,
            total_tokens: 0,
            cached_tokens: None,
        })
    );

    let output_only = Usage {
        prompt_tokens: Some(0),
        completion_tokens: Some(7),
        total_tokens: Some(0),
        ..Usage::default()
    };
    assert_eq!(
        to_token_usage(&output_only),
        Some(TokenUsage {
            input_tokens: 0,
            output_tokens: 7,
            total_tokens: 0,
            cached_tokens: None,
        })
    );

    let total_and_cached = Usage {
        prompt_tokens: Some(0),
        completion_tokens: Some(0),
        total_tokens: Some(99),
        prompt_tokens_details: Some(PromptTokensDetails {
            cached_tokens: Some(40),
            ..PromptTokensDetails::default()
        }),
        ..Usage::default()
    };
    assert_eq!(
        to_token_usage(&total_and_cached),
        Some(TokenUsage {
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 99,
            cached_tokens: Some(40),
        })
    );
}

#[test]
fn assistant_message_and_chat_conversion_handle_empty_parts_and_signed_thinking() {
    let converted = to_chat_message(
        Message::Assistant(AssistantMessage {
            content: vec![
                AssistantContent::Text(TextContent {
                    text: String::new(),
                }),
                AssistantContent::Text(TextContent {
                    text: "hello".into(),
                }),
            ],
        }),
        true,
    );
    let parts = converted.content.into_parts();
    assert!(
        matches!(parts.as_slice(), [ContentPart::Text(text)] if text == "hello"),
        "unexpected parts: {parts:?}"
    );

    let empty_parts_end = StreamEnd {
        captured_content: Some(MessageContent::from_parts(vec![
            ContentPart::ReasoningContent(String::new()),
            ContentPart::Text(String::new()),
            ContentPart::Text("kept".into()),
        ])),
        captured_reasoning_content: Some(String::new()),
        ..StreamEnd::default()
    };
    assert_eq!(
        assistant_message(&empty_parts_end, "fallback reasoning", ""),
        AssistantMessage {
            content: vec![
                AssistantContent::Thinking(ThinkingContent {
                    text: Some("fallback reasoning".into()),
                    signature: None,
                }),
                AssistantContent::Text(TextContent {
                    text: "kept".into(),
                }),
            ],
        }
    );

    let single_populated = StreamEnd {
        captured_content: Some(MessageContent::from_parts(vec![
            ContentPart::ThoughtSignature("sig-1".into()),
            ContentPart::ReasoningContent("original".into()),
        ])),
        captured_reasoning_content: Some("should-not-overwrite".into()),
        ..StreamEnd::default()
    };
    assert_eq!(
        assistant_message(&single_populated, "", ""),
        AssistantMessage {
            content: vec![AssistantContent::Thinking(ThinkingContent {
                text: Some("original".into()),
                signature: Some("sig-1".into()),
            })],
        }
    );

    let multi_opaque = StreamEnd {
        captured_content: Some(MessageContent::from_parts(vec![
            ContentPart::ThoughtSignature("sig-a".into()),
            ContentPart::ThoughtSignature("sig-b".into()),
            ContentPart::Text("answer".into()),
        ])),
        captured_reasoning_content: Some("combined thought".into()),
        ..StreamEnd::default()
    };
    assert_eq!(
        assistant_message(&multi_opaque, "", ""),
        AssistantMessage {
            content: vec![
                AssistantContent::Thinking(ThinkingContent {
                    text: None,
                    signature: Some("sig-a".into()),
                }),
                AssistantContent::Thinking(ThinkingContent {
                    text: None,
                    signature: Some("sig-b".into()),
                }),
                AssistantContent::Thinking(ThinkingContent {
                    text: Some("combined thought".into()),
                    signature: None,
                }),
                AssistantContent::Text(TextContent {
                    text: "answer".into(),
                }),
            ],
        }
    );

    let multi_mixed = StreamEnd {
        captured_content: Some(MessageContent::from_parts(vec![
            ContentPart::ThoughtSignature("sig-a".into()),
            ContentPart::ReasoningContent("already present".into()),
            ContentPart::ThoughtSignature("sig-b".into()),
        ])),
        captured_reasoning_content: Some("do not duplicate".into()),
        ..StreamEnd::default()
    };
    assert_eq!(
        assistant_message(&multi_mixed, "", ""),
        AssistantMessage {
            content: vec![
                AssistantContent::Thinking(ThinkingContent {
                    text: Some("already present".into()),
                    signature: Some("sig-a".into()),
                }),
                AssistantContent::Thinking(ThinkingContent {
                    text: None,
                    signature: Some("sig-b".into()),
                }),
            ],
        }
    );
}

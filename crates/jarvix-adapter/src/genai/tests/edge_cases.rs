use std::{io::Write, net::TcpListener, thread};

use ::genai::{
    Client, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{
        ChatRequest, ChatStreamEvent, ContentPart, MessageContent, PromptTokensDetails, StopReason,
        StreamChunk, StreamEnd, Usage,
    },
    resolver::{AuthData, Endpoint},
    webc,
};
use futures_util::{StreamExt, stream};
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, TextContent, ThinkingContent, TokenUsage,
    TurnEventKind, TurnExitReason, TurnRequest,
};
use serde_json::json;

use super::super::{
    GenaiAdapter, assistant_message,
    error::{
        MAX_PROVIDER_ERROR_CHARS, clean_error_snippet, is_retryable_status, model_error,
        parse_retry_after_ms, parse_retry_after_value, parse_should_retry,
    },
    model_events, to_chat_message, to_token_usage,
};
use super::read_request_body;
use crate::{ProviderProtocol, ProviderRoute, ProviderRouter};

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
        assert_eq!(events[0].as_ref().unwrap_err().message, expected);
    }

    assert_eq!(
        model_error(::genai::Error::ChatResponse {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "fixture"),
            body: json!({"error": "raw response body"}),
        })
        .message,
        "model request failed: raw response body"
    );
    assert_eq!(
        model_error(::genai::Error::ChatResponse {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "fixture"),
            body: json!({"code": 123}),
        })
        .message,
        "model provider returned an invalid response"
    );
    assert_eq!(
        model_error(::genai::Error::StreamParse {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "fixture"),
            serde_error: serde_json::from_str::<serde_json::Value>("{").unwrap_err(),
        })
        .message,
        "model provider returned an invalid response"
    );
    assert_eq!(
        model_error(::genai::Error::RequiresApiKey {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "gpt-4o"),
        })
        .message,
        "could not resolve model provider configuration"
    );
    assert_eq!(
        model_error(::genai::Error::WebStream {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "gpt-4o"),
            cause: "connection reset".into(),
            error: "eof".into(),
        })
        .message,
        "model connection was interrupted"
    );

    let boxed_http = ::genai::Error::HttpError {
        status: 400u16.try_into().unwrap(),
        canonical_reason: "Bad Request".into(),
        body: r#"{"error":{"message":"invalid\n  image\tpayload"}}"#.into(),
        headers: Box::default(),
    };
    assert_eq!(
        model_error(::genai::Error::WebStream {
            model_iden: ModelIden::new(AdapterKind::DeepSeek, "deepseek-flash"),
            cause: boxed_http.to_string(),
            error: Box::new(boxed_http),
        })
        .message,
        "model request failed with HTTP 400: invalid image payload"
    );

    let boxed_not_sse = ::genai::Error::StreamResponseNotSse {
        status: 429u16.try_into().unwrap(),
        content_type: "application/json".into(),
        body: r#"[{"error":{"message":"quota exceeded"}}]"#.into(),
    };
    assert_eq!(
        model_error(::genai::Error::WebStream {
            model_iden: ModelIden::new(AdapterKind::Gemini, "gemini-2.5-pro"),
            cause: boxed_not_sse.to_string(),
            error: Box::new(boxed_not_sse),
        })
        .message,
        "model request failed with HTTP 429: quota exceeded"
    );

    assert_eq!(
        model_error(::genai::Error::WebModelCall {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "gpt-4o"),
            webc_error: webc::Error::ResponseFailedStatus {
                status: 502u16.try_into().unwrap(),
                body: "<html>Bad Gateway</html>".into(),
                headers: Box::default(),
            },
        })
        .message,
        "model request failed with HTTP 502"
    );
    assert_eq!(
        model_error(::genai::Error::WebAdapterCall {
            adapter_kind: AdapterKind::OpenAI,
            webc_error: webc::Error::ResponseFailedStatus {
                status: 422u16.try_into().unwrap(),
                body: r#"{"detail":"bad field"}"#.into(),
                headers: Box::default(),
            },
        })
        .message,
        "model request failed with HTTP 422: bad field"
    );
    assert_eq!(
        model_error(::genai::Error::HttpError {
            status: 401u16.try_into().unwrap(),
            canonical_reason: "Unauthorized".into(),
            body: r#"{"message":"bad key"}"#.into(),
            headers: Box::default(),
        })
        .message,
        "model request failed with HTTP 401: bad key"
    );
    assert_eq!(
        model_error(::genai::Error::HttpError {
            status: 400u16.try_into().unwrap(),
            canonical_reason: "Bad Request".into(),
            body: r#"{"message":"   "}"#.into(),
            headers: Box::default(),
        })
        .message,
        "model request failed with HTTP 400"
    );

    let exact = "a".repeat(MAX_PROVIDER_ERROR_CHARS);
    assert_eq!(clean_error_snippet(&exact), exact);
    let over = "a".repeat(MAX_PROVIDER_ERROR_CHARS + 5);
    assert_eq!(clean_error_snippet(&over), format!("{exact}…"));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let _ = read_request_body(&mut socket).unwrap();
        let body = r#"{"error":{"message":"You have uploaded an invalid image."}}"#;
        write!(
            socket,
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let router = ProviderRouter::new([ProviderRoute {
        id: "mock-err".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: Some(endpoint.base_url().to_owned()),
        api_key: Some("k".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);
    let core = Core::new(GenaiAdapter::with_router(router).unwrap());
    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(TurnRequest::new("mock-err::test-model", "hi"))
        .unwrap();
    let exit = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn_id
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            break reason;
        }
    };
    server.join().unwrap();
    assert_eq!(
        exit,
        TurnExitReason::Failed(
            "model request failed with HTTP 400: You have uploaded an invalid image.".into()
        )
    );
}

#[tokio::test]
async fn classifies_retryable_errors_and_honors_retry_after_and_should_retry_headers() {
    use std::time::Duration;

    use chrono::{TimeZone, Utc};
    use jarvix_core::RetryPolicy;

    for status in [408, 409, 429, 500, 502, 503, 504, 529] {
        assert!(is_retryable_status(status), "status {status} should retry");
    }
    for status in [200, 400, 401, 403, 404, 413, 422] {
        assert!(
            !is_retryable_status(status),
            "status {status} should not retry"
        );
    }

    assert_eq!(parse_should_retry("true"), Some(true));
    assert_eq!(parse_should_retry(" TRUE "), Some(true));
    assert_eq!(parse_should_retry("false"), Some(false));
    assert_eq!(parse_should_retry("maybe"), None);

    assert_eq!(
        parse_retry_after_ms("1500"),
        Some(Duration::from_millis(1_500))
    );
    assert_eq!(parse_retry_after_ms("0"), None);
    assert_eq!(parse_retry_after_ms("-5"), None);
    assert_eq!(parse_retry_after_ms("NaN"), None);

    let now = Utc.with_ymd_and_hms(2026, 12, 14, 12, 0, 0).unwrap();
    assert_eq!(
        parse_retry_after_value("3", now),
        Some(Duration::from_secs(3))
    );
    assert_eq!(
        parse_retry_after_value("1.5", now),
        Some(Duration::from_millis(1_500))
    );
    assert_eq!(parse_retry_after_value("0", now), None);
    assert_eq!(
        parse_retry_after_value("Mon, 14 Dec 2026 12:00:10 GMT", now),
        Some(Duration::from_secs(10))
    );
    assert_eq!(
        parse_retry_after_value("Mon, 14 Dec 2026 11:59:50 GMT", now),
        None
    );
    assert_eq!(parse_retry_after_value("not-a-date", now), None);

    assert!(
        model_error(::genai::Error::ChatResponse {
            model_iden: ModelIden::new(AdapterKind::Anthropic, "claude"),
            body: json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}),
        })
        .retryable
    );
    assert!(
        !model_error(::genai::Error::ChatResponse {
            model_iden: ModelIden::new(AdapterKind::Anthropic, "claude"),
            body: json!({"type": "error", "error": {"type": "invalid_request_error", "message": "bad"}}),
        })
        .retryable
    );
    assert!(
        model_error(::genai::Error::WebStream {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "gpt"),
            cause: "reset".into(),
            error: "eof".into(),
        })
        .retryable
    );
    assert!(
        !model_error(::genai::Error::RequiresApiKey {
            model_iden: ModelIden::new(AdapterKind::OpenAI, "gpt"),
        })
        .retryable
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        for attempt in 0..3 {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = read_request_body(&mut socket).unwrap();
            match attempt {
                0 => {
                    let body = r#"{"error":{"message":"slow down"}}"#;
                    write!(
                        socket,
                        "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After-Ms: 5\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
                1 => {
                    let body = r#"{"error":{"message":"overloaded"}}"#;
                    write!(
                        socket,
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nRetry-After: 0.01\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
                _ => {
                    let sse = concat!(
                        "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"recovered\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                        sse.len()
                    )
                    .unwrap();
                }
            }
        }

        let (mut socket, _) = listener.accept().unwrap();
        let _ = read_request_body(&mut socket).unwrap();
        let body = r#"{"error":{"message":"do not retry"}}"#;
        write!(
            socket,
            "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nX-Should-Retry: false\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });

    let router = ProviderRouter::new([ProviderRoute {
        id: "mock-retry".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: Some(endpoint.base_url().to_owned()),
        api_key: Some("k".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);
    let core =
        Core::new(GenaiAdapter::with_router(router).unwrap()).with_retry_policy(RetryPolicy {
            max_retries: 5,
            base_delay: Duration::from_millis(50),
            max_delay: Duration::from_millis(100),
            max_retry_after: Duration::from_secs(1),
            jitter_percent: 0,
        });
    let mut events = core.subscribe();
    let t1 = core
        .take_turn(TurnRequest::new("mock-retry::m", "hello"))
        .unwrap();
    let mut retry_delays = Vec::new();
    let exit1 = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id != t1 {
            continue;
        }
        match ev.kind {
            TurnEventKind::Retrying { delay, .. } => retry_delays.push(delay),
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };
    assert_eq!(exit1, TurnExitReason::Completed);
    assert_eq!(
        retry_delays,
        vec![Duration::from_millis(5), Duration::from_millis(10)]
    );

    let t2 = core
        .take_turn(TurnRequest::new("mock-retry::m", "no retry"))
        .unwrap();
    let mut t2_retries = 0;
    let exit2 = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id != t2 {
            continue;
        }
        match ev.kind {
            TurnEventKind::Retrying { .. } => t2_retries += 1,
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };
    server.join().unwrap();
    assert_eq!(t2_retries, 0);
    assert_eq!(
        exit2,
        TurnExitReason::Failed("model request failed with HTTP 503: do not retry".into())
    );

    let eof_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let eof_addr = eof_listener.local_addr().unwrap();
    let eof_server = thread::spawn(move || {
        let (socket, _) = eof_listener.accept().unwrap();
        drop(socket);
    });
    let raw_client = Client::new().unwrap();
    let eof_target = ServiceTarget {
        endpoint: Endpoint::from_owned(format!("http://{eof_addr}/")),
        auth: AuthData::from_single("k"),
        model: ModelIden::new(AdapterKind::OpenAI, "m"),
    };
    let eof_genai_err = raw_client
        .exec_chat(eof_target, ChatRequest::from_user("ping"), None)
        .await
        .unwrap_err();
    eof_server.join().unwrap();
    assert!(
        matches!(
            eof_genai_err,
            ::genai::Error::WebModelCall {
                webc_error: webc::Error::Reqwest(_),
                ..
            }
        ),
        "expected WebModelCall(Reqwest), got: {eof_genai_err:?}"
    );
    let eof_err = model_error(eof_genai_err);
    assert!(
        eof_err.retryable,
        "expected retryable EOF error: {eof_err:?}"
    );
    assert_eq!(eof_err.message, "model connection was interrupted");

    let closed_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);
    let closed_target = ServiceTarget {
        endpoint: Endpoint::from_owned(format!("http://{closed_addr}/")),
        auth: AuthData::from_single("k"),
        model: ModelIden::new(AdapterKind::OpenAI, "m"),
    };
    let closed_genai_err = raw_client
        .exec_chat(closed_target, ChatRequest::from_user("ping"), None)
        .await
        .unwrap_err();
    assert!(
        matches!(
            closed_genai_err,
            ::genai::Error::WebModelCall {
                webc_error: webc::Error::Reqwest(_),
                ..
            }
        ),
        "expected WebModelCall(Reqwest), got: {closed_genai_err:?}"
    );
    let closed_err = model_error(closed_genai_err);
    assert!(
        closed_err.retryable,
        "expected retryable connect error: {closed_err:?}"
    );
    assert_eq!(closed_err.message, "model connection was interrupted");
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
        false,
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

#[test]
fn merges_tool_results_with_following_steered_user_messages_for_strict_alternating_providers() {
    use ::genai::chat::ChatRole;
    use jarvix_core::{ToolResultMessage, UserMessage};

    use super::super::build_chat_messages;

    let history = vec![
        Message::User(UserMessage::text("start")),
        Message::ToolResult(ToolResultMessage::text("c1", "exec_command", "ok", false)),
        Message::User(UserMessage::text("steer one")),
        Message::User(UserMessage::text("steer two")),
    ];

    for model in [
        ModelIden::new(AdapterKind::Anthropic, "claude-sonnet-4-5"),
        ModelIden::new(AdapterKind::Gemini, "gemini-2.5-pro"),
    ] {
        let built = build_chat_messages(history.clone(), &model, true);
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].role, ChatRole::User);
        let parts = built[0].content.parts();
        assert!(matches!(parts[0], ContentPart::Text(ref t) if t == "start"));
        assert!(matches!(parts[1], ContentPart::ToolResponse(_)));
        assert!(matches!(parts[2], ContentPart::Text(ref t) if t == "steer one"));
        assert!(matches!(parts[3], ContentPart::Text(ref t) if t == "steer two"));
    }

    let openai = ModelIden::new(AdapterKind::OpenAI, "gpt-5");
    let openai_built = build_chat_messages(history, &openai, true);
    assert_eq!(openai_built.len(), 4);
    assert_eq!(openai_built[0].role, ChatRole::User);
    assert_eq!(openai_built[1].role, ChatRole::Tool);
    assert_eq!(openai_built[2].role, ChatRole::User);
    assert_eq!(openai_built[3].role, ChatRole::User);
}

#[test]
fn merges_parallel_tool_results_and_trailing_system_for_strict_alternating_providers() {
    use ::genai::chat::ChatRole;
    use jarvix_core::{ImageContent, SystemMessage, ToolResultMessage, UserMessage};

    use super::super::build_chat_messages;

    for model in [
        ModelIden::new(AdapterKind::Anthropic, "claude-sonnet-4-5"),
        ModelIden::new(AdapterKind::Gemini, "gemini-2.5-pro"),
    ] {
        let parallel = build_chat_messages(
            vec![
                Message::ToolResult(ToolResultMessage::text("c1", "exec_command", "a", false)),
                Message::ToolResult(ToolResultMessage::text("c2", "exec_command", "b", false)),
            ],
            &model,
            true,
        );
        assert_eq!(parallel.len(), 1);
        assert_eq!(parallel[0].role, ChatRole::User);
        let parts = parallel[0].content.parts();
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[0], ContentPart::ToolResponse(r) if r.call_id == "c1"));
        assert!(matches!(&parts[1], ContentPart::ToolResponse(r) if r.call_id == "c2"));

        let with_system_and_user = build_chat_messages(
            vec![
                Message::ToolResult(ToolResultMessage::text("c1", "exec_command", "a", false)),
                Message::System(SystemMessage::text("updated instructions")),
                Message::User(UserMessage::text("continue")),
            ],
            &model,
            true,
        );
        assert_eq!(with_system_and_user.len(), 1);
        assert_eq!(with_system_and_user[0].role, ChatRole::User);
        let parts = with_system_and_user[0].content.parts();
        assert_eq!(parts.len(), 3);
        assert!(matches!(&parts[0], ContentPart::ToolResponse(r) if r.call_id == "c1"));
        assert!(matches!(&parts[1], ContentPart::Text(t) if t.contains("updated instructions")));
        assert!(matches!(&parts[2], ContentPart::Text(t) if t == "continue"));

        let degraded = build_chat_messages(
            vec![
                Message::ToolResult(ToolResultMessage::with_images(
                    "c1",
                    "view_image",
                    "Loaded ui.png",
                    vec![ImageContent {
                        media_type: "image/png".into(),
                        data: "iVBORw0KGgo=".into(),
                        width: Some(100),
                        height: Some(100),
                    }],
                    false,
                )),
                Message::User(UserMessage::text("next")),
            ],
            &model,
            false,
        );
        assert_eq!(degraded.len(), 1);
        assert_eq!(degraded[0].role, ChatRole::User);
        assert!(
            degraded[0]
                .content
                .parts()
                .iter()
                .all(|part| !matches!(part, ContentPart::Binary(_)))
        );
    }
}

mod cache;
mod edge_cases;
mod images;
mod structured_output;

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

use ::genai::{
    Headers, ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{
        ChatMessage, ChatRequest, ChatRole, ChatStreamEvent, ContentPart, MessageContent,
        StopReason, StreamChunk, StreamEnd,
    },
    resolver::{AuthData, Endpoint},
};
use futures_util::{StreamExt, future::BoxFuture, stream};
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelEvent, SystemMessage, TextContent,
    ThinkingContent, Tool, ToolCallContent, ToolContext, ToolDefinition, ToolExecution,
    ToolResultMessage, TurnEventKind, TurnExitReason, TurnRequest, UserMessage,
};
use proptest::prelude::*;
use serde_json::{Value, json};

use super::{
    GenaiAdapter, build_chat_messages, model_events, supports_inline_system, to_chat_message,
};

#[tokio::test]
async fn preserves_signed_thinking_blocks_and_stream_fallbacks_across_adapter_boundaries() {
    let end = StreamEnd {
        captured_stop_reason: Some(StopReason::Completed("end_turn".into())),
        captured_content: Some(MessageContent::from_parts(vec![
            ContentPart::ThoughtSignature("sig-1".into()),
            ContentPart::ReasoningContent("Plan".into()),
            ContentPart::Text("Answer".into()),
        ])),
        captured_reasoning_content: Some("Plan".into()),
        ..StreamEnd::default()
    };

    let events: Vec<_> = model_events(stream::iter([
        Ok(ChatStreamEvent::ReasoningChunk(StreamChunk {
            content: "Plan".into(),
        })),
        Ok(ChatStreamEvent::Chunk(StreamChunk {
            content: "Answer".into(),
        })),
        Ok(ChatStreamEvent::End(end)),
    ]))
    .map(Result::unwrap)
    .collect()
    .await;

    let expected_assistant = AssistantMessage {
        content: vec![
            AssistantContent::Thinking(ThinkingContent {
                text: Some("Plan".into()),
                signature: Some("sig-1".into()),
            }),
            AssistantContent::Text(TextContent {
                text: "Answer".into(),
            }),
        ],
    };
    assert_eq!(
        events,
        vec![
            ModelEvent::ThinkingDelta("Plan".into()),
            ModelEvent::TextDelta("Answer".into()),
            ModelEvent::Completed(expected_assistant.clone()),
        ],
    );

    let message = to_chat_message(Message::Assistant(expected_assistant), true, false);
    let parts = message.content.parts();
    assert!(matches!(&parts[0], ContentPart::ThoughtSignature(sig) if sig == "sig-1"));
    assert!(matches!(&parts[1], ContentPart::ReasoningContent(text) if text == "Plan"));
    assert!(matches!(&parts[2], ContentPart::Text(text) if text == "Answer"));

    // Signature-only captured_content (Gemini style) attaches captured_reasoning_content and falls back to streamed text.
    let gemini_end = StreamEnd {
        captured_stop_reason: Some(StopReason::Completed("STOP".into())),
        captured_content: Some(MessageContent::from_parts(vec![
            ContentPart::ThoughtSignature("gem-sig".into()),
        ])),
        captured_reasoning_content: Some("Step 1. Step 2.".into()),
        ..StreamEnd::default()
    };
    let events: Vec<_> = model_events(stream::iter([
        Ok(ChatStreamEvent::ReasoningChunk(StreamChunk {
            content: "Step 1.".into(),
        })),
        Ok(ChatStreamEvent::Chunk(StreamChunk {
            content: "Result".into(),
        })),
        Ok(ChatStreamEvent::End(gemini_end)),
    ]))
    .map(Result::unwrap)
    .collect()
    .await;
    assert_eq!(
        events,
        vec![
            ModelEvent::ThinkingDelta("Step 1.".into()),
            ModelEvent::TextDelta("Result".into()),
            ModelEvent::ThinkingDelta(" Step 2.".into()),
            ModelEvent::Completed(AssistantMessage {
                content: vec![
                    AssistantContent::Thinking(ThinkingContent {
                        text: Some("Step 1. Step 2.".into()),
                        signature: Some("gem-sig".into()),
                    }),
                    AssistantContent::Text(TextContent {
                        text: "Result".into(),
                    }),
                ],
            }),
        ],
    );
}

struct TestEchoTool;

impl Tool for TestEchoTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "echo".into(),
            description: "Echo text".into(),
            parameters: json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let text = arguments["text"].as_str().unwrap_or_default().to_owned();
            context.emit_output(text.clone());
            ToolExecution {
                output: text,
                summary: "ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

#[tokio::test]
async fn sends_system_tools_and_tool_results_in_followup_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let tool_call_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Call echo\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"echo\",\"arguments\":\"{\\\"text\\\":\\\"hi\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let final_sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"All set\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let server = thread::spawn(move || {
        Ok::<_, io::Error>([
            serve_sse(&listener, tool_call_sse)?,
            serve_sse(&listener, final_sse)?,
        ])
    });
    let client = ::genai::Client::builder()
        .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test"))))
        .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
            target.endpoint = endpoint.clone();
            Ok(target)
        })
        .build()
        .unwrap();
    let core = Core::new(GenaiAdapter::from(client))
        .with_system("OS: test")
        .with_tool(TestEchoTool);
    let mut subscriber = core.subscribe();
    let id = core
        .take_turn(TurnRequest::new("deepseek::deepseek-chat", "call echo"))
        .unwrap();

    let mut received = Vec::new();
    loop {
        let event = subscriber.recv().await.unwrap();
        if event.turn_id == id {
            let done = matches!(event.kind, TurnEventKind::Exited(_));
            received.push(event.kind);
            if done {
                break;
            }
        }
    }
    assert_eq!(
        received,
        vec![
            TurnEventKind::Started,
            TurnEventKind::ThinkingDelta("Call echo".into()),
            TurnEventKind::ToolCallStarted {
                call_id: "call_1".into(),
                name: "echo".into(),
                arguments: json!({"text": "hi"}),
            },
            TurnEventKind::ToolCallOutput {
                call_id: "call_1".into(),
                delta: "hi".into(),
            },
            TurnEventKind::ToolCallFinished {
                call_id: "call_1".into(),
                summary: "ok".into(),
                is_error: false,
            },
            TurnEventKind::StepCompleted {
                summary: "ok".into(),
                history_len: 3,
                snapshot: None,
            },
            TurnEventKind::TextDelta("All set".into()),
            TurnEventKind::Exited(TurnExitReason::Completed),
        ],
    );

    let [first, second] = server.join().unwrap().unwrap();
    assert_eq!(first["messages"][0]["role"], "system");
    assert_eq!(first["messages"][0]["content"], "OS: test");
    assert_eq!(first["tools"][0]["function"]["name"], "echo");
    assert_eq!(
        first["tools"][0]["function"]["parameters"]["required"],
        json!(["text"]),
    );
    assert_eq!(second["messages"][2]["role"], "assistant");
    assert_eq!(second["messages"][2]["reasoning_content"], "Call echo");
    assert_eq!(second["messages"][2]["tool_calls"][0]["id"], "call_1",);
    assert_eq!(
        second["messages"][2]["tool_calls"][0]["function"]["name"],
        "echo",
    );
    assert_eq!(second["messages"][3]["role"], "tool");
    assert_eq!(second["messages"][3]["tool_call_id"], "call_1");
    assert_eq!(second["messages"][3]["content"], "hi");
}

#[tokio::test]
async fn streams_replies_and_sends_conversation_history_on_the_next_turn() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        Ok::<_, io::Error>([serve_reply(&listener)?, serve_reply(&listener)?])
    });
    let client = ::genai::Client::builder()
        .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test"))))
        .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
            target.endpoint = endpoint.clone();
            Ok(target)
        })
        .build()
        .unwrap();
    let core = Core::new(GenaiAdapter::from(client));
    let mut subscriber = core.subscribe();
    for prompt in ["Say hello", "Say it again"] {
        let id = core
            .take_turn(TurnRequest::new("deepseek::deepseek-chat", prompt))
            .unwrap();

        let expected = [
            TurnEventKind::Started,
            TurnEventKind::ThinkingDelta("Greeting".into()),
            TurnEventKind::TextDelta("Hello".into()),
            TurnEventKind::TextDelta(" world".into()),
            TurnEventKind::Exited(TurnExitReason::Completed),
        ];
        for expected in expected {
            let event = subscriber.recv().await.unwrap();
            assert_eq!(event.turn_id, id);
            assert_eq!(event.kind, expected);
        }
    }

    let [first, second] = server.join().unwrap().unwrap();
    assert_eq!(
        first["messages"],
        json!([{"role": "user", "content": "Say hello"}]),
    );
    assert_eq!(
        second["messages"],
        json!([
            {"role": "user", "content": "Say hello"},
            {"role": "assistant", "content": "Hello world", "reasoning_content": "Greeting"},
            {"role": "user", "content": "Say it again"},
        ]),
    );
}

fn serve_reply(listener: &TcpListener) -> io::Result<Value> {
    let response = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Greeting\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\" world\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    serve_sse(listener, response)
}

type CapturedHeaders = Vec<(String, String)>;

fn read_request(socket: &mut std::net::TcpStream) -> io::Result<(CapturedHeaders, Vec<u8>)> {
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(socket);
    let mut content_length = 0;
    let mut headers = Vec::new();
    for line in (&mut reader).lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let trimmed = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                content_length = trimmed.parse().expect("valid content length");
            }
            headers.push((name.trim().to_ascii_lowercase(), trimmed.to_owned()));
        }
    }
    let mut request = vec![0; content_length];
    reader.read_exact(&mut request)?;
    Ok((headers, request))
}

fn read_request_body(socket: &mut std::net::TcpStream) -> io::Result<Vec<u8>> {
    read_request(socket).map(|(_, body)| body)
}

fn serve_sse_with_headers(
    listener: &TcpListener,
    response: &str,
) -> io::Result<(Vec<(String, String)>, Value)> {
    let (mut socket, _) = listener.accept()?;
    let (headers, request) = read_request(&mut socket)?;

    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len(),
    )?;
    Ok((
        headers,
        serde_json::from_slice(&request).expect("valid request JSON"),
    ))
}

fn serve_sse(listener: &TcpListener, response: &str) -> io::Result<Value> {
    serve_sse_with_headers(listener, response).map(|(_, body)| body)
}

fn serve_status_and_capture(listener: &TcpListener, status: &str) -> io::Result<Value> {
    let (mut socket, _) = listener.accept()?;
    let request = read_request_body(&mut socket)?;

    write!(
        socket,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
    )?;
    Ok(serde_json::from_slice(&request).expect("valid request JSON"))
}

#[test]
fn fallback_merges_adjacent_user_messages_and_trailing_system_after_tool_results() {
    let anthropic = ModelIden::new(AdapterKind::Anthropic, "claude-sonnet-4-5");
    let messages = build_chat_messages(
        vec![
            Message::System(SystemMessage::text("rule one")),
            Message::System(SystemMessage::text("rule two")),
            Message::User(UserMessage::text("hello")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c1".into(),
                    name: "echo".into(),
                    arguments: json!({}),
                })],
            }),
            Message::ToolResult(ToolResultMessage::text("c1", "echo", "ok", false)),
            Message::System(SystemMessage::text("after tool")),
        ],
        &anthropic,
        false,
    );
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].role, ChatRole::User);
    assert_eq!(
        messages[0].content.texts(),
        vec![
            "<system-reminder>\nrule one\n</system-reminder>",
            "<system-reminder>\nrule two\n</system-reminder>",
            "hello",
        ],
    );
    assert_eq!(messages[1].role, ChatRole::Assistant);
    assert_eq!(messages[2].role, ChatRole::User);
    assert!(matches!(
        &messages[2].content.parts()[0],
        ContentPart::ToolResponse(resp) if resp.call_id == "c1"
    ));
    assert_eq!(
        messages[2].content.texts(),
        vec!["<system-reminder>\nafter tool\n</system-reminder>"],
    );
}

#[tokio::test]
async fn sends_injected_system_inline_for_openai_and_falls_back_to_user_for_anthropic() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let anthropic_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\"}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Ack\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let server = thread::spawn(move || {
        Ok::<_, io::Error>([
            serve_reply(&listener)?,
            serve_reply(&listener)?,
            serve_sse(&listener, anthropic_sse)?,
            serve_sse(&listener, anthropic_sse)?,
        ])
    });

    let build_core = |endpoint: Endpoint| {
        let client = ::genai::Client::builder()
            .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test"))))
            .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
                target.endpoint = endpoint.clone();
                Ok(target)
            })
            .build()
            .unwrap();
        Core::new(GenaiAdapter::from(client)).with_system("Top system")
    };

    for model in ["deepseek::deepseek-chat", "anthropic::claude-sonnet-4-5"] {
        let core = build_core(endpoint.clone());
        let mut events = core.subscribe();
        for (idx, prompt) in ["Turn 1", "Turn 2"].into_iter().enumerate() {
            if idx == 1 {
                core.inject_system("Mid-turn policy").unwrap();
            }
            let id = core.take_turn(TurnRequest::new(model, prompt)).unwrap();
            loop {
                let event = events.recv().await.unwrap();
                if event.turn_id == id && matches!(event.kind, TurnEventKind::Exited(_)) {
                    assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
                    break;
                }
            }
        }
    }

    let [_, openai_second, _, anthropic_second] = server.join().unwrap().unwrap();
    assert_eq!(openai_second["messages"][0]["role"], "system");
    assert_eq!(openai_second["messages"][0]["content"], "Top system");
    assert_eq!(openai_second["messages"][3]["role"], "system");
    assert_eq!(openai_second["messages"][3]["content"], "Mid-turn policy");
    assert_eq!(openai_second["messages"][4]["role"], "user");
    assert_eq!(openai_second["messages"][4]["content"], "Turn 2");

    assert_eq!(anthropic_second["system"], "Top system");
    assert_eq!(anthropic_second["messages"].as_array().unwrap().len(), 3);
    assert_eq!(anthropic_second["messages"][2]["role"], "user");
    assert_eq!(
        anthropic_second["messages"][2]["content"],
        "<system-reminder>\nMid-turn policy\n</system-reminder>\n\nTurn 2",
    );
}

#[tokio::test]
async fn genai_inline_system_contract_matches_every_adapter_kind() {
    const TOP_SYSTEM_PROBE: &str = "__TOP_SYSTEM_PROBE__";
    const MID_SYSTEM_PROBE: &str = "__MID_SYSTEM_PROBE__";

    let mut targets: Vec<ModelIden> = Vec::new();
    for &kind in AdapterKind::all() {
        match kind {
            AdapterKind::Vertex => {
                targets.push(ModelIden::new(kind, "vertex::gemini-2.5-flash"));
                targets.push(ModelIden::new(kind, "vertex::claude-sonnet-4-5"));
            }
            AdapterKind::Baidu => {
                targets.push(ModelIden::new(kind, "baidu::ERNIE-4.0-8K"));
                targets.push(ModelIden::new(kind, "baidu-coding-openai::deepseek-v3"));
                targets.push(ModelIden::new(kind, "baidu-coding-anthropic::deepseek-v3"));
            }
            AdapterKind::OpenCodeGo => {
                targets.push(ModelIden::new(kind, "opencode_go::gpt-4o"));
                targets.push(ModelIden::new(kind, "opencode_go::minimax-m1"));
            }
            _ => {
                targets.push(ModelIden::new(kind, "probe-model"));
            }
        }
    }
    targets.push(ModelIden::new(
        AdapterKind::Custom(1),
        "genai_1::probe-model",
    ));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/probe", listener.local_addr().unwrap());
    let expected_requests = targets.len();
    let server = thread::spawn(move || {
        let mut payloads = Vec::with_capacity(expected_requests);
        for _ in 0..expected_requests {
            payloads.push(serve_status_and_capture(
                &listener,
                "500 Internal Server Error",
            )?);
        }
        Ok::<_, io::Error>(payloads)
    });

    let client = ::genai::Client::builder().build().unwrap();
    for model in &targets {
        let probe_req = ChatRequest::from_messages(vec![
            ChatMessage::user("hello"),
            ChatMessage::assistant("hi"),
            ChatMessage::system(MID_SYSTEM_PROBE),
            ChatMessage::user("next"),
        ])
        .with_system(TOP_SYSTEM_PROBE);
        let service_target = ServiceTarget {
            endpoint: Endpoint::from_owned(url.clone()),
            auth: AuthData::RequestOverride {
                url: url.clone(),
                headers: Headers::default(),
            },
            model: model.clone(),
        };
        let _ = client.exec_chat(service_target, probe_req, None).await;
    }

    let payloads = server.join().unwrap().unwrap();
    for (model, payload) in targets.iter().zip(payloads.iter()) {
        let inline_in_array = ["messages", "input"]
            .into_iter()
            .filter_map(|key| payload.get(key).and_then(Value::as_array))
            .any(|items| {
                items.iter().enumerate().any(|(idx, item)| {
                    idx > 0
                        && item.get("role").and_then(Value::as_str) == Some("system")
                        && item.to_string().contains(MID_SYSTEM_PROBE)
                })
            });
        let hoisted_to_top = [
            "system",
            "systemInstruction",
            "system_instruction",
            "preamble",
        ]
        .into_iter()
        .filter_map(|key| payload.get(key))
        .any(|val| val.to_string().contains(MID_SYSTEM_PROBE));

        assert!(
            inline_in_array ^ hoisted_to_top,
            "unexpected mid-system serialization for {model:?}: {payload}",
        );
        assert_eq!(
            supports_inline_system(model),
            inline_in_array,
            "supports_inline_system mismatch for {model:?}: {payload}",
        );
    }
}

fn mock_router(route: crate::ProviderRoute) -> crate::ProviderRouter {
    let id = route.id.clone();
    let router = crate::ProviderRouter::new([route]);
    assert!(router.get(&id).is_some(), "missing mock route for {id}");
    router
}

#[tokio::test]
async fn routes_custom_provider_with_reasoning_effort_max_tokens_and_headers() {
    use crate::routing::{ProviderProtocol, ProviderRoute};
    use jarvix_core::{ModelOptions, ReasoningEffort};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":320,\"completion_tokens\":45,\"total_tokens\":365}}\n\n",
        "data: [DONE]\n\n",
    );
    let server = thread::spawn(move || serve_sse_with_headers(&listener, sse));
    let router = mock_router(ProviderRoute {
        id: "custom-relay".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: Some(base_url),
        api_key: Some("relay-key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: vec![("X-Tenant".into(), "jarvix".into())],
    });
    let core = Core::new(GenaiAdapter::with_router(router).unwrap());
    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("custom-relay::relay-reasoner", "hello").with_options(ModelOptions {
                reasoning_effort: Some(ReasoningEffort::High),
                max_output_tokens: Some(2048),
                ..ModelOptions::default()
            }),
        )
        .unwrap();
    let mut seen_usage = None;
    let exit_reason = loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == turn_id {
            if let TurnEventKind::Usage(usage) = event.kind {
                seen_usage = Some(usage);
            }
            if let TurnEventKind::Exited(reason) = event.kind {
                break reason;
            }
        }
    };
    assert_eq!(exit_reason, TurnExitReason::Completed);

    let (headers, request) = server.join().unwrap().unwrap();
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "x-tenant" && v == "jarvix"),
        "expected X-Tenant header on request: {headers:?}",
    );
    assert_eq!(request["model"], "relay-reasoner");
    assert_eq!(request["reasoning_effort"], "high");
    assert_eq!(request["max_tokens"], 2048);
    assert_eq!(
        seen_usage,
        Some(jarvix_core::TokenUsage {
            input_tokens: 320,
            output_tokens: 45,
            total_tokens: 365,
            cached_tokens: None,
        }),
    );
    assert_eq!(core.last_usage(), seen_usage);
}

#[tokio::test]
async fn sends_cancelled_turn_notice_inline_for_openai_and_merged_for_anthropic() {
    use jarvix_core::TURN_CANCELLED_NOTICE;
    use std::sync::mpsc;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let anthropic_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\"}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Ack\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel();
    let (release_tx, release_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let hold_once = |listener: &TcpListener| -> io::Result<()> {
            let (mut stream, _) = listener.accept()?;
            let _ = read_request_body(&mut stream)?;
            let _ = seen_tx.send(());
            let _ = release_rx.recv();
            Ok(())
        };
        hold_once(&listener)?;
        let openai_next = serve_reply(&listener)?;
        hold_once(&listener)?;
        let anthropic_next = serve_sse(&listener, anthropic_sse)?;
        Ok::<_, io::Error>((openai_next, anthropic_next))
    });

    for model in ["deepseek::deepseek-chat", "anthropic::claude-sonnet-4-5"] {
        let ep = endpoint.clone();
        let client = ::genai::Client::builder()
            .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test"))))
            .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
                target.endpoint = ep.clone();
                Ok(target)
            })
            .build()
            .unwrap();
        let core = Core::new(GenaiAdapter::from(client));
        let mut events = core.subscribe();

        let t1 = core.take_turn(TurnRequest::new(model, "aborted")).unwrap();
        seen_rx.recv().await.unwrap();
        assert!(core.cancel_turn(t1));
        loop {
            let event = events.recv().await.unwrap();
            if event.turn_id == t1 && matches!(event.kind, TurnEventKind::Exited(_)) {
                assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Cancelled));
                break;
            }
        }
        release_tx.send(()).unwrap();

        let t2 = core
            .take_turn(TurnRequest::new(model, "follow up"))
            .unwrap();
        loop {
            let event = events.recv().await.unwrap();
            if event.turn_id == t2 && matches!(event.kind, TurnEventKind::Exited(_)) {
                assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
                break;
            }
        }
    }

    let (openai_next, anthropic_next) = server.join().unwrap().unwrap();
    assert_eq!(openai_next["messages"][0]["role"], "user");
    assert_eq!(openai_next["messages"][0]["content"], "aborted");
    assert_eq!(openai_next["messages"][1]["role"], "system");
    assert_eq!(openai_next["messages"][1]["content"], TURN_CANCELLED_NOTICE);
    assert_eq!(openai_next["messages"][2]["role"], "user");
    assert_eq!(openai_next["messages"][2]["content"], "follow up");

    let anthropic_msgs = anthropic_next["messages"].as_array().unwrap();
    assert_eq!(anthropic_msgs.len(), 1);
    assert_eq!(anthropic_msgs[0]["role"], "user");
    assert_eq!(
        anthropic_msgs[0]["content"],
        format!(
            "aborted\n\n<system-reminder>\n{TURN_CANCELLED_NOTICE}\n</system-reminder>\n\nfollow up"
        ),
    );
}

fn non_empty_string() -> impl Strategy<Value = String> {
    "[^\0]{1,24}"
}

fn assistant_content_strategy() -> impl Strategy<Value = AssistantContent> {
    prop_oneof![
        (non_empty_string(), non_empty_string()).prop_map(|(text, signature)| {
            AssistantContent::Thinking(ThinkingContent {
                text: Some(text),
                signature: Some(signature),
            })
        }),
        non_empty_string().prop_map(|text| {
            AssistantContent::Thinking(ThinkingContent {
                text: Some(text),
                signature: None,
            })
        }),
        non_empty_string().prop_map(|text| AssistantContent::Text(TextContent { text })),
        (non_empty_string(), "[a-z_]{1,12}", non_empty_string()).prop_map(
            |(call_id, name, val)| {
                AssistantContent::ToolCall(ToolCallContent {
                    call_id,
                    name,
                    arguments: json!({"v": val}),
                })
            },
        ),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn assistant_message_roundtrips_through_genai_content_parts(
        content in prop::collection::vec(assistant_content_strategy(), 0..=8),
    ) {
        let original = AssistantMessage { content };
        let chat_message = to_chat_message(Message::Assistant(original.clone()), true, false);
        let end = StreamEnd {
            captured_stop_reason: Some(StopReason::Completed("stop".into())),
            captured_content: Some(chat_message.content),
            ..StreamEnd::default()
        };

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let events: Vec<_> = runtime.block_on(async {
            model_events(stream::iter([Ok(ChatStreamEvent::End(end))]))
                .map(Result::unwrap)
                .collect()
                .await
        });

        prop_assert_eq!(events, vec![ModelEvent::Completed(original)]);
    }

    #[test]
    fn reasoning_stream_and_tail_reconstruct_full_reasoning_across_arbitrary_chunk_splits(
        full_reasoning in ".{1,80}",
        cuts in prop::collection::vec(0usize..=80, 1..=6),
    ) {
        let char_boundaries: Vec<usize> = full_reasoning
            .char_indices()
            .map(|(idx, _)| idx)
            .chain(std::iter::once(full_reasoning.len()))
            .collect();
        let mut split_points: Vec<usize> = cuts
            .into_iter()
            .map(|raw| char_boundaries[raw % char_boundaries.len()])
            .collect();
        split_points.sort_unstable();
        split_points.dedup();
        let streamed_prefix_end = *split_points.last().unwrap();

        let mut chunks = Vec::new();
        let mut prev = 0;
        for boundary in split_points {
            if boundary > prev {
                chunks.push(Ok(ChatStreamEvent::ReasoningChunk(StreamChunk {
                    content: full_reasoning[prev..boundary].to_owned(),
                })));
                prev = boundary;
            }
        }
        debug_assert_eq!(prev, streamed_prefix_end);
        chunks.push(Ok(ChatStreamEvent::End(StreamEnd {
            captured_stop_reason: Some(StopReason::Completed("stop".into())),
            captured_reasoning_content: Some(full_reasoning.clone()),
            ..StreamEnd::default()
        })));

        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let events: Vec<_> = runtime.block_on(async {
            model_events(stream::iter(chunks))
                .map(Result::unwrap)
                .collect()
                .await
        });

        let mut reassembled = String::new();
        let mut completed = None;
        for event in events {
            match event {
                ModelEvent::ThinkingDelta(delta) => reassembled.push_str(&delta),
                ModelEvent::Completed(message) => completed = Some(message),
                ModelEvent::Usage(_) => {}
                ModelEvent::TextDelta(_) => prop_assert!(false, "unexpected text delta"),
            }
        }

        prop_assert_eq!(&reassembled, &full_reasoning);
        prop_assert_eq!(
            completed,
            Some(AssistantMessage {
                content: vec![AssistantContent::Thinking(ThinkingContent {
                    text: Some(full_reasoning),
                    signature: None,
                })],
            }),
        );
    }
}

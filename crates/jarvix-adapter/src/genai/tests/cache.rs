use std::{net::TcpListener, thread};

use ::genai::{
    ModelIden, ServiceTarget,
    adapter::AdapterKind,
    chat::{CacheControl, ChatMessage, MessageContent, ToolResponse},
    resolver::{AuthData, Endpoint},
};
use futures_util::future::BoxFuture;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelOptions, TextContent, Tool,
    ToolContext, ToolDefinition, ToolExecution, TurnEventKind, TurnExitReason, TurnRequest,
    UserMessage,
};
use serde_json::{Value, json};

use super::serve_sse;
use crate::{
    GenaiAdapter, ProviderProtocol, ProviderRoute, ProviderRouter,
    genai::{
        apply_anthropic_cache_breakpoints, is_openai_official_endpoint,
        supports_anthropic_prompt_cache, supports_openai_prompt_cache_key,
    },
};

struct StubTool(&'static str);

impl Tool for StubTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.0.into(),
            description: "stub".into(),
            parameters: json!({ "type": "object", "properties": {} }),
        }
    }

    fn execute<'a>(
        &'a self,
        _arguments: Value,
        _context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async {
            ToolExecution {
                output: "ok".into(),
                summary: "ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

fn cache_control_of(msg: &ChatMessage) -> Option<CacheControl> {
    msg.options
        .as_ref()
        .and_then(|opts| opts.cache_control.clone())
}

#[test]
fn prompt_cache_eligibility_and_sliding_breakpoints_follow_provider_rules() {
    assert!(supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::Anthropic,
        "claude-sonnet-4-5"
    )));
    assert!(supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::MiniMax,
        "MiniMax-M1"
    )));
    assert!(supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::Baidu,
        "baidu-coding-anthropic::ernie"
    )));
    assert!(!supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::Baidu,
        "baidu::ernie"
    )));
    assert!(supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::OpenCodeGo,
        "MiniMax-M2"
    )));
    assert!(!supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::OpenCodeGo,
        "glm-5"
    )));
    assert!(!supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::OpenAI,
        "gpt-5"
    )));
    assert!(!supports_anthropic_prompt_cache(&ModelIden::new(
        AdapterKind::DeepSeek,
        "deepseek-chat"
    )));

    assert!(is_openai_official_endpoint("https://api.openai.com"));
    assert!(is_openai_official_endpoint("https://api.openai.com/v1/"));
    assert!(!is_openai_official_endpoint(
        "https://api.openai.com.evil.example/v1/"
    ));
    assert!(!is_openai_official_endpoint("http://127.0.0.1:8080/v1/"));

    let make_target = |kind, model, url: &str| ServiceTarget {
        endpoint: Endpoint::from_owned(url.to_owned()),
        auth: AuthData::from_single("k"),
        model: ModelIden::new(kind, model),
    };
    assert!(supports_openai_prompt_cache_key(&make_target(
        AdapterKind::OpenAI,
        "gpt-5",
        "https://api.openai.com/v1/"
    )));
    assert!(!supports_openai_prompt_cache_key(&make_target(
        AdapterKind::OpenAI,
        "gpt-5",
        "https://relay.example.com/v1/"
    )));
    assert!(supports_openai_prompt_cache_key(&make_target(
        AdapterKind::OpenAIResp,
        "gpt-5",
        "http://127.0.0.1:9999/v1/"
    )));
    assert!(!supports_openai_prompt_cache_key(&make_target(
        AdapterKind::Anthropic,
        "claude-sonnet-4-5",
        "https://api.anthropic.com/v1/"
    )));
    assert!(!supports_openai_prompt_cache_key(&make_target(
        AdapterKind::DeepSeek,
        "deepseek-chat",
        "https://api.deepseek.com/v1/"
    )));

    let mut single = vec![ChatMessage::user("u1")];
    apply_anthropic_cache_breakpoints(&mut single);
    assert_eq!(cache_control_of(&single[0]), Some(CacheControl::Ephemeral));

    let mut parallel_tools = vec![
        ChatMessage::user("u1"),
        ChatMessage::assistant("a1"),
        ChatMessage::tool(MessageContent::from_tool_responses(vec![
            ToolResponse::new("c1", "r1"),
        ])),
        ChatMessage::tool(MessageContent::from_tool_responses(vec![
            ToolResponse::new("c2", "r2"),
        ])),
    ];
    apply_anthropic_cache_breakpoints(&mut parallel_tools);
    assert_eq!(
        cache_control_of(&parallel_tools[0]),
        Some(CacheControl::Ephemeral)
    );
    assert_eq!(cache_control_of(&parallel_tools[1]), None);
    assert_eq!(cache_control_of(&parallel_tools[2]), None);
    assert_eq!(
        cache_control_of(&parallel_tools[3]),
        Some(CacheControl::Ephemeral)
    );

    let mut three_turns = vec![
        ChatMessage::user("u1"),
        ChatMessage::assistant("a1"),
        ChatMessage::user("u2"),
        ChatMessage::assistant("a2"),
        ChatMessage::user("u3"),
    ];
    apply_anthropic_cache_breakpoints(&mut three_turns);
    assert_eq!(cache_control_of(&three_turns[0]), None);
    assert_eq!(cache_control_of(&three_turns[1]), None);
    assert_eq!(
        cache_control_of(&three_turns[2]),
        Some(CacheControl::Ephemeral)
    );
    assert_eq!(cache_control_of(&three_turns[3]), None);
    assert_eq!(
        cache_control_of(&three_turns[4]),
        Some(CacheControl::Ephemeral)
    );
}

#[tokio::test]
async fn anthropic_and_openai_wire_payloads_emit_expected_prompt_cache_fields() {
    let anth_sse = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"cache_creation_input_tokens\":5,\"cache_read_input_tokens\":40,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
    );

    let anth_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let anth_url = format!("http://{}/", anth_listener.local_addr().unwrap());
    let anth_server = thread::spawn(move || {
        (0..4)
            .map(|_| serve_sse(&anth_listener, anth_sse).unwrap())
            .collect::<Vec<_>>()
    });
    let anth_router = ProviderRouter::new([ProviderRoute {
        id: "mock-anth".into(),
        protocol: ProviderProtocol::Anthropic,
        base_url: Some(anth_url),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);

    let prior_history = vec![
        Message::User(UserMessage::text("turn 1")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "reply 1".into(),
            })],
        }),
        Message::User(UserMessage::text("turn 2")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "reply 2".into(),
            })],
        }),
    ];

    let run_once = |core: Core, req: TurnRequest| async move {
        let mut events = core.subscribe();
        let turn_id = core.take_turn(req).unwrap();
        loop {
            let ev = events.recv().await.unwrap();
            if ev.turn_id == turn_id
                && let TurnEventKind::Exited(reason) = ev.kind
            {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
        }
    };

    run_once(
        Core::new(GenaiAdapter::with_router(anth_router.clone()).unwrap())
            .with_system("You are helpful.")
            .with_tool(StubTool("t1"))
            .with_tool(StubTool("t2"))
            .with_history(prior_history),
        TurnRequest::new("mock-anth::claude-sonnet-4-5", "turn 3").with_options(ModelOptions {
            prompt_cache_key: Some("sess-1".into()),
            ..ModelOptions::default()
        }),
    )
    .await;

    run_once(
        Core::new(GenaiAdapter::with_router(anth_router.clone()).unwrap())
            .with_system("   ")
            .with_tool(StubTool("t1"))
            .with_tool(StubTool("t2")),
        TurnRequest::new("mock-anth::claude-sonnet-4-5", "no system").with_options(ModelOptions {
            prompt_cache_key: Some("sess-1".into()),
            ..ModelOptions::default()
        }),
    )
    .await;

    run_once(
        Core::new(GenaiAdapter::with_router(anth_router.clone()).unwrap())
            .with_system("You are helpful.")
            .with_tool(StubTool("t1")),
        TurnRequest::new("mock-anth::claude-sonnet-4-5", "uncached")
            .with_options(ModelOptions::default()),
    )
    .await;

    run_once(
        Core::new(GenaiAdapter::with_router(anth_router).unwrap())
            .with_system("You are helpful.")
            .with_tool(StubTool("t1")),
        TurnRequest::new("mock-anth::claude-sonnet-4-5", "blank key").with_options(ModelOptions {
            prompt_cache_key: Some("   ".into()),
            ..ModelOptions::default()
        }),
    )
    .await;

    let anth_reqs = anth_server.join().unwrap();

    assert_eq!(
        anth_reqs[0]["system"],
        json!([{
            "type": "text",
            "text": "You are helpful.",
            "cache_control": { "type": "ephemeral" }
        }])
    );
    assert!(anth_reqs[0]["tools"][0].get("cache_control").is_none());
    assert!(anth_reqs[0]["tools"][1].get("cache_control").is_none());
    let msgs0 = anth_reqs[0]["messages"].as_array().unwrap();
    assert_eq!(msgs0[0]["content"], "turn 1");
    assert_eq!(
        msgs0[2]["content"][0]["cache_control"],
        json!({ "type": "ephemeral" })
    );
    assert_eq!(
        msgs0[4]["content"][0]["cache_control"],
        json!({ "type": "ephemeral" })
    );

    assert!(anth_reqs[1].get("system").is_none());
    assert!(anth_reqs[1]["tools"][0].get("cache_control").is_none());
    assert_eq!(
        anth_reqs[1]["tools"][1]["cache_control"],
        json!({ "type": "ephemeral" })
    );

    for req in [&anth_reqs[2], &anth_reqs[3]] {
        assert_eq!(req["system"], "You are helpful.");
        assert!(req["tools"][0].get("cache_control").is_none());
        assert!(req["messages"][0]["content"].is_string());
    }

    let resp_sse = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"status\":\"completed\",\"model\":\"gpt-5\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"hi\"}]}],\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"total_tokens\":12}}}\n\n"
    );
    let resp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let resp_url = format!("http://{}/v1", resp_listener.local_addr().unwrap());
    let resp_server = thread::spawn(move || serve_sse(&resp_listener, resp_sse).unwrap());
    let resp_router = ProviderRouter::new([ProviderRoute {
        id: "mock-resp".into(),
        protocol: ProviderProtocol::OpenAiResponses,
        base_url: Some(resp_url),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);
    run_once(
        Core::new(GenaiAdapter::with_router(resp_router).unwrap()),
        TurnRequest::new("mock-resp::gpt-5", "hello").with_options(ModelOptions {
            prompt_cache_key: Some("sess-42".into()),
            ..ModelOptions::default()
        }),
    )
    .await;
    let resp_req = resp_server.join().unwrap();
    assert_eq!(resp_req["prompt_cache_key"], "sess-42");
    assert!(resp_req.get("prompt_cache_retention").is_none());

    let chat_sse = concat!(
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let chat_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let chat_url = format!("http://{}/v1", chat_listener.local_addr().unwrap());
    let chat_server = thread::spawn(move || serve_sse(&chat_listener, chat_sse).unwrap());
    let chat_router = ProviderRouter::new([ProviderRoute {
        id: "mock-relay".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: Some(chat_url),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);
    run_once(
        Core::new(GenaiAdapter::with_router(chat_router).unwrap()),
        TurnRequest::new("mock-relay::gpt-4o", "hello").with_options(ModelOptions {
            prompt_cache_key: Some("sess-42".into()),
            ..ModelOptions::default()
        }),
    )
    .await;
    let chat_req = chat_server.join().unwrap();
    assert!(chat_req.get("prompt_cache_key").is_none());
    assert!(chat_req.get("prompt_cache_retention").is_none());
}

#[tokio::test]
async fn btw_fork_reuses_main_prompt_cache_prefix_on_anthropic_and_openai_responses() {
    use jarvix_core::SystemMessage;

    let anth_sse = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\"}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
    );
    let anth_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let anth_url = format!("http://{}/", anth_listener.local_addr().unwrap());
    let anth_server = thread::spawn(move || {
        (0..3)
            .map(|_| serve_sse(&anth_listener, anth_sse).unwrap())
            .collect::<Vec<_>>()
    });
    let anth_router = ProviderRouter::new([ProviderRoute {
        id: "mock-anth".into(),
        protocol: ProviderProtocol::Anthropic,
        base_url: Some(anth_url),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);

    let main_anth = Core::new(GenaiAdapter::with_router(anth_router).unwrap())
        .with_system("Main system prompt")
        .with_tool(StubTool("t1"))
        .with_tool(StubTool("t2"))
        .with_history(vec![
            Message::User(UserMessage::text("turn 1")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "reply 1".into(),
                })],
            }),
        ]);
    async fn run_turn(core: &Core, req: TurnRequest) {
        let mut events = core.subscribe();
        let id = core.take_turn(req).unwrap();
        loop {
            let ev = events.recv().await.unwrap();
            if ev.turn_id == id
                && let TurnEventKind::Exited(reason) = ev.kind
            {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
        }
    }
    let opts = ModelOptions {
        prompt_cache_key: Some("sess-kv".into()),
        ..ModelOptions::default()
    };
    run_turn(
        &main_anth,
        TurnRequest::new("mock-anth::claude-sonnet-4-5", "turn 2").with_options(opts.clone()),
    )
    .await;

    let mut btw_seed = main_anth.history();
    btw_seed.push(Message::System(SystemMessage::text("No tools in btw.")));
    let btw_anth = main_anth.fork_without_tool_execution_history(btw_seed);
    run_turn(
        &btw_anth,
        TurnRequest::new("mock-anth::claude-sonnet-4-5", "btw 1").with_options(opts.clone()),
    )
    .await;
    run_turn(
        &btw_anth,
        TurnRequest::new("mock-anth::claude-sonnet-4-5", "btw 2").with_options(opts.clone()),
    )
    .await;

    let anth_reqs = anth_server.join().unwrap();
    assert_eq!(anth_reqs[1]["system"], anth_reqs[0]["system"]);
    assert_eq!(anth_reqs[1]["tools"], anth_reqs[0]["tools"]);
    assert!(anth_reqs[1].get("tool_choice").is_none());
    let main_msgs = anth_reqs[0]["messages"].as_array().unwrap();
    let btw1_msgs = anth_reqs[1]["messages"].as_array().unwrap();
    let btw2_msgs = anth_reqs[2]["messages"].as_array().unwrap();
    assert_eq!(btw1_msgs[2], main_msgs[2]);
    assert_eq!(
        btw1_msgs[2]["content"][0]["cache_control"],
        json!({ "type": "ephemeral" })
    );
    assert_eq!(
        btw2_msgs[4]["content"][0]["cache_control"],
        json!({ "type": "ephemeral" })
    );

    let resp_sse = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"status\":\"completed\",\"model\":\"gpt-5\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"hi\"}]}],\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"total_tokens\":12}}}\n\n"
    );
    let resp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let resp_url = format!("http://{}/v1", resp_listener.local_addr().unwrap());
    let resp_server = thread::spawn(move || {
        (0..2)
            .map(|_| serve_sse(&resp_listener, resp_sse).unwrap())
            .collect::<Vec<_>>()
    });
    let resp_router = ProviderRouter::new([ProviderRoute {
        id: "mock-resp".into(),
        protocol: ProviderProtocol::OpenAiResponses,
        base_url: Some(resp_url),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);
    let main_resp = Core::new(GenaiAdapter::with_router(resp_router).unwrap())
        .with_system("Main system prompt")
        .with_tool(StubTool("t1"));
    run_turn(
        &main_resp,
        TurnRequest::new("mock-resp::gpt-5", "turn 1").with_options(opts.clone()),
    )
    .await;
    let mut btw_resp_seed = main_resp.history();
    btw_resp_seed.push(Message::System(SystemMessage::text("No tools in btw.")));
    let btw_resp = main_resp.fork_without_tool_execution_history(btw_resp_seed);
    run_turn(
        &btw_resp,
        TurnRequest::new("mock-resp::gpt-5", "btw 1").with_options(opts),
    )
    .await;

    let resp_reqs = resp_server.join().unwrap();
    assert_eq!(resp_reqs[1]["instructions"], resp_reqs[0]["instructions"]);
    assert_eq!(resp_reqs[1]["tools"], resp_reqs[0]["tools"]);
    assert_eq!(
        resp_reqs[1]["prompt_cache_key"],
        resp_reqs[0]["prompt_cache_key"]
    );
    assert!(resp_reqs[1].get("tool_choice").is_none());
    let main_input = resp_reqs[0]["input"].as_array().unwrap();
    let btw_input = resp_reqs[1]["input"].as_array().unwrap();
    assert_eq!(&btw_input[..main_input.len()], main_input.as_slice());
}

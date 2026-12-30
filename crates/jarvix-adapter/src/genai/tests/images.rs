use std::{net::TcpListener, thread};

use ::genai::{
    ModelIden,
    adapter::AdapterKind,
    chat::{BinarySource, ChatRole, ContentPart},
    resolver::Endpoint,
};
use futures_util::future::BoxFuture;
use jarvix_core::{
    Core, DEFAULT_IMAGE_TOKENS, ImageContent, Message, ModelAdapter, ModelOptions, SystemMessage,
    TextContent, Tool, ToolContext, ToolDefinition, ToolExecution, ToolResultMessage,
    TurnEventKind, TurnExitReason, TurnRequest, UserContent, UserMessage,
    estimate_message_tokens_with_image,
};
use serde_json::{Value, json};

use super::super::{GenaiAdapter, build_chat_messages, estimate_image_tokens};
use super::serve_sse;
use crate::{ProviderProtocol, ProviderRoute, ProviderRouter};

fn sample_image(width: Option<u32>, height: Option<u32>) -> ImageContent {
    ImageContent {
        media_type: "image/png".into(),
        data: "iVBORw0KGgo=".into(),
        width,
        height,
    }
}

#[test]
fn openai_appends_synthetic_user_message_after_full_parallel_tool_batch() {
    let model = ModelIden::new(AdapterKind::OpenAI, "gpt-4o");
    let messages = build_chat_messages(
        vec![
            Message::ToolResult(ToolResultMessage::with_images(
                "call_img",
                "view_image",
                "Loaded ui.png (1000x800)",
                vec![sample_image(Some(1000), Some(800))],
                false,
            )),
            Message::ToolResult(ToolResultMessage::text(
                "call_cmd",
                "exec_command",
                "clean",
                false,
            )),
        ],
        &model,
        true,
    );

    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].role, ChatRole::Tool);
    assert_eq!(messages[1].role, ChatRole::Tool);
    assert_eq!(messages[2].role, ChatRole::User);

    let parts = messages[2].content.parts();
    assert_eq!(parts.len(), 2);
    assert!(matches!(&parts[0], ContentPart::Text(t) if t.contains("view_image (call_img)")));
    assert!(matches!(
        &parts[1],
        ContentPart::Binary(b)
            if b.content_type == "image/png"
                && matches!(&b.source, BinarySource::Base64(data) if data.as_ref() == "iVBORw0KGgo=")
    ));
}

#[test]
fn anthropic_and_gemini_merge_tool_responses_and_images_into_one_user_message() {
    for model in [
        ModelIden::new(AdapterKind::Anthropic, "claude-sonnet-4-5"),
        ModelIden::new(AdapterKind::Gemini, "gemini-2.5-pro"),
    ] {
        let messages = build_chat_messages(
            vec![
                Message::ToolResult(ToolResultMessage::text(
                    "c1",
                    "exec_command",
                    "clean",
                    false,
                )),
                Message::ToolResult(ToolResultMessage::with_images(
                    "c2",
                    "view_image",
                    "Loaded ui.png",
                    vec![sample_image(Some(800), Some(600))],
                    false,
                )),
                Message::System(SystemMessage::text("reminder")),
            ],
            &model,
            true,
        );

        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, ChatRole::User);
        let parts = messages[0].content.parts();
        assert_eq!(parts.len(), 5);
        assert!(matches!(&parts[0], ContentPart::ToolResponse(r) if r.call_id == "c1"));
        assert!(matches!(&parts[1], ContentPart::ToolResponse(r) if r.call_id == "c2"));
        assert!(matches!(&parts[2], ContentPart::Text(t) if t.contains("view_image (c2)")));
        assert!(matches!(&parts[3], ContentPart::Binary(b) if b.content_type == "image/png"));
        assert!(matches!(&parts[4], ContentPart::Text(t) if t.contains("reminder")));
    }

    let cohere = ModelIden::new(AdapterKind::Cohere, "command-r");
    let cohere_msgs = build_chat_messages(
        vec![Message::ToolResult(ToolResultMessage::with_images(
            "c1",
            "view_image",
            "Loaded ui.png",
            vec![sample_image(Some(800), Some(600))],
            false,
        ))],
        &cohere,
        true,
    );
    assert_eq!(cohere_msgs.len(), 2);
    assert_eq!(cohere_msgs[0].role, ChatRole::Tool);
    assert_eq!(cohere_msgs[1].role, ChatRole::User);
}

#[test]
fn degrades_tool_images_when_current_model_does_not_support_images() {
    for model in [
        ModelIden::new(AdapterKind::OpenAI, "deepseek-reasoner"),
        ModelIden::new(AdapterKind::Anthropic, "claude-text"),
    ] {
        let messages = build_chat_messages(
            vec![
                Message::User(UserMessage::text("hi")),
                Message::ToolResult(ToolResultMessage::with_images(
                    "c1",
                    "view_image",
                    "Loaded ui.png",
                    vec![sample_image(Some(800), Some(600))],
                    false,
                )),
            ],
            &model,
            false,
        );
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, ChatRole::User);
        assert_eq!(messages[1].role, ChatRole::Tool);
        assert!(messages.iter().all(|msg| {
            msg.content
                .parts()
                .iter()
                .all(|p| !matches!(p, ContentPart::Binary(_)))
        }));
    }
}

#[test]
fn estimates_image_tokens_per_provider_and_zero_when_unsupported() {
    let router = ProviderRouter::new([
        ProviderRoute {
            id: "relay-anthropic".into(),
            protocol: ProviderProtocol::Anthropic,
            base_url: Some("https://example.invalid".into()),
            api_key: Some("k".into()),
            api_key_env: None,
            env_fallbacks: Vec::new(),
            headers: Vec::new(),
        },
        ProviderRoute {
            id: "relay-gemini".into(),
            protocol: ProviderProtocol::Gemini,
            base_url: Some("https://example.invalid".into()),
            api_key: Some("k".into()),
            api_key_env: None,
            env_fallbacks: Vec::new(),
            headers: Vec::new(),
        },
        ProviderRoute {
            id: "relay-openai".into(),
            protocol: ProviderProtocol::OpenAiResponses,
            base_url: Some("https://example.invalid".into()),
            api_key: Some("k".into()),
            api_key_env: None,
            env_fallbacks: Vec::new(),
            headers: Vec::new(),
        },
        ProviderRoute {
            id: "google".into(),
            protocol: ProviderProtocol::Auto,
            base_url: None,
            api_key: None,
            api_key_env: None,
            env_fallbacks: Vec::new(),
            headers: Vec::new(),
        },
    ]);
    let adapter = GenaiAdapter::with_router(router.clone()).unwrap();
    let vision = ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    };
    let text_only = ModelOptions::default();

    let msg_with = |w: Option<u32>, h: Option<u32>| {
        Message::ToolResult(ToolResultMessage::with_images(
            "c1",
            "view_image",
            "Loaded img",
            vec![sample_image(w, h)],
            false,
        ))
    };
    let base_cost = |msg: &Message| estimate_message_tokens_with_image(msg, |_| 0);

    let m = msg_with(Some(1000), Some(1000));
    assert_eq!(
        adapter.estimate_message_tokens("relay-anthropic::claude", &text_only, &m),
        base_cost(&m)
    );

    let missing_dims = msg_with(None, None);
    assert_eq!(
        adapter.estimate_message_tokens("relay-anthropic::claude", &vision, &missing_dims)
            - base_cost(&missing_dims),
        DEFAULT_IMAGE_TOKENS
    );
    let zero_dims = msg_with(Some(0), Some(500));
    assert_eq!(
        adapter.estimate_message_tokens("relay-anthropic::claude", &vision, &zero_dims)
            - base_cost(&zero_dims),
        DEFAULT_IMAGE_TOKENS
    );
    let zero_h = msg_with(Some(500), Some(0));
    assert_eq!(
        adapter.estimate_message_tokens("relay-anthropic::claude", &vision, &zero_h)
            - base_cost(&zero_h),
        DEFAULT_IMAGE_TOKENS
    );

    let img_1000 = sample_image(Some(1000), Some(1000));
    for kind in [
        AdapterKind::Anthropic,
        AdapterKind::MiniMax,
        AdapterKind::BedrockApi,
    ] {
        assert_eq!(estimate_image_tokens(Some(kind), &img_1000), 1334);
    }
    for kind in [
        AdapterKind::Gemini,
        AdapterKind::GeminiIx,
        AdapterKind::Vertex,
    ] {
        assert_eq!(estimate_image_tokens(Some(kind), &img_1000), 1032);
    }
    assert_eq!(
        estimate_image_tokens(Some(AdapterKind::OpenAI), &img_1000),
        765
    );
    assert_eq!(estimate_image_tokens(None, &img_1000), 765);

    let unrouted_adapter = GenaiAdapter::new().unwrap();
    assert_eq!(
        unrouted_adapter.estimate_message_tokens(
            "google::gemini-2.5-pro",
            &vision,
            &msg_with(Some(1000), Some(1000))
        ) - base_cost(&msg_with(Some(1000), Some(1000))),
        1032
    );
    let override_router = super::mock_router(ProviderRoute {
        id: "google".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: Some("https://example.invalid".into()),
        api_key: Some("k".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    });
    let override_adapter = GenaiAdapter::with_router(override_router).unwrap();
    assert_eq!(
        override_adapter.estimate_message_tokens(
            "google::gemini-2.5-pro",
            &vision,
            &msg_with(Some(1000), Some(1000))
        ) - base_cost(&msg_with(Some(1000), Some(1000))),
        765
    );

    let a_small = msg_with(Some(750), Some(750));
    assert_eq!(
        adapter.estimate_message_tokens("relay-anthropic::claude", &vision, &a_small)
            - base_cost(&a_small),
        750
    );
    let a_large = msg_with(Some(2000), Some(2000));
    assert_eq!(
        adapter.estimate_message_tokens("relay-anthropic::claude", &vision, &a_large)
            - base_cost(&a_large),
        1534
    );
    let a_wide = msg_with(Some(2000), Some(500));
    assert_eq!(
        adapter.estimate_message_tokens("anthropic::claude-sonnet-4-5", &vision, &a_wide)
            - base_cost(&a_wide),
        820
    );

    let g_small = msg_with(Some(384), Some(384));
    assert_eq!(
        adapter.estimate_message_tokens("relay-gemini::gemini-2.5-pro", &vision, &g_small)
            - base_cost(&g_small),
        258
    );
    let g_large = msg_with(Some(2000), Some(1500));
    assert_eq!(
        adapter.estimate_message_tokens("google::gemini-2.5-pro", &vision, &g_large)
            - base_cost(&g_large),
        1548
    );

    let o_small = msg_with(Some(512), Some(512));
    assert_eq!(
        adapter.estimate_message_tokens("relay-openai::gpt-5", &vision, &o_small)
            - base_cost(&o_small),
        255
    );
    let o_large = msg_with(Some(2000), Some(1500));
    assert_eq!(
        adapter.estimate_message_tokens("gpt-4o", &vision, &o_large) - base_cost(&o_large),
        765
    );
    let o_skinny = msg_with(Some(4000), Some(1));
    assert_eq!(
        adapter.estimate_message_tokens("unknown-prov::model", &vision, &o_skinny)
            - base_cost(&o_skinny),
        765
    );
    let o_tall = msg_with(Some(1000), Some(4000));
    assert_eq!(
        adapter.estimate_message_tokens("gpt-4o", &vision, &o_tall) - base_cost(&o_tall),
        765
    );

    let core = Core::new(adapter).with_history(vec![m.clone()]);
    let estimate = || core.estimated_context_tokens("relay-anthropic::claude", &vision);
    assert_eq!(estimate(), base_cost(&m) + 1334);
    let mut route = router.get("relay-anthropic").unwrap();
    route.protocol = ProviderProtocol::Gemini;
    router.replace([route]);
    assert_eq!(estimate(), base_cost(&m) + 1032);
}

struct MockImageTool;

impl Tool for MockImageTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "view_image".into(),
            description: "inspect".into(),
            parameters: json!({ "type": "object" }),
        }
    }

    fn requires_image_input(&self) -> bool {
        true
    }

    fn execute<'a>(&'a self, _: Value, _: ToolContext) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async {
            ToolExecution {
                output: "Loaded ui.png (100x100)".into(),
                summary: "100x100".into(),
                is_error: false,
                images: vec![sample_image(Some(100), Some(100))],
            }
        })
    }
}

#[tokio::test]
async fn sends_valid_wire_image_json_for_openai_and_anthropic() {
    let openai_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let openai_endpoint =
        Endpoint::from_owned(format!("http://{}/", openai_listener.local_addr().unwrap()));
    let openai_server = thread::spawn(move || {
        let mut reqs = Vec::new();
        for body in [
            concat!(
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"view_image\",\"arguments\":\"{}\"}}]}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n"
            ),
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"looks good\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            ),
        ] {
            reqs.push(serve_sse(&openai_listener, body).unwrap());
        }
        reqs
    });

    let router = super::mock_router(ProviderRoute {
        id: "mock-openai".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: Some(openai_endpoint.base_url().to_owned()),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    });
    let core = Core::new(GenaiAdapter::with_router(router).unwrap()).with_tool(MockImageTool);
    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("mock-openai::gpt-4o", "look").with_options(ModelOptions {
                supports_images: true,
                ..ModelOptions::default()
            }),
        )
        .unwrap();
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn_id
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
    let openai_reqs = openai_server.join().unwrap();
    let followup_msgs = openai_reqs[1]["messages"].as_array().unwrap();
    let tool_msg = followup_msgs.iter().find(|m| m["role"] == "tool").unwrap();
    assert_eq!(tool_msg["tool_call_id"], "c1");
    let img_user = followup_msgs.last().unwrap();
    assert_eq!(img_user["role"], "user");
    assert_eq!(
        img_user["content"][1]["image_url"]["url"],
        "data:image/png;base64,iVBORw0KGgo="
    );

    let anth_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let anth_endpoint =
        Endpoint::from_owned(format!("http://{}/", anth_listener.local_addr().unwrap()));
    let anth_server = thread::spawn(move || {
        let mut reqs = Vec::new();
        for body in [
            concat!(
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"view_image\",\"input\":{}}}\n\n",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":5}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            ),
            concat!(
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m2\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":20,\"output_tokens\":0}}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"nice\"}}\n\n",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            ),
        ] {
            reqs.push(serve_sse(&anth_listener, body).unwrap());
        }
        reqs
    });

    let anth_router = super::mock_router(ProviderRoute {
        id: "mock-anth".into(),
        protocol: ProviderProtocol::Anthropic,
        base_url: Some(anth_endpoint.base_url().to_owned()),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    });
    let anth_core =
        Core::new(GenaiAdapter::with_router(anth_router).unwrap()).with_tool(MockImageTool);
    let mut anth_events = anth_core.subscribe();
    let anth_turn = anth_core
        .take_turn(
            TurnRequest::new("mock-anth::claude-sonnet-4-5", "look").with_options(ModelOptions {
                supports_images: true,
                ..ModelOptions::default()
            }),
        )
        .unwrap();
    loop {
        let ev = anth_events.recv().await.unwrap();
        if ev.turn_id == anth_turn
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
    let anth_reqs = anth_server.join().unwrap();
    let anth_msgs = anth_reqs[1]["messages"].as_array().unwrap();
    let merged_user = anth_msgs.last().unwrap();
    assert_eq!(merged_user["role"], "user");
    let content = merged_user["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "tool_result");
    assert_eq!(content[0]["tool_use_id"], "tu_1");
    assert_eq!(content[1]["type"], "text");
    assert_eq!(content[2]["type"], "image");
    assert_eq!(content[2]["source"]["type"], "base64");
    assert_eq!(content[2]["source"]["media_type"], "image/png");
    assert_eq!(content[2]["source"]["data"], "iVBORw0KGgo=");
}

#[tokio::test]
async fn encodes_degrades_estimates_and_wires_user_message_images() {
    let openai_model = ModelIden::new(AdapterKind::OpenAI, "gpt-4o");
    let anth_model = ModelIden::new(AdapterKind::Anthropic, "claude-sonnet-4-5");
    let img1 = sample_image(Some(1000), Some(1000));
    let img2 = sample_image(Some(512), Some(512));

    let vision_msgs = build_chat_messages(
        vec![
            Message::User(UserMessage {
                content: vec![
                    UserContent::Text(TextContent {
                        text: "compare ".into(),
                    }),
                    UserContent::Image(img1.clone()),
                    UserContent::Text(TextContent { text: " ".into() }),
                    UserContent::Image(img2.clone()),
                ],
            }),
            Message::User(UserMessage {
                content: vec![
                    UserContent::Text(TextContent {
                        text: String::new(),
                    }),
                    UserContent::Image(img2.clone()),
                ],
            }),
            Message::User(UserMessage::text("")),
        ],
        &openai_model,
        true,
    );
    assert_eq!(vision_msgs.len(), 3);
    assert!(matches!(
        vision_msgs[0].content.parts().as_slice(),
        [
            ContentPart::Text(t),
            ContentPart::Binary(b1),
            ContentPart::Binary(b2)
        ] if t == "compare " && b1.content_type == "image/png" && b2.content_type == "image/png"
    ));
    assert!(matches!(
        vision_msgs[1].content.parts().as_slice(),
        [ContentPart::Binary(b)] if b.content_type == "image/png"
    ));
    assert!(matches!(
        vision_msgs[2].content.parts().as_slice(),
        [ContentPart::Text(t)] if t.is_empty()
    ));

    let degraded = build_chat_messages(
        vec![
            Message::User(UserMessage::with_images("describe", vec![img1.clone()])),
            Message::User(UserMessage::with_images(
                "",
                vec![img1.clone(), img2.clone()],
            )),
        ],
        &openai_model,
        false,
    );
    assert_eq!(degraded.len(), 2);
    assert!(matches!(
        degraded[0].content.parts().as_slice(),
        [ContentPart::Text(text)] if text == "describe [Image #1 omitted]"
    ));
    assert!(matches!(
        degraded[1].content.parts().as_slice(),
        [ContentPart::Text(note)] if note == "[Image #1 omitted] [Image #2 omitted]"
    ));

    let anth_degraded = build_chat_messages(
        vec![Message::User(UserMessage::with_images(
            "",
            vec![img1.clone()],
        ))],
        &anth_model,
        false,
    );
    assert!(matches!(
        anth_degraded[0].content.parts().as_slice(),
        [ContentPart::Text(note)] if note == "[Image #1 omitted]"
    ));

    let adapter = GenaiAdapter::new().unwrap();
    let user_msg = Message::User(UserMessage::with_images("hi", vec![img1.clone()]));
    let text_base = estimate_message_tokens_with_image(&user_msg, |_| 0);
    let vision_opts = ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    };
    assert_eq!(
        adapter.estimate_message_tokens("gpt-4o", &ModelOptions::default(), &user_msg),
        text_base
    );
    assert_eq!(
        adapter.estimate_message_tokens("gpt-4o", &vision_opts, &user_msg) - text_base,
        765
    );
    assert_eq!(
        adapter.estimate_message_tokens("anthropic::claude-sonnet-4-5", &vision_opts, &user_msg)
            - text_base,
        1334
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        serve_sse(
            &listener,
            concat!(
                "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n",
                "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"seen\"}}\n\n",
                "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
            ),
        )
        .unwrap()
    });
    let router = super::mock_router(ProviderRoute {
        id: "mock-anth".into(),
        protocol: ProviderProtocol::Anthropic,
        base_url: Some(endpoint.base_url().to_owned()),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    });
    let core = Core::new(GenaiAdapter::with_router(router).unwrap());
    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("mock-anth::claude-sonnet-4-5", "what is this")
                .with_images(vec![img1])
                .with_options(ModelOptions {
                    supports_images: true,
                    prompt_cache_key: Some("sess-img".into()),
                    ..ModelOptions::default()
                }),
        )
        .unwrap();
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn_id
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
    let req = server.join().unwrap();
    let content = req["messages"][0]["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "what is this");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["source"]["type"], "base64");
    assert_eq!(content[1]["source"]["media_type"], "image/png");
    assert_eq!(content[1]["source"]["data"], "iVBORw0KGgo=");
    assert_eq!(content[1]["cache_control"]["type"], "ephemeral");
}

#[test]
fn adapter_estimates_follow_replacements_of_the_shared_router() {
    let router = ProviderRouter::default();
    let adapter = GenaiAdapter::with_router(router.clone()).unwrap();
    let initial = adapter.token_estimate_revision().unwrap();
    router.replace([]);
    let updated = adapter.token_estimate_revision().unwrap();
    assert_ne!(initial, updated);
    assert_eq!(adapter.token_estimate_revision(), Some(updated));
}

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::{
    AssistantContent, AssistantMessage, CompactRequest, CompactionConfig, CompactionKind, Core,
    DEFAULT_IMAGE_TOKENS, ImageContent, Message, ModelAdapter, ModelEvent, ModelOptions,
    ModelRequest, ModelStream, TakeTurnError, TextContent, TokenUsage, Tool, ToolCallContent,
    ToolContext, ToolDefinition, ToolExecution, ToolResultContent, ToolResultMessage,
    TurnEventKind, TurnExitReason, TurnRequest, UserContent, UserMessage, estimate_message_tokens,
    estimate_message_tokens_with_image, prune_tool_outputs,
};

struct VisionTestTool {
    executions: Arc<AtomicUsize>,
}

impl Tool for VisionTestTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "view_image".into(),
            description: "inspect local image".into(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        }
    }

    fn requires_image_input(&self) -> bool {
        true
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        _context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        let path = arguments
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        Box::pin(async move {
            ToolExecution {
                output: format!("Loaded image {path} (1000x800, image/png, 42.0 KB)"),
                summary: "1000x800 · 42.0 KB".into(),
                is_error: false,
                images: vec![ImageContent {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                    width: Some(1000),
                    height: Some(800),
                }],
            }
        })
    }
}

struct PlainTestTool;

impl Tool for PlainTestTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "echo".into(),
            description: "echo".into(),
            parameters: json!({ "type": "object" }),
        }
    }

    fn execute<'a>(
        &'a self,
        _arguments: Value,
        _context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            ToolExecution {
                output: "ok".into(),
                summary: "ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

struct ScriptedVisionAdapter {
    seen: Arc<Mutex<Vec<ModelRequest>>>,
    call_view_image: bool,
    image_token_cost: u64,
    report_usage: Option<TokenUsage>,
}

impl ModelAdapter for ScriptedVisionAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let mut seen = self.seen.lock().unwrap();
        let step = seen.len();
        seen.push(request);
        drop(seen);

        let mut events = Vec::new();
        if let Some(usage) = self.report_usage {
            events.push(Ok(ModelEvent::Usage(usage)));
        }
        if step == 0 && self.call_view_image {
            events.push(Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "img_1".into(),
                    name: "view_image".into(),
                    arguments: json!({ "path": "ui.png" }),
                })],
            })));
        } else {
            events.push(Ok(ModelEvent::TextDelta("done".into())));
            events.push(Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "done".into(),
                })],
            })));
        }
        Box::pin(futures_util::stream::iter(events))
    }

    fn estimate_message_tokens(
        &self,
        _model: &str,
        options: &ModelOptions,
        message: &Message,
    ) -> u64 {
        let cost = if options.supports_images {
            self.image_token_cost
        } else {
            0
        };
        estimate_message_tokens_with_image(message, |_| cost)
    }
}

#[tokio::test]
async fn vision_tool_is_hidden_and_rejected_when_model_lacks_image_support() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let executions = Arc::new(AtomicUsize::new(0));
    let core = Core::new(ScriptedVisionAdapter {
        seen: Arc::clone(&seen),
        call_view_image: true,
        image_token_cost: 5_000,
        report_usage: None,
    })
    .with_tool(PlainTestTool)
    .with_tool(VisionTestTool {
        executions: Arc::clone(&executions),
    });

    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(TurnRequest::new("text-only", "check ui.png"))
        .unwrap();
    let exit = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn_id
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            break reason;
        }
    };
    assert_eq!(exit, TurnExitReason::Completed);
    assert_eq!(executions.load(Ordering::SeqCst), 0);

    let captured = seen.lock().unwrap();
    assert_eq!(captured.len(), 2);
    let tool_names: Vec<&str> = captured[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tool_names, vec!["echo"]);

    let history = core.history();
    let tool_result = history
        .iter()
        .find_map(|msg| match msg {
            Message::ToolResult(result) => Some(result),
            _ => None,
        })
        .expect("expected rejected tool result");
    assert!(tool_result.is_error);
    assert!(tool_result.text_body().contains("unknown tool: view_image"));
    assert!(!tool_result.has_images());
}

#[tokio::test]
async fn vision_tool_attaches_images_serializes_and_delegates_estimation_to_adapter() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let executions = Arc::new(AtomicUsize::new(0));
    let core = Core::new(ScriptedVisionAdapter {
        seen: Arc::clone(&seen),
        call_view_image: true,
        image_token_cost: 4_200,
        report_usage: Some(TokenUsage {
            input_tokens: 300,
            output_tokens: 50,
            total_tokens: 350,
            cached_tokens: None,
        }),
    })
    .with_tool(PlainTestTool)
    .with_tool(VisionTestTool {
        executions: Arc::clone(&executions),
    });

    let vision_opts = ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    };
    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("vision-model", "inspect ui.png").with_options(vision_opts.clone()),
        )
        .unwrap();
    let exit = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn_id
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            break reason;
        }
    };
    assert_eq!(exit, TurnExitReason::Completed);
    assert_eq!(executions.load(Ordering::SeqCst), 1);

    let captured = seen.lock().unwrap();
    let tool_names: Vec<&str> = captured[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tool_names, vec!["echo", "view_image"]);

    let history = core.history();
    let tool_result = history
        .iter()
        .find_map(|msg| match msg {
            Message::ToolResult(result) => Some(result),
            _ => None,
        })
        .expect("expected image tool result");
    assert!(!tool_result.is_error);
    assert!(tool_result.has_images());
    assert_eq!(tool_result.images().count(), 1);

    let json_roundtrip: Message = serde_json::from_str(
        &serde_json::to_string(&Message::ToolResult(tool_result.clone())).unwrap(),
    )
    .unwrap();
    assert_eq!(json_roundtrip, Message::ToolResult(tool_result.clone()));

    assert_eq!(
        core.estimated_context_tokens("vision-model", &vision_opts),
        350
    );

    core.replace_history(history.clone()).unwrap();
    let vision_est = core.estimated_context_tokens("vision-model", &vision_opts);
    let text_est = core.estimated_context_tokens("text-only", &ModelOptions::default());
    assert_eq!(vision_est - text_est, 4_200);

    let probe_adapter = ScriptedVisionAdapter {
        seen: Arc::new(Mutex::new(Vec::new())),
        call_view_image: false,
        image_token_cost: 0,
        report_usage: None,
    };
    assert_eq!(
        probe_adapter.estimate_tokens("m", &ModelOptions::default(), Some("abcd"), &[]),
        5
    );

    let joined = ToolResultMessage {
        call_id: "j1".into(),
        tool_name: "echo".into(),
        content: vec![
            ToolResultContent::Text(TextContent { text: "a".into() }),
            ToolResultContent::Text(TextContent { text: "b".into() }),
        ],
        is_error: false,
    };
    assert_eq!(joined.text_body(), "a\nb");
    let with_empty = ToolResultMessage {
        call_id: "j2".into(),
        tool_name: "echo".into(),
        content: vec![
            ToolResultContent::Text(TextContent { text: "a".into() }),
            ToolResultContent::Text(TextContent {
                text: String::new(),
            }),
        ],
        is_error: false,
    };
    assert_eq!(with_empty.text_body(), "a");
}

#[tokio::test]
async fn prune_and_summary_strip_images_and_adapter_estimation_triggers_compaction() {
    let mut messages = Vec::new();
    for idx in 0..8 {
        let images = if idx == 0 {
            vec![ImageContent {
                media_type: "image/png".into(),
                data: "BBBB".into(),
                width: Some(1200),
                height: Some(800),
            }]
        } else {
            Vec::new()
        };
        messages.push(Message::ToolResult(ToolResultMessage::with_images(
            format!("c{idx}"),
            "view_image",
            "Loaded image a.png (1200x800)",
            images,
            false,
        )));
    }

    let img_msg = &messages[0];
    let text_only = Message::ToolResult(ToolResultMessage::text(
        "c0",
        "view_image",
        "Loaded image a.png (1200x800)",
        false,
    ));
    assert_eq!(
        estimate_message_tokens(img_msg) - estimate_message_tokens(&text_only),
        DEFAULT_IMAGE_TOKENS
    );

    assert_eq!(prune_tool_outputs(&mut messages), 1);
    let Message::ToolResult(pruned) = &messages[0] else {
        panic!("expected tool result");
    };
    assert!(!pruned.has_images());
    assert_eq!(
        pruned.text_body(),
        "[omitted earlier view_image image output]"
    );

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut history = vec![
        Message::User(UserMessage::text("turn 1")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "img_old".into(),
                name: "view_image".into(),
                arguments: json!({ "path": "old.png" }),
            })],
        }),
        Message::ToolResult(ToolResultMessage::with_images(
            "img_old",
            "view_image",
            "Loaded image old.png",
            vec![ImageContent {
                media_type: "image/png".into(),
                data: "CCCC".into(),
                width: Some(1000),
                height: Some(1000),
            }],
            false,
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "saw old".into(),
            })],
        }),
    ];
    for idx in 0..7 {
        history.push(Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: format!("e{idx}"),
                name: "echo".into(),
                arguments: json!({}),
            })],
        }));
        history.push(Message::ToolResult(ToolResultMessage::text(
            format!("e{idx}"),
            "echo",
            "ok",
            false,
        )));
    }

    let core = Core::new(ScriptedVisionAdapter {
        seen: Arc::clone(&seen),
        call_view_image: false,
        image_token_cost: 20_000,
        report_usage: None,
    })
    .with_history(history.clone());

    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("vision-model", "next")
                .with_options(ModelOptions {
                    supports_images: true,
                    ..ModelOptions::default()
                })
                .with_compaction(CompactionConfig {
                    context_window: Some(32_000),
                    max_output_tokens: Some(8_000),
                }),
        )
        .unwrap();
    let mut saw_prune = false;
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == turn_id {
            if let TurnEventKind::Compacted(ref outcome) = ev.kind
                && outcome.kind == CompactionKind::Prune
            {
                saw_prune = true;
            }
            if matches!(ev.kind, TurnEventKind::Exited(_)) {
                break;
            }
        }
    }
    assert!(
        saw_prune,
        "adapter image token estimate should trigger Stage 1 prune"
    );

    let long_tool_body = format!("{}{}", "a".repeat(12_005), "z".repeat(12_005));
    let summary_seen = Arc::new(Mutex::new(Vec::new()));
    let summary_core = Core::new(ScriptedVisionAdapter {
        seen: Arc::clone(&summary_seen),
        call_view_image: false,
        image_token_cost: 2_000,
        report_usage: None,
    })
    .with_history(vec![
        Message::User(UserMessage::text("turn 1")),
        Message::ToolResult(ToolResultMessage::with_images(
            "img_1",
            "view_image",
            "Loaded image a.png",
            vec![ImageContent {
                media_type: "image/png".into(),
                data: "DDDD".into(),
                width: Some(800),
                height: Some(600),
            }],
            false,
        )),
        Message::ToolResult(ToolResultMessage::text(
            "long_1",
            "shell",
            long_tool_body,
            false,
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "checked".into(),
            })],
        }),
    ]);
    let mut compact_req = CompactRequest::new("vision-model");
    compact_req.options.supports_images = true;
    summary_core.compact(compact_req).await.unwrap();
    let summary_reqs = summary_seen.lock().unwrap();
    assert_eq!(summary_reqs.len(), 1);
    assert!(!summary_reqs[0].options.supports_images);
    for msg in &summary_reqs[0].messages {
        if let Message::ToolResult(result) = msg {
            assert!(!result.has_images());
            assert!(matches!(
                result.content.as_slice(),
                [ToolResultContent::Text(_)]
            ));
        }
    }
    let truncated_tool = summary_reqs[0]
        .messages
        .iter()
        .find_map(|msg| match msg {
            Message::ToolResult(result) if result.call_id == "long_1" => Some(result.text_body()),
            _ => None,
        })
        .expect("expected truncated tool result in summary request");
    let (head, tail) = truncated_tool
        .split_once("\n… [10 chars omitted] …\n")
        .expect("expected omission marker");
    assert_eq!(head.len(), 12_000);
    assert_eq!(tail.len(), 12_000);
    assert!(tail.bytes().all(|b| b == b'z'));
}

#[tokio::test]
async fn user_message_images_validate_roundtrip_estimate_and_sanitize_on_compact() {
    let img1 = ImageContent {
        media_type: "image/png".into(),
        data: "AAAA".into(),
        width: Some(800),
        height: Some(600),
    };
    let img2 = ImageContent {
        media_type: "image/jpeg".into(),
        data: "BBBB".into(),
        width: Some(640),
        height: Some(480),
    };

    let plain = UserMessage::with_images("hi", Vec::new());
    assert_eq!(plain, UserMessage::text("hi"));
    assert!(!plain.has_images());
    assert_eq!(plain.images().count(), 0);
    assert_eq!(plain.text_body(), "hi");

    let mixed = UserMessage::with_images("look", vec![img1.clone()]);
    assert!(mixed.has_images());
    assert_eq!(mixed.images().count(), 1);
    assert_eq!(mixed.text_body(), "look");

    let image_only = UserMessage::with_images("   ", vec![img1.clone(), img2.clone()]);
    assert!(image_only.has_images());
    assert_eq!(image_only.images().count(), 2);
    assert_eq!(image_only.text_body(), "");
    assert!(
        image_only
            .content
            .iter()
            .all(|part| matches!(part, UserContent::Image(_)))
    );

    let trailing_empty = UserMessage {
        content: vec![
            UserContent::Text(TextContent { text: "a".into() }),
            UserContent::Text(TextContent {
                text: String::new(),
            }),
        ],
    };
    assert_eq!(trailing_empty.text_body(), "a");
    let leading_empty = UserMessage {
        content: vec![
            UserContent::Text(TextContent {
                text: String::new(),
            }),
            UserContent::Text(TextContent { text: "a".into() }),
        ],
    };
    assert_eq!(leading_empty.text_body(), "a");
    let multi_text = UserMessage {
        content: vec![
            UserContent::Text(TextContent { text: "a".into() }),
            UserContent::Text(TextContent { text: "b".into() }),
        ],
    };
    assert_eq!(multi_text.text_body(), "a\nb");

    let interleaved = UserMessage {
        content: vec![
            UserContent::Text(TextContent {
                text: "compare ".into(),
            }),
            UserContent::Image(img1.clone()),
            UserContent::Text(TextContent { text: "and".into() }),
            UserContent::Image(img2.clone()),
        ],
    };
    assert_eq!(
        interleaved.inline_text(|idx| format!("[Image #{idx}]")),
        "compare [Image #1] and [Image #2]"
    );
    assert_eq!(
        image_only.inline_text(|idx| format!("[Image #{idx}]")),
        "[Image #1] [Image #2]"
    );
    let image_then_empty_text = UserMessage {
        content: vec![
            UserContent::Image(img1.clone()),
            UserContent::Text(TextContent {
                text: String::new(),
            }),
        ],
    };
    assert_eq!(
        image_then_empty_text.inline_text(|idx| format!("[Image #{idx}]")),
        "[Image #1]"
    );

    let encoded = serde_json::to_string(&Message::User(mixed.clone())).unwrap();
    let decoded: Message = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, Message::User(mixed.clone()));

    let est_with_img = estimate_message_tokens(&Message::User(mixed.clone()));
    let est_text_only = estimate_message_tokens(&Message::User(UserMessage::text("look")));
    assert_eq!(est_with_img - est_text_only, DEFAULT_IMAGE_TOKENS);
    assert_eq!(
        estimate_message_tokens_with_image(&Message::User(image_only.clone()), |_| 500)
            - estimate_message_tokens_with_image(&Message::User(UserMessage::text("")), |_| 500),
        1_000
    );

    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(ScriptedVisionAdapter {
        seen: Arc::clone(&seen),
        call_view_image: false,
        image_token_cost: 3_000,
        report_usage: None,
    });

    assert!(matches!(
        core.take_turn(TurnRequest::new("m", "   ")),
        Err(TakeTurnError::EmptyPrompt)
    ));
    assert!(matches!(
        core.take_turn(
            TurnRequest::new("m", "")
                .with_content(vec![UserContent::Text(TextContent { text: "   ".into() })])
        ),
        Err(TakeTurnError::EmptyPrompt)
    ));
    let unsupported = core
        .take_turn(TurnRequest::new("text-only", "check").with_images(vec![img1.clone()]))
        .unwrap_err();
    assert!(matches!(unsupported, TakeTurnError::ImagesUnsupported));
    assert!(unsupported.to_string().contains("does not support image"));

    assert!(matches!(
        core.take_turn(TurnRequest::new("text-only", "").with_images(vec![img1.clone()])),
        Err(TakeTurnError::ImagesUnsupported)
    ));

    let vision_opts = ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    };
    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("vision", "")
                .with_images(vec![img1.clone()])
                .with_options(vision_opts.clone()),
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
    assert!(matches!(
        core.history().first(),
        Some(Message::User(user)) if user.has_images() && user.text_body().is_empty()
    ));

    let content_turn_id = core
        .take_turn(
            TurnRequest::new("vision", "")
                .with_content(vec![
                    UserContent::Text(TextContent { text: "hi ".into() }),
                    UserContent::Image(img1.clone()),
                ])
                .with_options(vision_opts),
        )
        .unwrap();
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == content_turn_id
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
    let last_req_user = seen
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .messages
        .iter()
        .rev()
        .find_map(|msg| match msg {
            Message::User(user) => Some(user.clone()),
            _ => None,
        })
        .unwrap();
    assert!(matches!(
        last_req_user.content.as_slice(),
        [
            UserContent::Text(TextContent { text }),
            UserContent::Image(img),
        ] if text == "hi " && img == &img1
    ));

    let compact_seen = Arc::new(Mutex::new(Vec::new()));
    let compact_core = Core::new(ScriptedVisionAdapter {
        seen: Arc::clone(&compact_seen),
        call_view_image: false,
        image_token_cost: 2_000,
        report_usage: None,
    })
    .with_history(vec![
        Message::User(UserMessage::text("plain turn")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: "r1".into() })],
        }),
        Message::User(UserMessage::with_images("explain", vec![img1.clone()])),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: "r2".into() })],
        }),
        Message::User(UserMessage::with_images("", vec![img1, img2])),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: "r3".into() })],
        }),
    ]);
    let mut compact_req = CompactRequest::new("vision");
    compact_req.options.supports_images = true;
    compact_req.config = CompactionConfig {
        context_window: Some(1_000),
        max_output_tokens: Some(100),
    };
    compact_core.compact(compact_req).await.unwrap();

    let summary_reqs = compact_seen.lock().unwrap();
    assert_eq!(summary_reqs.len(), 1);
    let user_texts: Vec<String> = summary_reqs[0]
        .messages
        .iter()
        .filter_map(|msg| match msg {
            Message::User(user) => {
                assert!(!user.has_images());
                Some(user.text_body())
            }
            _ => None,
        })
        .collect();
    assert!(user_texts.iter().any(|t| t == "plain turn"));
    assert!(user_texts.iter().any(|t| t == "explain [Image #1]"));
    assert!(user_texts.iter().any(|t| t == "[Image #1] [Image #2]"));
}

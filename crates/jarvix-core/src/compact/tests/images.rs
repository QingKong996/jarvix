use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use crate::{
    AssistantContent, AssistantMessage, CompactRequest, CompactionConfig, CompactionKind, Core,
    DEFAULT_IMAGE_TOKENS, ImageContent, Message, ModelAdapter, ModelError, ModelEvent,
    ModelOptions, ModelRequest, ModelStream, RetryPolicy, TextContent, ToolCallContent,
    ToolResultMessage, TurnEventKind, TurnRequest, UserMessage, estimate_message_tokens,
    estimate_message_tokens_with_image, prune_tool_outputs,
};
use serde_json::json;

struct ScriptedVisionAdapter {
    seen: Arc<Mutex<Vec<ModelRequest>>>,
    image_token_cost: u64,
}

impl ModelAdapter for ScriptedVisionAdapter {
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

    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.seen.lock().unwrap().push(request);
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::TextDelta("done".into())),
            Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "done".into(),
                })],
            })),
        ]))
    }
}

struct RetryScriptAdapter {
    scripts: Mutex<Vec<Vec<Result<ModelEvent, ModelError>>>>,
    calls: Arc<AtomicUsize>,
}

impl RetryScriptAdapter {
    fn new(
        scripts: impl IntoIterator<Item = Vec<Result<ModelEvent, ModelError>>>,
    ) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                scripts: Mutex::new(scripts.into_iter().collect()),
                calls: Arc::clone(&calls),
            },
            calls,
        )
    }
}

impl ModelAdapter for RetryScriptAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let events = self.scripts.lock().unwrap().remove(0);
        Box::pin(futures_util::stream::iter(events))
    }
}

fn fast_policy(max_retries: u32) -> RetryPolicy {
    RetryPolicy {
        max_retries,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_millis(5),
        jitter_percent: 0,
    }
}

fn text_complete(text: &str) -> Vec<Result<ModelEvent, ModelError>> {
    vec![
        Ok(ModelEvent::TextDelta(text.to_owned())),
        Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: text.to_owned(),
            })],
        })),
    ]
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
        image_token_cost: 20_000,
    })
    .with_history(history);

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
        image_token_cost: 2_000,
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
    compact_req.options.max_output_tokens = Some(512);
    summary_core.compact(compact_req).await.unwrap();
    let summary_reqs = summary_seen.lock().unwrap();
    assert_eq!(summary_reqs.len(), 1);
    assert!(!summary_reqs[0].options.supports_images);
    assert_eq!(summary_reqs[0].options.max_output_tokens, Some(512));
    for msg in &summary_reqs[0].messages {
        assert!(!matches!(msg, Message::ToolResult(_)));
        if let Message::User(user) = msg {
            assert!(!user.has_images());
        }
        if let Message::Assistant(assistant) = msg {
            assert!(
                assistant
                    .content
                    .iter()
                    .all(|part| !matches!(part, AssistantContent::ToolCall(_)))
            );
        }
    }
    let truncated_tool = summary_reqs[0]
        .messages
        .iter()
        .find_map(|msg| match msg {
            Message::User(user) => {
                let text = user.text_body();
                text.strip_prefix("[Tool result (shell):\n")
                    .and_then(|s| s.strip_suffix(']'))
                    .map(str::to_owned)
            }
            _ => None,
        })
        .expect("expected flattened truncated tool result in summary request");
    let (head, tail) = truncated_tool
        .split_once("\n… [10 chars omitted] …\n")
        .expect("expected omission marker");
    assert_eq!(head.len(), 12_000);
    assert_eq!(tail.len(), 12_000);
    assert!(tail.bytes().all(|b| b == b'z'));
}

#[tokio::test]
async fn user_message_images_sanitize_to_placeholders_on_compact() {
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
    let compact_seen = Arc::new(Mutex::new(Vec::new()));
    let compact_core = Core::new(ScriptedVisionAdapter {
        seen: Arc::clone(&compact_seen),
        image_token_cost: 2_000,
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

#[tokio::test]
async fn compaction_summary_retries_transient_errors_and_stops_on_permanent_error() {
    let history = vec![
        Message::User(UserMessage::text("turn 1")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: "r1".into() })],
        }),
    ];
    let (ok_adapter, ok_calls) = RetryScriptAdapter::new([
        vec![Err(ModelError::retryable("HTTP 503"))],
        vec![Err(ModelError::retryable("connection reset"))],
        text_complete("concise handoff"),
    ]);
    let core = Core::new(ok_adapter)
        .with_retry_policy(fast_policy(5))
        .with_history(history.clone());
    core.compact(CompactRequest::new("m")).await.unwrap();
    assert_eq!(ok_calls.load(Ordering::SeqCst), 3);

    let (fail_adapter, fail_calls) =
        RetryScriptAdapter::new([vec![Err(ModelError::permanent("HTTP 401"))]]);
    let fail_core = Core::new(fail_adapter)
        .with_retry_policy(fast_policy(5))
        .with_history(history.clone());
    assert!(fail_core.compact(CompactRequest::new("m")).await.is_err());
    assert_eq!(fail_calls.load(Ordering::SeqCst), 1);

    let (exhaust_adapter, exhaust_calls) = RetryScriptAdapter::new([
        vec![Err(ModelError::retryable("HTTP 503 #1"))],
        vec![Err(ModelError::retryable("HTTP 503 #2"))],
        vec![Err(ModelError::retryable("HTTP 503 #3"))],
        vec![Err(ModelError::permanent("must stop after max_retries"))],
    ]);
    let exhaust_core = Core::new(exhaust_adapter)
        .with_retry_policy(fast_policy(2))
        .with_history(history);
    let err = exhaust_core
        .compact(CompactRequest::new("m"))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("HTTP 503 #3"),
        "unexpected err: {err}"
    );
    assert_eq!(exhaust_calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn step_compaction_prunes_at_the_exact_estimated_token_threshold() {
    use super::{StepCompactionContext, run_step_compaction};
    let adapter = ScriptedVisionAdapter {
        seen: Default::default(),
        image_token_cost: 0,
    };
    let history: Vec<_> = (0..5)
        .map(|index| {
            Message::ToolResult(ToolResultMessage::text(
                index.to_string(),
                "cmd",
                "x".repeat(2000),
                false,
            ))
        })
        .collect();
    let tokens = crate::estimate_tokens(None, &history);
    for (prune_at, expected) in [(tokens + 1, false), (tokens, true)] {
        let result = run_step_compaction(
            &history,
            history.len(),
            StepCompactionContext {
                adapter: &adapter,
                model: "test",
                options: &ModelOptions::default(),
                system: None,
                thresholds: super::CompactionThresholds {
                    usable: tokens * 3,
                    prune_at,
                    summary_at: tokens * 2,
                    tail_budget: 100,
                },
                retry_policy: RetryPolicy::default(),
                cancellation: &tokio_util::sync::CancellationToken::new(),
                user_committed: true,
                last_usage: None,
            },
        )
        .await;
        assert_eq!(result.updated.is_some(), expected);
    }
    assert!(adapter.seen.lock().unwrap().is_empty());
}

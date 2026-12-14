mod drop;

use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use proptest::prelude::*;
use serde_json::{Value, json};

use super::*;
use crate::{
    Core, ModelStream, SystemMessage, ThinkingContent, Tool, ToolCallContent, ToolContext,
    ToolDefinition, ToolExecution, ToolResultMessage, TurnEventKind, TurnExitReason, TurnRequest,
};

struct BigOutputTool {
    payload: String,
}

impl Tool for BigOutputTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "big_cmd".into(),
            description: "returns large output".into(),
            parameters: json!({"type": "object", "properties": {"step": {"type": "integer"}}}),
        }
    }

    fn execute(&self, args: Value, _context: ToolContext) -> BoxFuture<'static, ToolExecution> {
        let step = args.get("step").and_then(Value::as_u64).unwrap_or(0);
        let repeat = if step >= 6 { 3 } else { 1 };
        let output = format!("step-{step}: {}", self.payload.repeat(repeat));
        Box::pin(async move {
            ToolExecution {
                output,
                summary: "ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

#[test]
fn thresholds_apply_output_reserve_and_caps_across_window_scales() {
    assert_eq!(CompactionConfig::default().thresholds(), None);
    assert_eq!(
        CompactionConfig {
            context_window: Some(0),
            max_output_tokens: Some(1_024),
        }
        .thresholds(),
        None
    );

    let clamped_reserve = CompactionConfig {
        context_window: Some(32_000),
        max_output_tokens: Some(40_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(clamped_reserve.usable, 24_000);

    let small = CompactionConfig {
        context_window: Some(32_000),
        max_output_tokens: Some(8_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(small.usable, 24_000);
    assert_eq!(small.prune_at, 16_000);
    assert_eq!(small.summary_at, 20_000);
    assert_eq!(small.tail_budget, 4_800);

    assert!(is_compaction_summary(&format_compaction_summary("note")));
    assert!(!is_compaction_summary("<compaction_summary>\nunclosed"));
    assert_eq!(estimate_text_tokens("abcd"), 1);
    assert_eq!(estimate_text_tokens("你好世界测试"), 4);
    assert_eq!(estimate_tokens(Some("abcd"), &[]), 5);
    assert_eq!(
        estimate_message_tokens(&Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "c".into(),
                name: "abcd".into(),
                arguments: json!({"a": 1}),
            })],
        })),
        1 + estimate_text_tokens(&json!({"a": 1}).to_string()) + 8 + 4
    );
    assert_eq!(
        format_omitted_tool_output("cmd", 500, false),
        "[omitted earlier cmd output (500 chars)]"
    );
    assert_eq!(
        format_omitted_tool_output("cmd", 2_000, false),
        "[omitted earlier cmd output (2.0k chars)]"
    );
    assert_eq!(
        format_omitted_tool_output("view_image", 40, true),
        "[omitted earlier view_image image output]"
    );

    let mid = CompactionConfig {
        context_window: Some(128_000),
        max_output_tokens: Some(16_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(mid.usable, 112_000);
    assert_eq!(mid.prune_at, 78_400);
    assert_eq!(mid.summary_at, 95_200);
    assert_eq!(mid.tail_budget, 20_000);

    let million = CompactionConfig {
        context_window: Some(1_000_000),
        max_output_tokens: Some(64_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(million.usable, 967_232);
    assert_eq!(million.prune_at, 839_232);
    assert_eq!(million.summary_at, 903_232);
    assert_eq!(million.tail_budget, 20_000);
}

#[test]
fn prune_tool_outputs_protects_recent_four_and_is_idempotent() {
    let big = "x".repeat(2_000);
    let mut messages = vec![Message::User(UserMessage::text("run checks"))];
    for idx in 1..=6 {
        let id = format!("c{idx}");
        messages.push(Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: id.clone(),
                name: "exec_command".into(),
                arguments: json!({"step": idx}),
            })],
        }));
        let body = if idx == 2 {
            "short output".into()
        } else {
            format!("out-{idx}-{big}")
        };
        messages.push(Message::ToolResult(ToolResultMessage::text(
            id,
            "exec_command",
            body,
            false,
        )));
    }

    assert_eq!(prune_tool_outputs(&mut messages), 1);
    assert_eq!(prune_tool_outputs(&mut messages), 0);

    let results: Vec<&ToolResultMessage> = messages
        .iter()
        .filter_map(|msg| match msg {
            Message::ToolResult(result) => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 6);
    assert!(
        results[0]
            .text_body()
            .starts_with("[omitted earlier exec_command")
    );
    assert_eq!(results[1].text_body(), "short output");
    for recent in &results[2..] {
        assert!(recent.text_body().len() > 2_000);
    }
}

#[tokio::test]
async fn manual_compact_summarizes_prefix_distills_tail_and_preserves_systems() {
    struct CompactAdapter {
        seen: Arc<Mutex<Vec<ModelRequest>>>,
    }

    impl ModelAdapter for CompactAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            self.seen.lock().unwrap().push(request);
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "Handoff: keep schema v2.".into(),
                    })],
                },
            ))]))
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let initial_history = vec![
        Message::System(SystemMessage::text("<agents_instructions path=\"old\" />")),
        Message::User(UserMessage::text("Design database schema")),
        Message::Assistant(AssistantMessage {
            content: vec![
                AssistantContent::Thinking(ThinkingContent {
                    text: Some("secret chain of thought".into()),
                    signature: Some("sig-1".into()),
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c1".into(),
                    name: "exec_command".into(),
                    arguments: json!({"command": "ls"}),
                }),
            ],
        }),
        Message::ToolResult(ToolResultMessage::text(
            "c1",
            "exec_command",
            "schema.sql",
            false,
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Created schema v2.".into(),
            })],
        }),
        Message::User(UserMessage::text("Now wire migrations")),
        Message::Assistant(AssistantMessage {
            content: vec![
                AssistantContent::Thinking(ThinkingContent {
                    text: Some("recent thinking".into()),
                    signature: None,
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c2".into(),
                    name: "apply_patch".into(),
                    arguments: json!({"input": "*** Begin Patch"}),
                }),
            ],
        }),
        Message::ToolResult(ToolResultMessage::text(
            "c2",
            "apply_patch",
            "M mig.rs",
            false,
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Migrations wired.".into(),
            })],
        }),
    ];

    let empty_core = Core::new(CompactAdapter {
        seen: Arc::clone(&seen),
    });
    assert_eq!(
        empty_core.compact(CompactRequest::new("test-model")).await,
        Err(CompactError::EmptyHistory)
    );

    let core = Core::new(CompactAdapter {
        seen: Arc::clone(&seen),
    })
    .with_history(initial_history);

    let mut req = CompactRequest::new("test-model");
    req.options.prompt_cache_key = Some("sess-1".into());
    req.focus = Some("schema v2".into());
    req.config = CompactionConfig {
        context_window: Some(128_000),
        max_output_tokens: Some(16_000),
    };
    req.preserved_systems = vec![SystemMessage::text(
        "<agents_instructions path=\"fresh\" />",
    )];
    let outcome = core.compact(req).await.unwrap();
    assert_eq!(outcome.kind, CompactionKind::Summary);
    assert!(outcome.after_tokens < outcome.before_tokens);
    assert!(core.estimated_context_tokens("test-model", &ModelOptions::default()) > 1);
    assert_eq!(core.last_usage(), None);

    {
        let captured = seen.lock().unwrap();
        assert_eq!(captured.len(), 1);
        assert!(captured[0].tools.is_empty());
        assert_eq!(captured[0].options.reasoning_effort, None);
        assert_eq!(captured[0].options.prompt_cache_key, None);
        assert!(
            !captured[0]
                .messages
                .iter()
                .any(|msg| matches!(msg, Message::Assistant(a) if a.content.iter().any(|p| matches!(p, AssistantContent::Thinking(_)))))
        );
        let last_prompt = format!("{:?}", captured[0].messages.last().unwrap());
        assert!(last_prompt.contains("schema v2"));
        assert!(
            format!("{:?}", captured[0].messages).contains("Design database schema"),
            "summarizer input must contain earlier turns"
        );
    }

    let history = core.history();
    assert_eq!(
        history[0],
        Message::System(SystemMessage::text(
            "<agents_instructions path=\"fresh\" />"
        ))
    );
    assert_eq!(
        history[1],
        Message::System(SystemMessage::text(format_compaction_summary(
            "Handoff: keep schema v2."
        )))
    );
    assert_eq!(
        history[2],
        Message::User(UserMessage::text("Now wire migrations"))
    );
    assert_eq!(
        history[3],
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Migrations wired.".into(),
            })],
        })
    );
    assert_eq!(history.len(), 4);

    let mut second_req = CompactRequest::new("test-model");
    second_req.config = CompactionConfig {
        context_window: Some(128_000),
        max_output_tokens: Some(16_000),
    };
    assert!(core.compact(second_req).await.is_ok());
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn auto_compaction_prunes_first_then_summarizes_mid_tool_loop_preserving_user_direction() {
    struct AutoCompactAdapter {
        step: Mutex<usize>,
        seen: Arc<Mutex<Vec<ModelRequest>>>,
    }

    impl ModelAdapter for AutoCompactAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            let is_summary = request.tools.is_empty()
                && request
                    .system
                    .as_deref()
                    .is_some_and(|s| s.contains("handoff summary"));
            self.seen.lock().unwrap().push(request);
            if is_summary {
                return Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                    AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent {
                            text: "Summary of earlier auth migration and tool steps.".into(),
                        })],
                    },
                ))]));
            }
            let mut step = self.step.lock().unwrap();
            *step += 1;
            let current = *step;
            let msg = if current <= 6 {
                AssistantMessage {
                    content: vec![
                        AssistantContent::Thinking(ThinkingContent {
                            text: Some(format!("thinking step {current}")),
                            signature: None,
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: format!("call-{current}"),
                            name: "big_cmd".into(),
                            arguments: json!({"step": current}),
                        }),
                    ],
                }
            } else {
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "All tests fixed.".into(),
                    })],
                }
            };
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(msg))]))
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let initial = vec![
        Message::System(SystemMessage::text(
            "<agents_instructions path=\"repo\">keep rules</agents_instructions>",
        )),
        Message::User(UserMessage::text("Overall goal: migrate auth to JWT")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Understood.".into(),
            })],
        }),
        Message::User(UserMessage::text("Also rotate refresh tokens")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Will rotate.".into(),
            })],
        }),
    ];

    let core = Core::new(AutoCompactAdapter {
        step: Mutex::new(0),
        seen: Arc::clone(&seen),
    })
    .with_tool(BigOutputTool {
        payload: "log-line ".repeat(750),
    })
    .with_history(initial);
    let mut events = core.subscribe();

    let id = core
        .take_turn(
            TurnRequest::new("test-model", "Fix failing tests").with_compaction(CompactionConfig {
                context_window: Some(12_000),
                max_output_tokens: Some(2_000),
            }),
        )
        .unwrap();

    let mut compacted = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id != id {
            continue;
        }
        match event.kind {
            TurnEventKind::Compacted(outcome) => compacted.push(outcome.kind),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }

    assert!(
        compacted.contains(&CompactionKind::Prune),
        "expected Stage 1 prune before summary: {compacted:?}"
    );
    assert!(
        compacted.contains(&CompactionKind::Summary),
        "expected Stage 2 mid-turn summary: {compacted:?}"
    );
    let first_prune = compacted
        .iter()
        .position(|k| *k == CompactionKind::Prune)
        .unwrap();
    let first_summary = compacted
        .iter()
        .position(|k| *k == CompactionKind::Summary)
        .unwrap();
    assert!(first_prune < first_summary);

    let captured = seen.lock().unwrap();
    let final_req = captured
        .iter()
        .rev()
        .find(|req| !req.tools.is_empty())
        .unwrap();
    assert!(
        final_req
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::System(s) if s.text.contains("keep rules"))),
        "pinned AGENTS.md must survive mid-turn compaction"
    );
    assert!(
        final_req
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::System(s) if is_compaction_summary(&s.text))),
        "compaction summary must be present"
    );
    let user_texts: Vec<String> = final_req
        .messages
        .iter()
        .filter_map(|msg| match msg {
            Message::User(user) => Some(format!("{:?}", user.content)),
            _ => None,
        })
        .collect();
    assert!(
        user_texts
            .iter()
            .any(|t| t.contains("Overall goal: migrate auth to JWT")),
        "mid-turn compaction must preserve top overall user direction: {user_texts:?}"
    );
    assert!(
        user_texts.iter().any(|t| t.contains("Fix failing tests")),
        "mid-turn compaction must preserve current turn user prompt: {user_texts:?}"
    );
    assert!(
        final_req
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::ToolResult(r) if r.call_id == "call-6")),
        "mid-turn compaction must keep latest tool step paired in tail: {:?}",
        final_req.messages
    );
    assert!(
        !final_req.messages.iter().any(|msg| matches!(
            msg,
            Message::Assistant(a) if a.content.iter().any(|p| matches!(p, AssistantContent::Thinking(_)))
        )),
        "mid-turn compaction must strip Thinking blocks from retained steps"
    );
}

#[tokio::test]
async fn compaction_splits_pinned_dedup_usage_busy_and_panic_recovery() {
    let single_turn = vec![Message::User(UserMessage::text("x".repeat(400)))];
    assert!(
        split_between_turns(&single_turn, 20, &estimate_message_tokens)
            .tail
            .is_empty()
    );
    assert_eq!(
        split_between_turns(&single_turn, 200, &estimate_message_tokens)
            .tail
            .len(),
        1
    );

    let multi_turn = vec![
        Message::User(UserMessage::text("turn one")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "reply one".into(),
            })],
        }),
        Message::User(UserMessage::text("turn two")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "reply two".into(),
            })],
        }),
        Message::User(UserMessage::text("turn three")),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "reply three".into(),
            })],
        }),
    ];
    let kept_two = split_between_turns(&multi_turn, 60, &estimate_message_tokens);
    assert_eq!(kept_two.to_summarize.len(), 2);
    assert_eq!(kept_two.tail.len(), 4);

    let huge_last = vec![
        Message::User(UserMessage::text("short")),
        Message::User(UserMessage::text("z".repeat(800))),
    ];
    assert!(
        split_between_turns(&huge_last, 20, &estimate_message_tokens)
            .tail
            .is_empty()
    );
    assert_eq!(
        split_between_turns(&huge_last, 250, &estimate_message_tokens)
            .tail
            .len(),
        1
    );

    let prior = vec![
        Message::User(UserMessage::text("a".repeat(200))),
        Message::User(UserMessage::text("b".repeat(200))),
    ];
    let mut current = vec![Message::User(UserMessage::text("current goal"))];
    for idx in 1..=3 {
        let call_id = format!("m{idx}");
        current.push(Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: call_id.clone(),
                name: "exec_command".into(),
                arguments: json!({"i": idx}),
            })],
        }));
        let body = if idx == 3 {
            "w".repeat(1_600)
        } else {
            format!("ok-{idx}-{}", "v".repeat(320))
        };
        current.push(Message::ToolResult(ToolResultMessage::text(
            call_id,
            "exec_command",
            body,
            false,
        )));
    }
    let tight_mid = split_mid_turn(&prior, &current, 210, &estimate_message_tokens);
    assert!(
        tight_mid
            .tail
            .iter()
            .any(|msg| matches!(msg, Message::ToolResult(r) if r.call_id == "m3" && r.text_body().starts_with("[omitted earlier exec_command"))),
        "oversized latest tool step should be pruned to fit tail budget: {:?}",
        tight_mid.tail
    );
    assert!(
        tight_mid
            .to_summarize
            .iter()
            .any(|msg| matches!(msg, Message::ToolResult(r) if r.call_id == "m1")),
        "earlier steps before split_step must be sent to summarizer: {:?}",
        tight_mid.to_summarize
    );

    let roomy_mid = split_mid_turn(&prior, &current, 900, &estimate_message_tokens);
    assert!(
        roomy_mid
            .tail
            .iter()
            .any(|msg| matches!(msg, Message::ToolResult(r) if r.call_id == "m2"))
            && roomy_mid
                .tail
                .iter()
                .any(|msg| matches!(msg, Message::ToolResult(r) if r.call_id == "m3")),
        "roomy budget should keep multiple recent tool steps: {:?}",
        roomy_mid.tail
    );

    let pinned = collect_pinned_systems(&[
        Message::System(SystemMessage::text("rule-a")),
        Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
        Message::System(SystemMessage::text(format_compaction_summary("old"))),
        Message::System(SystemMessage::text("rule-b")),
        Message::System(SystemMessage::text("rule-a")),
    ]);
    assert_eq!(
        pinned,
        vec![SystemMessage::text("rule-b"), SystemMessage::text("rule-a")]
    );

    let distilled = distill_completed_turn(&[
        Message::User(UserMessage::text("aborted")),
        Message::System(SystemMessage::text("internal rule")),
        Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
    ]);
    assert_eq!(
        distilled,
        vec![
            Message::User(UserMessage::text("aborted")),
            Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
        ]
    );

    let three_users = vec![
        Message::User(UserMessage::text("u1 ".repeat(12))),
        Message::User(UserMessage::text("u2 ".repeat(12))),
        Message::User(UserMessage::text("u3 ".repeat(12))),
    ];
    assert!(select_direction_users(&three_users, 0, &estimate_message_tokens).is_empty());
    let selected = select_direction_users(&three_users, 30, &estimate_message_tokens);
    assert_eq!(
        selected,
        vec![three_users[0].clone(), three_users[2].clone()]
    );

    let huge_body = format!(
        "{}{}{}",
        "H".repeat(12_000),
        "M".repeat(1_000),
        "T".repeat(12_000)
    );
    let sanitized = sanitize_for_summarizer(&[
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Thinking(ThinkingContent {
                text: Some("only thought".into()),
                signature: None,
            })],
        }),
        Message::ToolResult(ToolResultMessage::text("big", "cmd", huge_body, false)),
    ]);
    assert_eq!(sanitized.len(), 1);
    let Message::ToolResult(truncated) = &sanitized[0] else {
        panic!("expected truncated tool result");
    };
    let truncated_body = truncated.text_body();
    assert!(truncated_body.starts_with(&"H".repeat(12_000)));
    assert!(truncated_body.ends_with(&"T".repeat(12_000)));
    assert!(truncated_body.contains("[1000 chars omitted]"));

    struct UsageAndPanicAdapter {
        panic_next: Arc<std::sync::atomic::AtomicBool>,
    }

    impl ModelAdapter for UsageAndPanicAdapter {
        fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
            if self
                .panic_next
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                panic!("simulated adapter panic");
            }
            Box::pin(futures_util::stream::iter([
                Ok(ModelEvent::Usage(crate::TokenUsage {
                    input_tokens: 120,
                    output_tokens: 30,
                    total_tokens: 150,
                    cached_tokens: None,
                })),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
                })),
            ]))
        }
    }

    let panic_flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let core = Core::new(UsageAndPanicAdapter {
        panic_next: Arc::clone(&panic_flag),
    });
    let mut events = core.subscribe();

    let t1 = core.take_turn(TurnRequest::new("m", "boom")).unwrap();
    let t1_exit = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let ev = events.recv().await.unwrap();
            if ev.turn_id == t1
                && let TurnEventKind::Exited(reason) = ev.kind
            {
                break reason;
            }
        }
    })
    .await
    .expect("panicked turn must emit Failed exit promptly");
    assert!(matches!(t1_exit, TurnExitReason::Failed(_)));

    let t2 = core.take_turn(TurnRequest::new("m", "recover")).unwrap();
    assert_ne!(t1, t2);
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id == t2
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
    assert_eq!(
        core.last_usage(),
        Some(crate::TokenUsage {
            input_tokens: 120,
            output_tokens: 30,
            total_tokens: 150,
            cached_tokens: None,
        })
    );
    assert!(core.estimated_context_tokens("m", &ModelOptions::default()) >= 150);

    struct HangingAdapter {
        started: Arc<tokio::sync::Notify>,
    }

    impl ModelAdapter for HangingAdapter {
        fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
            self.started.notify_one();
            Box::pin(futures_util::stream::pending())
        }
    }

    let started = Arc::new(tokio::sync::Notify::new());
    let busy_core = Core::new(HangingAdapter {
        started: Arc::clone(&started),
    })
    .with_history(vec![Message::User(UserMessage::text("seed"))]);
    let busy_turn = busy_core.take_turn(TurnRequest::new("m", "wait")).unwrap();
    started.notified().await;
    let busy_res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        busy_core.compact(CompactRequest::new("m")),
    )
    .await
    .expect("compact while turn is active must fail fast with Busy");
    assert_eq!(busy_res, Err(CompactError::Busy));
    assert!(busy_core.cancel_turn(busy_turn));
}

fn arb_tool_turn(turn_id: usize) -> impl Strategy<Value = Vec<Message>> {
    (
        "[a-zA-Z0-9 ]{4,24}",
        0usize..=4,
        prop::collection::vec(prop::sample::select(vec![40usize, 1_500usize]), 0..=4),
        "[a-zA-Z0-9 ]{4,24}",
    )
        .prop_map(move |(prompt, steps, sizes, reply)| {
            let mut msgs = vec![Message::User(UserMessage::text(format!(
                "T{turn_id}: {prompt}"
            )))];
            for (s, &size) in sizes.iter().take(steps).enumerate() {
                let call_id = format!("t{turn_id}-s{s}");
                msgs.push(Message::Assistant(AssistantMessage {
                    content: vec![
                        AssistantContent::Thinking(ThinkingContent {
                            text: Some("thought".into()),
                            signature: None,
                        }),
                        AssistantContent::ToolCall(ToolCallContent {
                            call_id: call_id.clone(),
                            name: "exec_command".into(),
                            arguments: json!({"s": s}),
                        }),
                    ],
                }));
                msgs.push(Message::ToolResult(ToolResultMessage::text(
                    call_id,
                    "exec_command",
                    "a".repeat(size),
                    false,
                )));
            }
            msgs.push(Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text: reply })],
            }));
            msgs
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn compaction_splits_preserve_tool_pairing_budget_and_direction_invariants(
        t0 in arb_tool_turn(0),
        t1 in arb_tool_turn(1),
        t2 in arb_tool_turn(2),
        tail_budget in 100u64..=8_000u64,
    ) {
        let mut all = Vec::new();
        all.extend(t0.clone());
        all.extend(t1.clone());
        all.extend(t2.clone());

        let before_len = all.len();
        let before_est = estimate_tokens(None, &all);
        let mut pruned = all.clone();
        let _ = prune_tool_outputs(&mut pruned);
        prop_assert_eq!(pruned.len(), before_len);
        prop_assert!(estimate_tokens(None, &pruned) <= before_est);
        prop_assert_eq!(prune_tool_outputs(&mut pruned), 0);

        let between = split_between_turns(&all, tail_budget, &estimate_message_tokens);
        let tail_tokens: u64 = between.tail.iter().map(estimate_message_tokens).sum();
        prop_assert!(tail_tokens <= tail_budget);
        for msg in &between.tail {
            prop_assert!(!matches!(msg, Message::ToolResult(_)));
            if let Message::Assistant(assistant) = msg {
                prop_assert!(!assistant.has_tool_calls());
                prop_assert!(
                    !assistant
                        .content
                        .iter()
                        .any(|p| matches!(p, AssistantContent::Thinking(_)))
                );
            }
        }

        let mut prior = Vec::new();
        prior.extend(t0.clone());
        prior.extend(t1);
        let mid = split_mid_turn(&prior, &t2, tail_budget, &estimate_message_tokens);
        let direction_budget = (tail_budget / 3).min(MAX_DIRECTION_BUDGET);
        if estimate_message_tokens(&t0[0]) <= direction_budget {
            prop_assert!(mid.tail.contains(&t0[0]));
        }
        let mut idx = 0;
        while idx < mid.tail.len() {
            match &mid.tail[idx] {
                Message::ToolResult(_) => prop_assert!(false, "orphaned ToolResult in mid tail"),
                Message::Assistant(assistant) => {
                    prop_assert!(
                        !assistant
                            .content
                            .iter()
                            .any(|p| matches!(p, AssistantContent::Thinking(_)))
                    );
                    let calls: Vec<_> = assistant.tool_calls().collect();
                    for (offset, call) in calls.iter().enumerate() {
                        match mid.tail.get(idx + 1 + offset) {
                            Some(Message::ToolResult(res)) => {
                                prop_assert_eq!(&res.call_id, &call.call_id);
                            }
                            other => prop_assert!(false, "unpaired tool call: {other:?}"),
                        }
                    }
                    idx += 1 + calls.len();
                }
                _ => idx += 1,
            }
        }
    }
}

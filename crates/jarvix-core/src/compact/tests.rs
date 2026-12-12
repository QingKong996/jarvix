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
            }
        })
    }
}

#[test]
fn thresholds_apply_output_reserve_and_caps_across_window_scales() {
    assert_eq!(CompactionConfig::default().thresholds(), None);

    let small = CompactionConfig {
        context_window: Some(32_000),
        max_output_tokens: Some(8_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(small.usable, 24_000);
    assert_eq!(small.prune_at, 16_800);
    assert_eq!(small.summary_at, 20_400);
    assert_eq!(small.tail_budget, 4_800);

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
    assert_eq!(million.usable, 936_000);
    assert_eq!(million.prune_at, 140_000);
    assert_eq!(million.summary_at, 200_000);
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

    let captured = seen.lock().unwrap();
    assert_eq!(captured.len(), 1);
    assert!(captured[0].tools.is_empty());
    assert_eq!(captured[0].options.reasoning_effort, None);
    assert!(
        !captured[0]
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::Assistant(a) if a.content.iter().any(|p| matches!(p, AssistantContent::Thinking(_)))))
    );
    let last_prompt = format!("{:?}", captured[0].messages.last().unwrap());
    assert!(last_prompt.contains("schema v2"));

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
        !final_req.messages.iter().any(|msg| matches!(
            msg,
            Message::Assistant(a) if a.content.iter().any(|p| matches!(p, AssistantContent::Thinking(_)))
        )),
        "mid-turn compaction must strip Thinking blocks from retained steps"
    );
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

        let between = split_between_turns(&all, tail_budget);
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
        let mid = split_mid_turn(&prior, &t2, tail_budget);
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

use std::sync::{Arc, Mutex};

use crate::{
    AssistantContent, AssistantMessage, CompactionConfig, Core, ModelAdapter, ModelEvent,
    ModelRequest, ModelStream, SystemMessage, TextContent, ToolCallContent, ToolResultMessage,
    TurnEventKind, TurnExitReason, TurnRequest, UserMessage, estimate_message_tokens,
    estimate_tokens,
};
use proptest::prelude::*;
use serde_json::json;

use super::super::engine::*;
use super::super::*;
use super::{BigOutputTool, arb_tool_turn};

fn uniform_turn(idx: usize) -> Vec<Message> {
    let body = "a".repeat(384);
    vec![
        Message::User(UserMessage::text(format!("turn-{idx:02} {body}"))),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: format!("reply-{idx:02} {body}"),
            })],
        }),
    ]
}

fn turn_cost(turn: &[Message]) -> u64 {
    turn.iter().map(estimate_message_tokens).sum()
}

#[test]
fn remaining_headroom_thresholds_cover_tiny_reserve_capped_and_multi_million_windows() {
    let tiny = CompactionConfig {
        context_window: Some(10_000),
        max_output_tokens: Some(2_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(tiny.usable, 8_000);
    assert_eq!(tiny.prune_at, 5_200);
    assert_eq!(tiny.summary_at, 6_400);

    let floor = CompactionConfig {
        context_window: Some(4),
        max_output_tokens: None,
    }
    .thresholds()
    .unwrap();
    assert_eq!(floor.usable, 3);
    assert!(floor.prune_at >= 1 && floor.summary_at >= 1 && floor.prune_at < floor.summary_at);

    let claude_200k = CompactionConfig {
        context_window: Some(200_000),
        max_output_tokens: Some(64_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(claude_200k.usable, 167_232);
    assert_eq!(claude_200k.prune_at, 117_063);
    assert_eq!(claude_200k.summary_at, 142_148);

    let two_million = CompactionConfig {
        context_window: Some(2_000_000),
        max_output_tokens: Some(64_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(two_million.usable, 1_967_232);
    assert_eq!(two_million.prune_at, 1_839_232);
    assert_eq!(two_million.summary_at, 1_903_232);
}

#[test]
fn exponential_drop_evicts_oldest_turns_and_steps_in_powers_of_two() {
    let pinned = Message::System(SystemMessage::text("pinned repo instructions"));
    let mut history = vec![pinned.clone()];
    let mut per_turn = 0u64;
    for idx in 0..9 {
        let turn = uniform_turn(idx);
        per_turn = turn_cost(&turn);
        history.extend(turn);
    }
    let total = estimate_tokens(None, &history);
    assert_eq!(
        drop_oldest_exponential(&history, total, total + 1, true, &estimate_message_tokens)
            .dropped_units,
        0
    );
    assert_eq!(
        drop_oldest_exponential(&history, total, total, true, &estimate_message_tokens)
            .dropped_units,
        1
    );

    let drop_one = drop_oldest_exponential(
        &history,
        total,
        total - per_turn + 1,
        true,
        &estimate_message_tokens,
    );
    assert_eq!(drop_one.dropped_units, 1);
    assert_eq!(drop_one.messages[0], pinned);
    assert!(!format!("{:?}", drop_one.messages).contains("turn-00"));
    assert!(format!("{:?}", drop_one.messages).contains("turn-01"));

    let drop_three = drop_oldest_exponential(
        &history,
        total,
        total - per_turn * 2,
        true,
        &estimate_message_tokens,
    );
    assert_eq!(drop_three.dropped_units, 3);
    assert!(!format!("{:?}", drop_three.messages).contains("turn-02"));
    assert!(format!("{:?}", drop_three.messages).contains("turn-03"));

    let drop_seven = drop_oldest_exponential(
        &history,
        total,
        total - per_turn * 4,
        true,
        &estimate_message_tokens,
    );
    assert_eq!(drop_seven.dropped_units, 7);
    assert!(!format!("{:?}", drop_seven.messages).contains("turn-06"));
    assert!(format!("{:?}", drop_seven.messages).contains("turn-07"));
    assert!(format!("{:?}", drop_seven.messages).contains("turn-08"));

    let drop_all_prior =
        drop_oldest_exponential(&history, total, 1, true, &estimate_message_tokens);
    assert_eq!(drop_all_prior.dropped_units, 9);
    assert_eq!(drop_all_prior.messages[0], pinned);
    assert!(format!("{:?}", drop_all_prior.messages).contains("turn-08"));
    assert!(!format!("{:?}", drop_all_prior.messages).contains("reply-08"));

    let drop_unprotected =
        drop_oldest_exponential(&history, total, 1, false, &estimate_message_tokens);
    assert_eq!(drop_unprotected.dropped_units, 9);
    assert_eq!(drop_unprotected.messages, vec![pinned.clone()]);

    let mut active = vec![
        pinned.clone(),
        Message::User(UserMessage::text("active task")),
    ];
    for step in 0..5 {
        let call_id = format!("c{step}");
        active.push(Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: call_id.clone(),
                name: "exec_command".into(),
                arguments: json!({"step": step}),
            })],
        }));
        active.push(Message::ToolResult(ToolResultMessage::text(
            call_id,
            "exec_command",
            "x".repeat(400),
            false,
        )));
    }
    let active_total = estimate_tokens(None, &active);
    let step_cost = estimate_message_tokens(&active[2]) + estimate_message_tokens(&active[3]);
    let trimmed = drop_oldest_exponential(
        &active,
        active_total,
        active_total - step_cost * 2,
        true,
        &estimate_message_tokens,
    );
    assert_eq!(trimmed.dropped_units, 3);
    assert_eq!(trimmed.messages[0], pinned);
    assert_eq!(
        trimmed.messages[1],
        Message::User(UserMessage::text("active task"))
    );
    assert!(!format!("{:?}", trimmed.messages).contains("c2"));
    assert!(format!("{:?}", trimmed.messages).contains("c3"));
    assert!(format!("{:?}", trimmed.messages).contains("c4"));
}

#[tokio::test]
async fn auto_compaction_falls_back_to_exponential_drop_and_trims_oversized_summary_input() {
    struct OverflowFallbackAdapter {
        seen: Arc<Mutex<Vec<ModelRequest>>>,
    }

    impl ModelAdapter for OverflowFallbackAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            let is_summary = request.tools.is_empty()
                && request
                    .system
                    .as_deref()
                    .is_some_and(|s| s.contains("handoff summary"));
            self.seen.lock().unwrap().push(request);
            let text = if is_summary {
                "S ".repeat(7_500)
            } else {
                "Recovered cleanly.".into()
            };
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent { text })],
                },
            ))]))
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut initial = vec![Message::System(SystemMessage::text(
        "<agents_instructions>keep</agents_instructions>",
    ))];
    for idx in 0..16 {
        initial.push(Message::User(UserMessage::text(format!(
            "hist-{idx:02} {}",
            "w ".repeat(400)
        ))));
        initial.push(Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: format!("ans-{idx:02} {}", "r ".repeat(400)),
            })],
        }));
    }

    let core = Core::new(OverflowFallbackAdapter {
        seen: Arc::clone(&seen),
    })
    .with_history(initial);
    let mut events = core.subscribe();

    let cfg = CompactionConfig {
        context_window: Some(6_000),
        max_output_tokens: Some(1_000),
    };
    let thresholds = cfg.thresholds().unwrap();
    let id = core
        .take_turn(TurnRequest::new("test-model", "final prompt").with_compaction(cfg))
        .unwrap();

    let mut kinds = Vec::new();
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id != id {
            continue;
        }
        match ev.kind {
            TurnEventKind::Compacted(outcome) => kinds.push(outcome.kind),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }

    assert!(
        kinds.contains(&CompactionKind::Summary) && kinds.contains(&CompactionKind::Drop),
        "expected Summary followed by Drop fallback: {kinds:?}"
    );
    let captured = seen.lock().unwrap();
    let is_summary_req = |req: &&ModelRequest| {
        req.system
            .as_deref()
            .is_some_and(|s| s.contains("handoff summary"))
    };
    let summary_req = captured.iter().find(is_summary_req).unwrap();
    let summary_est = estimate_tokens(summary_req.system.as_deref(), &summary_req.messages);
    assert!(
        summary_est < thresholds.usable,
        "summarizer input must be trimmed under usable ({}): got {summary_est}",
        thresholds.usable
    );
    assert!(
        !format!("{:?}", summary_req.messages).contains("hist-00"),
        "oldest history must be dropped from oversized summarizer input"
    );

    let chat_req = captured.iter().rfind(|req| !is_summary_req(req)).unwrap();
    let chat_est = estimate_tokens(chat_req.system.as_deref(), &chat_req.messages);
    assert!(
        chat_est < thresholds.summary_at,
        "chat request after Drop fallback must fit under summary_at ({}): got {chat_est}",
        thresholds.summary_at
    );
    assert!(
        chat_req
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::System(s) if s.text.contains("keep")))
    );
    assert!(
        chat_req.messages.iter().any(
            |msg| matches!(msg, Message::User(u) if format!("{u:?}").contains("final prompt"))
        )
    );
}

#[tokio::test]
async fn mid_turn_compaction_falls_back_to_exponential_drop_when_tool_steps_still_overflow() {
    struct MidTurnOverflowAdapter {
        step: Mutex<usize>,
        seen: Arc<Mutex<Vec<ModelRequest>>>,
    }

    impl ModelAdapter for MidTurnOverflowAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            let is_summary = request
                .system
                .as_deref()
                .is_some_and(|s| s.contains("handoff summary"));
            self.seen.lock().unwrap().push(request);
            if is_summary {
                return Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                    AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent {
                            text: "brief summary".into(),
                        })],
                    },
                ))]));
            }
            let mut step = self.step.lock().unwrap();
            *step += 1;
            let current = *step;
            let msg = if current <= 2 {
                AssistantMessage {
                    content: vec![AssistantContent::ToolCall(ToolCallContent {
                        call_id: format!("mid-{current}"),
                        name: "big_cmd".into(),
                        arguments: json!({"step": current}),
                    })],
                }
            } else {
                AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "Mid-turn recovered.".into(),
                    })],
                }
            };
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(msg))]))
        }
    }

    let empty_core = Core::new(MidTurnOverflowAdapter {
        step: Mutex::new(3),
        seen: Arc::new(Mutex::new(Vec::new())),
    });
    let mut empty_events = empty_core.subscribe();
    let cfg = CompactionConfig {
        context_window: Some(6_000),
        max_output_tokens: Some(1_000),
    };
    let empty_id = empty_core
        .take_turn(TurnRequest::new("test-model", "P ".repeat(8_500)).with_compaction(cfg))
        .unwrap();
    let mut empty_kinds = Vec::new();
    loop {
        let ev = empty_events.recv().await.unwrap();
        if ev.turn_id != empty_id {
            continue;
        }
        match ev.kind {
            TurnEventKind::Compacted(outcome) => empty_kinds.push(outcome.kind),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert!(
        empty_kinds.is_empty(),
        "unexpected compaction: {empty_kinds:?}"
    );

    let seen = Arc::new(Mutex::new(Vec::new()));
    let core = Core::new(MidTurnOverflowAdapter {
        step: Mutex::new(0),
        seen: Arc::clone(&seen),
    })
    .with_tool(BigOutputTool {
        payload: "x ".repeat(1_200),
    })
    .with_history(vec![Message::System(SystemMessage::text(format!(
        "<agents_instructions>pin {}</agents_instructions>",
        "k ".repeat(8_200)
    )))]);
    let mut events = core.subscribe();
    let id = core
        .take_turn(TurnRequest::new("test-model", "run tools").with_compaction(cfg))
        .unwrap();

    let mut kinds = Vec::new();
    loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id != id {
            continue;
        }
        match ev.kind {
            TurnEventKind::Compacted(outcome) => kinds.push(outcome.kind),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }

    let drop_count = kinds.iter().filter(|&&k| k == CompactionKind::Drop).count();
    assert_eq!(
        drop_count, 2,
        "expected Drop only when steps exist: {kinds:?}"
    );
    let captured = seen.lock().unwrap();
    let last_chat = captured
        .iter()
        .rfind(|req| {
            !req.system
                .as_deref()
                .is_some_and(|s| s.contains("handoff summary"))
        })
        .unwrap();
    assert!(
        last_chat
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::System(s) if s.text.contains("pin")))
    );
    assert!(
        last_chat
            .messages
            .iter()
            .any(|msg| matches!(msg, Message::User(u) if format!("{u:?}").contains("run tools")))
    );
    let user_count = core
        .history()
        .iter()
        .filter(|msg| matches!(msg, Message::User(_)))
        .count();
    assert_eq!(user_count, 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn drop_oldest_exponential_preserves_pairing_pinned_and_power_of_two_schedule(
        t0 in arb_tool_turn(0),
        t1 in arb_tool_turn(1),
        t2 in arb_tool_turn(2),
        t3 in arb_tool_turn(3),
        target in 1u64..=4_000u64,
        protect_last_user in any::<bool>(),
    ) {
        let pinned = Message::System(SystemMessage::text("pinned-rule"));
        let mut all = vec![pinned.clone()];
        all.extend(t0);
        all.extend(t1);
        all.extend(t2);
        all.extend(t3.clone());

        let before = estimate_tokens(None, &all);
        let res = drop_oldest_exponential(
            &all,
            before,
            target,
            protect_last_user,
            &estimate_message_tokens,
        );
        let after = estimate_tokens(None, &res.messages);

        prop_assert!(res.messages.contains(&pinned));
        if protect_last_user {
            prop_assert!(res.messages.contains(&t3[0]));
        }
        if res.dropped_units > 0 {
            prop_assert!(after < before);
            let is_pow2_minus_one = (res.dropped_units + 1).is_power_of_two();
            let dropped_all = drop_oldest_exponential(
                &res.messages,
                after.max(1),
                0,
                protect_last_user,
                &estimate_message_tokens,
            )
            .dropped_units
                == 0;
            prop_assert!(is_pow2_minus_one || dropped_all);
        } else {
            prop_assert_eq!(&res.messages, &all);
        }

        let mut idx = 0;
        while idx < res.messages.len() {
            match &res.messages[idx] {
                Message::ToolResult(_) => prop_assert!(false, "orphaned ToolResult"),
                Message::Assistant(assistant) if assistant.has_tool_calls() => {
                    let calls: Vec<_> = assistant.tool_calls().collect();
                    for (offset, call) in calls.iter().enumerate() {
                        match res.messages.get(idx + 1 + offset) {
                            Some(Message::ToolResult(r)) => {
                                prop_assert_eq!(&r.call_id, &call.call_id);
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

#[test]
fn split_mid_turn_caps_direction_budget_and_counts_prior_users_against_step_budget() {
    let big_prior = vec![Message::User(UserMessage::text("x".repeat(120)))];
    let current = vec![Message::User(UserMessage::text("now"))];
    let capped = split_mid_turn(&big_prior, &current, 60, &estimate_message_tokens);
    assert_eq!(capped.tail, current);

    let small_prior = vec![Message::User(UserMessage::text("p".repeat(60)))];
    let step_call = Message::Assistant(AssistantMessage {
        content: vec![AssistantContent::ToolCall(ToolCallContent {
            call_id: "s1".into(),
            name: "echo".into(),
            arguments: json!({"k": "v"}),
        })],
    });
    let step_result = Message::ToolResult(ToolResultMessage::text("s1", "echo", "ok", false));
    let current_with_step = vec![
        Message::User(UserMessage::text("c".repeat(60))),
        step_call,
        step_result,
    ];
    let prior_cost = estimate_message_tokens(&small_prior[0]);
    let cur_user_cost = estimate_message_tokens(&current_with_step[0]);
    let step_cost = estimate_message_tokens(&current_with_step[1])
        + estimate_message_tokens(&current_with_step[2]);
    let tight_budget = (prior_cost * 3).max(cur_user_cost + step_cost);
    assert!(prior_cost + cur_user_cost + step_cost > tight_budget);
    let split = split_mid_turn(
        &small_prior,
        &current_with_step,
        tight_budget,
        &estimate_message_tokens,
    );
    assert_eq!(
        split.tail,
        vec![small_prior[0].clone(), current_with_step[0].clone()]
    );

    let big_tool_output = "o".repeat(1_600);
    let make_step = |id: &str, body: &str| {
        (
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: id.into(),
                    name: "shell".into(),
                    arguments: json!({"cmd": id}),
                })],
            }),
            Message::ToolResult(ToolResultMessage::text(id, "shell", body, false)),
        )
    };
    let (s1_call, s1_res) = make_step("s1", &big_tool_output);
    let (s2_call, s2_res) = make_step("s2", "tiny");
    let cur_user = Message::User(UserMessage::text("go"));
    let two_step_turn = vec![
        cur_user.clone(),
        s1_call.clone(),
        s1_res.clone(),
        s2_call.clone(),
        s2_res.clone(),
    ];
    let exact_one_step_budget = estimate_message_tokens(&cur_user)
        + estimate_message_tokens(&s2_call)
        + estimate_message_tokens(&s2_res)
        + 60;
    let only_last_step = split_mid_turn(
        &[],
        &two_step_turn,
        exact_one_step_budget,
        &estimate_message_tokens,
    );
    assert_eq!(
        only_last_step.tail,
        vec![cur_user.clone(), s2_call.clone(), s2_res.clone()]
    );
    assert!(
        only_last_step
            .to_summarize
            .iter()
            .any(|m| matches!(m, Message::ToolResult(r) if r.call_id == "s1"))
    );

    let one_big_step_turn = vec![cur_user.clone(), s1_call.clone(), s1_res.clone()];
    let exact_big_budget = estimate_message_tokens(&cur_user)
        + estimate_message_tokens(&s1_call)
        + estimate_message_tokens(&s1_res);
    let unpruned_exact = split_mid_turn(
        &small_prior,
        &one_big_step_turn,
        exact_big_budget + prior_cost * 3,
        &estimate_message_tokens,
    );
    let exact_fit_budget = estimate_message_tokens(&small_prior[0])
        + estimate_message_tokens(&cur_user)
        + estimate_message_tokens(&s1_call)
        + estimate_message_tokens(&s1_res);
    let exact_fit = split_mid_turn(
        &small_prior,
        &one_big_step_turn,
        exact_fit_budget.max(prior_cost * 3),
        &estimate_message_tokens,
    );
    let exact_no_prior = split_mid_turn(
        &[],
        &one_big_step_turn,
        exact_big_budget,
        &estimate_message_tokens,
    );
    assert_eq!(exact_no_prior.tail, one_big_step_turn);
    assert_eq!(exact_fit.to_summarize, small_prior);
    assert_eq!(unpruned_exact.to_summarize, small_prior);

    let four_users: Vec<Message> = ["u0", "u1", "u2", "u3"]
        .into_iter()
        .map(|u| Message::User(UserMessage::text(u)))
        .collect();
    let picked = crate::compact::engine::select_direction_users(&four_users, 35, &|_| 10);
    assert_eq!(
        picked,
        vec![
            four_users[0].clone(),
            four_users[2].clone(),
            four_users[3].clone()
        ]
    );
}

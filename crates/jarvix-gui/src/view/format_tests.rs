use super::format::*;
use crate::state::{Block, Locale, Slash, ToolCard};
use jarvix_transport::{
    ForkPoint, ReasoningEffort,
    config::{Modality, ModelCost},
    models::ModelChoice,
    subagent::SubagentStatus,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

#[test]
fn classify_diff_lines_recognizes_headers_hunks_and_changes() {
    assert_eq!(
        classify_diff_line("*** Update File: src/lib.rs"),
        DiffLineKind::FileHeader
    );
    assert_eq!(classify_diff_line("--- a/file"), DiffLineKind::FileHeader);
    assert_eq!(classify_diff_line("+++ b/file"), DiffLineKind::FileHeader);
    assert_eq!(classify_diff_line("@@ -1,3 +1,4 @@"), DiffLineKind::Hunk);
    assert_eq!(classify_diff_line("+added"), DiffLineKind::Added);
    assert_eq!(classify_diff_line("-removed"), DiffLineKind::Removed);
    assert_eq!(classify_diff_line(" unchanged"), DiffLineKind::Context);
}

#[test]
fn format_helpers_handle_tokens_utf16_and_queued_slashes() {
    assert_eq!(format_context_usage(0, Some(200_000)), None);
    assert_eq!(
        format_context_usage(12_400, Some(200_000)),
        Some("12k / 200k".into())
    );
    assert_eq!(format_context_usage(500, None), Some("500 tok".into()));

    assert_eq!(context_usage_ratio(0, None), None);
    assert_eq!(context_usage_ratio(0, Some(0)), None);
    assert_eq!(context_usage_ratio(0, Some(1_000_000)), Some(0.0));
    assert!((context_usage_ratio(750_000, Some(1_000_000)).unwrap() - 0.75).abs() < 1e-6);
    assert_eq!(context_usage_ratio(2_000_000, Some(1_000_000)), Some(1.0));

    assert_eq!(format_context_tooltip(0, None), None);
    assert_eq!(
        format_context_tooltip(0, Some(1_000_000)),
        Some("0 / 1.0M".into())
    );
    assert_eq!(
        format_context_tooltip(2_000, Some(1_000_000)),
        Some("2k / 1.0M (0.2%)".into())
    );
    assert_eq!(
        format_context_tooltip(150_000, Some(200_000)),
        Some("150k / 200k (75%)".into())
    );
    assert_eq!(format_context_tooltip(500, None), Some("500 tok".into()));

    let text = "a😀b";
    assert_eq!(utf16_to_byte_offset(text, 0), 0);
    assert_eq!(utf16_to_byte_offset(text, 1), 1);
    assert_eq!(utf16_to_byte_offset(text, 3), 5);
    assert_eq!(utf16_to_byte_offset(text, 99), text.len());

    assert_eq!(next_cursor_byte_offset("", "/", Some(0)), 1);
    assert_eq!(next_cursor_byte_offset("/", "/f", Some(1)), 2);
    assert_eq!(
        next_cursor_byte_offset("hi $f end", "hi $fe end", Some(5)),
        6
    );
    assert_eq!(
        next_cursor_byte_offset("hi $fe end", "hi $f end", Some(6)),
        5
    );

    let mut q = VecDeque::new();
    assert_eq!(queued_slash_summary(&q, Locale::En), None);
    q.push_back(Slash::Fork);
    assert_eq!(
        queued_slash_summary(&q, Locale::En),
        Some("Queued /fork".into())
    );
    assert_eq!(
        queued_slash_summary(&q, Locale::ZhCn),
        Some("排队中 /fork".into())
    );
    q.push_back(Slash::Rewind);
    assert_eq!(
        queued_slash_summary(&q, Locale::En),
        Some("Queued /fork +1".into())
    );
    assert_eq!(
        queued_slash_summary(&q, Locale::ZhCn),
        Some("排队中 /fork +1".into())
    );
}

#[test]
fn tool_summary_extracts_labels_and_key_arguments() {
    let (label, arg) = tool_summary("exec_command", &json!({"cmd": "cargo test --locked"}));
    assert_eq!(label, "shell");
    assert_eq!(arg.as_deref(), Some("cargo test --locked"));

    let patch = "*** Begin Patch\n*** Update File: a.rs\n*** Add File: b.rs\n*** Add File: c.rs\n*** End Patch";
    let (label, arg) = tool_summary("apply_patch", &json!({"input": patch}));
    assert_eq!(label, "apply_patch");
    assert_eq!(arg.as_deref(), Some("a.rs, b.rs +1"));

    let (label, arg) = tool_summary(
        "send_message",
        &json!({"to": "worker-1", "content": "status?"}),
    );
    assert_eq!(label, "send_message → worker-1");
    assert_eq!(arg.as_deref(), Some("status?"));

    let answered = ToolCard {
        id: "1".into(),
        name: "ask_user".into(),
        arguments: json!({"questions":[{"question":"要做什么？"}]}),
        diff: None,
        output: String::new(),
        result: Some(
            r#"{"cancelled":false,"answers":[{"selected":["拉取 origin/master"]}]}"#.into(),
        ),
        error: false,
    };
    assert_eq!(
        format_ask_user_result(&answered, Locale::ZhCn),
        (
            Some("拉取 origin/master".into()),
            Some("拉取 origin/master".into())
        )
    );

    let cancelled = ToolCard {
        result: Some(r#"{"cancelled":true,"answers":[]}"#.into()),
        ..answered.clone()
    };
    assert_eq!(
        format_ask_user_result(&cancelled, Locale::ZhCn),
        (Some("已取消".into()), None)
    );
    assert_eq!(
        format_ask_user_result(&cancelled, Locale::En),
        (Some("cancelled".into()), None)
    );

    let multi = ToolCard {
        arguments: json!({"questions":[{"question":"First?"},{"question":"Second?"}]}),
        output: r#"{"cancelled":false,"answers":[{"selected":["A","B"]},{"selected":[],"custom":"Custom"}]}"#.into(),
        result: Some("answered".into()),
        ..answered
    };
    let (summary, detail) = format_ask_user_result(&multi, Locale::En);
    assert_eq!(summary.as_deref(), Some("A, B · Custom"));
    assert_eq!(
        detail.as_deref(),
        Some("1. First?\nA, B\n\n2. Second?\nCustom")
    );
}

#[test]
fn subagent_meta_reports_activity_error_or_turns() {
    assert_eq!(
        subagent_meta_parts(
            SubagentStatus::Running,
            Some("running tests"),
            None,
            2,
            Locale::En
        ),
        "running tests"
    );
    assert_eq!(
        subagent_meta_parts(SubagentStatus::Running, None, None, 0, Locale::En),
        "running"
    );
    assert_eq!(
        subagent_meta_parts(SubagentStatus::Running, None, None, 0, Locale::ZhCn),
        "运行中"
    );
    assert_eq!(
        subagent_meta_parts(SubagentStatus::Failed, None, Some("timeout"), 1, Locale::En),
        "failed · timeout"
    );
    assert_eq!(
        subagent_meta_parts(SubagentStatus::Idle, None, None, 2, Locale::En),
        "idle · 2t"
    );
    assert_eq!(
        subagent_meta_parts(SubagentStatus::Idle, None, None, 2, Locale::ZhCn),
        "空闲 · 2轮"
    );
}

#[test]
fn model_form_draft_round_trips_and_validates() {
    let choice = ModelChoice {
        provider_id: "openai".into(),
        provider_name: "OpenAI".into(),
        model_id: "gpt-5".into(),
        display_name: "GPT 5".into(),
        spec: "openai::gpt-5".into(),
        context_window: Some(200_000),
        max_output_tokens: Some(16_384),
        subagent: true,
        reasoning: true,
        reasoning_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
        input_modalities: vec![Modality::Text, Modality::Image],
        cost: Some(ModelCost {
            input: Some(2.5),
            output: Some(10.0),
            cache_read: Some(0.25),
        }),
    };
    let mut draft = ModelFormDraft::from_choice(&choice);
    draft.toggle_effort(ReasoningEffort::Medium);
    draft.toggle_modality(Modality::Pdf);
    let (id, cfg) = draft.to_config(Locale::En).unwrap();
    assert_eq!(id, "gpt-5");
    assert_eq!(cfg.name.as_deref(), Some("GPT 5"));
    assert_eq!(cfg.context_window, Some(200_000));
    assert_eq!(cfg.max_output_tokens, Some(16_384));
    assert_eq!(cfg.subagent, Some(true));
    assert_eq!(cfg.reasoning, Some(true));
    assert_eq!(
        cfg.reasoning_efforts,
        Some(vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High
        ])
    );
    assert_eq!(
        cfg.input_modalities,
        Some(vec![Modality::Text, Modality::Image, Modality::Pdf])
    );
    assert_eq!(cfg.cost.as_ref().and_then(|c| c.cache_read), Some(0.25));

    draft.model_id = "   ".into();
    assert!(draft.to_config(Locale::En).is_err());
    assert!(draft.to_config(Locale::ZhCn).is_err());

    draft.model_id = "gpt-5".into();
    draft.cost_input = "-1".into();
    assert!(draft.to_config(Locale::En).is_err());
    assert!(draft.to_config(Locale::ZhCn).is_err());
}

fn fork_point(message_index: Option<usize>, preview: &str) -> ForkPoint {
    ForkPoint {
        message_index,
        turn_number: message_index,
        preview: preview.into(),
        is_latest: false,
    }
}

#[test]
fn assistant_fork_indices_maps_final_turn_replies_and_skips_intermediate_or_aborted() {
    let tool = ToolCard {
        id: "t1".into(),
        name: "shell".into(),
        arguments: json!({}),
        diff: None,
        output: String::new(),
        result: Some("ok".into()),
        error: false,
    };
    let blocks = vec![
        Arc::new(Block::User("turn 1".into())),
        Arc::new(Block::Markdown("checking...".into())),
        Arc::new(Block::Tool(tool)),
        Arc::new(Block::Thinking("hmm".into())),
        Arc::new(Block::Markdown("first\n  reply".into())),
        Arc::new(Block::Notice("· Continuing goal".into())),
        Arc::new(Block::Markdown("second reply".into())),
        Arc::new(Block::User("turn 3".into())),
        Arc::new(Block::Markdown("partial".into())),
        Arc::new(Block::Notice("Interrupted".into())),
    ];
    let points = vec![
        fork_point(Some(3), "first reply"),
        fork_point(Some(5), "second reply"),
        fork_point(None, "Current conversation"),
    ];
    assert_eq!(
        assistant_fork_indices(&blocks, &points),
        BTreeMap::from([(4, 3), (6, 5)])
    );

    let repeated = vec![
        Arc::new(Block::User("1".into())),
        Arc::new(Block::Markdown("ok".into())),
        Arc::new(Block::User("2".into())),
        Arc::new(Block::Markdown("ok".into())),
        Arc::new(Block::Notice("Interrupted".into())),
    ];
    assert_eq!(
        assistant_fork_indices(&repeated, &[fork_point(Some(1), "ok")]),
        BTreeMap::from([(1, 1)])
    );
}

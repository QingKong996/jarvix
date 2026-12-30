use super::format::*;
use crate::state::{Locale, Slash, ToolCard};
use jarvix_transport::{
    ReasoningEffort,
    config::{Modality, ModelCost},
    models::ModelChoice,
    subagent::SubagentStatus,
};
use serde_json::json;
use std::collections::VecDeque;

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
fn diff_runs_join_adjacent_changes_and_keep_patch_boundaries() {
    use DiffLineKind::*;

    let diff =
        "A a.ts\r\n+first\r\n+\r\n+  third\r\nM b.ts\n@@\n-old\n-  value\n+new\n keep\n+last\n";
    assert_eq!(
        diff_runs(diff).collect::<Vec<_>>(),
        [
            (Context, "A a.ts".into()),
            (Added, "+first\n+\n+  third".into()),
            (Context, "M b.ts".into()),
            (Hunk, "@@".into()),
            (Removed, "-old\n-  value".into()),
            (Added, "+new".into()),
            (Context, " keep".into()),
            (Added, "+last".into()),
        ]
    );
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
            input: Some(0.01234),
            output: Some(1.23456789),
            cache_read: Some(0.0000025),
        }),
    };
    assert_eq!(clean_model_name(&choice), "GPT 5");
    assert!(model_meta(&choice, Locale::En).starts_with("200k ctx · "));
    assert!(model_meta(&choice, Locale::En).ends_with(Locale::En.strings().reasoning));
    let mut variant = choice.clone();
    variant.display_name = "  Example (gpt-5) ".into();
    assert_eq!(clean_model_name(&variant), "Example");
    assert!(supports_reasoning(&variant));
    assert_eq!(
        effort_choices(Some(&variant)).collect::<Vec<_>>(),
        [
            None,
            Some(ReasoningEffort::Low),
            Some(ReasoningEffort::High)
        ]
    );
    variant.reasoning = false;
    assert!(!supports_reasoning(&variant));
    assert_eq!(effort_choices(Some(&variant)).collect::<Vec<_>>(), [None]);
    variant.reasoning_efforts.clear();
    variant.reasoning = true;
    assert!(supports_reasoning(&variant));
    assert!(
        effort_choices(Some(&variant))
            .eq(std::iter::once(None).chain(ReasoningEffort::ALL.map(Some)))
    );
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
    assert_eq!(cfg.cost, choice.cost);
    draft.set_reasoning(false);
    assert!(draft.reasoning_efforts.is_empty());
    assert_eq!(
        draft.to_config(Locale::En).unwrap().1.reasoning_efforts,
        None
    );

    draft.model_id = "   ".into();
    assert!(draft.to_config(Locale::En).is_err());
    assert!(draft.to_config(Locale::ZhCn).is_err());

    draft.model_id = "gpt-5".into();
    draft.cost_input = "$0".into();
    assert_eq!(
        draft.to_config(Locale::En).unwrap().1.cost.unwrap().input,
        Some(0.)
    );
    draft.cost_input = "-1".into();
    assert!(draft.to_config(Locale::En).is_err());
    assert!(draft.to_config(Locale::ZhCn).is_err());
}

#[test]
fn context_and_timestamp_formatting_handle_precision_boundaries() {
    use nsh_ui::chrono::{Local, TimeZone, Utc};
    assert_eq!(format_context_usage(7, Some(0)).as_deref(), Some("7 tok"));
    assert_eq!(format_context_tooltip(0, Some(0)), None);
    assert_eq!(
        format_context_tooltip(10, Some(100)).as_deref(),
        Some("10 / 100 (10%)")
    );
    let local = Local.with_ymd_and_hms(2026, 6, 23, 14, 5, 59).unwrap();
    assert_eq!(
        format_timestamp(local.with_timezone(&Utc)),
        "2026-06-23 14:05"
    );
    assert_eq!(
        subagent_meta_parts(SubagentStatus::Failed, None, Some("  "), 2, Locale::En),
        Locale::En.strings().status_failed
    );
}

#[test]
fn tool_previews_filter_empty_values_and_duplicate_paths() {
    let patch = "*** Add File: a\n*** Update File: a\n*** Delete File:  \n*** Delete File: b";
    assert_eq!(
        tool_summary("apply_patch", &json!({"input": patch}))
            .1
            .as_deref(),
        Some("a, b")
    );
    assert_eq!(
        tool_summary("wait_subagent", &json!({"ids":["a","b"]}))
            .1
            .as_deref(),
        Some("a, b")
    );
    assert_eq!(
        tool_summary("other", &json!({"input":"value"}))
            .1
            .as_deref(),
        Some("value")
    );
    assert_eq!(tool_summary("other", &json!({"input":""})).1, None);
    let mut card = ToolCard {
        id: "ask".into(),
        name: "ask_user".into(),
        arguments: json!({}),
        diff: None,
        output: String::new(),
        result: Some("interrupted".into()),
        error: false,
    };
    assert_eq!(
        format_ask_user_result(&card, Locale::ZhCn).0.as_deref(),
        Some(Locale::ZhCn.strings().status_interrupted)
    );
    card.result = Some("  ".into());
    assert_eq!(format_ask_user_result(&card, Locale::En), (None, None));
}

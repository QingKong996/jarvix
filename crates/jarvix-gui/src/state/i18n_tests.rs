use super::*;
use jarvix_transport::{
    GoalState, ReasoningEffort, RewindMode,
    checkpoint::{CheckpointKind, DiffSummary},
    subagent::SubagentStatus,
};

#[test]
fn locale_preference_round_trips_and_resolves() {
    for pref in LocalePreference::ALL {
        assert_eq!(LocalePreference::parse(pref.as_str()), Some(pref));
    }
    assert_eq!(
        LocalePreference::parse("zh-CN"),
        Some(LocalePreference::ZhCn)
    );
    assert_eq!(LocalePreference::parse("en-US"), Some(LocalePreference::En));
    assert_eq!(LocalePreference::parse("unknown"), None);

    assert_eq!(Locale::detect_from_tag("zh-CN"), Locale::ZhCn);
    assert_eq!(Locale::detect_from_tag("zh_CN.UTF-8"), Locale::ZhCn);
    assert_eq!(Locale::detect_from_tag("zh-Hans"), Locale::ZhCn);
    assert_eq!(Locale::detect_from_tag("en_US.UTF-8"), Locale::En);
    assert_eq!(Locale::detect_from_tag("ja-JP"), Locale::En);
    assert_eq!(Locale::detect_from_tag(""), Locale::En);

    assert_eq!(
        Locale::resolve(LocalePreference::System, Locale::ZhCn),
        Locale::ZhCn
    );
    assert_eq!(
        Locale::resolve(LocalePreference::System, Locale::En),
        Locale::En
    );
    assert_eq!(
        Locale::resolve(LocalePreference::En, Locale::ZhCn),
        Locale::En
    );
    assert_eq!(
        Locale::resolve(LocalePreference::ZhCn, Locale::En),
        Locale::ZhCn
    );
}

#[test]
fn both_locales_provide_non_empty_translations_and_formatters() {
    for locale in [Locale::En, Locale::ZhCn] {
        let s = locale.strings();
        let all = [
            s.project,
            locale.mode_label(InteractionMode::Delegation),
            locale.mode_label(InteractionMode::Normal),
            s.add_project,
            s.project_settings,
            s.open_folder,
            s.new_chat,
            s.new_session,
            s.archived,
            s.no_archived,
            s.settings,
            s.back,
            s.collapse_sidebar,
            s.expand_sidebar,
            s.more,
            s.show_more,
            s.generating,
            s.loading,
            s.working,
            s.session_actions,
            s.archive,
            s.restore,
            s.delete,
            s.delete_permanently,
            s.copy,
            s.all,
            s.main_agent,
            s.interrupt_subagents,
            s.dismiss,
            s.compacting,
            s.regenerate_title,
            s.fork_ellipsis,
            s.rewind_ellipsis,
            s.compact_ellipsis,
            s.agent_cluster,
            s.whiteboard,
            s.whiteboard_empty,
            s.new_tab,
            s.thinking,
            s.status_running,
            s.status_waiting,
            s.status_idle,
            s.status_interrupted,
            s.status_cancelled,
            s.status_answered,
            s.status_failed,
            s.status_killed,
            s.status_error,
            s.placeholder_message,
            s.placeholder_btw,
            s.attach_image,
            s.add_image_ellipsis,
            s.side_chat,
            s.images_filter,
            s.stop,
            s.send,
            s.steer,
            s.hide,
            s.close,
            s.close_btw_title,
            s.cancel,
            s.done,
            s.save,
            s.rename,
            s.edit,
            s.reset,
            s.apply,
            s.submit,
            s.question,
            s.fork,
            s.rewind,
            s.compact,
            s.session,
            s.name,
            s.project_name_placeholder,
            s.workspaces,
            s.primary,
            s.unavailable,
            s.remove_workspace,
            s.add_workspace,
            s.repoint_primary,
            s.choose_folder,
            s.delete_project,
            s.tab_general,
            s.tab_models,
            s.tab_providers,
            s.tab_skills,
            s.language,
            s.lang_system,
            s.lang_zh_cn,
            s.lang_en,
            s.appearance,
            s.desktop_notifications,
            s.default_models,
            s.stale,
            s.refresh_catalog,
            s.select_model,
            s.utility_role,
            s.subagent,
            s.inherited,
            s.follows_main,
            s.no_skills,
            s.effort_default,
            s.effort_off,
            s.effort_low,
            s.effort_medium,
            s.effort_high,
            s.effort_xhigh,
            s.effort_max,
            s.filter,
            s.new_item,
            s.configured,
            s.available,
            s.select_provider,
            s.sync_models,
            s.model,
            s.filter_models,
            s.no_models,
            s.new_provider,
            s.edit_provider,
            s.provider_id,
            s.protocol,
            s.base_url,
            s.api_key,
            s.api_key_env,
            s.provider_id_required,
            s.duplicate_provider_id,
            s.duplicate_model_id,
            s.add_model,
            s.edit_model,
            s.model_id,
            s.display_name,
            s.context_window,
            s.max_output,
            s.cost_in,
            s.cost_out,
            s.cost_cache,
            s.input_modalities,
            s.reasoning,
            s.reasoning_efforts,
            s.model_id_required,
            s.target_project,
            s.current_project,
            s.no_messages,
            s.latest,
            s.no_checkpoints,
            s.chat_only,
            s.no_file_changes,
            s.rewind_chat_and_code,
            s.rewind_code_only,
            s.rewind_chat_only,
            s.checkpoint_turn,
            s.checkpoint_step,
            s.checkpoint_backup,
            s.other_placeholder,
            s.focus,
            s.focus_placeholder,
            s.field_context_window,
            s.field_max_output,
            s.field_input_cost,
            s.field_output_cost,
            s.field_cache_cost,
            s.goal_active,
            s.goal_paused,
            s.goal_reviewing,
            s.goal_met,
            s.goal_started,
            s.goal_continuing,
            s.goal_start,
            s.goal_pause,
            s.goal_placeholder,
            s.no_goal,
            s.compacted_notice,
            s.notify_completed,
            s.notify_ask_user,
        ];
        assert!(all.iter().all(|v| !v.trim().is_empty()));

        for mode in [
            RewindMode::ChatAndCode,
            RewindMode::CodeOnly,
            RewindMode::ChatOnly,
        ] {
            assert!(!locale.rewind_mode_label(mode).is_empty());
        }
        for kind in [
            CheckpointKind::Turn,
            CheckpointKind::Step,
            CheckpointKind::Backup,
        ] {
            assert!(!locale.checkpoint_kind_tag(kind).is_empty());
        }
        for status in [
            SubagentStatus::Running,
            SubagentStatus::Waiting,
            SubagentStatus::Idle,
            SubagentStatus::Interrupted,
            SubagentStatus::Failed,
            SubagentStatus::Killed,
        ] {
            assert!(!locale.subagent_status_label(status).is_empty());
        }
        assert!(!locale.effort_label(None).is_empty());
        for effort in ReasoningEffort::ALL {
            assert!(!locale.effort_label(Some(effort)).is_empty());
        }
        assert!(!locale.diff_compact(None).is_empty());
        assert!(!locale.diff_compact(Some(DiffSummary::default())).is_empty());
        assert!(
            !locale
                .diff_compact(Some(DiffSummary {
                    added: 1,
                    modified: 2,
                    deleted: 1
                }))
                .is_empty()
        );
        assert!(
            locale
                .delete_session_heading("Demo", false)
                .contains("Demo")
        );
        assert!(locale.delete_session_heading("Demo", true).contains("Demo"));
        assert!(locale.delete_project_heading("Repo").contains("Repo"));
        assert_eq!(locale.window_title(None), "Jarvix");
        assert_eq!(locale.window_title(Some("Demo")), "Demo — Jarvix");
        assert_eq!(locale.goal_status_notice(None), s.no_goal);
        assert!(
            locale
                .goal_status_notice(Some(&GoalState::active("ship".into())))
                .contains("ship")
        );
        assert!(
            locale
                .goal_status_notice(Some(
                    &GoalState::active("ship".into()).paused("limit".into())
                ))
                .contains("limit")
        );
        assert!(
            locale
                .notify_ask_user_body(Some("Proceed?"))
                .contains("Proceed?")
        );
        assert_eq!(locale.notify_ask_user_body(None), s.notify_ask_user);
    }
    assert_eq!(
        Locale::ZhCn.goal_paused_label(Some("Interrupted")),
        "目标已暂停 · 已中断"
    );
    assert_eq!(
        Locale::ZhCn.goal_paused_label(Some("Paused by user")),
        "目标已暂停 · 手动暂停"
    );
    assert_eq!(Locale::ZhCn.localize_notice("· Goal started"), "目标已启动");
    assert_eq!(Locale::ZhCn.localize_notice("Interrupted"), "已中断");
    assert_eq!(Locale::En.localize_notice("· Goal started"), "Goal started");
    assert_ne!(
        Locale::En.strings().settings,
        Locale::ZhCn.strings().settings
    );
    assert_ne!(Locale::En.strings().send, Locale::ZhCn.strings().send);
}

#[test]
fn preferences_and_actions_lookup_the_requested_locale_and_variant() {
    for preference in ThemePreference::ALL {
        assert_eq!(
            ThemePreference::parse(preference.as_str()),
            Some(preference)
        );
    }
    assert_eq!(
        ThemePreference::parse(" AUTO "),
        Some(ThemePreference::System)
    );
    assert_eq!(ThemePreference::parse("unknown"), None);
    for locale in [Locale::En, Locale::ZhCn] {
        let s = locale.strings();
        assert_eq!(
            locale.locale_preference_label(LocalePreference::System),
            s.lang_system
        );
        assert_eq!(
            locale.locale_preference_label(LocalePreference::ZhCn),
            s.lang_zh_cn
        );
        assert_eq!(
            locale.locale_preference_label(LocalePreference::En),
            s.lang_en
        );
        assert_eq!(
            locale.theme_preference_label(ThemePreference::System),
            s.theme_system
        );
        assert_eq!(
            locale.theme_preference_label(ThemePreference::Dark),
            s.theme_dark
        );
        assert_eq!(
            locale.theme_preference_label(ThemePreference::Light),
            s.theme_light
        );
        assert_eq!(
            locale.rewind_mode_label(RewindMode::CodeOnly),
            s.rewind_code_only
        );
        assert_eq!(
            locale.checkpoint_kind_tag(CheckpointKind::Step),
            s.checkpoint_step
        );
        assert_eq!(
            locale.effort_label(Some(ReasoningEffort::High)),
            s.effort_high
        );
        assert_eq!(locale.diff_compact(None), s.chat_only);
        assert_eq!(
            locale.diff_compact(Some(DiffSummary::default())),
            s.no_file_changes
        );
    }
}

#[test]
fn localized_diffs_omit_zero_counts_and_interpolate_dynamic_values() {
    let zh = Locale::ZhCn;
    for (added, modified, deleted, text) in [
        (1, 2, 3, "6 个文件 (+1 ~2 -3)"),
        (0, 0, 1, "1 个文件 (-1)"),
        (0, 2, 0, "2 个文件 (~2)"),
    ] {
        assert_eq!(
            zh.diff_compact(Some(DiffSummary {
                added,
                modified,
                deleted
            })),
            text
        );
    }
    assert_eq!(
        zh.skipped_meta("diff", &["a".into(), "b".into()], "now"),
        "diff · 已跳过 a, b · now"
    );
    assert_eq!(zh.message_agent_placeholder("agent"), "发消息给 agent");
    assert_eq!(zh.image_chip(3), "图片 #3");
    assert_eq!(zh.invalid_field("URL"), "URL格式无效");
}

#[test]
fn goal_reasons_and_session_notices_translate_only_known_messages() {
    let zh = Locale::ZhCn;
    for (raw, expected) in [
        ("Session rewound", "会话已回溯"),
        ("Session switched", "会话已切换"),
        ("Could not start goal turn", "无法启动目标轮次"),
        ("Could not continue goal", "无法继续执行目标"),
        ("Goal review failed", "目标评审失败"),
        ("Invalid goal review response", "目标评审响应无效"),
        ("Empty goal review response", "目标评审响应为空"),
        ("custom", "custom"),
    ] {
        assert_eq!(zh.localize_goal_reason(raw), expected);
        assert_eq!(Locale::En.localize_goal_reason(raw), raw);
    }
    let s = zh.strings();
    for (raw, expected) in [
        ("Continuing goal", s.goal_continuing),
        ("Goal met", s.goal_met),
        ("No goal", s.no_goal),
        ("Conversation compacted", s.compacted_notice),
        ("Compacted · 200 tokens", "已压缩 · 200 token"),
        ("Forked from parent", "从 parent 分支"),
        ("Message from helper", "来自 helper 的消息"),
        ("2 updates from subagents", "来自子代理的 2 条更新"),
        ("Subagent ready", "子代理 ready"),
        ("custom", "custom"),
    ] {
        assert_eq!(zh.localize_notice(&format!(" · {raw} ")), expected);
    }
    assert_eq!(
        Locale::En.localize_notice("· Forked from parent"),
        "Forked from parent"
    );
}

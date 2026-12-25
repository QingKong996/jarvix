use std::time::Duration;

use jarvix_adapter::ProviderProtocol;
use jarvix_core::{Core, ModelOptions, ReasoningEffort};
use proptest::prelude::*;
use ratatui::{Terminal, backend::TestBackend};
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::{
    super::{
        state::{
            Chat, Exchange, ExchangeItem, KeyAction, ModelFormState, ProviderModelColumn,
            ProviderModelRow, ProviderModelsState, ProviderPane, model_form::ModelFormOutcome,
        },
        view,
    },
    PendingAdapter, row_text,
};
use jarvix_transport::{
    config::{Modality, ModelCost},
    models::{ModelChoice, ModelRole, ModelRoles, ModelsSnapshot, ProviderListItem, RoleSelection},
};

fn render_text(chat: &mut Chat, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| view::render(frame, chat, Duration::ZERO))
        .unwrap();
    let buffer = terminal.backend().buffer();
    (buffer.area.top()..buffer.area.bottom())
        .map(|y| row_text(buffer, y))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn sample_snapshot() -> ModelsSnapshot {
    let selection = RoleSelection {
        spec: "deepseek::deepseek-reasoner".into(),
        effort: Some(ReasoningEffort::Low),
        inherited: true,
    };
    ModelsSnapshot {
        roles: ModelRoles {
            main: RoleSelection {
                inherited: false,
                ..selection.clone()
            },
            utility: selection,
        },
        models: vec![
            ModelChoice {
                subagent: false,
                provider_id: "deepseek".into(),
                provider_name: "DeepSeek".into(),
                model_id: "deepseek-reasoner".into(),
                display_name: "DeepSeek Reasoner".into(),
                spec: "deepseek::deepseek-reasoner".into(),
                context_window: Some(131_072),
                max_output_tokens: Some(65_536),
                reasoning: true,
                reasoning_efforts: vec![ReasoningEffort::Low, ReasoningEffort::High],
                input_modalities: vec![Modality::Text, Modality::Image],
                cost: Some(ModelCost {
                    input: Some(0.28),
                    output: Some(0.42),
                    cache_read: Some(0.028),
                }),
            },
            ModelChoice {
                subagent: false,
                provider_id: "deepseek".into(),
                provider_name: "DeepSeek".into(),
                model_id: "deepseek-chat".into(),
                display_name: "DeepSeek Chat".into(),
                spec: "deepseek::deepseek-chat".into(),
                context_window: Some(131_072),
                max_output_tokens: Some(8_192),
                reasoning: false,
                reasoning_efforts: Vec::new(),
                input_modalities: vec![Modality::Text],
                cost: Some(ModelCost {
                    input: Some(0.14),
                    output: Some(0.28),
                    cache_read: None,
                }),
            },
        ],
        providers: vec![
            ProviderListItem {
                id: "deepseek".into(),
                name: "DeepSeek".into(),
                protocol: ProviderProtocol::Auto,
                base_url: Some("https://api.deepseek.com".into()),
                api_key: None,
                api_key_env: Some("DEEPSEEK_API_KEY".into()),
                configured: true,
                has_credentials: true,
                model_count: 2,
            },
            ProviderListItem {
                id: "openrouter".into(),
                name: "OpenRouter".into(),
                protocol: ProviderProtocol::OpenAi,
                base_url: Some("https://openrouter.ai/api/v1".into()),
                api_key: None,
                api_key_env: Some("OPENROUTER_API_KEY".into()),
                configured: false,
                has_credentials: false,
                model_count: 10,
            },
        ],
        catalog_stale: false,
    }
}

fn open_provider(chat: &mut Chat, snapshot: ModelsSnapshot) {
    let models = snapshot.models.clone();
    chat.open_provider(snapshot, move |id| {
        models
            .iter()
            .filter(|model| model.provider_id == id)
            .cloned()
            .collect()
    });
}

fn model_column(chat: &Chat) -> ProviderModelColumn {
    let picker = chat.view.providers.as_ref().unwrap();
    assert_eq!(picker.pane, ProviderPane::Models);
    picker.models.as_ref().unwrap().column
}

#[test]
fn provider_table_aligns_roles_and_shows_only_focused_pane_at_narrow_widths() {
    let core = Core::new(PendingAdapter);
    let mut snapshot = sample_snapshot();
    let mut chat = Chat::new(snapshot.roles.main.spec.clone());
    snapshot.roles.utility.inherited = false;
    snapshot.models[0].subagent = true;
    snapshot.models[1].model_id = "long".repeat(60);
    open_provider(&mut chat, snapshot.clone());
    let screen = render_text(&mut chat, 96, 18);
    let row = |label: &str| screen.lines().find(|line| line.contains(label)).unwrap();
    assert!(row("Providers").contains("│ Models · deepseek"), "{screen}");
    let header = row("Utility");
    let first = row("deepseek-reasoner");
    let second = row("longlong");
    let col = |line: &str, token: &str| line.split_once(token).unwrap().0.chars().count();
    assert_eq!(col(header, "Utility"), col(first, "(●) low"));
    assert_eq!(col(header, "Utility"), col(second, "( )"));
    assert_eq!(col(header, "Subagent"), col(first, "[x]"));
    assert_eq!(col(header, "Subagent"), col(second, "[ ]"));
    assert!(second.contains('…'));
    for label in ["+ Add model", "[Fetch /models]"] {
        assert!(row(label).trim_end().ends_with(label));
    }
    snapshot.roles.utility.effort = None;
    chat.update_models_snapshot(snapshot);
    let left = render_text(&mut chat, 60, 18);
    assert!(left.contains("Providers") && !left.contains("Models ·"));
    chat.handle_key(KeyCode::Tab.into(), &core);
    let right = render_text(&mut chat, 60, 18);
    assert!(right.contains("Models · deepseek") && !right.contains("Configured"));
    let selected = right
        .lines()
        .find(|line| line.contains("deepseek-reasoner"))
        .unwrap();
    assert!(
        selected.split_once("(●)").unwrap().1.trim() == "[x]",
        "{right}"
    );
    chat.handle_key(KeyEvent::new(KeyCode::Tab, Modifiers::SHIFT), &core);
    assert!(render_text(&mut chat, 60, 18).contains("Configured"));
}

#[test]
fn provider_preview_tracks_navigation_search_paste_and_catalog_updates() {
    let core = Core::new(PendingAdapter);
    let mut snapshot = sample_snapshot();
    let mut chat = Chat::new(snapshot.roles.main.spec.clone());
    snapshot.models.push(ModelChoice {
        provider_id: "openrouter".into(),
        model_id: "router-auto".into(),
        spec: "openrouter::router-auto".into(),
        ..snapshot.models[1].clone()
    });
    open_provider(&mut chat, snapshot.clone());
    assert!(render_text(&mut chat, 100, 18).contains("deepseek-reasoner"));
    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    let custom = render_text(&mut chat, 100, 18);
    assert!(custom.contains("▸ + Custom provider"));
    assert!(
        custom
            .lines()
            .filter_map(|line| line.split_once('│'))
            .all(|(_, right)| right.trim().is_empty()),
        "{custom}"
    );
    chat.handle_key(KeyCode::Down.into(), &core);
    assert!(render_text(&mut chat, 100, 18).contains("router-auto"));
    chat.handle_key(KeyCode::Right.into(), &core);
    chat.view.paste("auto");
    chat.handle_key(KeyCode::BackTab.into(), &core);
    chat.handle_key(KeyCode::Up.into(), &core);
    chat.handle_key(KeyCode::Up.into(), &core);
    chat.handle_key(KeyCode::Char('o').into(), &core);
    chat.handle_key(KeyCode::Char('p').into(), &core);
    let screen = render_text(&mut chat, 100, 18);
    assert!(
        screen.contains("router-auto") && !screen.contains("› auto"),
        "{screen}"
    );
    chat.handle_key(KeyCode::Backspace.into(), &core);
    chat.handle_key(KeyCode::Backspace.into(), &core);
    assert!(render_text(&mut chat, 100, 18).contains("deepseek-reasoner"));
    chat.view.paste("unknown");
    assert!(render_text(&mut chat, 100, 18).contains("No providers"));
    chat.handle_key(KeyCode::Escape.into(), &core);
    chat.view.paste("router");
    snapshot.providers[1].configured = true;
    snapshot.providers.reverse();
    chat.update_models_snapshot(snapshot);
    assert!(render_text(&mut chat, 100, 18).contains("Models · openrouter"));
}

#[test]
fn provider_columns_preserve_selection_and_toggle_allowlist_across_rows() {
    use ProviderModelColumn::{Model, Subagent, Utility};
    let core = Core::new(PendingAdapter);
    let mut snapshot = sample_snapshot();
    snapshot.models[1].subagent = true;
    let mut chat = Chat::new(snapshot.roles.main.spec.clone());
    open_provider(&mut chat, snapshot.clone());
    for column in [Model, Utility, Subagent, Subagent] {
        chat.handle_key(KeyCode::Right.into(), &core);
        assert_eq!(model_column(&chat), column);
    }
    assert!(matches!(chat.handle_key(KeyCode::Char(' ').into(), &core),
        KeyAction::SetSubagentModel { provider_id, model_id, allowed: true }
        if provider_id == "deepseek" && model_id == "deepseek-reasoner"));
    chat.update_models_snapshot(snapshot);
    chat.handle_key(KeyCode::Down.into(), &core);
    assert_eq!(model_column(&chat), Subagent);
    assert!(matches!(chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SetSubagentModel { model_id, allowed: false, .. } if model_id == "deepseek-chat"));
    chat.handle_key(KeyCode::Up.into(), &core);
    assert_eq!(model_column(&chat), Subagent);
    for column in [Utility, Model] {
        chat.handle_key(KeyCode::Left.into(), &core);
        assert_eq!(model_column(&chat), column);
    }
    chat.handle_key(KeyCode::Left.into(), &core);
    assert_eq!(
        chat.view.providers.as_ref().unwrap().pane,
        ProviderPane::Providers
    );
    chat.handle_key(KeyCode::Tab.into(), &core);
    let fetch = KeyEvent::new(KeyCode::Char('f'), Modifiers::CONTROL);
    assert!(
        matches!(chat.handle_key(fetch, &core), KeyAction::SyncProviderModels(id) if id == "deepseek")
    );
    chat.handle_key(KeyCode::Up.into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    assert_eq!(model_column(&chat), Model);
    assert!(
        matches!(chat.handle_key(KeyCode::Enter.into(), &core), KeyAction::SyncProviderModels(id) if id == "deepseek")
    );
    chat.handle_key(KeyCode::Left.into(), &core);
    assert_eq!(
        chat.view.providers.as_ref().unwrap().pane,
        ProviderPane::Providers
    );
}

#[test]
fn utility_cell_assigns_changes_effort_and_clears_reasoning_and_plain_models() {
    let core = Core::new(PendingAdapter);
    let mut snapshot = sample_snapshot();
    let mut chat = Chat::new(snapshot.roles.main.spec.clone());
    open_provider(&mut chat, snapshot.clone());
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    let screen = render_text(&mut chat, 100, 18);
    assert!(screen.contains("Utility · deepseek::deepseek-reasoner") && screen.contains("default"));
    chat.handle_key(KeyCode::Up.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SelectModel {
            role: ModelRole::Utility,
            reasoning_effort: Some(ReasoningEffort::High),
            ..
        }
    ));
    snapshot.roles.utility.inherited = false;
    snapshot.roles.utility.effort = Some(ReasoningEffort::High);
    chat.update_models_snapshot(snapshot.clone());
    assert_eq!(model_column(&chat), ProviderModelColumn::Utility);
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(render_text(&mut chat, 100, 18).contains("Follow main"));
    chat.handle_key(KeyCode::Up.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SelectModel {
            role: ModelRole::Utility,
            reasoning_effort: Some(ReasoningEffort::Low),
            ..
        }
    ));
    chat.handle_key(KeyCode::Enter.into(), &core);
    chat.handle_key(KeyCode::Down.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::ResetModel(ModelRole::Utility)
    ));
    chat.handle_key(KeyCode::Down.into(), &core);
    assert!(
        matches!(chat.handle_key(KeyCode::Enter.into(), &core), KeyAction::SelectModel {
        role: ModelRole::Utility, spec, reasoning_effort: None
    } if spec == "deepseek::deepseek-chat")
    );
    snapshot.roles.utility.spec = snapshot.models[1].spec.clone();
    snapshot.roles.utility.effort = None;
    chat.update_models_snapshot(snapshot);
    assert!(matches!(
        chat.handle_key(KeyCode::Char(' ').into(), &core),
        KeyAction::ResetModel(ModelRole::Utility)
    ));
}

#[test]
fn model_filters_and_detail_cancel_restore_the_selected_row_and_column() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("deepseek::deepseek-chat".into());
    open_provider(&mut chat, sample_snapshot());
    chat.handle_key(KeyCode::Tab.into(), &core);
    for ch in "deepseek c".chars() {
        chat.handle_key(KeyCode::Char(ch).into(), &core);
    }
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(render_text(&mut chat, 96, 20).contains("Model · deepseek::deepseek-chat"));
    chat.handle_key(KeyCode::Up.into(), &core);
    chat.handle_key(KeyCode::Up.into(), &core);
    assert!(render_text(&mut chat, 96, 20).contains("▸ Subagent"));
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    assert!(matches!(chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SaveModelDetail { detail, .. } if detail.subagent == Some(true)));
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(render_text(&mut chat, 96, 20).contains("› deepseek c"));
    chat.handle_key(KeyCode::Right.into(), &core);
    chat.handle_key(KeyCode::Char('h').into(), &core);
    assert_eq!(model_column(&chat), ProviderModelColumn::Utility);
    assert!(render_text(&mut chat, 96, 20).contains("› deepseek ch"));
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(render_text(&mut chat, 96, 20).contains("▸ deepseek-chat"));
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(chat.view.providers.is_none());
}

#[test]
fn composer_badge_models_two_step_popup_and_provider_sections_work_together() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("deepseek::deepseek-reasoner".into());
    chat.set_model_config(
        "deepseek::deepseek-reasoner".into(),
        ModelOptions {
            reasoning_effort: Some(ReasoningEffort::Low),
            ..ModelOptions::default()
        },
    );
    chat.set_model_label("DeepSeek Reasoner".into());

    let landing = render_text(&mut chat, 96, 24);
    assert!(
        landing
            .lines()
            .any(|line| line.contains('╰') && line.contains("DeepSeek Reasoner [low]")),
        "expected model display name and effort on composer bottom border:\n{landing}"
    );

    chat.open_models(sample_snapshot());
    let popup_step1 = render_text(&mut chat, 96, 24);
    assert!(
        popup_step1.contains("╭") && popup_step1.contains("DeepSeek Reasoner [low]"),
        "inline /models popup should keep composer visible:\n{popup_step1}"
    );
    assert!(popup_step1.contains("[deepseek]"), "screen:\n{popup_step1}");
    assert!(popup_step1.contains("131k ctx"), "screen:\n{popup_step1}");
    assert!(
        popup_step1.contains("[text,image]"),
        "screen:\n{popup_step1}"
    );
    assert!(
        popup_step1.contains("$0.28/$0.42"),
        "screen:\n{popup_step1}"
    );
    assert!(popup_step1.contains("enter next"), "screen:\n{popup_step1}");

    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Char('r'), Modifiers::CONTROL), &core),
        KeyAction::RefreshCatalog
    ));

    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    let popup_step2 = render_text(&mut chat, 96, 24);
    assert!(
        popup_step2.contains("effort")
            && popup_step2.contains("default")
            && popup_step2.contains("▸ ● low")
            && popup_step2.contains("high"),
        "Step 2 should show effort choices with current effort selected:\n{popup_step2}"
    );

    chat.handle_key(KeyCode::Down.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SelectModel {
            role: ModelRole::Main,
            ref spec,
            reasoning_effort: Some(ReasoningEffort::High),
        } if spec == "deepseek::deepseek-reasoner"
    ));

    chat.open_models(sample_snapshot());
    chat.handle_key(KeyCode::Down.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SelectModel {
            role: ModelRole::Main,
            ref spec,
            reasoning_effort: None,
        } if spec == "deepseek::deepseek-chat"
    ));

    open_provider(&mut chat, sample_snapshot());
    let provider_screen = render_text(&mut chat, 96, 20);
    let lines: Vec<&str> = provider_screen.lines().collect();
    let pos = |needle: &str| {
        lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle:?} in:\n{provider_screen}"))
    };
    let configured_y = pos("Configured");
    let deepseek_y = pos("[configured]");
    let available_y = pos("Available");
    let custom_y = pos("+ Custom provider");
    let openrouter_y = pos("openrouter");
    assert!(
        configured_y < deepseek_y
            && deepseek_y < available_y
            && available_y < custom_y
            && custom_y < openrouter_y,
        "expected Configured section above Available section:\n{provider_screen}"
    );

    chat.handle_key(KeyCode::Down.into(), &core);
    chat.handle_key(KeyCode::Enter.into(), &core);
    let form_screen = render_text(&mut chat, 96, 20);
    assert!(form_screen.contains("Protocol"), "screen:\n{form_screen}");
    assert!(form_screen.contains("[Save]"), "screen:\n{form_screen}");
    assert!(
        form_screen.contains("[Models (0)]"),
        "screen:\n{form_screen}"
    );
    chat.view.paste("custom");
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.view.paste("Custom");
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    for _ in 0..5 {
        chat.handle_key(KeyCode::Tab.into(), &core);
    }
    let KeyAction::SaveProvider {
        draft,
        open_models: true,
    } = chat.handle_key(KeyCode::Enter.into(), &core)
    else {
        panic!("expected save and open on [Models (0)] action row");
    };
    assert_eq!(draft.id, "custom");
    assert_eq!(draft.protocol, ProviderProtocol::OpenAiResponses);

    chat.handle_key(KeyCode::Up.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SaveProvider { ref draft, open_models: false } if draft.id == "custom"
    ));

    chat.handle_key(KeyCode::Escape.into(), &core);
    chat.handle_key(KeyCode::Up.into(), &core);
    chat.handle_key(KeyCode::Enter.into(), &core);
    let deepseek_form = render_text(&mut chat, 96, 20);
    assert!(
        deepseek_form.contains("[Models (2)]"),
        "existing provider form should show model count:\n{deepseek_form}"
    );
    for _ in 0..3 {
        chat.handle_key(KeyCode::Down.into(), &core);
    }
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert_eq!(model_column(&chat), ProviderModelColumn::Model);
    let provider_models_screen = render_text(&mut chat, 180, 20);
    assert!(
        provider_models_screen.contains("Models · deepseek")
            && provider_models_screen.contains("+ Add model")
            && provider_models_screen.contains("[Fetch /models]")
            && provider_models_screen.contains("deepseek-reasoner")
            && provider_models_screen.contains("131k ctx")
            && provider_models_screen.contains("[text,image]")
            && provider_models_screen.contains("$0.28/$0.42"),
        "screen:\n{provider_models_screen}"
    );

    chat.handle_key(KeyCode::Up.into(), &core);
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::SyncProviderModels(ref id) if id == "deepseek"
    ));
    chat.handle_key(KeyCode::Down.into(), &core);

    chat.handle_key(KeyCode::Enter.into(), &core);
    let edit_model_screen = render_text(&mut chat, 96, 20);
    assert!(
        edit_model_screen.contains("Model · deepseek::deepseek-reasoner")
            && edit_model_screen.contains("Model ID")
            && edit_model_screen.contains("Name")
            && edit_model_screen.contains("DeepSeek Reasoner")
            && edit_model_screen.contains("[x] text")
            && edit_model_screen.contains("[x] image")
            && edit_model_screen.contains("[ ] pdf")
            && edit_model_screen.contains("In $/1M")
            && edit_model_screen.contains("0.28")
            && edit_model_screen.contains("Out $/1M")
            && edit_model_screen.contains("0.42")
            && edit_model_screen.contains("[x] low")
            && edit_model_screen.contains("[ ] medium")
            && edit_model_screen.contains("[x] high")
            && edit_model_screen.contains("  [Save]"),
        "screen:\n{edit_model_screen}"
    );
    chat.view.paste("-v2");
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.view.paste(" V2");
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    chat.handle_key(KeyCode::Tab.into(), &core);
    for _ in 0..4 {
        chat.handle_key(KeyCode::Backspace.into(), &core);
    }
    chat.view.paste("0.5");
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Tab.into(), &core);
    chat.handle_key(KeyCode::Right.into(), &core);
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    let KeyAction::SaveModelDetail {
        provider_id,
        original_model_id,
        model_id,
        detail,
    } = chat.handle_key(KeyCode::Enter.into(), &core)
    else {
        panic!("expected SaveModelDetail when editing provider model");
    };
    chat.finish_model_detail_save(&provider_id, &model_id);
    assert_eq!(model_column(&chat), ProviderModelColumn::Model);
    assert_eq!(provider_id, "deepseek");
    assert_eq!(original_model_id.as_deref(), Some("deepseek-reasoner"));
    assert_eq!(model_id, "deepseek-reasoner-v2");
    assert_eq!(detail.name.as_deref(), Some("DeepSeek Reasoner V2"));
    assert_eq!(
        detail.input_modalities,
        Some(vec![Modality::Text, Modality::Image, Modality::Pdf])
    );
    assert_eq!(
        detail.cost,
        Some(ModelCost {
            input: Some(0.5),
            output: Some(0.42),
            cache_read: Some(0.028),
        })
    );
    assert_eq!(
        detail.reasoning_efforts,
        Some(vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ])
    );
}

#[test]
fn model_form_scrolls_to_save_and_submits_with_enter_or_space() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("deepseek::deepseek-chat".into());
    open_provider(&mut chat, sample_snapshot());
    for key in [KeyCode::Tab, KeyCode::Enter, KeyCode::Up] {
        chat.handle_key(key.into(), &core);
    }
    let screen = render_text(&mut chat, 96, 9);
    let rows: Vec<_> = screen.lines().map(str::trim).collect();
    assert!(
        rows.windows(3)
            .any(|r| r[0].starts_with("Subagent") && r[1..] == ["", "▸ [Save]"]),
        "{screen}"
    );
    for key in [KeyCode::Enter, KeyCode::Char(' ')] {
        let action = chat.handle_key(key.into(), &core);
        assert!(matches!(action, KeyAction::SaveModelDetail { .. }));
    }
}

#[test]
fn model_form_validates_inputs_auto_enables_reasoning_and_preserves_cache_read() {
    let mut form = ModelFormState::new_for_provider("acme".into());
    form.handle_key((KeyCode::Tab, Modifiers::SHIFT));
    assert!(matches!(
        form.handle_key((KeyCode::Char(' '), Modifiers::NONE)),
        ModelFormOutcome::Error(msg) if msg.contains("model ID")
    ));
    form.handle_key((KeyCode::Tab, Modifiers::NONE));
    form.push_str("acme-pro");
    form.field = 2;
    form.push_str("abc");
    assert!(matches!(
        form.handle_key((KeyCode::Enter, Modifiers::NONE)),
        ModelFormOutcome::Error(msg) if msg.contains("context_window")
    ));

    form.context_window = "200000".into();
    form.cost_input = "-0.5".into();
    assert!(matches!(
        form.handle_key((KeyCode::Enter, Modifiers::NONE)),
        ModelFormOutcome::Error(msg) if msg.contains("input cost")
    ));

    form.cost_input = "$0.25".into();
    form.cost_output = "NaN".into();
    assert!(matches!(
        form.handle_key((KeyCode::Enter, Modifiers::NONE)),
        ModelFormOutcome::Error(msg) if msg.contains("output cost")
    ));

    form.cost_output = "$1.75".into();
    assert!(!form.reasoning);
    form.field = 8;
    form.handle_key((KeyCode::Right, Modifiers::NONE));
    form.handle_key((KeyCode::Char(' '), Modifiers::NONE));
    assert!(form.reasoning);
    assert_eq!(form.reasoning_efforts, vec![ReasoningEffort::Low]);

    let ModelFormOutcome::Submit {
        provider_id,
        original_model_id,
        model_id,
        detail,
    } = form.handle_key((KeyCode::Enter, Modifiers::NONE))
    else {
        panic!("expected valid submit");
    };
    assert_eq!(provider_id, "acme");
    assert_eq!(original_model_id, None);
    assert_eq!(model_id, "acme-pro");
    assert_eq!(detail.context_window, Some(200_000));
    assert_eq!(detail.reasoning, Some(true));
    assert_eq!(
        detail.cost,
        Some(ModelCost {
            input: Some(0.25),
            output: Some(1.75),
            cache_read: None,
        })
    );

    let choice = &sample_snapshot().models[0];
    let mut edit = ModelFormState::from_choice(choice);
    edit.cost_input = "0.9".into();
    let ModelFormOutcome::Submit { detail, .. } =
        edit.handle_key((KeyCode::Enter, Modifiers::NONE))
    else {
        panic!("expected edit submit");
    };
    assert_eq!(detail.cost.unwrap().cache_read, Some(0.028));
}

#[test]
fn provider_picker_empty_configured_section_filtering_and_live_model_sync() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("deepseek::deepseek-chat".into());
    let mut unconfigured = sample_snapshot();
    unconfigured.models.clear();
    unconfigured.providers.remove(0);
    open_provider(&mut chat, unconfigured);
    let empty_screen = render_text(&mut chat, 84, 18);
    assert!(empty_screen.contains("Providers") && !empty_screen.contains("Models ·"));
    assert!(matches!(
        chat.handle_key(KeyCode::Right.into(), &core),
        KeyAction::Continue
    ));
    assert!(
        empty_screen.contains("Configured")
            && empty_screen.contains("(none)")
            && empty_screen.contains("▸ + Custom provider"),
        "screen:\n{empty_screen}"
    );

    chat.view.paste("open");
    let filtered = render_text(&mut chat, 84, 18);
    assert!(
        filtered.contains("▸ [catalog]") && filtered.contains("openrouter"),
        "screen:\n{filtered}"
    );
    assert!(
        !filtered.contains("+ Custom provider"),
        "screen:\n{filtered}"
    );

    chat.handle_key(KeyCode::Escape.into(), &core);
    let cleared = render_text(&mut chat, 84, 18);
    assert!(cleared.contains("+ Custom provider"), "screen:\n{cleared}");

    chat.handle_key(KeyCode::Escape.into(), &core);
    let closed = render_text(&mut chat, 84, 18);
    assert!(!closed.contains("Providers"), "screen:\n{closed}");

    let models = sample_snapshot().models;
    let mut pm = ProviderModelsState::new("deepseek".into(), models.clone());
    assert_eq!(pm.highlighted_row(), Some(ProviderModelRow::Model(0)));
    pm.selected = 3;
    assert_eq!(
        pm.highlighted_model().map(|m| m.model_id.as_str()),
        Some("deepseek-chat")
    );

    let mut prepended = vec![ModelChoice {
        subagent: false,
        provider_id: "deepseek".into(),
        provider_name: "DeepSeek".into(),
        model_id: "deepseek-alpha".into(),
        display_name: "DeepSeek Alpha".into(),
        spec: "deepseek::deepseek-alpha".into(),
        context_window: None,
        max_output_tokens: None,
        reasoning: false,
        reasoning_efforts: Vec::new(),
        input_modalities: Vec::new(),
        cost: None,
    }];
    prepended.extend(models);
    pm.update_models(prepended);
    assert_eq!(
        pm.highlighted_model().map(|m| m.model_id.as_str()),
        Some("deepseek-chat")
    );

    pm.query = "fetch".into();
    assert_eq!(pm.rows(), vec![ProviderModelRow::FetchModels]);
}

#[test]
fn model_popup_renders_above_composer_in_conversation_and_backs_out_preserving_query() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("deepseek::deepseek-reasoner".into());
    chat.set_model_label("DeepSeek Reasoner".into());
    chat.view.exchanges.push(Exchange {
        prompt: "Hello".into(),
        items: vec![ExchangeItem::Reply("Hi there".into())],
        ..Exchange::default()
    });

    chat.open_models(sample_snapshot());
    chat.view.paste("reason");
    let screen = render_text(&mut chat, 92, 22);
    let lines: Vec<&str> = screen.lines().collect();
    let popup_row = lines
        .iter()
        .position(|line| line.contains("deepseek-reasoner") && line.contains("[deepseek]"))
        .unwrap_or_else(|| panic!("expected model row in:\n{screen}"));
    let composer_row = lines
        .iter()
        .position(|line| line.contains("╭"))
        .unwrap_or_else(|| panic!("expected composer in:\n{screen}"));
    assert!(
        popup_row < composer_row && screen.contains('─'),
        "popup should render above composer with divider rule in conversation mode:\n{screen}"
    );

    chat.handle_key(KeyCode::Enter.into(), &core);
    let step2 = render_text(&mut chat, 92, 22);
    assert!(step2.contains("effort"), "screen:\n{step2}");

    chat.handle_key(KeyCode::Left.into(), &core);
    let back_to_step1 = render_text(&mut chat, 92, 22);
    assert!(
        back_to_step1.contains("› reason") && !back_to_step1.contains("deepseek-chat"),
        "backing out from Step 2 should preserve filter query:\n{back_to_step1}"
    );

    chat.handle_key(KeyCode::Escape.into(), &core);
    let cleared_query = render_text(&mut chat, 92, 22);
    assert!(
        cleared_query.contains("deepseek-chat"),
        "first Esc should clear query before closing popup:\n{cleared_query}"
    );

    chat.handle_key(KeyCode::Escape.into(), &core);
    let closed = render_text(&mut chat, 92, 22);
    assert!(!closed.contains("enter next"), "screen:\n{closed}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn composer_badge_and_model_popup_preserve_box_geometry_at_arbitrary_sizes(
        width in 1u16..140,
        height in 1u16..36,
        label in "[a-zA-Z0-9 \u{4e00}-\u{9fff}._-]{1,48}",
        effort in prop::option::of(prop::sample::select(ReasoningEffort::ALL.to_vec())),
        in_conversation in any::<bool>(),
        mode in 0u8..5,
    ) {
        let core = Core::new(PendingAdapter);
        let mut chat = Chat::new("deepseek::deepseek-reasoner".into());
        chat.set_model_config(
            "deepseek::deepseek-reasoner".into(),
            ModelOptions {
                reasoning_effort: effort,
                ..ModelOptions::default()
            },
        );
        chat.set_model_label(label);
        if in_conversation {
            chat.view.exchanges.push(Exchange {
                prompt: "Prompt".into(),
                items: vec![ExchangeItem::Reply("Reply".into())],
                ..Exchange::default()
            });
        }
        match mode {
            0 => {}
            1 => chat.open_models(sample_snapshot()),
            2 => {
                chat.open_models(sample_snapshot());
                chat.handle_key(KeyCode::Enter.into(), &core);
            }
            3 => open_provider(&mut chat, sample_snapshot()),
            _ => {
                open_provider(&mut chat, sample_snapshot());
                chat.handle_key(KeyCode::Right.into(), &core);
                chat.handle_key(KeyCode::Enter.into(), &core);
            }
        }

        let rendered = render_text(&mut chat, width, height);
        let lines: Vec<&str> = rendered.lines().collect();
        if width >= 24 && height >= 12 {
            prop_assert!(!rendered.trim().is_empty(), "blank screen in mode {mode}");
        }

        if mode == 0 && width >= 12 && height >= 8 {
            let bottom = lines
                .iter()
                .find(|line| line.contains('╰'))
                .map(|line| line.trim());
            prop_assert!(
                bottom.is_some_and(|line| line.starts_with('╰') && line.ends_with('╯')),
                "expected intact composer bottom border with badge at {width}x{height}:\n{rendered}"
            );
        }
        if mode == 1 && in_conversation && width >= 24 && height >= 12 {
            let popup_y = lines.iter().position(|line| line.contains("[deepseek]"));
            let composer_top = lines.iter().position(|line| line.contains('╭'));
            let bottom = lines
                .iter()
                .find(|line| line.contains('╰'))
                .map(|line| line.trim());
            prop_assert!(
                popup_y.is_some() && composer_top.is_some() && popup_y < composer_top,
                "expected popup strictly above composer at {width}x{height}:\n{rendered}"
            );
            prop_assert!(
                bottom.is_some_and(|line| line.starts_with('╰') && line.ends_with('╯')),
                "expected intact composer border beneath popup at {width}x{height}:\n{rendered}"
            );
        }
    }
}

use super::*;
use jarvix_transport::models::{
    ModelChoice, ModelRoles, ModelsSnapshot, ProviderListItem, RoleSelection,
};
use jarvix_transport::skills::{SkillEntry, SkillInvocation};
use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountBatch, MountItem};
use std::time::Instant;

struct SettingsPane;

impl Component for SettingsPane {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
            theme_appearance(ThemePreference::default())
        });
        let mut initial = State::default();
        initial.overlay = Some(Overlay::Settings {
            tab: SettingsTab::Skills,
        });
        initial.settings.skills = Arc::new(
            (0..60)
                .map(|i| SkillEntry {
                    name: format!("skill-{i}"),
                    description: "Project skill".into(),
                    enabled: true,
                    argument_hint: None,
                    invocation: SkillInvocation::AutoAndManual,
                })
                .collect(),
        );
        let state = signal_with(Arc::new(initial), SignalEquals::Never);
        view()
            .size_full()
            .flex_col()
            .child(text("background").on_press(move || {
                let mut next = state.get_untracked();
                let s = Arc::make_mut(&mut next)
                    .sessions
                    .entry("chat".into())
                    .or_default();
                s.main.tokens += 1;
                state.set(next);
            }))
            .child(settings_page::pane(state, signal(None)))
    }
}

fn mount() -> (Core<ApproxTextEngine>, MountBatch, u32) {
    let mut core = Core::new(ApproxTextEngine, size(px(1240.), px(800.)));
    core.mount_root(&Root::of::<SettingsPane>());
    let batch = core.commit().unwrap();
    let trigger = text_id(&batch, "background").unwrap();
    (core, batch, trigger)
}

fn text_id(batch: &MountBatch, name: &str) -> Option<u32> {
    batch.items.iter().find_map(|item| match item {
        MountItem::Text { id, text, .. } if text.text == name => Some(*id),
        _ => None,
    })
}

enum ScrollTarget {
    Area,
    List,
}

fn scroll_to_end(
    core: &mut Core<ApproxTextEngine>,
    initial: &MountBatch,
    target: ScrollTarget,
) -> MountBatch {
    let (id, end) = initial
        .items
        .iter()
        .rev()
        .find_map(|item| {
            let MountItem::ScrollContent { id, size } = item else {
                return None;
            };
            let viewport = core.measure(*id)?.frame.size;
            let end = size.height.0 - viewport.height.0;
            let is_list = core.list_scroll_position(*id).is_some();
            (end > 0. && is_list == matches!(target, ScrollTarget::List)).then_some((*id, end))
        })
        .unwrap();
    core.set_scroll_offset(id, point(px(0.), px(end)), u32::MAX);
    core.commit().unwrap()
}

#[test]
fn background_turn_updates_keep_skill_controls_mounted() {
    let (mut core, initial, trigger) = mount();
    let first = text_id(&initial, "skill-0").unwrap();
    assert!(text_id(&initial, "skill-59").is_none());
    assert!(core.component_event(trigger, EventKind::Press, &EventPayload::None));
    let batch = core.commit().unwrap_or_default();
    assert!(core.measure(first).is_some());
    assert!(!batch.items.iter().any(
        |item| matches!(item, MountItem::Text { text, .. } if text.text.starts_with("skill-"))
    ));
    let bottom = scroll_to_end(&mut core, &initial, ScrollTarget::Area);
    assert!(text_id(&bottom, "skill-59").is_some());
}

#[test]
fn previews_survive_background_updates_and_earlier_action_acknowledgements() {
    use nsh_core::element::reactive::{Runtime, create_root};
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (state, pending)) = create_root(|| {
        let state = signal_with(Arc::new(State::default()), SignalEquals::Never);
        (state, preview(state))
    });
    pending.set(Some((1, "first")));
    pending.set(Some((2, "second")));
    state.update(|snapshot| Arc::make_mut(snapshot).error = Some("background".into()));
    assert_eq!(pending.get_untracked(), Some((2, "second")));
    state.update(|snapshot| Arc::make_mut(snapshot).action_sequence = 1);
    assert_eq!(pending.get_untracked(), Some((2, "second")));
    state.update(|snapshot| Arc::make_mut(snapshot).action_sequence = 3);
    assert_eq!(pending.get_untracked(), None);
    owner.dispose();
}

fn model_catalog() -> ModelsSnapshot {
    let role = RoleSelection {
        spec: "test::model-0".into(),
        effort: None,
        inherited: false,
    };
    ModelsSnapshot {
        roles: ModelRoles {
            main: role.clone(),
            utility: role,
        },
        providers: (0..500)
            .map(|i| ProviderListItem {
                id: format!("provider-{i}"),
                name: format!("Provider {i}"),
                protocol: jarvix_transport::ProviderProtocol::Auto,
                base_url: None,
                api_key: None,
                api_key_env: None,
                configured: i < 2,
                has_credentials: false,
                model_count: 1,
            })
            .collect(),
        models: (0..2_000)
            .map(|n| ModelChoice {
                provider_id: "test".into(),
                provider_name: "Test".into(),
                model_id: format!("model-{n}"),
                display_name: format!("Model {n}"),
                spec: format!("test::model-{n}"),
                context_window: None,
                max_output_tokens: None,
                subagent: false,
                reasoning: false,
                reasoning_efforts: Vec::new(),
                input_modalities: Vec::new(),
                cost: None,
            })
            .collect(),
        catalog_stale: false,
    }
}

struct CatalogPane;

impl Component for CatalogPane {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
            theme_appearance(ThemePreference::default())
        });
        let mut catalog = model_catalog();
        let mut state = State::default();
        state.overlay = Some(Overlay::Settings {
            tab: SettingsTab::Providers,
        });
        state.settings.provider = Some("test".into());
        state.settings.choices = Arc::new(std::mem::take(&mut catalog.models));
        state.settings.models = Some(Arc::new(catalog));
        settings_page::pane(
            signal_with(Arc::new(state), SignalEquals::Never),
            signal(None),
        )
    }
}

fn check_filter(
    core: &mut Core<ApproxTextEngine>,
    batch: &MountBatch,
    placeholder: &str,
    cases: &[(&str, &str)],
) {
    let filter = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Input { id, config } if config.placeholder == placeholder => Some(*id),
            _ => None,
        })
        .unwrap();
    for (count, &(filter_text, expected)) in (1..).zip(cases) {
        core.input_changed(filter, filter_text, count);
        assert!(core.component_event(
            filter,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: filter_text.into(),
                count
            }
        ));
        let update = core.commit().unwrap();
        assert!(text_id(&update, expected).is_some(), "expected {expected}");
        assert!(core.measure(filter).is_some());
    }
}

#[test]
fn model_catalog_shows_provider_and_model_matches_after_scrolling() {
    let mut core = Core::new(ApproxTextEngine, size(px(1240.), px(800.)));
    core.mount_root(&Root::of::<CatalogPane>());
    let batch = core.commit().unwrap();
    assert!(text_id(&batch, "Provider 2").is_some());
    assert!(text_id(&batch, "Provider 499").is_none());
    assert!(text_id(&batch, "model-0").is_some());
    assert!(text_id(&batch, "model-1999").is_none());
    assert!(core.node_count() < 2_000);
    let bottom = scroll_to_end(&mut core, &batch, ScrollTarget::Area);
    assert!(text_id(&bottom, "Provider 499").is_some());
    let strings = Locale::default().strings();
    check_filter(
        &mut core,
        &batch,
        strings.filter,
        &[("Provider 124", "Provider 124"), ("", "Provider 2")],
    );
    let bottom = scroll_to_end(&mut core, &batch, ScrollTarget::List);
    assert!(text_id(&bottom, "model-1999").is_some());
    check_filter(
        &mut core,
        &batch,
        strings.filter_models,
        &[
            ("model-1771", "model-1771"),
            ("model-1555", "model-1555"),
            ("absent", strings.no_models),
            ("", "model-0"),
        ],
    );
}

struct PickerPane;

impl Component for PickerPane {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
            theme_appearance(ThemePreference::default())
        });
        let mut state = State::default();
        let mut session = Session::default();
        session.id = "chat".into();
        session.model_spec = "test::model-0".into();
        session.models = Some(Arc::new(model_catalog()));
        state.focused = Some(session.id.clone());
        state.sessions.insert(session.id.clone(), session);
        let state = signal_with(Arc::new(state), SignalEquals::Never);
        view()
            .size_full()
            .items_center()
            .justify_center()
            .child(model_picker::render(state, stored("chat".into())))
    }
}

#[test]
fn model_picker_shows_filtered_results_after_scrolling_to_the_last_model() {
    let mut core = Core::new(ApproxTextEngine, size(px(1240.), px(800.)));
    core.mount_root(&Root::of::<PickerPane>());
    let initial = core.commit().unwrap();
    let trigger = initial
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    assert!(core.component_event(trigger, EventKind::Press, &EventPayload::None));
    let batch = core.commit().unwrap();
    assert!(text_id(&batch, "Model 1").is_some());
    assert!(text_id(&batch, "Model 1999").is_none());
    let bottom = scroll_to_end(&mut core, &batch, ScrollTarget::Area);
    assert!(text_id(&bottom, "Model 1999").is_some());
    let strings = Locale::default().strings();
    check_filter(
        &mut core,
        &batch,
        strings.filter_models,
        &[
            ("MODEL-1259", "Model 1259"),
            ("  Model 1991 ", "Model 1991"),
            ("absent", strings.no_models),
            ("TEST", "Model 1"),
            ("", "Model 1"),
        ],
    );
}

#[test]
#[ignore = "manual release timing"]
fn measure_settings_background_updates() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    let (mut core, _, trigger) = mount();
    let mut samples = Vec::new();
    let mut items = 0;
    for _ in 0..31 {
        let start = Instant::now();
        assert!(core.component_event(trigger, EventKind::Press, &EventPayload::None));
        let batch = core.commit().unwrap_or_default();
        samples.push(start.elapsed().as_micros());
        items += batch.items.len();
    }
    samples.sort_unstable();
    tracing::info!(median_us = samples[15], p95_us = samples[29], items);
}

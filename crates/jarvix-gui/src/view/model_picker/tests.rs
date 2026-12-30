use super::*;
use crate::view::tests::{catalog, mount, press, state_with_session, text_id};
use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountBatch, MountItem, NodeId};

fn mount_picker(models: Arc<ModelsSnapshot>) -> (Core<ApproxTextEngine>, MountBatch) {
    mount(move || {
        let mut session = Session::default();
        session.id = "chat".into();
        session.model_spec = "local::m0".into();
        session.model = "fallback".into();
        session.effort = Some(ReasoningEffort::High);
        session.models = Some(models);
        render(state_with_session(session), stored("chat".to_owned()))
    })
}

fn open_picker(models: Arc<ModelsSnapshot>) -> (Core<ApproxTextEngine>, MountBatch) {
    let (mut core, initial) = mount_picker(models);
    let batch = press(&mut core, &initial, "Model 0");
    (core, batch)
}

fn search_input(batch: &MountBatch) -> Option<NodeId> {
    let placeholder = Locale::En.strings().filter_models;
    batch.items.iter().find_map(|item| match item {
        MountItem::Input { id, config } if config.placeholder == placeholder => Some(*id),
        _ => None,
    })
}

fn filter(core: &mut Core<ApproxTextEngine>, batch: &MountBatch, query: &str) -> MountBatch {
    let input = search_input(batch).unwrap();
    core.input_changed(input, query, 1);
    assert!(core.component_event(
        input,
        EventKind::ChangeText,
        &EventPayload::Text {
            text: query.into(),
            count: 1
        }
    ));
    core.commit().unwrap()
}

#[test]
fn picker_shows_clean_names_and_supported_reasoning_efforts() {
    let (mut core, initial) = mount_picker(catalog());
    let strings = Locale::En.strings();
    assert!(text_id(&initial, &format!("· {}", strings.effort_high)).is_some());
    let models = press(&mut core, &initial, "Model 0");
    let options = press(&mut core, &models, "Model 0");
    assert!(text_id(&options, strings.effort_high).is_some());
    assert!(text_id(&options, strings.effort_low).is_none());
}

#[test]
fn picker_groups_provider_matches_and_reports_empty_filters() {
    for needle in ["", " LoCaL ", "Model 3", "m3", "absent"] {
        let (mut core, models) = open_picker(catalog());
        let batch = if needle.is_empty() {
            models
        } else {
            filter(&mut core, &models, needle)
        };
        if needle == "absent" {
            assert!(text_id(&batch, Locale::En.strings().no_models).is_some());
            assert!(text_id(&batch, "Local").is_none());
        } else {
            let headers = batch.items.iter().filter(
                |item| matches!(item, MountItem::Text { text, .. } if text.text == "Local"),
            );
            assert_eq!(headers.count(), 1, "{needle}");
            assert!(text_id(&batch, "Model 3").is_some());
            assert_eq!(
                text_id(&batch, "Model 0").is_some(),
                matches!(needle, "" | " LoCaL ")
            );
        }
    }
}

#[test]
fn search_appears_above_six_models_and_reasoning_is_shown_for_the_active_model() {
    for count in [6, 7] {
        let mut models = catalog();
        let choices = &mut Arc::make_mut(&mut models).models;
        choices.truncate(count);
        choices[1].reasoning = true;
        choices[1].reasoning_efforts = vec![ReasoningEffort::High];
        let (_, batch) = open_picker(models);
        assert_eq!(search_input(&batch).is_some(), count > 6);
        let high = Locale::En.strings().effort_high;
        let labels = batch
            .items
            .iter()
            .filter(|item| matches!(item, MountItem::Text { text, .. } if text.text == high));
        assert_eq!(labels.count(), 1);
    }
}

#[test]
fn switching_to_reasoning_options_and_back_keeps_the_model_filter() {
    let (mut core, models) = open_picker(catalog());
    let filtered = filter(&mut core, &models, "m0");
    let row = text_id(&filtered, "Model 0").unwrap();
    assert!(text_id(&filtered, "Model 1").is_none());
    let options = press(&mut core, &filtered, "Model 0");
    assert!(text_id(&options, Locale::En.strings().effort_high).is_some());
    let back = press(&mut core, &options, Locale::En.strings().back);
    assert!(core.measure(row).is_some());
    assert!(text_id(&back, "Model 1").is_none());
}

#[test]
fn provider_ids_are_searchable_even_when_the_display_name_differs() {
    let mut models = catalog();
    Arc::make_mut(&mut models).models[0].provider_id = "test-provider".into();
    let (mut core, batch) = open_picker(models);
    let filtered = filter(&mut core, &batch, "TEST-PROVIDER");
    assert!(text_id(&filtered, "Model 0").is_some());
    assert!(text_id(&filtered, "Model 1").is_none());
}

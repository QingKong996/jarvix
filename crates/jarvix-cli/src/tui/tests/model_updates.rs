use super::super::state::{ModelFormState, model_form::ModelFormOutcome};
use super::models::sample_snapshot;
use super::*;
use std::sync::{Arc, Mutex};

#[test]
fn disabling_reasoning_removes_efforts_and_preserves_model_prices() {
    let choice = &mut sample_snapshot().models[0];
    choice.cost.as_mut().unwrap().output = Some(0.01234);
    let mut edit = ModelFormState::from_choice(choice);
    edit.cost_input = "0.9".into();
    edit.field = 7;
    edit.handle_key((KeyCode::Char(' '), Modifiers::NONE));
    let ModelFormOutcome::Submit { detail, .. } =
        edit.handle_key((KeyCode::Enter, Modifiers::NONE))
    else {
        panic!("expected edit submit");
    };
    assert_eq!(detail.reasoning, Some(false));
    assert_eq!(detail.reasoning_efforts, None);
    let cost = detail.cost.unwrap();
    assert_eq!(cost.output, Some(0.01234));
    assert_eq!(cost.cache_read, Some(0.028));
}

#[test]
fn refreshed_popup_keeps_the_highlight_when_the_active_model_changes() {
    let mut snapshot = sample_snapshot();
    let mut chat = Chat::new(snapshot.roles.main.spec.clone());
    chat.open_models(snapshot.clone());
    snapshot.models.reverse();
    snapshot.roles.main.spec = snapshot.models[0].spec.clone();
    chat.update_models_snapshot(snapshot);
    let popup = chat.view.model_popup.as_ref().unwrap();
    assert_eq!(popup.active.spec, "deepseek::deepseek-chat");
    assert_eq!(popup.selected_model, 1);
    assert_eq!(popup.rows()[1].model_id, "deepseek-reasoner");
}

#[test]
fn saved_models_keep_matching_filters_and_clear_filters_hiding_the_selection() {
    let core = Core::new(PendingAdapter);
    let snapshot = sample_snapshot();
    let mut chat = Chat::new(snapshot.roles.main.spec.clone());
    let models = snapshot.models.clone();
    chat.open_provider(snapshot, move |id| {
        models
            .iter()
            .filter(|m| m.provider_id == id)
            .cloned()
            .collect()
    });
    chat.select_saved_provider("openrouter", true);
    assert_eq!(
        chat.view
            .providers
            .as_ref()
            .unwrap()
            .highlighted_provider()
            .unwrap()
            .id,
        "openrouter"
    );
    chat.select_saved_provider("deepseek", true);
    chat.view.paste("chatx");
    chat.handle_key(KeyCode::Backspace.into(), &core);
    chat.finish_model_detail_save("deepseek", "deepseek-chat");
    let picker = chat.view.providers.as_ref().unwrap();
    let selected = picker.models.as_ref().unwrap();
    assert_eq!(selected.query, "chat");
    assert_eq!(
        selected.highlighted_model().unwrap().model_id,
        "deepseek-chat"
    );
    chat.finish_model_detail_save("deepseek", "deepseek-reasoner");
    let selected = chat
        .view
        .providers
        .as_ref()
        .unwrap()
        .models
        .as_ref()
        .unwrap();
    assert!(selected.query.is_empty());
    assert_eq!(
        selected.highlighted_model().unwrap().model_id,
        "deepseek-reasoner"
    );
    for _ in 0..2 {
        chat.handle_key(KeyCode::Down.into(), &core);
    }
    let selected = chat
        .view
        .providers
        .as_ref()
        .unwrap()
        .models
        .as_ref()
        .unwrap();
    assert_eq!(
        selected.highlighted_model().unwrap().model_id,
        "deepseek-chat"
    );
}

#[test]
fn refreshing_provider_models_closes_the_effort_picker_only_when_its_model_disappears() {
    let core = Core::new(PendingAdapter);
    let snapshot = sample_snapshot();
    let mut chat = Chat::new(snapshot.roles.main.spec.clone());
    let models = Arc::new(Mutex::new(snapshot.models.clone()));
    let source = models.clone();
    chat.open_provider(snapshot.clone(), move |_| source.lock().unwrap().clone());
    for key in [KeyCode::Tab, KeyCode::Right, KeyCode::Enter] {
        chat.handle_key(key.into(), &core);
    }
    let picking = |chat: &Chat| chat.view.providers.as_ref().unwrap().effort.is_some();
    assert!(picking(&chat));
    chat.update_models_snapshot(snapshot.clone());
    assert!(picking(&chat));
    models.lock().unwrap().remove(0);
    chat.update_models_snapshot(snapshot);
    assert!(!picking(&chat));
}

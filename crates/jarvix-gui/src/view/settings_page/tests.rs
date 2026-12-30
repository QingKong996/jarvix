use super::*;
use crate::view::tests::catalog;

#[test]
fn role_selectors_use_model_specs_and_only_offer_supported_efforts() {
    let models = catalog();
    let items = model_select_items(&models);
    assert_eq!(items.len(), models.models.len());
    for (index, item) in items.iter().enumerate() {
        assert_eq!(item.value.as_str(), models.models[index].spec);
        assert_eq!(item.title.as_str(), format!("Model {index}"));
        assert_eq!(item.group.as_deref(), Some("Local"));
    }

    let choices = effort_options(Some(&models.models[0]), Locale::En);
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[0].value.as_str(), "default");
    assert_eq!(choices[1].value.as_str(), "high");
    assert_eq!(choices[1].title.as_str(), Locale::En.strings().effort_high);
    assert_eq!(effort_options(Some(&models.models[1]), Locale::En).len(), 1);
    for effort in std::iter::once(None).chain(ReasoningEffort::ALL.iter().copied().map(Some)) {
        assert_eq!(parse_effort_value(&effort_value(effort)), effort);
    }
    assert_eq!(parse_effort_value("unknown"), None);
}

#[test]
fn equal_model_names_are_distinguished_by_spec() {
    let mut snapshot = catalog();
    let models = &mut Arc::make_mut(&mut snapshot).models;
    models[0].display_name = "Chat".into();
    models[1].display_name = "Chat".into();
    let items = model_select_items(&snapshot);
    assert_eq!(items[0].title.as_str(), "Chat (local::m0)");
    assert_eq!(items[1].title.as_str(), "Chat (local::m1)");
}

#[test]
fn long_model_controls_do_not_overlap_role_labels_or_exceed_the_card() {
    use crate::view::tests::{mount, text_id};
    use nsh_core::MountItem;
    const NAME: &str = "Relay-Long-Context-256K-Preview-Instruct-Experimental-2026-12-30";
    for width in [480., 570.] {
        let (core, batch) = mount(move || {
            let mut models = catalog();
            Arc::make_mut(&mut models).models[0].display_name = NAME.into();
            let mut state = State::default();
            state.locale = Locale::ZhCn;
            state.settings.models = Some(models);
            view()
                .w(px(width))
                .child(models_tab(signal_with(
                    Arc::new(state),
                    SignalEquals::Never,
                )))
                .into_element()
        });
        let labels = Locale::ZhCn.strings();
        let names = batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::Text { id, text, .. } if text.text == NAME => core.measure(*id),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(names.len(), 2);
        for label in [labels.main_agent, labels.utility_role, labels.inherited] {
            let title = core.measure(text_id(&batch, label).unwrap()).unwrap();
            for name in &names {
                assert!(name.frame.size.width.0 > 0.);
                assert!(name.page.x.0 + name.frame.size.width.0 <= width);
                assert!(
                    title.page.y.0 + title.frame.size.height.0 <= name.page.y.0
                        || name.page.y.0 + name.frame.size.height.0 <= title.page.y.0
                        || title.page.x.0 + title.frame.size.width.0 <= name.page.x.0
                );
            }
        }
    }
}

#[test]
fn model_roles_show_the_selected_metadata_and_only_explicit_utility_roles_can_reset() {
    let s = Locale::En.strings();
    for inherited in [true, false] {
        let texts = crate::view::tests::render(move || {
            let mut models = catalog();
            if !inherited {
                let utility = &mut Arc::make_mut(&mut models).roles.utility;
                utility.spec = "local::m1".into();
                utility.effort = None;
                utility.inherited = false;
            }
            let mut state = State::default();
            state.settings.models = Some(models);
            models_tab(signal_with(Arc::new(state), SignalEquals::Never))
        });
        assert_eq!(texts.iter().any(|t| t == s.reset), !inherited);
        assert_eq!(texts.iter().any(|t| t == s.inherited), inherited);
        assert_eq!(
            texts.iter().filter(|t| t.contains(s.reasoning)).count(),
            if inherited { 2 } else { 1 },
            "{texts:?}"
        );
        assert_eq!(texts.iter().filter(|t| t.contains(" ctx")).count(), 2);
    }
}

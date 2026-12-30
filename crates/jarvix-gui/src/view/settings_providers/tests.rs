use super::*;
use crate::view::tests::{catalog, render as render_pane};

fn provider_state() -> Snapshot {
    let mut models = catalog();
    Arc::make_mut(&mut models).providers = [
        ("alpha", "First", true, false),
        ("local", "Second", false, true),
        ("remote", "Third", false, false),
    ]
    .map(|(id, name, configured, has_credentials)| ProviderListItem {
        id: id.into(),
        name: name.into(),
        protocol: ProviderProtocol::Auto,
        base_url: Some(format!("https://{id}.example")),
        api_key: None,
        api_key_env: None,
        configured,
        has_credentials,
        model_count: 1,
    })
    .into();
    let mut state = State::default();
    state.settings.provider = Some("local".into());
    state.settings.choices = Arc::new(models.models.clone());
    state.settings.models = Some(models);
    signal_with(Arc::new(state), SignalEquals::Never)
}

#[test]
fn provider_filter_groups_credentials_with_configured_entries_and_searches_names_and_ids() {
    let s = Locale::En.strings();
    for (query, expected) in [
        (
            "",
            vec![s.configured, "First", "Second", s.available, "Third"],
        ),
        (" LoCaL ", vec![s.configured, "Second"]),
        ("third", vec![s.available, "Third"]),
        ("none", vec![]),
    ] {
        let texts = render_pane(move || {
            left_list(
                provider_state(),
                signal(query.into()),
                signal(RightPane::Overview),
                signal(None),
            )
        });
        let entries: Vec<_> = texts
            .iter()
            .map(String::as_str)
            .filter(|t| [s.configured, s.available, "First", "Second", "Third"].contains(t))
            .collect();
        assert_eq!(entries, expected, "{query}: {texts:?}");
    }
}

#[test]
fn overview_uses_the_selected_endpoint_and_matches_model_ids_and_display_names() {
    for (query, expected) in [
        (" M1 ", Some("m1")),
        ("Model 2", Some("m2")),
        ("absent", None),
    ] {
        let texts = render_pane(move || {
            right_pane(
                provider_state(),
                signal(query.into()),
                signal(RightPane::Overview),
                signal(None),
            )
        });
        assert!(
            texts.iter().any(|t| t == "https://local.example"),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t == expected.unwrap_or(Locale::En.strings().no_models)),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t == "m0"));
    }
}

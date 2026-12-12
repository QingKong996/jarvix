use ::genai::{adapter::AdapterKind, resolver::AuthData};

use super::{ProviderProtocol, ProviderRoute, ProviderRouter};

#[test]
fn protocol_cycle_and_serde_aliases() {
    let mut current = ProviderProtocol::Auto;
    for expected in [
        ProviderProtocol::OpenAi,
        ProviderProtocol::OpenAiResponses,
        ProviderProtocol::Anthropic,
        ProviderProtocol::Gemini,
        ProviderProtocol::Auto,
    ] {
        current = current.next();
        assert_eq!(current, expected);
    }
    for expected in [
        ProviderProtocol::Gemini,
        ProviderProtocol::Anthropic,
        ProviderProtocol::OpenAiResponses,
        ProviderProtocol::OpenAi,
        ProviderProtocol::Auto,
    ] {
        current = current.prev();
        assert_eq!(current, expected);
    }

    for (raw, expected) in [
        ("\"auto\"", ProviderProtocol::Auto),
        ("\"openai\"", ProviderProtocol::OpenAi),
        ("\"open_ai\"", ProviderProtocol::OpenAi),
        ("\"openai-compatible\"", ProviderProtocol::OpenAi),
        ("\"openai_compatible\"", ProviderProtocol::OpenAi),
        ("\"openai_responses\"", ProviderProtocol::OpenAiResponses),
        ("\"open_ai_responses\"", ProviderProtocol::OpenAiResponses),
        ("\"openai-responses\"", ProviderProtocol::OpenAiResponses),
        ("\"anthropic\"", ProviderProtocol::Anthropic),
        ("\"gemini\"", ProviderProtocol::Gemini),
    ] {
        let parsed: ProviderProtocol = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(parsed.to_string(), parsed.as_str());
    }
}

#[tokio::test]
async fn router_hot_reloads_routes_normalizes_urls_and_maps_namespaces() {
    let client = ::genai::Client::new().unwrap();
    let router = ProviderRouter::default();

    let (google_target, google_headers) = router
        .resolve_target(&client, "google::gemini-2.5-pro")
        .await
        .unwrap();
    assert_eq!(google_target.model.adapter_kind, AdapterKind::Gemini);
    assert!(google_headers.is_empty());

    let (or_target, or_headers) = router
        .resolve_target(&client, "openrouter::anthropic/claude-sonnet-4")
        .await
        .unwrap();
    assert_eq!(or_target.model.adapter_kind, AdapterKind::OpenRouter);
    assert!(or_headers.is_empty());

    router.replace([
        ProviderRoute {
            id: "Relay".into(),
            protocol: ProviderProtocol::OpenAi,
            base_url: Some("https://relay.example.com/v1".into()),
            api_key: Some("sk-relay".into()),
            api_key_env: None,
            env_fallbacks: Vec::new(),
            headers: vec![("X-Org".into(), "jarvix".into())],
        },
        ProviderRoute {
            id: "resp".into(),
            protocol: ProviderProtocol::OpenAiResponses,
            base_url: None,
            api_key: None,
            api_key_env: Some("RESP_API_KEY".into()),
            env_fallbacks: Vec::new(),
            headers: Vec::new(),
        },
        ProviderRoute {
            id: "claude-proxy".into(),
            protocol: ProviderProtocol::Anthropic,
            base_url: Some("https://anth.example.com/v1/".into()),
            api_key: None,
            api_key_env: None,
            env_fallbacks: vec!["CLAUDE_PROXY_KEY".into()],
            headers: Vec::new(),
        },
        ProviderRoute {
            id: "gem-proxy".into(),
            protocol: ProviderProtocol::Gemini,
            base_url: None,
            api_key: None,
            api_key_env: None,
            env_fallbacks: Vec::new(),
            headers: Vec::new(),
        },
        ProviderRoute {
            id: "deepseek".into(),
            protocol: ProviderProtocol::Auto,
            base_url: Some("https://ds.proxy.local".into()),
            api_key: Some("sk-ds".into()),
            api_key_env: None,
            env_fallbacks: Vec::new(),
            headers: Vec::new(),
        },
    ]);

    let (relay_target, relay_headers) = router
        .resolve_target(&client, "relay::gpt-5")
        .await
        .unwrap();
    assert_eq!(relay_target.model.adapter_kind, AdapterKind::OpenAI);
    assert_eq!(relay_target.model.model_name.to_string(), "gpt-5");
    assert_eq!(
        relay_target.endpoint.base_url(),
        "https://relay.example.com/v1/"
    );
    assert!(matches!(relay_target.auth, AuthData::Key(ref key) if key == "sk-relay"));
    assert_eq!(relay_headers, vec![("X-Org".into(), "jarvix".into())]);

    let (resp_target, _) = router
        .resolve_target(&client, "resp::o4-mini")
        .await
        .unwrap();
    assert_eq!(resp_target.model.adapter_kind, AdapterKind::OpenAIResp);
    assert_eq!(
        resp_target.endpoint.base_url(),
        "https://api.openai.com/v1/"
    );
    assert!(matches!(
        resp_target.auth,
        AuthData::FromEnv(ref name) if name == "RESP_API_KEY"
    ));

    let (anth_target, _) = router
        .resolve_target(&client, "claude-proxy::claude-sonnet-4")
        .await
        .unwrap();
    assert_eq!(anth_target.model.adapter_kind, AdapterKind::Anthropic);
    assert_eq!(
        anth_target.endpoint.base_url(),
        "https://anth.example.com/v1/"
    );
    assert!(matches!(
        anth_target.auth,
        AuthData::FromEnv(ref name) if name == "CLAUDE_PROXY_KEY"
    ));

    let (gem_target, _) = router
        .resolve_target(&client, "gem-proxy::gemini-2.5-flash")
        .await
        .unwrap();
    assert_eq!(gem_target.model.adapter_kind, AdapterKind::Gemini);
    assert_eq!(
        gem_target.endpoint.base_url(),
        "https://generativelanguage.googleapis.com/v1beta/"
    );
    assert!(matches!(
        gem_target.auth,
        AuthData::FromEnv(ref name) if name == "GEMINI_API_KEY"
    ));

    let (ds_target, _) = router
        .resolve_target(&client, "deepseek::deepseek-chat")
        .await
        .unwrap();
    assert_eq!(ds_target.model.adapter_kind, AdapterKind::DeepSeek);
    assert_eq!(ds_target.endpoint.base_url(), "https://ds.proxy.local/");
    assert!(matches!(ds_target.auth, AuthData::Key(ref key) if key == "sk-ds"));

    router.replace(Vec::new());
    assert!(router.get("relay").is_none());
}

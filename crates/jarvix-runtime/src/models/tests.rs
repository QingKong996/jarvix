use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    net::TcpListener,
    thread,
};

use jarvix_adapter::ProviderProtocol;
use jarvix_core::ReasoningEffort;
use proptest::prelude::*;
use tempfile::tempdir;

use super::{
    FetchedProviderModels, ModelManager, ModelRole, ProviderDraft,
    catalog::{load_cached_catalog, parse_models_dev_json, write_cache},
    format_cost, format_modalities, format_token_count, format_usd,
    openai::{candidate_models_urls, parse_openai_models_json},
};
use crate::config::{ConfigPaths, Modality, ModelConfig, ModelCost};

const SAMPLE_MODELS_DEV: &str = r#"{
  "deepseek": {
    "id": "deepseek",
    "name": "DeepSeek",
    "npm": "@ai-sdk/openai-compatible",
    "api": "https://api.deepseek.com",
    "env": ["DEEPSEEK_API_KEY"],
    "models": {
      "deepseek-reasoner": {
        "id": "deepseek-reasoner",
        "name": "DeepSeek Reasoner",
        "reasoning": true,
        "reasoning_options": [
          {"type": "toggle"},
          {"type": "effort", "values": ["low", "high", "max"]}
        ],
        "tool_call": true,
        "modalities": {"input": ["text", "image"]},
        "cost": {"input": 0.28, "output": 0.42, "cache_read": 0.028},
        "limit": {"context": 131072, "output": 65536}
      },
      "deepseek-old": {
        "id": "deepseek-old",
        "name": "Deprecated",
        "status": "deprecated",
        "limit": {"context": 32768, "output": 4096}
      }
    }
  },
  "acme": {
    "id": "acme",
    "name": "Acme Cloud",
    "npm": "@ai-sdk/anthropic",
    "api": "https://acme.example.com/v1",
    "env": ["ACME_API_KEY"],
    "models": {
      "acme-1": {
        "id": "acme-1",
        "name": "Acme One",
        "reasoning": false,
        "tool_call": true,
        "limit": {"context": 200000, "output": 16384}
      }
    }
  }
}"#;

#[test]
fn parses_models_dev_catalog_efforts_protocols_and_enriches_openai_models() {
    let catalog = parse_models_dev_json(SAMPLE_MODELS_DEV).unwrap();
    let ds = catalog.providers.get("deepseek").unwrap();
    assert_eq!(ds.protocol, ProviderProtocol::Auto);
    assert_eq!(ds.base_url.as_deref(), Some("https://api.deepseek.com"));
    assert_eq!(ds.env, vec!["DEEPSEEK_API_KEY"]);
    let reasoner = ds.models.get("deepseek-reasoner").unwrap();
    assert!(reasoner.reasoning);
    assert_eq!(
        reasoner.reasoning_efforts,
        vec![
            ReasoningEffort::Off,
            ReasoningEffort::Low,
            ReasoningEffort::High,
            ReasoningEffort::Max
        ]
    );
    assert_eq!(reasoner.context_window, Some(131_072));
    assert_eq!(reasoner.max_output_tokens, Some(65_536));
    assert_eq!(
        reasoner.input_modalities,
        vec![Modality::Text, Modality::Image]
    );
    assert_eq!(
        reasoner.cost,
        Some(ModelCost {
            input: Some(0.28),
            output: Some(0.42),
            cache_read: Some(0.028),
        })
    );
    assert!(ds.models.get("deepseek-old").unwrap().deprecated);

    let acme = catalog.providers.get("acme").unwrap();
    assert_eq!(acme.protocol, ProviderProtocol::Anthropic);

    let openai_payload = r#"{
      "object": "list",
      "data": [
        {
          "id": "deepseek-reasoner",
          "object": "model"
        },
        {
          "id": "custom-vllm",
          "display_name": "Custom vLLM",
          "max_model_len": 65536,
          "max_completion_tokens": 8192,
          "input_modalities": ["text", "image", "pdf"],
          "cost": {"input": 1.25, "output": 5.0},
          "supported_parameters": ["tools", "reasoning_effort"]
        }
      ]
    }"#;
    let parsed: BTreeMap<String, ModelConfig> =
        parse_openai_models_json(openai_payload, &catalog, "deepseek")
            .unwrap()
            .into_iter()
            .collect();
    let enriched = parsed.get("deepseek-reasoner").unwrap();
    assert_eq!(enriched.context_window, Some(131_072));
    assert_eq!(enriched.max_output_tokens, Some(65_536));
    assert_eq!(enriched.reasoning, Some(true));
    assert_eq!(
        enriched.input_modalities,
        Some(vec![Modality::Text, Modality::Image])
    );
    assert_eq!(
        enriched.cost,
        Some(ModelCost {
            input: Some(0.28),
            output: Some(0.42),
            cache_read: Some(0.028),
        })
    );

    let custom = parsed.get("custom-vllm").unwrap();
    assert_eq!(custom.name.as_deref(), Some("Custom vLLM"));
    assert_eq!(custom.context_window, Some(65_536));
    assert_eq!(custom.max_output_tokens, Some(8_192));
    assert_eq!(custom.reasoning, Some(true));
    assert_eq!(
        custom.input_modalities,
        Some(vec![Modality::Text, Modality::Image, Modality::Pdf])
    );
    assert_eq!(
        custom.cost,
        Some(ModelCost {
            input: Some(1.25),
            output: Some(5.0),
            cache_read: None,
        })
    );

    assert_eq!(
        candidate_models_urls("https://relay.example.com"),
        vec![
            "https://relay.example.com/v1/models",
            "https://relay.example.com/models"
        ]
    );
    assert_eq!(
        candidate_models_urls("https://relay.example.com/v1/"),
        vec!["https://relay.example.com/v1/models"]
    );
    assert_eq!(
        candidate_models_urls("https://relay.example.com/v1/models"),
        vec!["https://relay.example.com/v1/models"]
    );
}

#[test]
fn cache_replacement_preserves_previous_contents_and_cleans_failed_writes() {
    let dir = tempdir().unwrap();
    let cache = dir.path().join("models-dev.json");
    write_cache(&cache, "{}").unwrap();
    let previous = dir.path().join("previous.json");
    fs::hard_link(&cache, &previous).unwrap();
    write_cache(&cache, SAMPLE_MODELS_DEV).unwrap();
    assert_eq!(fs::read_to_string(previous).unwrap(), "{}");
    assert_eq!(fs::read_to_string(cache).unwrap(), SAMPLE_MODELS_DEV);
    let blocked = dir.path().join("blocked");
    fs::create_dir(&blocked).unwrap();
    assert!(write_cache(&blocked, "{}").is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn sync_shares_catalog_and_rejects_results_after_credentials_change() {
    let repo = tempdir().unwrap();
    let mut manager = ModelManager::load(repo.path(), ConfigPaths::default());
    let mut provider = ProviderDraft {
        original_id: None,
        id: "mock".into(),
        name: "Mock".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: "http://localhost/v1".into(),
        api_key: "old".into(),
        api_key_env: String::new(),
    };
    manager.save_provider(provider.clone()).unwrap();
    let job = manager.prepare_provider_sync("mock").unwrap();
    assert_eq!(job.provider_id(), "mock");
    assert_eq!(job.source.protocol, ProviderProtocol::OpenAi);
    assert!(std::sync::Arc::ptr_eq(&job.catalog, &manager.catalog));
    provider.api_key = "new".into();
    provider.original_id = Some("mock".into());
    manager.save_provider(provider).unwrap();
    let fetched = FetchedProviderModels {
        source: job.source,
        models: vec![("stale".into(), ModelConfig::default())],
    };
    assert!(manager.apply_fetched_provider_models(fetched).is_err());
    assert!(manager.provider_models("mock").is_empty());
}

#[tokio::test]
async fn caches_models_dev_fetches_openai_models_and_updates_router() {
    let jarvix_home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or_default();
            let body = if first_line.starts_with("GET /api.json ") {
                SAMPLE_MODELS_DEV
            } else if first_line.starts_with("GET /v1/models ") {
                assert!(
                    req.to_ascii_lowercase()
                        .contains("authorization: bearer sk-live"),
                    "missing bearer auth:\n{req}"
                );
                r#"{"data":[{"id":"relay-pro","context_length":200000,"max_output_tokens":32768,"reasoning":true}]}"#
            } else {
                panic!("unexpected request: {first_line}");
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
    });

    let paths = ConfigPaths {
        jarvix_home: Some(jarvix_home.path().to_path_buf()),
        models_dev_url: Some(format!("http://{addr}/api.json")),
    };
    let store = crate::session_store::SessionStore::new(
        jarvix_home.path().join("sessions"),
        jarvix_home.path().join("archive"),
    );
    let runtime = crate::Runtime::open_settings(store).unwrap();
    runtime.state().models = ModelManager::load(repo.path(), paths.clone());
    assert_eq!(runtime.refresh_catalog().await.unwrap(), 2);
    let cache_file = paths.models_dev_cache_file().unwrap();
    assert!(cache_file.is_file());
    let (cached, stale) = load_cached_catalog(Some(&cache_file));
    assert!(!stale);
    assert!(cached.providers.contains_key("deepseek"));

    let saved_id = runtime
        .save_provider(ProviderDraft {
            original_id: None,
            id: "my-relay".into(),
            name: "My Relay".into(),
            protocol: ProviderProtocol::OpenAi,
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-live".into(),
            api_key_env: String::new(),
        })
        .unwrap();
    assert_eq!(saved_id, "my-relay");

    assert!(runtime.sync_provider("unknown").await.is_err());
    assert_eq!(runtime.sync_provider("my-relay").await.unwrap(), 1);
    runtime.switch_model("my-relay::relay-pro", None).unwrap();
    runtime
        .set_role_effort(ModelRole::Main, Some(ReasoningEffort::High))
        .unwrap();
    assert_eq!(
        runtime.model().options.reasoning_effort,
        Some(ReasoningEffort::High)
    );
    let state = runtime.state();
    let manager = &state.models;
    let options = manager.model_options("my-relay::relay-pro", Some(ReasoningEffort::High));
    assert_eq!(options.reasoning_effort, Some(ReasoningEffort::High));
    assert_eq!(options.max_output_tokens, Some(32_768));

    let route = manager.router().get("my-relay").unwrap();
    assert_eq!(route.protocol, ProviderProtocol::OpenAi);
    assert_eq!(route.api_key.as_deref(), Some("sk-live"));

    handle.join().unwrap();
}

#[test]
fn role_bindings_follow_session_overrides_and_rename_together() {
    let home = tempdir().unwrap();
    let cwd = tempdir().unwrap();
    let paths = ConfigPaths {
        jarvix_home: Some(home.path().into()),
        ..Default::default()
    };
    let mut manager = ModelManager::load(cwd.path(), paths.clone());
    let high = Some(ReasoningEffort::High);
    let low = Some(ReasoningEffort::Low);
    let initial = manager.roles("p::main", high);
    assert!(initial.utility.inherited);
    assert_eq!(initial.utility.effort, high);
    manager
        .select_role_with(ModelRole::Utility, Some("p::main"), None, || Ok(()))
        .unwrap();
    let switched = manager.roles("p::resumed", low);
    assert_eq!(switched.utility.spec, "p::main");
    assert!(!switched.utility.inherited);
    assert_eq!(switched.utility.effort, None);
    manager.set_subagent_model("p", "main", true).unwrap();
    manager
        .save_model_detail("p", Some("main"), "renamed", ModelConfig::default())
        .unwrap();
    let reloaded = ModelManager::load(cwd.path(), paths.clone());
    for source in [&manager, &reloaded] {
        let roles = source.roles("p::resumed", low);
        assert_eq!(roles.utility.spec, "p::renamed");
        let allowed = source.subagent_models("p::resumed");
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].model, "p::renamed");
    }
    manager
        .select_role_with(ModelRole::Utility, None, None, || Ok(()))
        .unwrap();
    assert!(
        ModelManager::load(cwd.path(), paths)
            .roles("p::resumed", low)
            .utility
            .inherited
    );
}

#[test]
fn manual_role_specs_stay_visible_and_live_edits_take_priority_over_project_config() {
    let home = tempdir().unwrap();
    let cwd = tempdir().unwrap();
    let paths = ConfigPaths {
        jarvix_home: Some(home.path().into()),
        ..Default::default()
    };
    let project = cwd.path().join(".jarvix");
    fs::create_dir(&project).unwrap();
    let local =
        "[utility]\nmodel = 'local::fast'\n[providers.acme.models.manual]\nsubagent = true\n";
    fs::write(project.join("config.toml"), local).unwrap();
    let mut manager = ModelManager::load(cwd.path(), paths.clone());
    manager.apply_refreshed_catalog(parse_models_dev_json(SAMPLE_MODELS_DEV).unwrap());
    let snapshot = manager.snapshot("other::main");
    assert_eq!(manager.provider_models("local")[0].spec, "local::fast");
    for spec in ["other::main", "local::fast", "acme::manual", "acme::acme-1"] {
        assert!(snapshot.models.iter().any(|m| m.spec == spec), "{spec}");
    }
    assert!(
        snapshot
            .providers
            .iter()
            .any(|p| p.id == "local" && p.model_count == 1)
    );
    manager
        .select_role_with(ModelRole::Utility, Some("other::main"), None, || Ok(()))
        .unwrap();
    assert_eq!(
        manager.subagent_models("other::main")[0].model,
        "acme::manual"
    );
    manager
        .select_model("other::new", Some(ReasoningEffort::Low))
        .unwrap();
    let roles = manager.snapshot("other::new").roles;
    assert_eq!(roles.utility.spec, "other::main");
    assert_eq!(
        fs::read_to_string(project.join("config.toml")).unwrap(),
        local
    );
    let global = ModelManager::load(home.path(), paths).snapshot("other::new");
    assert_eq!(global.roles, roles);
}

#[test]
fn model_display_name_and_rename_updates_active_model_and_config() {
    let jarvix_home = tempdir().unwrap();
    let repo = tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let paths = ConfigPaths {
        jarvix_home: Some(jarvix_home.path().to_path_buf()),
        models_dev_url: None,
    };
    let mut manager = ModelManager::load(repo.path(), paths);
    let catalog = parse_models_dev_json(SAMPLE_MODELS_DEV).unwrap();
    manager.apply_refreshed_catalog(catalog);

    assert_eq!(
        manager.model_display_name("deepseek::deepseek-reasoner"),
        "DeepSeek Reasoner"
    );
    assert_eq!(manager.model_display_name("custom::my-model"), "my-model");
    assert_eq!(manager.model_display_name("bare-model"), "bare-model");

    assert!(
        manager
            .save_provider(ProviderDraft {
                original_id: None,
                id: "bad id".into(),
                name: String::new(),
                protocol: ProviderProtocol::Auto,
                base_url: String::new(),
                api_key: String::new(),
                api_key_env: String::new(),
            })
            .is_err()
    );
    let normalized = manager
        .save_provider(ProviderDraft {
            original_id: None,
            id: "DeepSeek".into(),
            name: "DeepSeek".into(),
            protocol: ProviderProtocol::Auto,
            base_url: String::new(),
            api_key: "sk-ds".into(),
            api_key_env: String::new(),
        })
        .unwrap();
    assert_eq!(normalized, "deepseek");

    manager
        .select_model("deepseek::deepseek-reasoner", Some(ReasoningEffort::High))
        .unwrap();
    manager
        .save_model_detail(
            "deepseek",
            Some("deepseek-reasoner"),
            "deepseek-r2",
            ModelConfig {
                subagent: None,
                name: Some("DS Custom".into()),
                context_window: Some(256_000),
                max_output_tokens: Some(32_768),
                reasoning: Some(true),
                reasoning_efforts: Some(vec![ReasoningEffort::Low, ReasoningEffort::High]),
                input_modalities: Some(vec![Modality::Text, Modality::Image]),
                cost: Some(ModelCost {
                    input: Some(0.5),
                    output: Some(1.5),
                    cache_read: Some(0.05),
                }),
            },
        )
        .unwrap();

    assert_eq!(manager.default_model(None), "deepseek::deepseek-r2");
    assert_eq!(
        manager.model_display_name("deepseek::deepseek-r2"),
        "DS Custom"
    );
    let ds_models = &manager.snapshot("deepseek::deepseek-r2").models;
    let renamed = ds_models
        .iter()
        .find(|m| m.spec == "deepseek::deepseek-r2")
        .unwrap();
    assert_eq!(renamed.display_name, "DS Custom");
    assert_eq!(
        renamed.input_modalities,
        vec![Modality::Text, Modality::Image]
    );
    assert!(
        manager
            .save_model_detail("deepseek", None, "   ", ModelConfig::default())
            .is_err()
    );
}

#[test]
fn saving_configs_rejects_id_collisions_even_from_a_stale_form_and_allows_shared_names() {
    let home = tempdir().unwrap();
    let paths = ConfigPaths {
        jarvix_home: Some(home.path().into()),
        ..Default::default()
    };
    let mut manager = ModelManager::load(home.path(), paths.clone());
    let mut stale = ModelManager::load(home.path(), paths);
    let provider = |id: &str| ProviderDraft {
        original_id: None,
        id: id.into(),
        name: "Relay".into(),
        protocol: ProviderProtocol::OpenAi,
        base_url: "https://example.com/v1".into(),
        api_key: String::new(),
        api_key_env: String::new(),
    };
    let model = ModelConfig {
        name: Some("Chat".into()),
        context_window: Some(128_000),
        ..Default::default()
    };
    for id in ["relay", "other"] {
        manager.save_provider(provider(id)).unwrap();
        manager
            .save_model_detail(id, None, "chat", model.clone())
            .unwrap();
    }
    manager
        .save_model_detail("relay", None, "second", model)
        .unwrap();
    manager.select_model("relay::second", None).unwrap();
    let path = home.path().join("config.toml");
    let before = fs::read(&path).unwrap();
    let mut duplicate = provider(" RELAY ");
    duplicate.base_url.clear();
    assert_eq!(
        stale.save_provider(duplicate).unwrap_err(),
        crate::config::DUPLICATE_PROVIDER_ID
    );
    for original in [None, Some("second")] {
        assert_eq!(
            stale
                .save_model_detail("relay", original, " chat ", ModelConfig::default())
                .unwrap_err(),
            crate::config::DUPLICATE_MODEL_ID
        );
    }
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(manager.provider_models("relay").len(), 2);
    manager
        .save_model_detail("relay", Some("chat"), "chat", ModelConfig::default())
        .unwrap();
}

#[test]
fn disabled_reasoning_suppresses_stale_and_catalog_efforts() {
    let home = tempdir().unwrap();
    let path = home.path().join("config.toml");
    fs::write(&path, "[providers.deepseek.models.deepseek-reasoner]\nreasoning = false\nreasoning_efforts = ['low']\n").unwrap();
    let mut manager = ModelManager::load(
        home.path(),
        ConfigPaths {
            jarvix_home: Some(home.path().into()),
            ..Default::default()
        },
    );
    manager.apply_refreshed_catalog(parse_models_dev_json(SAMPLE_MODELS_DEV).unwrap());
    let spec = "deepseek::deepseek-reasoner";
    let choice = manager
        .provider_models("deepseek")
        .into_iter()
        .find(|m| m.spec == spec)
        .unwrap();
    assert!(!choice.reasoning);
    assert!(choice.reasoning_efforts.is_empty());
    let effort = Some(ReasoningEffort::Low);
    assert_eq!(manager.roles(spec, effort).main.effort, None);
    assert_eq!(manager.model_options(spec, effort).reasoning_effort, None);
    let disabled = ModelConfig {
        reasoning: Some(false),
        reasoning_efforts: Some(vec![ReasoningEffort::Low]),
        ..Default::default()
    };
    manager
        .save_model_detail(
            "deepseek",
            Some(&choice.model_id),
            &choice.model_id,
            disabled,
        )
        .unwrap();
    assert!(
        !fs::read_to_string(path)
            .unwrap()
            .contains("reasoning_efforts")
    );
}

#[test]
fn format_helpers_cover_boundaries() {
    assert_eq!(format_token_count(0), "0");
    assert_eq!(format_token_count(999), "999");
    assert_eq!(format_token_count(1_000), "1k");
    assert_eq!(format_token_count(128_000), "128k");
    assert_eq!(format_token_count(999_999), "999k");
    assert_eq!(format_token_count(1_000_000), "1.0M");
    assert_eq!(format_token_count(1_500_000), "1.5M");

    assert_eq!(format_modalities(&[]), None);
    assert_eq!(format_modalities(&[Modality::Text]), Some("[text]".into()));
    assert_eq!(
        format_modalities(&[Modality::Text, Modality::Image, Modality::Pdf]),
        Some("[text,image,pdf]".into())
    );

    assert_eq!(format_cost(&ModelCost::default()), None);
    assert_eq!(
        format_cost(&ModelCost {
            input: Some(0.28),
            output: Some(0.42),
            cache_read: None,
        }),
        Some("$0.28/$0.42".into())
    );
    assert_eq!(
        format_cost(&ModelCost {
            input: Some(1.0),
            output: None,
            cache_read: None,
        }),
        Some("$1/-".into())
    );
    assert_eq!(
        format_cost(&ModelCost {
            input: None,
            output: Some(2.5),
            cache_read: None,
        }),
        Some("-/$2.5".into())
    );
    assert_eq!(
        format_cost(&ModelCost {
            input: Some(0.0),
            output: Some(0.0050),
            cache_read: None,
        }),
        Some("$0/$0.005".into())
    );
}

proptest! {
    #[test]
    fn format_usd_maintains_clean_decimal_roundtrip(value in 0.0f64..10_000.0) {
        let formatted = format_usd(value);
        prop_assert!(!formatted.is_empty());
        prop_assert!(!formatted.ends_with('.'));
        if formatted.contains('.') {
            prop_assert!(!formatted.ends_with('0'));
        }
        let parsed: f64 = formatted.parse().unwrap();
        prop_assert_eq!(parsed, value);
    }
}

#[test]
fn model_options_resolves_supports_images_from_config_override_and_catalog() {
    let dir = tempdir().unwrap();
    let global_dir = dir.path().join("global");
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&global_dir).unwrap();
    fs::create_dir_all(&workspace).unwrap();

    let paths = ConfigPaths {
        jarvix_home: Some(global_dir.clone()),
        models_dev_url: None,
    };
    let cache_file = paths.models_dev_cache_file().unwrap();
    fs::create_dir_all(cache_file.parent().unwrap()).unwrap();
    fs::write(&cache_file, SAMPLE_MODELS_DEV).unwrap();

    fs::write(
        global_dir.join("config.toml"),
        r#"
[providers.custom]
protocol = "openai"
base_url = "https://custom.invalid/v1"

[providers.custom.models.vision-on]
input_modalities = ["text", "image"]

[providers.custom.models.plain]

[providers.deepseek.models.deepseek-reasoner]
input_modalities = ["text"]
"#,
    )
    .unwrap();

    let manager = ModelManager::load(&workspace, paths.clone());
    assert!(
        manager
            .model_options("custom::vision-on", None)
            .supports_images
    );
    assert!(!manager.model_options("custom::plain", None).supports_images);
    assert!(
        !manager
            .model_options("deepseek::deepseek-reasoner", None)
            .supports_images
    );
    assert!(!manager.model_options("bare-model", None).supports_images);

    fs::write(global_dir.join("config.toml"), "").unwrap();
    let catalog_manager = ModelManager::load(&workspace, paths);
    assert!(
        catalog_manager
            .model_options("deepseek::deepseek-reasoner", None)
            .supports_images
    );
    assert!(
        catalog_manager
            .model_options("custom::deepseek-reasoner", None)
            .supports_images
    );
}

#[test]
fn save_model_detail_rejects_provider_id_with_separator() {
    let dir = tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let paths = ConfigPaths {
        jarvix_home: Some(dir.path().join("home")),
        models_dev_url: None,
    };
    let mut manager = ModelManager::load(&workspace, paths);
    let err = manager
        .save_model_detail("mock::alias", None, "test", ModelConfig::default())
        .unwrap_err();
    assert!(err.contains("::"), "unexpected error: {err}");
}

#[test]
fn subagent_allowlist_tracks_main_until_configured_and_protects_the_last_model() {
    let home = tempdir().unwrap();
    let cwd = tempdir().unwrap();
    let paths = ConfigPaths {
        jarvix_home: Some(home.path().into()),
        ..Default::default()
    };
    let mut manager = ModelManager::load(cwd.path(), paths.clone());
    for (provider, model) in [(" ", "a"), ("a::b", "c"), ("a", " ")] {
        assert!(manager.set_subagent_model(provider, model, true).is_err());
    }
    for (role, effort) in [
        (ModelRole::Main, None),
        (ModelRole::Utility, Some(ReasoningEffort::Low)),
    ] {
        assert!(
            manager
                .select_role_with(role, None, effort, || Ok(()))
                .is_err()
        );
    }
    let main = "deepseek::deepseek-reasoner";
    assert_eq!(
        manager.subagent_models("other::manual")[0].model,
        "other::manual"
    );
    manager.apply_refreshed_catalog(parse_models_dev_json(SAMPLE_MODELS_DEV).unwrap());
    let fallback = manager.subagent_models(main);
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0].model, main);
    assert!(fallback[0].options.supports_images);
    assert_eq!(fallback[0].options.max_output_tokens, Some(65536));
    assert_eq!(fallback[0].compaction.context_window, Some(131072));
    assert!(
        fallback[0]
            .reasoning_efforts
            .contains(&ReasoningEffort::Max)
    );
    manager.set_subagent_model("acme", "acme-1", true).unwrap();
    let snapshot = manager.snapshot(main);
    assert!(
        snapshot
            .providers
            .iter()
            .any(|p| p.id == "acme" && p.configured)
    );
    assert!(
        snapshot
            .models
            .iter()
            .any(|m| m.spec == "acme::acme-1" && m.subagent)
    );
    assert!(
        snapshot
            .models
            .iter()
            .any(|m| m.spec == main && !m.subagent)
    );
    let mut stale = ModelManager::load(cwd.path(), paths.clone());
    manager.set_subagent_model("other", "new", true).unwrap();
    assert_eq!(manager.subagent_models(main).len(), 2);
    stale.set_subagent_model("acme", "acme-1", false).unwrap();
    let path = home.path().join("config.toml");
    let before = fs::read(&path).unwrap();
    assert!(
        manager
            .set_subagent_model("other", "new", false)
            .unwrap_err()
            .contains("Allowlist another")
    );
    let disabled = ModelConfig {
        subagent: Some(false),
        ..Default::default()
    };
    assert!(
        manager
            .save_model_detail("other", Some("new"), "changed", disabled)
            .unwrap_err()
            .contains("Allowlist another")
    );
    assert_eq!(fs::read(path).unwrap(), before);
    let allowed = ModelManager::load(cwd.path(), paths).subagent_models(main);
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].model, "other::new");
}

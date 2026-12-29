mod common;

use std::{
    fs,
    io::Write,
    net::TcpListener,
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use common::{PtySession, Socks5Proxy, accept_request, gzip_bytes, sse_reply, wait_until};
use serde_json::Value;

#[test]
fn cli_e2e_config_layers_custom_provider_and_reasoning_override_via_socks5() {
    let bin = env!("CARGO_BIN_EXE_jarvix");
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let socks = Socks5Proxy::start();
    let api_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let api_server = thread::spawn(move || {
        let mut captured = Vec::new();
        for reply in ["Reply 1", "Reply 2"] {
            let (mut stream, raw) = accept_request(&api_listener);
            let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
            let payload: Value = serde_json::from_str(body).unwrap();
            captured.push((head.to_owned(), payload));

            let sse = sse_reply(reply);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
        captured
    });

    fs::write(
        home.path().join("config.toml"),
        format!(
            r#"
model = "relay::relay-reasoner"
reasoning_effort = "low"

[providers.relay]
name = "Relay"
protocol = "openai"
base_url = "http://{api_addr}/v1"
api_key = "sk-e2e-relay"

[providers.relay.headers]
X-Trace = "cli-e2e"

[providers.relay.models."relay-reasoner"]
context_window = 128000
max_output_tokens = 2048
reasoning = true
"#
        ),
    )
    .unwrap();

    let project_cfg = repo.path().join(".jarvix");
    fs::create_dir_all(&project_cfg).unwrap();
    fs::write(
        project_cfg.join("config.toml"),
        "reasoning_effort = \"high\"\n",
    )
    .unwrap();

    let run1 = Command::new(bin)
        .current_dir(repo.path())
        .env("JARVIX_HOME", home.path())
        .env("ALL_PROXY", socks.url())
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("NO_PROXY")
        .arg("hello via config")
        .output()
        .expect("failed to run jarvix with config.toml");
    assert!(
        run1.status.success(),
        "run1 failed: stderr={:?}",
        String::from_utf8_lossy(&run1.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run1.stdout).contains("Reply 1"),
        "stdout={:?}",
        String::from_utf8_lossy(&run1.stdout)
    );

    let run2 = Command::new(bin)
        .current_dir(repo.path())
        .env("JARVIX_HOME", home.path())
        .env("ALL_PROXY", socks.url())
        .env_remove("HTTP_PROXY")
        .env_remove("HTTPS_PROXY")
        .env_remove("NO_PROXY")
        .args(["--reasoning-effort", "medium", "override effort"])
        .output()
        .expect("failed to run jarvix with --reasoning-effort");
    assert!(
        run2.status.success(),
        "run2 failed: stderr={:?}",
        String::from_utf8_lossy(&run2.stderr)
    );
    assert!(
        String::from_utf8_lossy(&run2.stdout).contains("Reply 2"),
        "stdout={:?}",
        String::from_utf8_lossy(&run2.stdout)
    );

    let bad = Command::new(bin)
        .current_dir(repo.path())
        .env("JARVIX_HOME", home.path())
        .args(["--reasoning-effort", "invalid-level", "hi"])
        .output()
        .expect("failed to run jarvix with invalid reasoning effort");
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("invalid reasoning effort"),
        "stderr={:?}",
        String::from_utf8_lossy(&bad.stderr)
    );

    let captured = api_server.join().unwrap();
    assert_eq!(captured.len(), 2);
    assert!(
        socks.count() >= 2,
        "expected requests to traverse SOCKS5 proxy, got {} connections",
        socks.count()
    );
    let head1 = captured[0].0.to_ascii_lowercase();
    assert!(
        head1.contains("authorization: bearer sk-e2e-relay"),
        "head1:\n{head1}"
    );
    assert!(head1.contains("x-trace: cli-e2e"), "head1:\n{head1}");
    assert_eq!(captured[0].1["model"], "relay-reasoner");
    assert_eq!(captured[0].1["reasoning_effort"], "high");
    assert_eq!(captured[0].1["max_tokens"], 2048);
    assert_eq!(captured[1].1["reasoning_effort"], "medium");
}

#[test]
fn cli_e2e_tui_models_fetches_gzipped_models_dev_and_syncs_openai_provider_via_socks5() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let socks = Socks5Proxy::start();
    let models_dev_json = r#"{
      "deepseek": {
        "id": "deepseek",
        "name": "DeepSeek",
        "npm": "@ai-sdk/openai-compatible",
        "api": "https://api.deepseek.com",
        "env": ["DEEPSEEK_API_KEY"],
        "models": {
          "deepseek-chat": {
            "id": "deepseek-chat",
            "name": "DeepSeek Chat",
            "reasoning": false,
            "tool_call": true,
            "limit": {"context": 131072, "output": 8192}
          }
        }
      },
      "openrouter": {
        "id": "openrouter",
        "name": "OpenRouter",
        "npm": "@openrouter/ai-sdk-provider",
        "api": "https://openrouter.ai/api/v1",
        "env": ["OPENROUTER_API_KEY"],
        "models": {
          "openrouter/auto": {
            "id": "openrouter/auto",
            "name": "Auto",
            "reasoning": true,
            "limit": {"context": 200000, "output": 16384}
          }
        }
      }
    }"#;
    let openai_models_json = r#"{
      "object": "list",
      "data": [
        {
          "id": "relay-pro",
          "context_length": 256000,
          "max_output_tokens": 16384,
          "reasoning": true,
          "reasoning_efforts": ["low", "high"],
          "input_modalities": ["text", "image"],
          "cost": {"input": 2.0, "output": 8.0}
        }
      ]
    }"#;

    let api_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let recorded_heads = Arc::new(Mutex::new(Vec::<String>::new()));
    let heads_clone = Arc::clone(&recorded_heads);
    let api_server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, raw) = accept_request(&api_listener);
            let (head, _) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
            heads_clone.lock().unwrap().push(head.to_owned());
            let first_line = head.lines().next().unwrap_or_default();
            if first_line.starts_with("GET /api.json ") {
                let gz = gzip_bytes(models_dev_json);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    gz.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(&gz).unwrap();
            } else if first_line.starts_with("GET /v1/models ") {
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{openai_models_json}",
                    openai_models_json.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            } else {
                panic!("unexpected HTTP request: {first_line}");
            }
        }
    });

    let models_dev_url = format!("http://{api_addr}/api.json");
    let mut pty = PtySession::spawn(
        repo.path(),
        home.path(),
        &models_dev_url,
        Some(&socks.url()),
        Some("sk-env-deepseek"),
    );

    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.viewport();
            text.contains("›") || text.contains("JARVIX") || text.contains("Jarvix")
        }),
        "TUI did not render landing screen: {:?}",
        pty.viewport()
    );

    pty.send(b"/provider\r");

    let cache_file = home.path().join("cache").join("models-dev.json");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.viewport();
            cache_file.is_file()
                && text.contains("Configured")
                && text.contains("Available")
                && text.contains("Models · deepseek")
                && text.contains("Utility")
                && text.contains("Subagent")
                && text.contains("openrouter")
                && text.contains("+ Custom provider")
        }),
        "expected /provider to fetch gzipped models.dev over SOCKS5 and show Configured/Available sections; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\x1b[B\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let text = pty.viewport();
            text.contains("Base URL") && text.contains("[Save]") && text.contains("[Models (0)]")
        }),
        "expected Provider form with Save and Models action rows; viewport={:?}",
        pty.viewport()
    );

    let form_input = format!("relay\tRelay\t\thttp://{api_addr}/v1\tsk-pty-key\t\t\t\r");
    pty.send(form_input.as_bytes());
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("Models · relay")
                && view.contains("+ Add model")
                && view.contains("[Fetch /models]")
        }),
        "expected [Models (0)] to save provider and open relay models with Fetch button; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\x1b[B\r");
    let config_file = home.path().join("config.toml");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let view = pty.viewport();
            fs::read_to_string(&config_file)
                .map(|text| text.contains("relay-pro") && text.contains("256000"))
                .unwrap_or(false)
                && view.contains("256k ctx")
                && view.lines().any(|line| {
                    line.contains("relay-pro") && line.contains("( )") && line.contains("[ ]")
                })
        }),
        "expected [Fetch /models] on Models page to sync OpenAI /v1/models over SOCKS5; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\x1b[B\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("Model · relay::relay-pro")
                && view.contains("[x] low")
                && view.contains("[ ] medium")
        }),
        "expected Enter on relay-pro to open model detail editor with efforts selector; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\tRelay Pro\t\t\x7f\x7f\x7f\x7f\x7f8192\t\x1b[C\x1b[C \t\t\t\t\x1b[C \r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            fs::read_to_string(&config_file)
                .map(|text| {
                    text.contains("name = \"Relay Pro\"")
                        && text.contains("max_output_tokens = 8192")
                        && text.contains("\"pdf\"")
                        && text.contains("\"medium\"")
                        && text.contains("input = 2.0")
                        && text.contains("output = 8.0")
                })
                .unwrap_or(false)
        }),
        "expected model detail edit to persist name, max_output_tokens, pdf modality, cost, and medium effort; config={:?}",
        fs::read_to_string(&config_file)
    );

    pty.send(b"\x1b[C\x1b[C ");
    assert!(wait_until(Duration::from_secs(5), || {
        pty.viewport()
            .lines()
            .any(|line| line.contains("relay-pro") && line.contains("[x]"))
            && fs::read_to_string(&config_file)
                .unwrap()
                .contains("subagent = true")
    }));
    pty.send(b"\r");
    assert!(wait_until(Duration::from_secs(5), || {
        pty.viewport().contains("Allowlist another")
    }));
    pty.send(b"\x1b[D\r");
    assert!(wait_until(Duration::from_secs(5), || {
        let view = pty.viewport();
        view.contains("Utility · relay::relay-pro") && view.contains("low")
    }));
    pty.send(b"\x1b[B");
    assert!(wait_until(Duration::from_secs(5), || {
        pty.viewport()
            .lines()
            .any(|line| line.contains('▸') && line.contains("low"))
    }));
    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let config = fs::read_to_string(&config_file).unwrap();
            config.contains("[utility]")
                && config.contains("model = \"relay::relay-pro\"")
                && config.contains("reasoning_effort = \"low\"")
                && pty.viewport().contains("(●) low")
        }),
        "expected low effort for the utility model; viewport={:?}",
        pty.viewport()
    );
    pty.send(b" ");
    assert!(wait_until(Duration::from_secs(5), || {
        pty.viewport().contains("Follow main")
    }));
    pty.send(b"\x1b[A\x1b[A\r");
    assert!(wait_until(Duration::from_secs(5), || {
        !fs::read_to_string(&config_file)
            .unwrap()
            .contains("[utility]")
    }));

    pty.send(b"\x1b[D\x1b[A\x1b[A\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("Add model · relay") && view.contains("Model ID")
        }),
        "expected + Add model to open manual Add model form; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"relay-manual\tRelay Manual\t32000");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("relay-manual") && view.contains("Relay Manual") && view.contains("32000")
        }),
        "expected the completed model form before saving; viewport={:?}",
        pty.viewport()
    );
    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            fs::read_to_string(&config_file)
                .map(|text| {
                    text.contains("relay-manual")
                        && text.contains("name = \"Relay Manual\"")
                        && text.contains("32000")
                })
                .unwrap_or(false)
        }),
        "expected manual model creation to persist in config.toml; config={:?}",
        fs::read_to_string(&config_file)
    );

    pty.send(b"\t\x1b[A");
    assert!(wait_until(Duration::from_secs(5), || {
        let view = pty.viewport();
        view.contains("Models · deepseek") && view.contains("deepseek-chat")
    }));
    pty.send(b"\t\x1b[C ");
    assert!(wait_until(Duration::from_secs(5), || {
        pty.viewport().contains("(●)")
            && fs::read_to_string(&config_file)
                .unwrap()
                .contains("deepseek::deepseek-chat")
    }));
    pty.send(b"\r\x1b[C ");
    assert!(wait_until(Duration::from_secs(5), || {
        let config = fs::read_to_string(&config_file).unwrap();
        !config.contains("[utility]") && config.matches("subagent = true").count() == 2
    }));
    pty.send(b"\t\x1b[B\t\x1b[B\x1b[C\x1b[C\r");
    assert!(wait_until(Duration::from_secs(5), || {
        let config = fs::read_to_string(&config_file).unwrap();
        config.matches("subagent = true").count() == 1
            && pty
                .viewport()
                .lines()
                .any(|line| line.contains("relay-pro") && line.contains("[ ]"))
    }));
    pty.send(b"\t\x1b[A\t\x1b[C\x1b[C ");
    assert!(wait_until(Duration::from_secs(5), || {
        let view = pty.viewport();
        view.contains("Allowlist another")
            && view
                .lines()
                .any(|line| line.contains("deepseek-chat") && line.contains("[x]"))
    }));
    pty.send(b"\x1b");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            !view.contains("Providers") && view.contains('╭') && view.contains('›')
        }),
        "expected Esc to close /provider; viewport={:?}",
        pty.viewport()
    );
    pty.send(b"/models\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let text = pty.viewport();
            text.contains("[relay]") && text.contains("relay-pro") && text.contains("256k ctx")
        }),
        "expected synced model in /models inline popup; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"relay-pro\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("effort") && view.contains("high")
        }),
        "expected Enter on reasoning model to open effort step; viewport={:?}",
        pty.viewport()
    );

    let global = fs::read_to_string(&config_file).unwrap();
    pty.send(b"\x1b[B\x1b[B\x1b[B\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            pty.viewport().contains("Relay Pro [high]")
        }),
        "expected Relay Pro [high] on composer; viewport={:?}",
        pty.viewport()
    );
    assert_eq!(fs::read_to_string(&config_file).unwrap(), global);

    pty.exit();
    api_server.join().unwrap();

    assert!(
        socks.count() >= 2,
        "expected catalog and OpenAI /v1/models sync to traverse SOCKS5, got {}",
        socks.count()
    );
    let heads = recorded_heads.lock().unwrap();
    assert_eq!(heads.len(), 2);
    let catalog_head = heads[0].to_ascii_lowercase();
    assert!(
        catalog_head.contains("accept-encoding:") && catalog_head.contains("gzip"),
        "expected gzip Accept-Encoding header:\n{catalog_head}"
    );
    assert!(
        catalog_head.contains("user-agent: jarvix/"),
        "expected jarvix User-Agent header:\n{catalog_head}"
    );
    let models_head = heads[1].to_ascii_lowercase();
    assert!(
        models_head.contains("authorization: bearer sk-pty-key"),
        "expected bearer auth on /v1/models:\n{models_head}"
    );
}

#[test]
fn cli_e2e_tui_model_rename_and_live_chat_turn_via_hot_routed_provider() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let models_dev_json = r#"{
      "openrouter": {
        "id": "openrouter",
        "name": "OpenRouter",
        "npm": "@openrouter/ai-sdk-provider",
        "api": "https://openrouter.ai/api/v1",
        "env": ["OPENROUTER_API_KEY"],
        "models": {}
      }
    }"#;
    let openai_models_json = r#"{
      "object": "list",
      "data": [
        {
          "id": "live-v1",
          "context_length": 128000,
          "max_output_tokens": 8192,
          "reasoning": true,
          "reasoning_efforts": ["low", "high"],
          "input_modalities": ["text", "image"],
          "cost": {"input": 1.0, "output": 4.0}
        }
      ]
    }"#;

    let api_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let api_server = thread::spawn(move || {
        let mut chat_capture: Option<(String, Value)> = None;
        for _ in 0..3 {
            let (mut stream, raw) = accept_request(&api_listener);
            let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
            let first_line = head.lines().next().unwrap_or_default();
            if first_line.starts_with("GET /api.json ") {
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{models_dev_json}",
                    models_dev_json.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            } else if first_line.starts_with("GET /v1/models ") {
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{openai_models_json}",
                    openai_models_json.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            } else if first_line.starts_with("POST /v1/chat/completions ") {
                let payload: Value = serde_json::from_str(body).unwrap();
                chat_capture = Some((head.to_owned(), payload));
                let sse = sse_reply("Live hot reply");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
            } else {
                panic!("unexpected HTTP request: {first_line}");
            }
        }
        chat_capture.expect("expected live POST /v1/chat/completions")
    });

    let models_dev_url = format!("http://{api_addr}/api.json");
    let mut pty = PtySession::spawn(repo.path(), home.path(), &models_dev_url, None, None);

    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.viewport();
            text.contains("›") || text.contains("JARVIX") || text.contains("Jarvix")
        }),
        "TUI did not render landing screen: {:?}",
        pty.viewport()
    );

    pty.send(b"/provider\r");
    let cache_file = home.path().join("cache").join("models-dev.json");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.viewport();
            cache_file.is_file()
                && text.contains("Configured")
                && text.contains("(none)")
                && text.contains("+ Custom provider")
                && text.contains("openrouter")
        }),
        "expected empty Configured section with (none) on cold start; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let text = pty.viewport();
            text.contains("Base URL") && text.contains("[Models (0)]")
        }),
        "expected New provider form; viewport={:?}",
        pty.viewport()
    );

    let form_input = format!("live\tLive\t\thttp://{api_addr}/v1\tsk-live-pty\t\t\t\r");
    pty.send(form_input.as_bytes());
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("Models · live")
                && view.contains("+ Add model")
                && view.contains("[Fetch /models]")
        }),
        "expected live models view; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\x1b[B\r");
    let config_file = home.path().join("config.toml");
    assert!(
        wait_until(Duration::from_secs(10), || {
            fs::read_to_string(&config_file)
                .map(|text| text.contains("live-v1"))
                .unwrap_or(false)
                && pty.viewport().contains("live-v1")
        }),
        "expected Fetch /models to sync live-v1; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\x1b[B\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("Model · live::live-v1") && view.contains("Model ID")
        }),
        "expected model editor for live-v1; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"\x7f2\tLive Two\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            fs::read_to_string(&config_file)
                .map(|text| {
                    text.contains("live-v2")
                        && !text.contains("live-v1")
                        && text.contains("name = \"Live Two\"")
                })
                .unwrap_or(false)
                && view.contains("Models · live")
                && view.contains("live-v2")
        }),
        "expected model rename to replace live-v1 with live-v2; config={:?}; viewport={:?}",
        fs::read_to_string(&config_file),
        pty.viewport()
    );

    pty.send(b"\x1b[D\x1b[B");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("▸ + Custom provider") && !view.contains("Models · live")
        }),
        "expected custom provider selection; viewport={:?}",
        pty.viewport()
    );
    pty.send(b"\x1b[A\x1b[C");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("Models · live") && view.contains("▸ live-v2")
        }),
        "expected the live pane to reload the renamed model; viewport={:?}",
        pty.viewport()
    );
    pty.send(b"\x1b");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            !view.contains("Providers") && view.contains('╭') && view.contains('›')
        }),
        "expected Esc to close /provider; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"/models\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("[live]") && view.contains("live-v2")
        }),
        "expected renamed live-v2 in /models; viewport={:?}",
        pty.viewport()
    );

    pty.send(b"live-v2\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let view = pty.viewport();
            view.contains("effort") && view.contains("low")
        }),
        "expected effort step for live-v2; viewport={:?}",
        pty.viewport()
    );

    let global = fs::read_to_string(&config_file).unwrap();
    pty.send(b"\x1b[B\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            pty.viewport().contains("Live Two [low]")
        }),
        "expected Live Two [low] on composer; viewport={:?}",
        pty.viewport()
    );
    assert_eq!(fs::read_to_string(&config_file).unwrap(), global);

    pty.send(b"hello live\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.viewport().contains("Live hot reply")
        }),
        "expected hot-routed live SSE reply in TUI; viewport={:?}",
        pty.viewport()
    );

    pty.exit();
    let (head, payload) = api_server.join().unwrap();
    let head_lower = head.to_ascii_lowercase();
    assert!(
        head_lower.contains("authorization: bearer sk-live-pty"),
        "expected bearer auth on live chat request:\n{head_lower}"
    );
    assert_eq!(payload["model"], "live-v2");
    assert_eq!(payload["reasoning_effort"], "low");
    assert_eq!(payload["max_tokens"], 8192);
    assert!(
        payload["messages"].to_string().contains("hello live"),
        "payload={payload}"
    );
}

#[test]
fn cli_e2e_tui_models_surfaces_underlying_network_cause_on_failure() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();

    let dead_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);

    let dead_url = format!("http://{dead_addr}/api.json");
    let mut pty = PtySession::spawn(repo.path(), home.path(), &dead_url, None, None);

    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.viewport();
            text.contains("›") || text.contains("JARVIX") || text.contains("Jarvix")
        }),
        "TUI did not render landing screen: {:?}",
        pty.viewport()
    );

    pty.send(b"/models\r");

    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.viewport().to_ascii_lowercase();
            text.contains("models.dev request failed:") && text.contains("connect")
        }),
        "expected root cause chain in /models error banner; viewport={:?}",
        pty.viewport()
    );

    pty.exit();
}

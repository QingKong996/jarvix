mod common;

use std::{
    fs,
    io::Write,
    net::TcpListener,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use common::{PtySession, accept_request, sse_reply, wait_until};
use serde_json::{Value, json};

#[test]
fn non_tty_interactive_and_blank_prompt_exit_nonzero_with_guidance() {
    let bin = env!("CARGO_BIN_EXE_jarvix");

    for args in [vec![], vec!["   "]] {
        let output = Command::new(bin)
            .args(&args)
            .output()
            .expect("failed to execute jarvix binary");
        assert!(
            !output.status.success(),
            "expected non-TTY interactive invocation {args:?} to fail",
        );
        assert!(
            output.stdout.is_empty(),
            "expected empty stdout, got: {:?}",
            String::from_utf8_lossy(&output.stdout),
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("interactive chat requires a terminal"),
            "unexpected stderr for {args:?}: {stderr:?}",
        );
    }
}

#[test]
fn missing_api_key_reports_clean_error_and_nonzero_exit() {
    let bin = env!("CARGO_BIN_EXE_jarvix");
    let output = Command::new(bin)
        .env_remove("OPENAI_API_KEY")
        .args(["--model", "openai::gpt-4o-mini", "hello"])
        .output()
        .expect("failed to execute jarvix binary");

    assert!(!output.status.success());
    assert!(
        output.stdout.is_empty(),
        "expected empty stdout on provider config error, got: {:?}",
        String::from_utf8_lossy(&output.stdout),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("could not resolve model provider configuration"),
        "expected sanitized provider error on stderr, got: {stderr:?}",
    );
}

#[test]
fn resume_loads_workspace_and_prefix_sessions_and_reports_missing_errors() {
    let bin = env!("CARGO_BIN_EXE_jarvix");
    let home = tempfile::tempdir().unwrap();
    let ws_current = tempfile::tempdir().unwrap();
    let ws_other = tempfile::tempdir().unwrap();

    let empty = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .arg("resume")
        .output()
        .expect("failed to execute jarvix resume");
    assert!(!empty.status.success());
    assert!(empty.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(
        stderr.contains("no sessions found for this workspace"),
        "unexpected stderr: {stderr:?}",
    );

    let sessions_dir = home.path().join("sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    let other_id = "beef1234-1111-4222-8333-000000000001";
    let other_header = json!({
        "version": 1,
        "id": other_id,
        "cwd": ws_other.path().display().to_string(),
        "model": "deepseek::deepseek-flash",
        "created_at": "2026-12-11T00:00:00Z",
    });
    let user_msg = json!({
        "role": "user",
        "content": [{"type": "text", "text": "hello"}],
    });
    fs::write(
        sessions_dir.join(format!("{other_id}.jsonl")),
        format!("{other_header}\n{user_msg}\n"),
    )
    .unwrap();

    let store = jarvix_runtime::session_store::SessionStore::new(
        sessions_dir.clone(),
        home.path().join("archive"),
    );
    store.migrate(false).unwrap();
    let wrong_ws = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .arg("resume")
        .output()
        .expect("failed to execute jarvix resume in empty workspace");
    assert!(!wrong_ws.status.success());
    let stderr = String::from_utf8_lossy(&wrong_ws.stderr);
    assert!(
        stderr.contains("no sessions found for this workspace"),
        "unexpected stderr: {stderr:?}",
    );

    let by_other_prefix = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .args(["resume", "beef1234"])
        .output()
        .expect("failed to execute jarvix resume beef1234");
    assert!(!by_other_prefix.status.success());
    let stderr = String::from_utf8_lossy(&by_other_prefix.stderr);
    assert!(
        stderr.contains("interactive chat requires a terminal"),
        "expected loaded session to reach TUI check, got: {stderr:?}",
    );

    let current_id = "cafe5678-1111-4222-8333-000000000002";
    let current_header = json!({
        "version": 1,
        "id": current_id,
        "cwd": ws_current.path().display().to_string(),
        "model": "deepseek::deepseek-flash",
        "created_at": "2026-12-11T00:00:01Z",
    });
    fs::write(
        sessions_dir.join(format!("{current_id}.jsonl")),
        format!("{current_header}\n{user_msg}\n"),
    )
    .unwrap();

    store.migrate(false).unwrap();
    for args in [vec!["resume"], vec!["resume", "cafe5678"]] {
        let output = Command::new(bin)
            .current_dir(ws_current.path())
            .env("JARVIX_HOME", home.path())
            .args(&args)
            .output()
            .expect("failed to execute jarvix resume");
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("interactive chat requires a terminal"),
            "expected {args:?} to load session and reach TUI check, got: {stderr:?}",
        );
    }

    let missing = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .args(["resume", "missing-id"])
        .output()
        .expect("failed to execute jarvix resume missing-id");
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        stderr.contains("session not found: missing-id"),
        "unexpected stderr: {stderr:?}",
    );

    let archive_dir = home.path().join("archive");
    fs::create_dir_all(&archive_dir).unwrap();
    let archived_id = "deadbeef-1111-4222-8333-000000000003";
    let archived_header = json!({
        "version": 1,
        "id": archived_id,
        "cwd": ws_current.path().display().to_string(),
        "model": "deepseek::deepseek-flash",
        "created_at": "2026-12-11T00:00:02Z",
    });
    let archive_rec = json!({
        "role": "archive",
        "archived_at": "2026-12-11T00:05:00.000Z",
    });
    fs::write(
        archive_dir.join(format!("{archived_id}.jsonl")),
        format!("{archived_header}\n{user_msg}\n{archive_rec}\n"),
    )
    .unwrap();
    store.migrate(false).unwrap();
    let archived_res = Command::new(bin)
        .current_dir(ws_current.path())
        .env("JARVIX_HOME", home.path())
        .args(["resume", "deadbeef"])
        .output()
        .expect("failed to execute jarvix resume deadbeef");
    assert!(!archived_res.status.success());
    let stderr = String::from_utf8_lossy(&archived_res.stderr);
    assert!(
        stderr.contains("is archived; restore it via /archive first"),
        "unexpected archived resume stderr: {stderr:?}",
    );
}

fn list_shadow_refs(home: &Path) -> Vec<String> {
    let cp_dir = home.join("checkpoints");
    let Ok(entries) = fs::read_dir(&cp_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.join("HEAD").is_file() {
            continue;
        }
        let res = Command::new("git")
            .env("GIT_DIR", &path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(["for-each-ref", "--format=%(refname)"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(res.status.success());
        out.extend(
            String::from_utf8_lossy(&res.stdout)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned),
        );
    }
    out
}

#[test]
fn cli_e2e_tui_sessions_archive_restore_and_confirmed_delete() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    fs::write(ws.path().join("app.txt"), "hello\n").unwrap();

    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, raw) = accept_request(&api);
        let (_, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
        let payload: Value = serde_json::from_str(body).unwrap();
        let sse = sse_reply("Ack first turn");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
            sse.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        payload
    });

    fs::write(
        home.path().join("config.toml"),
        format!(
            r#"
model = "mock::m1"

[providers.mock]
name = "Mock"
protocol = "openai"
base_url = "http://{api_addr}/v1"
api_key = "sk-e2e"

[providers.mock.models.m1]
context_window = 64000
max_output_tokens = 2048
"#
        ),
    )
    .unwrap();

    let mut pty = PtySession::spawn(
        ws.path(),
        home.path(),
        &format!("http://{api_addr}/models-dev.json"),
        None,
        None,
    );
    assert!(
        wait_until(Duration::from_secs(10), || pty.screen().contains("m1")),
        "TUI landing did not render: {}",
        pty.screen()
    );

    pty.send(b"first saved chat\r");
    assert!(
        wait_until(Duration::from_secs(15), || {
            pty.screen().contains("Ack first turn")
        }),
        "turn 1 reply did not render: {}",
        pty.screen()
    );
    let request = server.join().unwrap();
    let last = request["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"], "first saved chat");

    let sessions_dir = home.path().join("sessions");
    let archive_dir = home.path().join("archive");
    assert!(
        wait_until(Duration::from_secs(5), || {
            fs::read_dir(&sessions_dir)
                .ok()
                .and_then(|mut it| it.next())
                .is_some()
        }),
        "expected persisted session file"
    );
    assert!(
        !list_shadow_refs(home.path()).is_empty(),
        "expected shadow checkpoint ref after turn 1"
    );

    let wait_for_buttons = |pty: &PtySession, left: &str, right: &str| {
        assert!(
            wait_until(Duration::from_secs(5), || {
                let view = pty.viewport();
                view.contains(left) && view.contains(right)
            }),
            "expected {left} and {right} in the current view: {}",
            pty.viewport()
        );
    };
    let wait_for_input = |pty: &PtySession| {
        assert!(
            wait_until(Duration::from_secs(5), || pty.viewport().contains('›')),
            "expected the input prompt: {}",
            pty.viewport()
        );
    };

    // Open /sessions, verify inline row action buttons, select [Archive] with Right + Enter.
    pty.send(b"/sessions\r");
    wait_for_buttons(&pty, "[Archive]", "[Delete]");
    pty.send(b"\x1b[C\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            fs::read_dir(&archive_dir)
                .map(|it| it.count() == 1)
                .unwrap_or(false)
                && fs::read_dir(&sessions_dir)
                    .map(|it| it.count() == 0)
                    .unwrap_or(false)
        }),
        "expected active session to move to archive/: {}",
        pty.screen()
    );
    assert!(
        !list_shadow_refs(home.path()).is_empty(),
        "archiving must preserve shadow checkpoint refs"
    );

    // Close /sessions, open /archive via /arc completion, restore & open via default [Restore & Open].
    pty.send(b"\x1b");
    wait_for_input(&pty);
    pty.send(b"/arc\r");
    wait_for_buttons(&pty, "[Restore]", "[Delete]");
    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(5), || {
            fs::read_dir(&sessions_dir)
                .map(|it| it.count() == 1)
                .unwrap_or(false)
                && fs::read_dir(&archive_dir)
                    .map(|it| it.count() == 0)
                    .unwrap_or(false)
        }),
        "expected restore & open to move session back to sessions/: {}",
        pty.screen()
    );

    // Open /sessions, trigger delete confirm, verify default [Cancel] is safe, then confirm with 'y'.
    wait_for_input(&pty);
    pty.send(b"/sessions\r");
    wait_for_buttons(&pty, "[Archive]", "[Delete]");
    pty.send(b"d");
    wait_for_buttons(&pty, "[Cancel]", "[Confirm]");
    pty.send(b"\r");
    wait_for_buttons(&pty, "[Archive]", "[Delete]");
    assert_eq!(
        fs::read_dir(&sessions_dir).unwrap().count(),
        1,
        "pressing Enter on default [Cancel] must not delete session"
    );

    pty.send(b"dy");
    assert!(
        wait_until(Duration::from_secs(5), || {
            fs::read_dir(&sessions_dir)
                .map(|it| it.count() == 0)
                .unwrap_or(false)
        }),
        "confirmed delete did not remove session file: {}",
        pty.screen()
    );
    assert!(
        wait_until(Duration::from_secs(5), || {
            list_shadow_refs(home.path()).is_empty()
        }),
        "confirmed delete must clean shadow checkpoint refs"
    );

    pty.send(b"\x1b");
    pty.exit();
}

#[test]
fn cli_e2e_tui_input_history_persists_globally_across_restarts_and_workspaces() {
    let home = tempfile::tempdir().unwrap();
    let ws1 = tempfile::tempdir().unwrap();
    let ws2 = tempfile::tempdir().unwrap();

    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api.local_addr().unwrap();
    let server = thread::spawn(move || {
        let mut prompts = Vec::new();
        while prompts.len() < 4 {
            let (mut stream, raw) = accept_request(&api);
            if raw.starts_with("GET ") {
                let body = "{}";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                continue;
            }
            let (_, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
            let payload: Value = serde_json::from_str(body).unwrap();
            let last_user = payload["messages"]
                .as_array()
                .and_then(|msgs| {
                    msgs.iter()
                        .rev()
                        .find(|m| m["role"] == "user")
                        .and_then(|m| m["content"].as_str())
                })
                .unwrap_or_default()
                .to_owned();
            prompts.push(last_user);
            let idx = prompts.len();
            let sse = sse_reply(&format!("Ack turn {idx}"));
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
        prompts
    });

    fs::write(
        home.path().join("config.toml"),
        format!(
            r#"
model = "mock::m1"

[providers.mock]
name = "Mock"
protocol = "openai"
base_url = "http://{api_addr}/v1"
api_key = "sk-e2e"

[providers.mock.models.m1]
context_window = 64000
max_output_tokens = 2048
"#
        ),
    )
    .unwrap();

    let models_url = format!("http://{api_addr}/models-dev.json");
    let mut pty1 = PtySession::spawn(ws1.path(), home.path(), &models_url, None, None);
    assert!(
        wait_until(Duration::from_secs(10), || pty1.screen().contains("m1")),
        "launch 1 landing did not render: {}",
        pty1.screen()
    );

    pty1.send(b"alpha-one\r");
    assert!(
        wait_until(Duration::from_secs(15), || {
            pty1.screen().contains("Ack turn 1")
        }),
        "turn 1 reply did not render: {}",
        pty1.screen()
    );
    assert!(wait_until(Duration::from_secs(5), || {
        pty1.viewport().contains("Run the tests")
    }));

    pty1.send(b"row1-beta\x0arow2-beta\r");
    assert!(
        wait_until(Duration::from_secs(15), || {
            pty1.screen().contains("Ack turn 2")
        }),
        "turn 2 reply did not render: {}",
        pty1.screen()
    );

    pty1.send(b"/models\r");
    thread::sleep(Duration::from_millis(120));
    pty1.send(b"\x1b");
    thread::sleep(Duration::from_millis(80));
    pty1.exit();

    let history_raw = fs::read_to_string(home.path().join("history.jsonl")).unwrap();
    assert!(history_raw.contains("alpha-one"));
    assert!(history_raw.contains("row1-beta\\nrow2-beta"));
    assert!(!history_raw.contains("Run the tests"));
    assert!(!history_raw.contains("/models"));

    let mut pty2 = PtySession::spawn(ws2.path(), home.path(), &models_url, None, None);
    assert!(
        wait_until(Duration::from_secs(10), || pty2.screen().contains("m1")),
        "launch 2 landing did not render: {}",
        pty2.screen()
    );

    let pos = pty2.screen().len();
    pty2.send(b"draft-xyz");
    assert!(
        wait_until(Duration::from_secs(5), || {
            pty2.screen()[pos..].contains('z')
        }),
        "draft did not render: {}",
        pty2.screen()
    );

    let pos = pty2.screen().len();
    pty2.send(b"\x1b[A");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let s = &pty2.screen()[pos..];
            s.contains("row1-beta") && s.contains("row2-beta")
        }),
        "first Up did not recall multiline history: {}",
        pty2.screen()
    );

    let pos = pty2.screen().len();
    pty2.send(b"\x1b[A");
    assert!(
        wait_until(Duration::from_secs(5), || {
            pty2.screen()[pos..].contains("alpha-one")
        }),
        "second Up did not chain past multiline history: {}",
        pty2.screen()
    );

    let pos = pty2.screen().len();
    pty2.send(b"\x1b[B");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let s = &pty2.screen()[pos..];
            s.contains("row1-beta") && s.contains("row2-beta")
        }),
        "first Down did not return to multiline history: {}",
        pty2.screen()
    );

    let pos = pty2.screen().len();
    pty2.send(b"\x1b[B");
    assert!(
        wait_until(Duration::from_secs(5), || {
            pty2.screen()[pos..].contains("draft-xyz")
        }),
        "second Down did not restore draft: {}",
        pty2.screen()
    );

    pty2.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(15), || {
            pty2.screen().contains("Ack turn 3")
        }),
        "restored draft prompt did not complete: {}",
        pty2.screen()
    );

    let pos = pty2.screen().len();
    pty2.send(b"\x1b[A");
    assert!(wait_until(Duration::from_secs(5), || {
        pty2.screen()[pos..].contains("draft-xyz")
    }));
    let pos = pty2.screen().len();
    pty2.send(b"\x1b[A");
    assert!(wait_until(Duration::from_secs(5), || {
        pty2.screen()[pos..].contains("row1-beta")
    }));
    let pos = pty2.screen().len();
    pty2.send(b"\x1b[A");
    assert!(wait_until(Duration::from_secs(5), || {
        pty2.screen()[pos..].contains("alpha-one")
    }));
    pty2.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(15), || {
            pty2.screen().contains("Ack turn 4")
        }),
        "resubmitted history prompt did not complete: {}",
        pty2.screen()
    );
    pty2.exit();

    let prompts = server.join().unwrap();
    assert_eq!(
        prompts,
        vec![
            "alpha-one".to_owned(),
            "row1-beta\nrow2-beta".to_owned(),
            "draft-xyz".to_owned(),
            "alpha-one".to_owned(),
        ]
    );
}

#[test]
fn cli_e2e_image_flag_sends_user_image_in_single_shot_and_references_path_in_tui() {
    let bin = env!("CARGO_BIN_EXE_jarvix");
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();

    let shot_path = ws.path().join("shot.png");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        8,
        6,
        image::Rgb([20, 140, 220]),
    ))
    .save_with_format(&shot_path, image::ImageFormat::Png)
    .unwrap();

    let write_config = |url: &str| {
        let config = format!(
            "[providers.mock]\nprotocol = \"openai\"\nbase_url = \"{url}\"\napi_key = \"test-key\"\n\n[providers.mock.models.vision]\ninput_modalities = [\"text\", \"image\"]\n\n[providers.mock.models.plain]\ninput_modalities = [\"text\"]\n"
        );
        fs::write(home.path().join("config.toml"), config).unwrap();
    };
    write_config("http://127.0.0.1:1/v1");

    let missing_img = Command::new(bin)
        .current_dir(ws.path())
        .env("JARVIX_HOME", home.path())
        .env(
            "JARVIX_MODELS_DEV_URL",
            "http://127.0.0.1:1/models-dev.json",
        )
        .args(["--model", "mock::vision", "-i", "missing.png", "inspect"])
        .output()
        .expect("failed to run jarvix with missing image");
    assert!(!missing_img.status.success());
    assert!(
        String::from_utf8_lossy(&missing_img.stderr).contains("cannot read"),
        "unexpected stderr: {:?}",
        String::from_utf8_lossy(&missing_img.stderr)
    );

    let rejected = Command::new(bin)
        .current_dir(ws.path())
        .env("JARVIX_HOME", home.path())
        .env(
            "JARVIX_MODELS_DEV_URL",
            "http://127.0.0.1:1/models-dev.json",
        )
        .args(["--model", "mock::plain", "-i", "shot.png", "inspect"])
        .output()
        .expect("failed to run jarvix with non-vision model");
    assert!(!rejected.status.success());
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        stderr.contains("does not support image inputs"),
        "unexpected stderr: {stderr:?}"
    );

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}/v1");
    write_config(&base_url);

    let models_url = format!("http://{addr}/models-dev.json");
    let server = thread::spawn(move || {
        let mut captured = Vec::new();
        for reply in ["Vision ok", "Image-only ok"] {
            loop {
                let (mut stream, raw) = accept_request(&listener);
                if raw.starts_with("GET ") {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    );
                    let _ = stream.flush();
                    continue;
                }
                let body = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b);
                let parsed: Value = serde_json::from_str(body).unwrap();
                captured.push(parsed);
                let sse = sse_reply(reply);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                    sse.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
                stream.flush().unwrap();
                break;
            }
        }
        captured
    });

    let single = Command::new(bin)
        .current_dir(ws.path())
        .env("JARVIX_HOME", home.path())
        .env("JARVIX_MODELS_DEV_URL", &models_url)
        .args(["--model", "mock::vision", "-i", "shot.png", "inspect this"])
        .output()
        .expect("failed to run single-shot jarvix with image");
    assert!(
        single.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&single.stderr)
    );
    assert!(
        String::from_utf8_lossy(&single.stdout).contains("Vision ok"),
        "stdout: {}",
        String::from_utf8_lossy(&single.stdout)
    );

    let mut pty = PtySession::spawn_with_args(
        ws.path(),
        home.path(),
        &models_url,
        None,
        None,
        &["--model", "mock::vision", "-i", "shot.png"],
    );
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen().contains("@shot.png")
        }),
        "TUI did not display image path reference: {}",
        pty.screen()
    );
    let pos = pty.screen().len();
    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(15), || {
            let s = &pty.screen()[pos..];
            s.contains("Image-only ok") && s.contains("@shot.png")
        }),
        "TUI image-only turn did not complete: {}",
        pty.screen()
    );
    pty.exit();

    let reqs = server.join().unwrap();
    assert_eq!(reqs.len(), 2);

    let first_user = reqs[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .unwrap();
    let first_parts = first_user["content"].as_array().unwrap();
    assert_eq!(first_parts[0]["type"], "text");
    assert_eq!(first_parts[0]["text"], "inspect this");
    assert!(
        first_parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,")
    );

    let second_user = reqs[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "user")
        .unwrap();
    assert_eq!(second_user["content"], "@shot.png ");
}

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

use common::{PtySession, read_http_request, sse_reply, wait_until};
use serde_json::{Value, json};

fn read_session_jsonl(home: &Path) -> Option<String> {
    let dir = home.join("sessions");
    let entry = fs::read_dir(dir).ok()?.next()?.ok()?;
    fs::read_to_string(entry.path()).ok()
}

fn checkpoint_records(home: &Path) -> Vec<Value> {
    let Some(raw) = read_session_jsonl(home) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|val| val.get("role").and_then(Value::as_str) == Some("checkpoint"))
        .collect()
}

fn git_in(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn sse_tool_call(call_id: &str, name: &str, arguments: Value) -> String {
    let args_str = serde_json::to_string(&arguments.to_string()).unwrap();
    let id_str = serde_json::to_string(call_id).unwrap();
    let name_str = serde_json::to_string(name).unwrap();
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":{id_str},\"type\":\"function\",\"function\":{{\"name\":{name_str},\"arguments\":{args_str}}}}}]}}}}]}}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
         data: [DONE]\n\n"
    )
}

#[test]
fn cli_e2e_rewind_restores_step_and_backup_injects_partial_prompt_and_survives_resume() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    git_in(repo.path(), &["init", "--quiet"]);
    git_in(repo.path(), &["config", "user.email", "dev@example.com"]);
    git_in(repo.path(), &["config", "user.name", "Dev"]);
    fs::write(repo.path().join(".gitignore"), ".env\n").unwrap();
    fs::write(repo.path().join(".env"), "SECRET=keep\n").unwrap();
    fs::write(repo.path().join("app.txt"), "v1\n").unwrap();
    git_in(repo.path(), &["add", ".gitignore", "app.txt"]);
    git_in(repo.path(), &["commit", "-m", "init", "--quiet"]);
    let head_before = git_in(repo.path(), &["rev-parse", "HEAD"]);

    let patch_v2 = "*** Begin Patch\n*** Update File: app.txt\n@@\n-v1\n+v2\n*** End Patch\n";
    let patch_extra = "*** Begin Patch\n*** Add File: notes/extra.txt\n+extra\n*** End Patch\n";
    let readonly_cmd = if cfg!(windows) {
        "Write-Output read-only-probe"
    } else {
        "echo read-only-probe"
    };
    let working_dir = repo.path().to_string_lossy().into_owned();

    let api_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let api_server = thread::spawn(move || {
        let replies = [
            sse_tool_call("c1", "apply_patch", json!({ "input": patch_v2 })),
            sse_tool_call(
                "c2",
                "exec_command",
                json!({ "command": readonly_cmd, "working_dir": working_dir, "timeout_ms": 10_000 }),
            ),
            sse_tool_call("c3", "apply_patch", json!({ "input": patch_extra })),
            sse_reply("All edits applied."),
            sse_reply("Continued from step 1."),
            sse_reply("Replayed after chat-only rewind."),
        ];
        let mut captured = Vec::with_capacity(replies.len());
        for sse in replies {
            let (mut stream, _) = api_listener.accept().unwrap();
            let raw = read_http_request(&mut stream);
            let (_, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
            let payload: Value = serde_json::from_str(body).unwrap();
            captured.push(payload);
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
model = "mock::mock-1"

[providers.mock]
name = "Mock"
protocol = "openai"
base_url = "http://{api_addr}/v1"
api_key = "sk-rewind-e2e"

[providers.mock.models."mock-1"]
name = "Mock One"
"#
        ),
    )
    .unwrap();

    let unused_catalog = format!("http://{api_addr}/api.json");
    let mut pty = PtySession::spawn(repo.path(), home.path(), &unused_catalog, None, None);

    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.screen();
            text.contains("›") || text.contains("JARVIX") || text.contains("Jarvix")
        }),
        "TUI did not render landing screen: {:?}",
        pty.screen()
    );

    pty.send(b"Apply staged edits\r");
    assert!(
        wait_until(Duration::from_secs(15), || {
            pty.screen().contains("All edits applied.")
                && read_session_jsonl(home.path())
                    .is_some_and(|raw| raw.contains("All edits applied."))
        }),
        "expected Turn 1 completion; screen={:?}",
        pty.screen()
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("app.txt"))
            .unwrap()
            .trim(),
        "v2"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("notes").join("extra.txt"))
            .unwrap()
            .trim(),
        "extra"
    );
    let cps_after_t1 = checkpoint_records(home.path());
    assert_eq!(
        cps_after_t1.len(),
        3,
        "expected Turn + 2 mutating Steps (read-only step deduplicated): {cps_after_t1:?}"
    );
    assert_eq!(cps_after_t1[0]["kind"], "turn");
    assert_eq!(cps_after_t1[1]["kind"], "step");
    assert_eq!(cps_after_t1[2]["kind"], "step");

    // Open /rewind and restore Step 1 (index 1: [step] for app.txt) with "Restore chat & code".
    let before_rew1 = pty.screen().len();
    pty.send(b"/rewind\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let tail = &pty.screen()[before_rew1..];
            tail.contains("Rewind") && tail.contains("[step]") && tail.contains("[turn]")
        }),
        "expected /rewind overlay; tail={:?}",
        &pty.screen()[before_rew1..]
    );

    let before_mode1 = pty.screen().len();
    pty.send(b"j\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_mode1..].contains("Restore chat & code")
        }),
        "expected mode picker; tail={:?}",
        &pty.screen()[before_mode1..]
    );
    let before_apply1 = pty.screen().len();
    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_apply1..].contains("Rewound chat &")
                && !repo.path().join("notes").exists()
        }),
        "expected Step 1 rewind to remove notes/extra.txt; tail={:?}",
        &pty.screen()[before_apply1..]
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("app.txt"))
            .unwrap()
            .trim(),
        "v2"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join(".env")).unwrap(),
        "SECRET=keep\n"
    );
    assert_eq!(git_in(repo.path(), &["rev-parse", "HEAD"]), head_before);

    // Follow up right after Step 1 rewind (composer is not prefilled for Step).
    let before_t2 = pty.screen().len();
    pty.send(b"Keep v2 and continue\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_t2..].contains("Continued from step 1.")
                && read_session_jsonl(home.path())
                    .is_some_and(|raw| raw.contains("Continued from step 1."))
        }),
        "expected Turn 2 reply after Step 1 rewind; tail={:?}",
        &pty.screen()[before_t2..]
    );

    // Undo rewind via [backup] (index 1 in /rewind): restores notes/extra.txt.
    let before_rew2 = pty.screen().len();
    pty.send(b"/rewind\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_rew2..].contains("[backup]")
        }),
        "expected [backup] checkpoint in /rewind; tail={:?}",
        &pty.screen()[before_rew2..]
    );
    let before_undo = pty.screen().len();
    pty.send(b"j\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_undo..].contains("Restore chat & code")
        }),
        "expected backup mode picker; tail={:?}",
        &pty.screen()[before_undo..]
    );
    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            repo.path().join("notes").join("extra.txt").is_file()
        }),
        "expected backup rewind to restore notes/extra.txt"
    );

    // Chat-only rewind to original Turn 1 (index 5): keeps disk untouched, prefills prompt, injects notice.
    let before_rew3 = pty.screen().len();
    pty.send(b"/rewind\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_rew3..].contains("Apply staged edits")
        }),
        "expected original Turn 1 in /rewind; tail={:?}",
        &pty.screen()[before_rew3..]
    );
    let before_mode3 = pty.screen().len();
    pty.send(b"jjjjj\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_mode3..].contains("Restore chat only")
        }),
        "expected Turn 1 mode picker; tail={:?}",
        &pty.screen()[before_mode3..]
    );
    let before_chat_only = pty.screen().len();
    pty.send(b"jj\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let tail = &pty.screen()[before_chat_only..];
            tail.contains("Rewound chat") && tail.contains("Apply staged edits")
        }),
        "expected chat-only rewind with prefilled Turn 1 prompt; tail={:?}",
        &pty.screen()[before_chat_only..]
    );
    assert!(repo.path().join("notes").join("extra.txt").is_file());

    // Submit the prefilled prompt directly by pressing Enter.
    let before_t3 = pty.screen().len();
    pty.send(b"\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_t3..].contains("Replayed after chat-only rewind.")
                && read_session_jsonl(home.path())
                    .is_some_and(|raw| raw.contains("Replayed after chat-only rewind."))
        }),
        "expected Turn 3 reply from prefilled prompt; tail={:?}",
        &pty.screen()[before_t3..]
    );

    pty.exit();

    let captured = api_server.join().unwrap();
    assert_eq!(captured.len(), 6);

    let req5_msgs = captured[4]["messages"].to_string();
    assert!(req5_msgs.contains("Apply staged edits"), "req5={req5_msgs}");
    assert!(
        req5_msgs.contains("c1"),
        "expected Step 1 tool call in req5={req5_msgs}"
    );
    assert!(
        !req5_msgs.contains("c3") && !req5_msgs.contains("All edits applied."),
        "Step 3 should be rewound out of req5={req5_msgs}"
    );
    assert!(
        !req5_msgs.contains("Conversation history was rewound")
            && !req5_msgs.contains("Workspace files were restored"),
        "ChatAndCode rewind should not inject divergence prompt: {req5_msgs}"
    );

    let req6_msgs = captured[5]["messages"].to_string();
    assert!(
        req6_msgs.contains("Conversation history was rewound"),
        "expected chat-only rewind prompt in req6={req6_msgs}"
    );
    assert!(req6_msgs.contains("Apply staged edits"), "req6={req6_msgs}");

    // Verify checkpoints survive `jarvix resume`.
    let mut resumed = PtySession::spawn_with_args(
        repo.path(),
        home.path(),
        &unused_catalog,
        None,
        None,
        &["resume"],
    );
    assert!(
        wait_until(Duration::from_secs(10), || {
            resumed
                .screen()
                .contains("Replayed after chat-only rewind.")
        }),
        "expected resumed session transcript; screen={:?}",
        resumed.screen()
    );
    let before_resumed_rew = resumed.screen().len();
    resumed.send(b"/rewind\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let tail = &resumed.screen()[before_resumed_rew..];
            tail.contains("Rewind") && tail.contains("[backup]") && tail.contains("[step]")
        }),
        "expected checkpoints to survive resume; tail={:?}",
        &resumed.screen()[before_resumed_rew..]
    );
    resumed.exit();
}

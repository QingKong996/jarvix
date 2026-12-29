mod common;

use std::{fs, io::Write, net::TcpListener, path::Path, thread, time::Duration};

use common::{PtySession, accept_request, sse_reply, sse_reply_with_usage, wait_until};
use serde_json::Value;

fn read_only_session_file(home: &Path) -> Option<String> {
    let dir = home.join("sessions");
    let entry = fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))?;
    fs::read_to_string(entry.path()).ok()
}

#[test]
fn cli_e2e_tui_manual_compact_persists_checkpoint_and_resumes_cleanly() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();
    fs::write(
        repo.path().join("AGENTS.md"),
        "Always preserve cookie auth.\n",
    )
    .unwrap();

    let api_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let api_server = thread::spawn(move || {
        let replies = [
            sse_reply_with_usage("Cookies noted.", 4_200, 300),
            sse_reply_with_usage("Tests added.", 5_700, 300),
            sse_reply("Handoff: preserve cookies and tests are added."),
            sse_reply_with_usage("Continuing cleanly.", 1_100, 100),
        ];
        let mut captured = Vec::with_capacity(replies.len());
        for sse in replies {
            let (mut stream, raw) = accept_request(&api_listener);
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
api_key = "sk-compact-e2e"

[providers.mock.models."mock-1"]
name = "Mock One"
context_window = 10000
max_output_tokens = 2000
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

    pty.send(b"First goal: keep cookies\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let text = pty.screen();
            text.contains("Cookies noted.") && text.contains("45%")
        }),
        "expected Turn 1 reply and 45% context badge; screen={:?}",
        pty.screen()
    );

    let before_t2 = pty.screen().len();
    pty.send(b"Second step: add tests\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            let tail = &pty.screen()[before_t2..];
            tail.contains("Tests added.") && tail.contains("60")
        }),
        "expected Turn 2 reply and 60% context badge; tail={:?}",
        &pty.screen()[before_t2..]
    );

    let before_compact = pty.screen().len();
    pty.send(b"/compact preserve cookie constraint\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_compact..].contains("Compacted context")
                && read_only_session_file(home.path())
                    .map(|raw| raw.contains("\"role\":\"replace\""))
                    .unwrap_or(false)
        }),
        "expected /compact notice and JSONL checkpoint; tail={:?}",
        &pty.screen()[before_compact..]
    );

    let before_t3 = pty.screen().len();
    pty.send(b"Continue now\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen()[before_t3..].contains("Continuing cleanly.")
                && read_only_session_file(home.path())
                    .is_some_and(|raw| raw.contains("Continuing cleanly."))
        }),
        "expected Turn 3 reply after compaction; tail={:?}",
        &pty.screen()[before_t3..]
    );

    pty.exit();

    let captured = api_server.join().unwrap();
    assert_eq!(captured.len(), 4);

    let summary_req = &captured[2];
    assert!(
        summary_req.get("tools").is_none()
            || summary_req["tools"].as_array().is_some_and(Vec::is_empty),
        "summary request should not attach tools: {summary_req}"
    );
    let summary_str = summary_req["messages"].to_string();
    assert!(summary_str.contains("preserve cookie constraint"));
    assert!(summary_str.contains("First goal: keep cookies"));

    let followup_str = captured[3]["messages"].to_string();
    assert!(
        followup_str.contains("Always preserve cookie auth."),
        "AGENTS.md snapshot missing after compaction: {followup_str}"
    );
    assert!(
        followup_str.contains("<compaction_summary>")
            && followup_str.contains("Handoff: preserve cookies and tests are added."),
        "compaction summary missing on follow-up turn: {followup_str}"
    );
    assert!(
        followup_str.contains("Second step: add tests"),
        "retained recent turn missing on follow-up turn: {followup_str}"
    );
    assert!(followup_str.contains("Continue now"));

    let raw_jsonl = read_only_session_file(home.path()).unwrap();
    assert!(raw_jsonl.contains("First goal: keep cookies"));
    assert!(raw_jsonl.contains("\"role\":\"replace\""));
    assert!(raw_jsonl.contains("<compaction_summary>"));
    assert!(raw_jsonl.contains("Continue now"));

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
            let text = resumed.screen();
            text.contains("Earlier context compacted")
                && text.contains("Continue now")
                && text.contains("Continuing cleanly.")
        }),
        "expected resumed session to restore compaction divider and post-compaction turns; screen={:?}",
        resumed.screen()
    );
    resumed.exit();
}

fn sse_exec_command_call(call_id: &str, command: &str, working_dir: &str) -> String {
    let args = serde_json::json!({
        "command": command,
        "working_dir": working_dir,
        "timeout_ms": 10_000,
    })
    .to_string();
    let args_escaped = serde_json::to_string(&args).unwrap();
    let id_escaped = serde_json::to_string(call_id).unwrap();
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":{id_escaped},\"type\":\"function\",\"function\":{{\"name\":\"exec_command\",\"arguments\":{args_escaped}}}}}]}}}}]}}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
         data: [DONE]\n\n"
    )
}

#[test]
fn cli_e2e_tui_auto_compaction_prunes_and_summarizes_mid_tool_loop_preserving_direction() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();
    fs::write(
        repo.path().join("AGENTS.md"),
        "Preserve JWT migration constraints.\n",
    )
    .unwrap();

    for idx in 1..=5 {
        let body = format!("log{idx}: {}\n", "alpha-beta ".repeat(430));
        fs::write(repo.path().join(format!("log{idx}.txt")), body).unwrap();
    }
    fs::write(
        repo.path().join("log6.txt"),
        format!("log6: {}\n", "gamma-delta ".repeat(1_500)),
    )
    .unwrap();

    let read_cmd = |idx: usize| {
        if cfg!(windows) {
            format!("Get-Content -Raw log{idx}.txt")
        } else {
            format!("cat log{idx}.txt")
        }
    };

    let working_dir = repo.path().to_string_lossy().into_owned();
    let api_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let api_server = thread::spawn(move || {
        let mut captured = Vec::new();
        let mut turn2_tool_step = 0usize;
        let mut saw_summary = false;
        let mut turn1_done = false;
        loop {
            let (mut stream, raw) = accept_request(&api_listener);
            let (_, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
            let payload: Value = serde_json::from_str(body).unwrap();
            let is_summary = payload.get("tools").is_none()
                || payload["tools"].as_array().is_some_and(Vec::is_empty);

            let (sse, done) = if !turn1_done {
                turn1_done = true;
                (sse_reply("Noted JWT goal."), false)
            } else if is_summary {
                saw_summary = true;
                (
                    sse_reply("Handoff: migrating auth to JWT and inspected logs 1 through 5."),
                    false,
                )
            } else if turn2_tool_step < 6 {
                turn2_tool_step += 1;
                (
                    sse_exec_command_call(
                        &format!("call_{turn2_tool_step}"),
                        &read_cmd(turn2_tool_step),
                        &working_dir,
                    ),
                    false,
                )
            } else {
                (sse_reply("Log inspection complete."), true)
            };

            captured.push(payload);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            if done {
                break;
            }
        }
        assert!(saw_summary, "expected mid-turn summary request");
        captured
    });

    fs::write(
        home.path().join("config.toml"),
        format!(
            r#"
model = "mock::mock-auto"
permission_mode = "full-access"

[providers.mock]
name = "Mock"
protocol = "openai"
base_url = "http://{api_addr}/v1"
api_key = "sk-auto-e2e"

[providers.mock.models."mock-auto"]
name = "Mock Auto"
context_window = 10000
max_output_tokens = 2000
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

    pty.send(b"Overall goal: migrate auth to JWT\r");
    assert!(
        wait_until(Duration::from_secs(10), || {
            pty.screen().contains("Noted JWT goal.")
        }),
        "expected Turn 1 reply; screen={:?}",
        pty.screen()
    );

    let before_t2 = pty.screen().len();
    pty.send(b"Inspect generated logs\r");
    assert!(
        wait_until(Duration::from_secs(25), || {
            pty.screen()[before_t2..].contains("Log inspection complete.")
        }),
        "expected Turn 2 tool loop to auto-compact and complete; tail={:?}",
        &pty.screen()[before_t2..]
    );
    assert!(
        wait_until(Duration::from_secs(5), || {
            pty.viewport().contains("Compacted context")
                || pty.screen()[before_t2..].contains("Compacted context")
        }),
        "expected Stage 2 summary notice in TUI; viewport={:?}",
        pty.viewport()
    );

    pty.exit();

    let captured = api_server.join().unwrap();
    let pruned_idx = captured.iter().position(|req| {
        req["messages"]
            .to_string()
            .contains("[omitted earlier exec_command output")
    });
    let summary_idx = captured.iter().position(|req| {
        req.get("tools").is_none() || req["tools"].as_array().is_some_and(Vec::is_empty)
    });
    assert!(
        pruned_idx.is_some() && summary_idx.is_some() && pruned_idx < summary_idx,
        "expected Stage 1 pruned placeholder on wire before Stage 2 summary (pruned={pruned_idx:?}, summary={summary_idx:?})"
    );

    let final_req = captured.last().unwrap();
    let final_msgs = final_req["messages"].to_string();
    assert!(
        final_msgs.contains("Preserve JWT migration constraints."),
        "AGENTS.md missing after mid-turn auto-compaction: {final_msgs}"
    );
    assert!(
        final_msgs.contains("<compaction_summary>")
            && final_msgs.contains("migrating auth to JWT and inspected logs 1 through 5"),
        "summary missing on post-compaction tool step: {final_msgs}"
    );
    assert!(
        final_msgs.contains("Overall goal: migrate auth to JWT"),
        "overall user direction missing on post-compaction tool step: {final_msgs}"
    );
    assert!(
        final_msgs.contains("Inspect generated logs"),
        "current turn user prompt missing on post-compaction tool step: {final_msgs}"
    );

    let raw_jsonl = read_only_session_file(home.path()).unwrap();
    assert!(raw_jsonl.contains("Overall goal: migrate auth to JWT"));
    assert!(raw_jsonl.contains("\"role\":\"replace\""));
    assert!(raw_jsonl.contains("<compaction_summary>"));
}

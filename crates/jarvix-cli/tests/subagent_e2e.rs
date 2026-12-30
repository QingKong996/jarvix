mod common;

use std::{
    fs,
    io::{ErrorKind, Write},
    net::TcpListener,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use common::{read_http_request, sse_reply, sse_tool_call};
use serde_json::{Value, json};

#[test]
fn cli_delegates_with_workspace_instructions_and_waits_for_the_worker_result() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("AGENTS.md"), "PROJECT_RULE_731").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    fs::write(
        home.path().join("config.toml"),
        format!(
            r#"
[providers.mock]
protocol = "openai"
base_url = "http://{address}/v1"
api_key = "test-key"
[providers.mock.models.test]
context_window = 64000
"#
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_jarvix"))
        .current_dir(workspace.path())
        .env("JARVIX_HOME", home.path())
        .env("AGENTS_HOME", home.path().join("agents"))
        .env(
            "JARVIX_MODELS_DEV_URL",
            format!("http://{address}/models-dev.json"),
        )
        .args(["--model", "mock::test", "Delegate a review"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(25);
    let mut workers = Vec::new();
    let mut summaries = 0;
    let mut delegated = false;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!("CLI timed out: {}", String::from_utf8_lossy(&output.stderr));
        }
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
            Err(error) => panic!("accept failed: {error}"),
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let raw = read_http_request(&mut stream);
        if raw.is_empty() {
            continue;
        }
        if raw.starts_with("GET ") {
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
            continue;
        }
        let request: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        let messages = request["messages"].as_array().unwrap();
        if let Some(tools) = request["tools"].as_array() {
            assert!(
                tools
                    .iter()
                    .all(|tool| tool["function"]["name"] != "ask_user")
            );
        }
        let reply = if raw.contains("single-line title") {
            sse_reply("Delegate a review")
        } else if !delegated {
            delegated = true;
            sse_tool_call(
                "call_worker",
                "spawn_subagent",
                json!({"task": "Inspect the project", "name": "reader", "model": "mock::test"}),
            )
        } else if messages.iter().any(|m| {
            m["role"] == "system"
                && m["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("You are subagent"))
        }) {
            workers.push(request);
            sse_reply("worker-result-731")
        } else if messages
            .iter()
            .any(|m| m["role"] == "user" && m["content"].to_string().contains("worker-result-731"))
        {
            summaries += 1;
            sse_reply("review-complete-731")
        } else {
            sse_reply("delegation started")
        };
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(workers.len(), 1);
    let worker = &workers[0];
    let messages = worker["messages"].to_string();
    assert_eq!(messages.matches("PROJECT_RULE_731").count(), 1);
    assert!(messages.contains("Inspect the project"));
    let names: Vec<_> = worker["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"apply_patch"));
    assert!(names.contains(&"send_message"));
    assert!(names.contains(&"spawn_subagent"));
    assert!(names.contains(&"list_agent_models"));
    assert!(names.contains(&"kill_subagent"));
    assert!(names.contains(&"wait_subagent"));
    assert_eq!(summaries, 1);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.matches("review-complete-731").count(), 1, "{stdout}");
}

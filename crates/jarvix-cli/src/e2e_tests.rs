use std::{
    env,
    future::pending,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use genai::{
    ServiceTarget,
    resolver::{AuthData, Endpoint},
};
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, TurnEventKind, TurnExitReason, TurnRequest};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use serde_json::{Value, json};
use termina::event::KeyCode;
use tokio::sync::Notify;

use crate::{
    apply_patch::{APPLY_PATCH_TOOL, ApplyPatchTool},
    run_prompt_with_io,
    shell::{EXEC_COMMAND_TOOL, ShellRuntime, WRITE_STDIN_TOOL},
    tui::{state::Chat, view},
};

fn spawn_sse_server(
    responses: Vec<String>,
) -> (Endpoint, thread::JoinHandle<io::Result<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let handle = thread::spawn(move || {
        let mut requests = Vec::with_capacity(responses.len());
        for response in responses {
            requests.push(serve_sse(&listener, &response)?);
        }
        Ok(requests)
    });
    (endpoint, handle)
}

fn serve_sse(listener: &TcpListener, response: &str) -> io::Result<Value> {
    let (mut socket, _) = listener.accept()?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(&mut socket);
    let mut content_length = 0;
    for line in (&mut reader).lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().expect("valid content length");
        }
    }
    let mut request = vec![0; content_length];
    reader.read_exact(&mut request)?;

    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len(),
    )?;
    Ok(serde_json::from_slice(&request).expect("valid request JSON"))
}

fn sse_tool_call(reasoning: Option<&str>, call_id: &str, name: &str, args: &Value) -> String {
    let mut out = String::new();
    if let Some(thinking) = reasoning {
        let chunk = json!({
            "choices": [{"delta": {"reasoning_content": thinking}}]
        });
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    let call_chunk = json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string()
                    }
                }]
            }
        }]
    });
    out.push_str(&format!("data: {call_chunk}\n\n"));
    out.push_str("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n");
    out.push_str("data: [DONE]\n\n");
    out
}

fn sse_text(reasoning: Option<&str>, content: &str) -> String {
    let mut out = String::new();
    if let Some(thinking) = reasoning {
        let chunk = json!({
            "choices": [{"delta": {"reasoning_content": thinking}}]
        });
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    let text_chunk = json!({
        "choices": [{"delta": {"content": content}}]
    });
    out.push_str(&format!("data: {text_chunk}\n\n"));
    out.push_str("data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n");
    out.push_str("data: [DONE]\n\n");
    out
}

fn build_core(endpoint: Endpoint) -> Core {
    let client = genai::Client::builder()
        .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test-key"))))
        .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
            target.endpoint = endpoint.clone();
            Ok(target)
        })
        .build()
        .unwrap();
    let shell = ShellRuntime::new();
    Core::new(GenaiAdapter::from(client))
        .with_system(shell.system_prompt())
        .with_tools(shell.tools())
        .with_tool(ApplyPatchTool::from_current_dir())
}

fn buffer_rows(buffer: &Buffer) -> Vec<String> {
    (buffer.area.top()..buffer.area.bottom())
        .map(|y| {
            (buffer.area.left()..buffer.area.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect()
        })
        .collect()
}

#[derive(Clone, Default)]
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

impl SharedBuffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn e2e_tui_runs_real_pty_background_session_and_multi_turn_history() {
    let cwd = env::current_dir().unwrap().display().to_string();
    #[cfg(windows)]
    let interactive_cmd = "$v = Read-Host 'token'; Write-Output \"got:$v\"";
    #[cfg(not(windows))]
    let interactive_cmd = "printf 'token: '; read v; echo \"got:$v\"";

    let responses = vec![
        sse_tool_call(
            Some("Start interactive command"),
            "call_exec",
            EXEC_COMMAND_TOOL,
            &json!({
                "command": interactive_cmd,
                "working_dir": cwd,
                "timeout_ms": 1200
            }),
        ),
        sse_tool_call(
            None,
            "call_stdin",
            WRITE_STDIN_TOOL,
            &json!({
                "session_id": 1,
                "input": "e2e_token\n",
                "timeout_ms": 10_000
            }),
        ),
        sse_text(None, "Confirmed e2e_token"),
        sse_text(None, "All done"),
    ];
    let (endpoint, server) = spawn_sse_server(responses);
    let core = build_core(endpoint);
    let mut events = core.subscribe();
    let mut chat = Chat::new("deepseek::deepseek-chat".into());
    let mut terminal = Terminal::new(TestBackend::new(84, 38)).unwrap();

    // Turn 1 via real TUI input -> real HTTP -> real PTY -> real TUI render.
    chat.view.paste("Run interactive");
    chat.handle_key(KeyCode::Enter.into(), &core);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .unwrap()
            .unwrap();
        let exited = matches!(event.kind, TurnEventKind::Exited(_));
        chat.handle_turn_event(event);
        terminal
            .draw(|frame| view::render(frame, &mut chat, Duration::from_millis(16)))
            .unwrap();
        if exited {
            break;
        }
    }
    assert!(chat.activity().is_none());

    // Turn 2 verifies full multi-turn history round-trip over HTTP.
    chat.view.paste("Second turn");
    chat.handle_key(KeyCode::Enter.into(), &core);
    loop {
        let event = tokio::time::timeout(Duration::from_secs(15), events.recv())
            .await
            .unwrap()
            .unwrap();
        let exited = matches!(event.kind, TurnEventKind::Exited(_));
        chat.handle_turn_event(event);
        terminal
            .draw(|frame| view::render(frame, &mut chat, Duration::from_millis(16)))
            .unwrap();
        if exited {
            break;
        }
    }

    let rows = buffer_rows(terminal.backend().buffer());
    let screen = rows.join("\n");
    let find_line = |needle: &str| {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("expected TUI to contain {needle:?}, screen:\n{screen}"))
    };
    let prompt1_y = find_line("Run interactive");
    let thinking_y = find_line("Start interactive command");
    let exec_card_y = find_line("╭─ $ shell");
    let stdin_card_y = find_line("┌─ ↪ session #1");
    let reply1_y = find_line("Confirmed e2e_token");
    let prompt2_y = find_line("Second turn");
    let reply2_y = find_line("All done");
    assert!(prompt1_y < thinking_y);
    assert!(thinking_y < exec_card_y);
    assert!(exec_card_y < stdin_card_y);
    assert!(stdin_card_y < reply1_y);
    assert!(reply1_y < prompt2_y);
    assert!(prompt2_y < reply2_y);
    assert!(rows[exec_card_y].contains("running · session 1"));
    assert!(rows[stdin_card_y].contains("exit 0"));
    assert!(screen.contains("got:e2e_token"));

    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 4);

    // Request 1 carries system prompt with environment info and both tools with required params.
    let system_msg = requests[0]["messages"][0]["content"].as_str().unwrap();
    assert_eq!(requests[0]["messages"][0]["role"], "system");
    assert!(system_msg.contains(&format!("OS: {}", env::consts::OS)));
    assert!(system_msg.contains("Initial working directory:"));
    let tools = requests[0]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert_eq!(tools[0]["function"]["name"], EXEC_COMMAND_TOOL);
    assert_eq!(
        tools[0]["function"]["parameters"]["required"],
        json!(["command", "working_dir", "timeout_ms"]),
    );
    assert_eq!(tools[1]["function"]["name"], WRITE_STDIN_TOOL);
    assert_eq!(
        tools[1]["function"]["parameters"]["required"],
        json!(["session_id", "input", "timeout_ms"]),
    );
    assert_eq!(tools[2]["function"]["name"], APPLY_PATCH_TOOL);
    assert_eq!(
        tools[2]["function"]["parameters"]["required"],
        json!(["input"]),
    );

    // Request 2 carries background session handle from PTY.
    let tool1 = requests[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(tool1["role"], "tool");
    assert_eq!(tool1["tool_call_id"], "call_exec");
    let tool1_content = tool1["content"].as_str().unwrap();
    assert!(tool1_content.contains("status: running"));
    assert!(tool1_content.contains("session_id: 1"));

    // Request 3 carries interactive PTY output and exit code 0.
    let tool2 = requests[2]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(tool2["role"], "tool");
    assert_eq!(tool2["tool_call_id"], "call_stdin");
    let tool2_content = tool2["content"].as_str().unwrap();
    assert!(tool2_content.contains("exit_code: 0"));
    assert!(tool2_content.contains("got:e2e_token"));

    // Request 4 carries the full Turn 1 transcript including tool calls/results + Turn 2 prompt.
    let roles: Vec<&str> = requests[3]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|msg| msg["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        vec![
            "system",
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "assistant",
            "user",
        ],
    );
}

#[tokio::test]
async fn e2e_single_shot_cli_streams_tool_output_to_stdout_and_thinking_to_stderr() {
    let cwd = env::current_dir().unwrap().display().to_string();
    let responses = vec![
        sse_tool_call(
            Some("Checking shell output"),
            "call_1",
            EXEC_COMMAND_TOOL,
            &json!({
                "command": "echo cli_e2e_marker",
                "working_dir": cwd,
                "timeout_ms": 10_000
            }),
        ),
        sse_text(None, "Command succeeded"),
    ];
    let (endpoint, server) = spawn_sse_server(responses);
    let core = build_core(endpoint);

    let stdout = SharedBuffer::default();
    let stderr = SharedBuffer::default();
    let reason = run_prompt_with_io(
        &core,
        TurnRequest {
            model: "deepseek::deepseek-chat".into(),
            prompt: "Run echo".into(),
        },
        stdout.clone(),
        stderr.clone(),
        false,
        pending(),
    )
    .await
    .unwrap();

    assert_eq!(reason, TurnExitReason::Completed);
    let out = stdout.text();
    let err = stderr.text();
    assert!(err.contains("Checking shell output"), "stderr: {err:?}");
    assert!(!err.contains("cli_e2e_marker"), "stderr: {err:?}");
    assert!(out.contains("$ echo cli_e2e_marker"), "stdout: {out:?}");
    assert!(out.contains("cli_e2e_marker"), "stdout: {out:?}");
    assert!(out.contains("[exit 0]"), "stdout: {out:?}");
    assert!(out.contains("Command succeeded"), "stdout: {out:?}");

    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 2);
    let tool_msg = requests[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(tool_msg["role"], "tool");
    assert!(
        tool_msg["content"]
            .as_str()
            .unwrap()
            .contains("cli_e2e_marker")
    );
}

#[tokio::test]
async fn e2e_single_shot_cli_cancels_in_flight_command_on_interrupt() {
    let cwd = env::current_dir().unwrap().display().to_string();
    #[cfg(windows)]
    let sleep_cmd = "Start-Sleep -Seconds 30";
    #[cfg(not(windows))]
    let sleep_cmd = "sleep 30";

    let responses = vec![sse_tool_call(
        None,
        "call_sleep",
        EXEC_COMMAND_TOOL,
        &json!({
            "command": sleep_cmd,
            "working_dir": cwd,
            "timeout_ms": 30_000
        }),
    )];
    let (endpoint, server) = spawn_sse_server(responses);
    let core = build_core(endpoint);
    let mut watcher = core.subscribe();
    let trigger = Arc::new(Notify::new());
    let trigger_clone = Arc::clone(&trigger);

    tokio::spawn(async move {
        while let Ok(event) = watcher.recv().await {
            if matches!(event.kind, TurnEventKind::ToolCallStarted { .. }) {
                trigger_clone.notify_one();
                break;
            }
        }
    });

    let started = Instant::now();
    let stdout = SharedBuffer::default();
    let stderr = SharedBuffer::default();
    let reason = run_prompt_with_io(
        &core,
        TurnRequest {
            model: "deepseek::deepseek-chat".into(),
            prompt: "Sleep".into(),
        },
        stdout.clone(),
        stderr.clone(),
        false,
        async move {
            trigger.notified().await;
            Ok(())
        },
    )
    .await
    .unwrap();

    assert_eq!(reason, TurnExitReason::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "interrupt should cancel in-flight PTY command promptly",
    );
    assert!(stdout.text().contains("$ "));
    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn e2e_single_shot_cli_applies_patch_and_reports_summary() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("note.txt");
    std::fs::write(&target, "before\n").unwrap();

    let patch = format!(
        "*** Begin Patch\n*** Update File: {}\n@@\n-before\n+after\n*** End Patch",
        target.display()
    );
    let responses = vec![
        sse_tool_call(
            None,
            "call_patch",
            APPLY_PATCH_TOOL,
            &json!({ "input": patch }),
        ),
        sse_text(None, "Updated note.txt"),
    ];
    let (endpoint, server) = spawn_sse_server(responses);
    let core = build_core(endpoint);

    let stdout = SharedBuffer::default();
    let stderr = SharedBuffer::default();
    let reason = run_prompt_with_io(
        &core,
        TurnRequest {
            model: "deepseek::deepseek-chat".into(),
            prompt: "Update note".into(),
        },
        stdout.clone(),
        stderr.clone(),
        false,
        pending(),
    )
    .await
    .unwrap();

    assert_eq!(reason, TurnExitReason::Completed);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "after\n");
    let out = stdout.text();
    assert!(out.contains("± apply_patch"), "stdout: {out:?}");
    assert!(
        out.contains(&format!("M {}", target.display())),
        "stdout: {out:?}"
    );
    assert!(out.contains("[1 file]"), "stdout: {out:?}");
    assert!(out.contains("Updated note.txt"), "stdout: {out:?}");

    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 2);
    let tool_msg = requests[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(tool_msg["role"], "tool");
    assert_eq!(tool_msg["tool_call_id"], "call_patch");
    assert!(
        tool_msg["content"]
            .as_str()
            .unwrap()
            .contains("Success. Updated the following files:")
    );
}

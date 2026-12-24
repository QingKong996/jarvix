mod agents_tests;
mod skills_tests;

use std::{
    env,
    future::pending,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use clap::Parser;
use genai::{
    ServiceTarget,
    resolver::{AuthData, Endpoint},
};
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, SystemMessage, TURN_CANCELLED_NOTICE,
    TextContent, TurnEventKind, TurnExitReason, TurnRequest, UserMessage,
};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use serde_json::{Value, json};
use termina::event::KeyCode;
use tokio::sync::Notify;

use crate::{
    Args, Command,
    tui::{
        state::{Chat, KeyAction, short_id},
        view,
    },
};
use jarvix_runtime::{
    agents::{AgentsDirs, AgentsTracker},
    apply_patch::APPLY_PATCH_TOOL,
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
    skills::{SkillsDirs, SkillsTracker},
    workspace_tools,
};

fn spawn_sse_server(
    responses: Vec<String>,
) -> (Endpoint, thread::JoinHandle<io::Result<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::from_owned(format!("http://{}/", listener.local_addr().unwrap()));
    let handle = thread::spawn(move || {
        let mut requests = Vec::with_capacity(responses.len());
        while let Some(response) = responses.get(requests.len()) {
            if let Some(request) = serve_sse(&listener, response)? {
                requests.push(request);
            }
        }
        Ok(requests)
    });
    (endpoint, handle)
}

fn serve_sse(listener: &TcpListener, response: &str) -> io::Result<Option<Value>> {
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
    let request: Value = serde_json::from_slice(&request).expect("valid request JSON");
    let title = request["messages"][0]["content"]
        .to_string()
        .contains("single-line title");
    let title_reply = sse_text(None, "Session title");
    let response = if title { &title_reply } else { response };

    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len(),
    )?;
    Ok((!title).then_some(request))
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

fn build_core(endpoint: Endpoint, cwd: &Path) -> Core {
    let client = genai::Client::builder()
        .with_auth_resolver_fn(|_| Ok(Some(AuthData::from_single("test-key"))))
        .with_service_target_resolver_fn(move |mut target: ServiceTarget| {
            target.endpoint = endpoint.clone();
            Ok(target)
        })
        .build()
        .unwrap();
    let environment = workspace_tools(cwd);
    Core::new(GenaiAdapter::from(client))
        .with_system(environment.system_prompt)
        .with_tools(environment.tools)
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_prompt_with_io(
    core: Arc<Core>,
    request: TurnRequest,
    agents: AgentsTracker,
    skills: SkillsTracker,
    stdout: impl io::Write,
    stderr: impl io::Write,
    shared_terminal: bool,
    interrupt: impl std::future::Future<Output = io::Result<()>>,
) -> Result<TurnExitReason, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    let store = SessionStore::new(path.join("sessions"), path.join("archive"));
    let session = Arc::new(store.create(path, &request.model));
    let workspace = jarvix_runtime::Workspace::new(
        store,
        path.to_owned(),
        session,
        agents,
        skills,
        ModelManager::load(path, ConfigPaths::default()),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            path.to_owned(),
            path.join("checkpoints"),
        ))),
    );
    let client = jarvix_transport::Client::connect(jarvix_runtime::Runtime::new(core, workspace));
    let events = client.subscribe();
    client.send_message(request.prompt, request.content, None)?;
    crate::render_prompt(&client, events, stdout, stderr, shared_terminal, interrupt).await
}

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
    let cwd = env::current_dir().unwrap();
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
    let core = build_core(endpoint, &cwd);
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

    let collapsed_screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        collapsed_screen.contains("▸ Worked for ") && collapsed_screen.contains("2 tool calls"),
        "expected completed turn to auto-collapse, screen:\n{collapsed_screen}"
    );
    assert!(collapsed_screen.contains("Confirmed e2e_token"));
    assert!(collapsed_screen.contains("All done"));
    assert!(!collapsed_screen.contains("Start interactive command"));

    chat.handle_key(
        termina::event::KeyEvent::new(KeyCode::Char('o'), termina::event::Modifiers::CONTROL),
        &core,
    );
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::from_millis(16)))
        .unwrap();

    let rows = buffer_rows(terminal.backend().buffer());
    let screen = rows.join("\n");
    let find_line = |needle: &str| {
        rows.iter()
            .position(|row| row.contains(needle))
            .unwrap_or_else(|| panic!("expected TUI to contain {needle:?}, screen:\n{screen}"))
    };
    let prompt1_y = find_line("Run interactive");
    let thinking_y = find_line("Start interactive command");
    let exec_card_y = find_line("╭─ ▾ $ shell ─");
    let stdin_card_y = find_line("╭─ ▾ $ shell #1");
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
    assert!(screen.contains("stdin › e2e_token"));
    assert!(screen.contains("got:e2e_token"));

    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 4);

    // The text-only model omits view_image.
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
    let isolated = tempfile::tempdir().unwrap();
    let core = Arc::new(build_core(endpoint, isolated.path()));
    let agents = AgentsTracker::new(isolated.path().to_path_buf(), AgentsDirs::default());
    let skills = SkillsTracker::new(isolated.path().to_path_buf(), SkillsDirs::default());
    let stdout = SharedBuffer::default();
    let stderr = SharedBuffer::default();
    let reason = run_prompt_with_io(
        core.clone(),
        TurnRequest::new("deepseek::deepseek-chat", "Run echo"),
        agents,
        skills,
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
    let isolated = tempfile::tempdir().unwrap();
    let core = Arc::new(build_core(endpoint, isolated.path()));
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

    let agents = AgentsTracker::new(isolated.path().to_path_buf(), AgentsDirs::default());
    let skills = SkillsTracker::new(isolated.path().to_path_buf(), SkillsDirs::default());
    let started = Instant::now();
    let stdout = SharedBuffer::default();
    let stderr = SharedBuffer::default();
    let reason = run_prompt_with_io(
        core.clone(),
        TurnRequest::new("deepseek::deepseek-chat", "Sleep"),
        agents,
        skills,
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
    assert_eq!(
        core.history(),
        vec![
            Message::User(UserMessage::text("Sleep")),
            Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
        ],
    );
    let store = SessionStore::new(
        isolated.path().join("sessions"),
        isolated.path().join("archive"),
    );
    let session = store.create(isolated.path(), "deepseek::deepseek-chat");
    session.append(&core.history()).unwrap();
    let resumed = store.open(session.id()).unwrap().messages();
    assert_eq!(resumed, core.history());
    let mut restored_chat = Chat::from_history("deepseek::deepseek-chat".into(), &resumed);
    let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut restored_chat, Duration::ZERO))
        .unwrap();
    let screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        screen.contains("Sleep") && screen.contains("· Cancelled"),
        "expected cancelled turn to persist and restore cleanly:\n{screen}"
    );
    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 1);
}

#[tokio::test]
async fn e2e_single_shot_cli_applies_patch_and_reports_summary() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("note.txt");
    std::fs::write(&target, "before\n").unwrap();

    let patch = "*** Begin Patch\n*** Update File: note.txt\n@@\n-before\n+after\n*** End Patch";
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
    let core = Arc::new(build_core(endpoint, dir.path()));

    let agents = AgentsTracker::new(dir.path().to_path_buf(), AgentsDirs::default());
    let skills = SkillsTracker::new(dir.path().to_path_buf(), SkillsDirs::default());
    let stdout = SharedBuffer::default();
    let stderr = SharedBuffer::default();
    let reason = run_prompt_with_io(
        core.clone(),
        TurnRequest::new("deepseek::deepseek-chat", "Update note"),
        agents,
        skills,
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
    assert!(out.contains("M note.txt"), "stdout: {out:?}");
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

#[tokio::test]
async fn e2e_tui_persists_sessions_switches_via_slash_command_and_resumes_over_http() {
    let store_dir = tempfile::tempdir().unwrap();
    let ws_current = tempfile::tempdir().unwrap();
    let ws_other = tempfile::tempdir().unwrap();
    let store = SessionStore::new(
        store_dir.path().to_path_buf(),
        store_dir.path().join("archive"),
    );

    let session_a = store.create(ws_current.path(), "deepseek::deepseek-chat");
    let session_a_id = session_a.id().to_owned();
    session_a
        .append(&[
            Message::User(UserMessage::text("session A turn 1")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "A1 reply".into(),
                })],
            }),
        ])
        .unwrap();

    let session_other = store.create(ws_other.path(), "deepseek::deepseek-chat");
    session_other
        .push(Message::User(UserMessage::text("other workspace prompt")))
        .unwrap();

    thread::sleep(Duration::from_millis(20));

    let (endpoint, server) = spawn_sse_server(vec![
        sse_text(Some("thinking B"), "B1 reply"),
        sse_text(None, "A2 reply"),
    ]);
    let session_b = Arc::new(store.create(ws_current.path(), "deepseek::deepseek-chat"));
    let session_b_id = session_b.id().to_owned();
    let core = build_core(endpoint, ws_current.path()).with_session(Arc::clone(&session_b));
    let mut events = core.subscribe();
    let checkpoints_dir = tempfile::tempdir().unwrap();
    let runtime = jarvix_runtime::Workspace::new(
        store.clone(),
        ws_current.path().to_path_buf(),
        session_b,
        AgentsTracker::new(ws_current.path().to_path_buf(), AgentsDirs::default()),
        SkillsTracker::new(ws_current.path().to_path_buf(), SkillsDirs::default()),
        ModelManager::load(ws_current.path(), ConfigPaths::default()),
        std::sync::Arc::new(std::sync::Mutex::new(CheckpointManager::with_roots(
            ws_current.path().to_path_buf(),
            checkpoints_dir.path().to_path_buf(),
        ))),
    );
    let mut chat = Chat::from_history(
        "deepseek::deepseek-chat".into(),
        &runtime.session.messages(),
    );
    let core = Arc::new(core);
    let mut runtime = crate::tui::Controller::from_workspace(&core, runtime);
    let mut terminal = Terminal::new(TestBackend::new(84, 24)).unwrap();

    chat.view.paste("session B turn 1");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        let exited = matches!(event.kind, TurnEventKind::Exited(_));
        chat.handle_turn_event(event);
        if exited {
            break;
        }
    }

    let b_file = store_dir.path().join(format!("{session_b_id}.jsonl"));
    let b_lines: Vec<String> = std::fs::read_to_string(&b_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(b_lines.len(), 3);

    chat.handle_key(KeyCode::Char('/').into(), &core);
    for _ in 0..9 {
        chat.handle_key(KeyCode::Down.into(), &core);
    }
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let completion_screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        completion_screen.contains("▸ /sessions"),
        "screen:\n{completion_screen}"
    );
    assert!(
        completion_screen.contains("Manage workspace sessions"),
        "screen:\n{completion_screen}"
    );

    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::OpenSessions
    ));
    runtime.open_sessions(&mut chat);
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let picker_screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        picker_screen.contains(short_id(&session_b_id)),
        "screen:\n{picker_screen}"
    );
    assert!(
        picker_screen.contains(short_id(&session_a_id)),
        "screen:\n{picker_screen}"
    );
    assert!(
        !picker_screen.contains("other workspace prompt"),
        "other workspace leaked into picker:\n{picker_screen}"
    );

    chat.handle_key(KeyCode::Down.into(), &core);
    let KeyAction::ResumeSession(chosen_id) = chat.handle_key(KeyCode::Enter.into(), &core) else {
        panic!("expected ResumeSession from picker");
    };
    assert_eq!(chosen_id, session_a_id);
    runtime.resume_session(&mut chat, &chosen_id);

    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let resumed_screen = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        resumed_screen.contains("session A turn 1"),
        "screen:\n{resumed_screen}"
    );
    assert!(
        resumed_screen.contains("A1 reply"),
        "screen:\n{resumed_screen}"
    );
    assert!(
        !resumed_screen.contains("session B turn 1"),
        "screen:\n{resumed_screen}"
    );

    let a_file = store_dir.path().join(format!("{session_a_id}.jsonl"));
    let a_header_before = std::fs::read_to_string(&a_file)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_owned();

    thread::sleep(Duration::from_millis(20));

    chat.view.paste("follow up on A");
    assert!(matches!(
        chat.handle_key(KeyCode::Enter.into(), &core),
        KeyAction::Continue
    ));
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        let exited = matches!(event.kind, TurnEventKind::Exited(_));
        chat.handle_turn_event(event);
        if exited {
            break;
        }
    }

    let a_lines: Vec<String> = std::fs::read_to_string(&a_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(a_lines.len(), 5);
    assert_eq!(a_lines[0], a_header_before);

    chat.handle_key(KeyCode::Char('/').into(), &core);
    for _ in 0..9 {
        chat.handle_key(KeyCode::Down.into(), &core);
    }
    chat.handle_key(KeyCode::Char(' ').into(), &core);
    chat.view.paste(short_id(&session_b_id));
    let KeyAction::ResumeSession(prefix) = chat.handle_key(KeyCode::Enter.into(), &core) else {
        panic!("expected ResumeSession from Space completion + prefix");
    };
    runtime.resume_session(&mut chat, &prefix);
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let back_to_b = buffer_rows(terminal.backend().buffer()).join("\n");
    assert!(
        back_to_b.contains("session B turn 1"),
        "screen:\n{back_to_b}"
    );
    assert!(back_to_b.contains("B1 reply"), "screen:\n{back_to_b}");
    assert!(
        !back_to_b.contains("follow up on A"),
        "screen:\n{back_to_b}"
    );

    let latest_session = store.open_latest_for_workspace(ws_current.path()).unwrap();
    let latest_messages = latest_session.messages();
    assert_eq!(latest_session.id(), session_a_id);
    assert_eq!(latest_messages.len(), 4);

    let requests = server.join().unwrap().unwrap();
    assert_eq!(requests.len(), 2);
    let second_messages = requests[1]["messages"].as_array().unwrap();
    assert!(
        second_messages
            .iter()
            .any(|msg| msg["content"] == "session A turn 1"),
        "expected session A history in followup request: {second_messages:?}",
    );
    assert!(
        second_messages
            .iter()
            .any(|msg| msg["content"] == "follow up on A"),
        "expected followup prompt in request: {second_messages:?}",
    );
    assert!(
        !second_messages
            .iter()
            .any(|msg| msg["content"] == "session B turn 1"),
        "session B history leaked into session A request: {second_messages:?}",
    );
}

#[test]
fn format_tool_header_formats_view_image_path() {
    assert_eq!(
        super::format_tool_header(
            jarvix_transport::view_image::VIEW_IMAGE_TOOL,
            &json!({ "path": "screenshots/ui.png" })
        ),
        "▣ view_image screenshots/ui.png"
    );
}

#[test]
fn parses_prompt_and_resume_cli_arguments() {
    let interactive = Args::try_parse_from(["jarvix"]).unwrap();
    assert!(interactive.command.is_none());
    assert!(interactive.prompt.is_none());
    assert!(interactive.model.is_none());

    let single = Args::try_parse_from(["jarvix", "--model", "m", "hello"]).unwrap();
    assert!(single.command.is_none());
    assert_eq!(single.model.as_deref(), Some("m"));
    assert_eq!(single.prompt.as_deref(), Some("hello"));

    let resume_latest = Args::try_parse_from(["jarvix", "resume"]).unwrap();
    assert!(matches!(
        resume_latest.command,
        Some(Command::Resume { session_id: None })
    ));

    let resume_id = Args::try_parse_from(["jarvix", "--model", "m", "resume", "abc123"]).unwrap();
    assert_eq!(resume_id.model.as_deref(), Some("m"));
    assert!(matches!(
        resume_id.command,
        Some(Command::Resume {
            session_id: Some(ref id),
        }) if id == "abc123"
    ));

    let resume_after =
        Args::try_parse_from(["jarvix", "resume", "abc123", "--model", "m2"]).unwrap();
    assert_eq!(resume_after.model.as_deref(), Some("m2"));
    assert!(matches!(
        resume_after.command,
        Some(Command::Resume {
            session_id: Some(ref id),
        }) if id == "abc123"
    ));

    let literal = Args::try_parse_from(["jarvix", "--", "resume"]).unwrap();
    assert!(literal.command.is_none());
    assert_eq!(literal.prompt.as_deref(), Some("resume"));

    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(499)), 1);
    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(1_499)), 1);
    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(1_500)), 2);
    assert_eq!(crate::rounded_retry_secs(Duration::from_millis(2_500)), 3);
}

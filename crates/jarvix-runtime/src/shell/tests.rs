use std::{
    env,
    io::{self, Write},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::stream;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelEvent, ModelRequest,
    ModelStream, TextContent, ToolCallContent, ToolResultMessage, TurnEventKind, TurnExitReason,
    TurnRequest,
};
use proptest::prelude::*;
use serde_json::json;

use super::{
    EXEC_COMMAND_TOOL, ShellPolicy, ShellRuntime, WRITE_STDIN_TOOL, respond_to_cursor_queries,
    truncate_middle_out,
};

#[test]
fn truncates_middle_of_utf8_output_only_when_over_budget() {
    assert_eq!(truncate_middle_out("short", 10), "short");

    let text = "你好世界abcdefghij你好世界";
    let truncated = truncate_middle_out(text, 12);
    assert!(truncated.starts_with("你好\n... ["));
    assert!(truncated.ends_with("] ...\n世界"));
    // "你好" = 6 bytes, "世界" = 6 bytes, total = 34 bytes -> 22 bytes omitted.
    assert!(truncated.contains("[22 bytes truncated]"));
}

struct RecordingToolAdapter {
    calls: Vec<ToolCallContent>,
    seen: Arc<Mutex<Vec<ModelRequest>>>,
}

impl ModelAdapter for RecordingToolAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let index = {
            let mut seen = self.seen.lock().unwrap();
            let index = seen.len();
            seen.push(request);
            index
        };
        let event = if let Some(call) = self.calls.get(index) {
            ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::ToolCall(call.clone())],
            })
        } else {
            ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "done".into(),
                })],
            })
        };
        Box::pin(stream::iter([Ok(event)]))
    }
}

fn last_tool_result(request: &ModelRequest) -> &ToolResultMessage {
    request
        .messages
        .iter()
        .rev()
        .find_map(|msg| match msg {
            Message::ToolResult(result) => Some(result),
            _ => None,
        })
        .expect("expected a ToolResultMessage in followup request")
}

#[tokio::test]
async fn validates_arguments_and_reports_nonzero_exit_to_model() {
    let workspace = tempfile::tempdir().unwrap();
    let child = workspace.path().join("relative dir");
    std::fs::create_dir(&child).unwrap();
    std::fs::write(child.join("marker.txt"), "failed_marker").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = ShellRuntime::new(workspace.path());
    assert!(runtime.system_prompt().contains(&format!(
        "Initial working directory: {}",
        crate::project::clean_path(workspace.path()).display()
    )));
    #[cfg(windows)]
    let fail_cmd = "Get-Content marker.txt; exit 7";
    #[cfg(not(windows))]
    let fail_cmd = "cat marker.txt; exit 7";

    let core = Core::new(RecordingToolAdapter {
        calls: vec![
            ToolCallContent {
                call_id: "bad-args".into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({"command": "echo hi"}),
            },
            ToolCallContent {
                call_id: "bad-dir".into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({
                    "command": "echo hi",
                    "working_dir": "/definitely/nonexistent/jarvix_dir_99999",
                    "timeout_ms": 1000
                }),
            },
            ToolCallContent {
                call_id: "bad-session".into(),
                name: WRITE_STDIN_TOOL.into(),
                arguments: json!({
                    "session_id": 99,
                    "input": "",
                    "timeout_ms": 1000
                }),
            },
            ToolCallContent {
                call_id: "nonzero".into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({
                    "command": fail_cmd,
                    "working_dir": "relative dir",
                    "timeout_ms": 10_000
                }),
            },
        ],
        seen: Arc::clone(&seen),
    })
    .with_tools(runtime.tools());
    let mut events = core.subscribe();

    let id = core
        .take_turn(TurnRequest::new("test-model", "validate"))
        .unwrap();

    let mut finished = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id != id {
            continue;
        }
        match event.kind {
            TurnEventKind::ToolCallFinished {
                call_id,
                summary,
                is_error,
            } => finished.push((call_id, summary, is_error)),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }

    assert_eq!(
        finished,
        vec![
            ("bad-args".into(), "invalid arguments".into(), true),
            ("bad-dir".into(), "invalid working_dir".into(), true),
            ("bad-session".into(), "unknown session 99".into(), true),
            ("nonzero".into(), "exit 7".into(), true),
        ],
    );

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 5);
    assert!(last_tool_result(&seen[1]).is_error);
    assert!(last_tool_result(&seen[1]).text_body().contains("error:"));
    assert!(last_tool_result(&seen[2]).is_error);
    assert!(
        last_tool_result(&seen[2])
            .text_body()
            .contains("working_dir is not an existing directory")
    );
    assert!(last_tool_result(&seen[3]).is_error);
    assert!(
        last_tool_result(&seen[3])
            .text_body()
            .contains("no active PTY session with session_id 99")
    );

    let nonzero = last_tool_result(&seen[4]);
    assert!(nonzero.is_error);
    let body = nonzero.text_body();
    assert!(body.contains("exit_code: 7"), "got: {body:?}");
    assert!(body.contains("failed_marker"), "got: {body:?}");
}

#[tokio::test]
async fn writes_interactive_stdin_and_cleans_up_session_after_exit() {
    let cwd = env::current_dir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = ShellRuntime::new(&cwd);
    #[cfg(windows)]
    let interactive_cmd = "$v = Read-Host 'prompt'; Write-Output \"got:$v\"";
    #[cfg(not(windows))]
    let interactive_cmd = "printf 'prompt: '; read v; echo \"got:$v\"";

    let core = Core::new(RecordingToolAdapter {
        calls: vec![
            ToolCallContent {
                call_id: "start".into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({
                    "command": interactive_cmd,
                    "working_dir": cwd,
                    "timeout_ms": 1200
                }),
            },
            ToolCallContent {
                call_id: "reply".into(),
                name: WRITE_STDIN_TOOL.into(),
                arguments: json!({
                    "session_id": 1,
                    "input": "hello_jarvix\n",
                    "timeout_ms": 10_000
                }),
            },
            ToolCallContent {
                call_id: "after-exit".into(),
                name: WRITE_STDIN_TOOL.into(),
                arguments: json!({
                    "session_id": 1,
                    "input": "",
                    "timeout_ms": 1000
                }),
            },
        ],
        seen: Arc::clone(&seen),
    })
    .with_tools(runtime.tools());
    let mut events = core.subscribe();

    let id = core
        .take_turn(TurnRequest::new("test-model", "interactive"))
        .unwrap();

    let mut streamed = String::new();
    let mut summaries = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id != id {
            continue;
        }
        match event.kind {
            TurnEventKind::ToolCallOutput { call_id, delta } if call_id == "reply" => {
                streamed.push_str(&delta);
            }
            TurnEventKind::ToolCallFinished {
                summary, is_error, ..
            } => summaries.push((summary, is_error)),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }

    assert_eq!(
        summaries,
        vec![
            ("running · session 1".into(), false),
            ("exit 0".into(), false),
            ("unknown session 1".into(), true),
        ],
    );
    assert!(
        streamed.contains("got:hello_jarvix"),
        "expected interactive stdin response in streamed output, got: {streamed:?}",
    );

    let seen = seen.lock().unwrap();
    let start_result = last_tool_result(&seen[1]);
    assert!(!start_result.is_error);
    assert!(start_result.text_body().contains("status: running"));
    assert!(start_result.text_body().contains("session_id: 1"));

    let reply_result = last_tool_result(&seen[2]);
    assert!(!reply_result.is_error);
    assert!(reply_result.text_body().contains("exit_code: 0"));
    assert!(reply_result.text_body().contains("got:hello_jarvix"));

    let after_exit = last_tool_result(&seen[3]);
    assert!(after_exit.is_error);
    assert!(after_exit.text_body().contains("no active PTY session"));
}

#[tokio::test]
async fn cancelling_foreground_or_wait_preserves_existing_background_session_and_ctrl_c_stops_it() {
    let cwd = env::current_dir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    #[cfg(windows)]
    let bg_cmd = "Write-Output bg_alive; Start-Sleep -Seconds 30";
    #[cfg(not(windows))]
    let bg_cmd = "echo bg_alive; sleep 30";

    #[cfg(windows)]
    let fg_cmd = "Start-Sleep -Seconds 30";
    #[cfg(not(windows))]
    let fg_cmd = "sleep 30";

    // Turn 1: launch background session 1 and finish cleanly.
    // Turn 2: block inside a new foreground exec_command -> cancel turn.
    // Turn 3: block inside write_stdin waiting on session 1 -> cancel turn.
    // Turn 4: interrupt session 1 with Ctrl+C and verify it exits quickly and is cleaned up.
    let turn_calls = Arc::new(Mutex::new(vec![
        // Turn 1
        vec![
            ToolCallContent {
                call_id: "t1-bg".into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({
                    "command": bg_cmd,
                    "working_dir": cwd,
                    "timeout_ms": 1500
                }),
            },
            ToolCallContent {
                call_id: "t1-poll".into(),
                name: WRITE_STDIN_TOOL.into(),
                arguments: json!({"session_id": 1, "input": "", "timeout_ms": 10}),
            },
        ],
        // Turn 2
        vec![ToolCallContent {
            call_id: "t2-fg".into(),
            name: EXEC_COMMAND_TOOL.into(),
            arguments: json!({
                "command": fg_cmd,
                "working_dir": cwd,
                "timeout_ms": 30_000
            }),
        }],
        // Turn 3
        vec![ToolCallContent {
            call_id: "t3-wait".into(),
            name: WRITE_STDIN_TOOL.into(),
            arguments: json!({
                "session_id": 1,
                "input": "",
                "timeout_ms": 30_000
            }),
        }],
        // Turn 4
        vec![ToolCallContent {
            call_id: "t4-ctrlc".into(),
            name: WRITE_STDIN_TOOL.into(),
            arguments: json!({
                "session_id": 1,
                "input": "\x03",
                "timeout_ms": 5_000
            }),
        }],
    ]));

    struct TurnScriptAdapter {
        turns: Arc<Mutex<Vec<Vec<ToolCallContent>>>>,
        active: Mutex<Vec<ToolCallContent>>,
        seen: Arc<Mutex<Vec<ModelRequest>>>,
    }

    impl ModelAdapter for TurnScriptAdapter {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            let is_new_turn = matches!(request.messages.last(), Some(Message::User(_)));
            let review = request.model == "reviewer";
            self.seen.lock().unwrap().push(request);
            if review {
                return Box::pin(stream::iter([Ok(ModelEvent::Completed(
                    AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent {
                            text: r#"{"allow":true}"#.into(),
                        })],
                    },
                ))]));
            }
            let mut active = self.active.lock().unwrap();
            if is_new_turn {
                let mut turns = self.turns.lock().unwrap();
                *active = if turns.is_empty() {
                    Vec::new()
                } else {
                    turns.remove(0)
                };
            }
            let event = if active.is_empty() {
                ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
                })
            } else {
                let call = active.remove(0);
                ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::ToolCall(call)],
                })
            };
            Box::pin(stream::iter([Ok(event)]))
        }
    }

    let adapter = Arc::new(TurnScriptAdapter {
        turns: turn_calls,
        active: Mutex::new(Vec::new()),
        seen: Arc::clone(&seen),
    });
    let policy = ShellPolicy::new(
        adapter.clone(),
        Some(("reviewer".into(), Default::default())),
    );
    let runtime = ShellRuntime::for_roots(vec![crate::project::clean_path(&cwd)], Some(policy));
    let core = Core::new(adapter).with_tools(runtime.tools());
    let review_count = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|request| request.model == "reviewer")
            .count()
    };
    let mut events = core.subscribe();

    // Turn 1: background session 1 starts and completes turn.
    let t1 = core
        .take_turn(TurnRequest::new("test-model", "start bg"))
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == t1 && matches!(event.kind, TurnEventKind::Exited(_)) {
            assert_eq!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
            break;
        }
    }
    let poll = last_tool_result(seen.lock().unwrap().last().unwrap()).clone();
    assert_eq!(poll.call_id, "t1-poll");
    assert!(!poll.is_error);
    assert_eq!(review_count(), 1);

    // Turn 2: cancel while foreground exec_command is running.
    let t2 = core
        .take_turn(TurnRequest::new("test-model", "run fg"))
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == t2 && matches!(event.kind, TurnEventKind::ToolCallStarted { .. }) {
            let cancel_at = Instant::now();
            assert!(core.cancel_turn(t2));
            loop {
                let ev = events.recv().await.unwrap();
                if ev.turn_id == t2 && matches!(ev.kind, TurnEventKind::Exited(_)) {
                    assert_eq!(ev.kind, TurnEventKind::Exited(TurnExitReason::Cancelled));
                    assert!(cancel_at.elapsed() < Duration::from_secs(3));
                    break;
                }
            }
            break;
        }
    }

    // Turn 3: cancel while write_stdin is waiting on session 1 (must NOT kill session 1).
    let reviews_after_exec = review_count();
    let t3 = core
        .take_turn(TurnRequest::new("test-model", "wait bg"))
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == t3 && matches!(event.kind, TurnEventKind::ToolCallStarted { .. }) {
            let cancel_at = Instant::now();
            assert!(core.cancel_turn(t3));
            loop {
                let ev = events.recv().await.unwrap();
                if ev.turn_id == t3 && matches!(ev.kind, TurnEventKind::Exited(_)) {
                    assert_eq!(ev.kind, TurnEventKind::Exited(TurnExitReason::Cancelled));
                    assert!(cancel_at.elapsed() < Duration::from_secs(3));
                    break;
                }
            }
            break;
        }
    }

    // Turn 4: session 1 must still be alive, and Ctrl+C exits it promptly.
    let ctrl_c_start = Instant::now();
    let t4 = core
        .take_turn(TurnRequest::new("test-model", "stop bg"))
        .unwrap();
    let mut t4_summary = None;
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id != t4 {
            continue;
        }
        match event.kind {
            TurnEventKind::ToolCallFinished { summary, .. } => t4_summary = Some(summary),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert!(
        ctrl_c_start.elapsed() < Duration::from_secs(5),
        "Ctrl+C should interrupt session 1 immediately",
    );
    assert!(
        t4_summary
            .as_deref()
            .is_some_and(|summary| summary.starts_with("exit ")),
        "expected session 1 to still exist and exit on Ctrl+C, got: {t4_summary:?}",
    );
    assert_eq!(review_count(), reviews_after_exec);
    let seen = seen.lock().unwrap();
    let ctrl_c_result = last_tool_result(seen.last().unwrap());
    assert!(
        ctrl_c_result.is_error && ctrl_c_result.text_body().contains("exit_code:"),
        "expected a nonzero exit after Ctrl+C, got: {:?}",
        ctrl_c_result.text_body(),
    );
    assert!(
        runtime.sessions.get(1).is_none(),
        "interrupted session leaked"
    );
}

#[derive(Clone, Default)]
struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn dsr_token_strategy() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        3 => prop::collection::vec(0x20u8..=0x7eu8, 1..=6),
        2 => Just(b"\x1b[6n".to_vec()),
        2 => Just(b"\x1b[?6n".to_vec()),
        1 => Just(b"\x1b".to_vec()),
        1 => Just(b"\x1b[".to_vec()),
        1 => Just(b"\x1b[6".to_vec()),
        1 => Just(b"\x1b[?6".to_vec()),
        1 => Just(b"\x1b[6m".to_vec()),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn truncate_middle_out_preserves_utf8_boundaries_and_byte_conservation(
        text in ".*",
        max_bytes in 0usize..256,
    ) {
        let out = truncate_middle_out(&text, max_bytes);
        if text.len() <= max_bytes {
            prop_assert_eq!(out, text);
        } else {
            let head_budget = max_bytes / 2;
            let tail_budget = max_bytes - head_budget;
            let (head, rest) = out.split_once("\n... [").expect("missing truncation marker");
            let (count, tail) = rest.split_once(" bytes truncated] ...\n").unwrap();
            let omitted: usize = count.parse().unwrap();
            prop_assert!(text.starts_with(head));
            prop_assert!(text.ends_with(tail));
            prop_assert!(head.len() <= head_budget);
            prop_assert!(tail.len() <= tail_budget);
            prop_assert_eq!(head.len() + omitted + tail.len(), text.len());
            let missing = &text[head.len()..text.len() - tail.len()];
            prop_assert!(head.len() + missing.chars().next().unwrap().len_utf8() > head_budget);
            prop_assert!(tail.len() + missing.chars().next_back().unwrap().len_utf8() > tail_budget);
        }
    }

    #[test]
    fn cursor_query_responder_is_invariant_under_arbitrary_chunk_splitting(
        tokens in prop::collection::vec(dsr_token_strategy(), 0..=24),
        chunk_sizes in prop::collection::vec(1usize..=7, 1..=16),
    ) {
        let stream: Vec<u8> = tokens.into_iter().flatten().collect();

        let queries = stream.windows(4).filter(|w| *w == b"\x1b[6n").count()
            + stream.windows(5).filter(|w| *w == b"\x1b[?6n").count();

        let chunked_buf = CaptureWriter::default();
        let chunked_writer: Arc<Mutex<Option<Box<dyn Write + Send>>>> =
            Arc::new(Mutex::new(Some(Box::new(chunked_buf.clone()))));
        let mut chunked_tail = Vec::new();
        let mut offset = 0;
        let mut size_idx = 0;
        while offset < stream.len() {
            let step = chunk_sizes[size_idx % chunk_sizes.len()];
            let end = (offset + step).min(stream.len());
            respond_to_cursor_queries(&stream[offset..end], &mut chunked_tail, &chunked_writer);
            offset = end;
            size_idx += 1;
        }
        let chunked_replies = chunked_buf.0.lock().unwrap().clone();

        prop_assert_eq!(chunked_replies, b"\x1b[1;1R".repeat(queries));
    }
}

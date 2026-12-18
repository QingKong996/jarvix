use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, TextContent, ToolCallContent,
    ToolResultMessage, TurnEvent, TurnEventKind, TurnExitReason, UserContent, UserMessage,
};
use ratatui::{
    Terminal,
    backend::TestBackend,
    style::{Color, Modifier},
};
use serde_json::json;
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};

use super::{PendingAdapter, SETTLE, find_row, row_text};
use crate::{
    apply_patch::APPLY_PATCH_TOOL,
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
    tui::{
        state::{Chat, Exchange, ExchangeItem, KeyAction, ToolCard, ToolCardStatus},
        theme, view,
    },
    view_image::VIEW_IMAGE_TOOL,
};

#[test]
fn renders_markdown_replies_with_monochrome_styles_and_tables() {
    let mut chat = Chat::new("test-model".into());
    chat.view.exchanges.push(Exchange {
        prompt: "Show markdown".into(),
        items: vec![ExchangeItem::Reply(
            "# Overview\n\nUse **bold**, *italic*, and `inline`.\n\n- first item\n- second item\n\n> quoted note\n\n```rust\nfn main() {}\n```\n\n| Name | Status |\n| --- | --- |\n| core | ok |".into(),
        )],
        ..Exchange::default()
    });

    let mut terminal = Terminal::new(TestBackend::new(64, 30)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rows: Vec<_> = (0..buffer.area.bottom())
        .map(|y| row_text(buffer, y))
        .collect();
    let screen = rows.join("\n");

    let heading_y = find_row(buffer, "Overview").expect("heading should render");
    assert!(!rows[heading_y as usize].contains("# Overview"));
    let heading_x = (buffer.area.left()..buffer.area.right())
        .find(|&x| buffer[(x, heading_y)].symbol() == "O")
        .unwrap();
    assert!(
        buffer[(heading_x, heading_y)]
            .modifier
            .contains(Modifier::BOLD | Modifier::UNDERLINED)
    );
    assert_eq!(buffer[(heading_x, heading_y)].bg, Color::Reset);

    let inline_y = find_row(buffer, "Use bold, italic, and inline.")
        .expect("inline markdown markers should be rendered");
    let bold_x = (buffer.area.left()..buffer.area.right())
        .find(|&x| {
            row_text(buffer, inline_y)
                .get(..usize::from(x))
                .is_some_and(|prefix| prefix.ends_with("Use "))
        })
        .unwrap();
    assert!(buffer[(bold_x, inline_y)].modifier.contains(Modifier::BOLD));
    assert_eq!(buffer[(bold_x, inline_y)].bg, Color::Reset);

    assert!(screen.contains("- first item"), "screen:\n{screen}");
    assert!(screen.contains("> quoted note"), "screen:\n{screen}");
    assert!(screen.contains("╭─ rust ─"), "screen:\n{screen}");
    assert!(screen.contains("│ fn main() {}"), "screen:\n{screen}");
    assert!(screen.contains("╰─"), "screen:\n{screen}");
    assert!(!screen.contains("```rust"), "screen:\n{screen}");
    let code_y = find_row(buffer, "fn main() {}").unwrap();
    let fn_x = (buffer.area.left()..buffer.area.right())
        .find(|&x| buffer[(x, code_y)].symbol() == "f")
        .unwrap();
    let main_x = fn_x + 3;
    assert_eq!(buffer[(fn_x, code_y)].bg, Color::Reset);
    assert_eq!(buffer[(main_x, code_y)].bg, Color::Reset);
    assert_ne!(
        buffer[(fn_x, code_y)].fg,
        buffer[(main_x, code_y)].fg,
        "expected distinct syntax-highlighted foreground colors for Rust tokens",
    );
    assert!(
        screen.contains("┌"),
        "expected table border, screen:\n{screen}"
    );
    assert!(screen.contains("core"), "screen:\n{screen}");
}

#[test]
fn markdown_code_blocks_frame_nested_blocks_preserve_inner_fences_and_copy_clean_code() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());
    chat.view.exchanges.push(Exchange {
        prompt: "Code examples".into(),
        items: vec![ExchangeItem::Reply(
            "1. Run:\n\n   ```bash\n   echo hi\n\n   echo bye\n   ```\n\n````markdown\n```js\nconst x = 1;\n```\n````\n\n```\nplain\n```".into(),
        )],
        ..Exchange::default()
    });

    let mut terminal = Terminal::new(TestBackend::new(64, 28)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rows: Vec<_> = (0..buffer.area.bottom())
        .map(|y| row_text(buffer, y))
        .collect();
    let screen = rows.join("\n");

    assert!(screen.contains("   ╭─ bash ─"), "screen:\n{screen}");
    assert!(screen.contains("   │ echo hi"), "screen:\n{screen}");
    assert!(screen.contains("   ╰─"), "screen:\n{screen}");
    assert!(screen.contains("╭─ markdown ─"), "screen:\n{screen}");
    assert!(screen.contains("│ ```js"), "screen:\n{screen}");
    assert!(screen.contains("│ const x = 1;"), "screen:\n{screen}");
    assert!(screen.contains("╭──"), "screen:\n{screen}");
    assert!(screen.contains("│ plain"), "screen:\n{screen}");

    // Selecting inside a framed code block must copy raw code without box borders or padding.
    let code_row = find_row(buffer, "const x = 1;").unwrap();
    let start_col = (buffer.area.left()..buffer.area.right())
        .find(|&x| buffer[(x, code_row)].symbol() == "c")
        .unwrap();
    let end_col = start_col + "const x = 1;".len() as u16 - 1;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), start_col),
        (MouseEventKind::Drag(MouseButton::Left), end_col),
        (MouseEventKind::Up(MouseButton::Left), end_col),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row: code_row,
            modifiers: Modifiers::NONE,
        }));
    }
    let copy = KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL);
    assert!(
        matches!(chat.handle_key(copy, &core), KeyAction::Copy(text) if text == "const x = 1;")
    );
}

#[test]
fn copying_markdown_reply_selection_spans_styles_and_survives_reflow() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());
    chat.view.exchanges.push(Exchange {
        prompt: "p".into(),
        items: vec![ExchangeItem::Reply("你好 **world** and `code` tail".into())],
        ..Exchange::default()
    });

    let mut terminal = Terminal::new(TestBackend::new(22, 16)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let left = chat.view.transcript.area.left();
    let first = find_row(buffer, "world").unwrap();
    let second = find_row(buffer, "code").unwrap();
    assert!(second > first);

    let code_end = (buffer.area.left()..buffer.area.right())
        .find(|&x| buffer[(x, second)].symbol() == "e")
        .unwrap();
    for (kind, column, row) in [
        (MouseEventKind::Down(MouseButton::Left), left, first),
        (MouseEventKind::Drag(MouseButton::Left), code_end, second),
        (MouseEventKind::Up(MouseButton::Left), code_end, second),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: Modifiers::NONE,
        }));
    }

    terminal.backend_mut().resize(64, 16);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let copy = KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL);
    assert!(
        matches!(chat.handle_key(copy, &core), KeyAction::Copy(text) if text == "你好 world and code")
    );
}

#[test]
fn incomplete_markdown_survives_narrow_widths_and_recovers_on_resize() {
    let mut chat = Chat::new("test-model".into());
    chat.view.exchanges.push(Exchange {
        prompt: "p".into(),
        items: vec![ExchangeItem::Reply(
            "Streaming **unclosed and\n```rust\nlet x = 1;".into(),
        )],
        ..Exchange::default()
    });

    for width in [1, 2, 6, 16, 60] {
        let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
        terminal
            .draw(|frame| view::render(frame, &mut chat, SETTLE))
            .unwrap();
    }
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rows: Vec<_> = (0..24).map(|y| row_text(buffer, y)).collect();
    assert!(
        rows.iter().any(|line| line.contains("Streaming")),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|line| line.contains("let x = 1;")),
        "{rows:?}"
    );
}

#[test]
fn view_image_tool_card_renders_badge_and_path() {
    let mut chat = Chat::new("test-model".into());
    let mut card = ToolCard::from_call("v1".into(), VIEW_IMAGE_TOOL, &json!({ "path": "ui.png" }));
    card.status = ToolCardStatus::Finished {
        summary: "640x480 · 12.0 KB".into(),
        is_error: false,
    };
    chat.view.exchanges.push(Exchange {
        prompt: "Look".into(),
        items: vec![ExchangeItem::ToolCall(card)],
        ..Exchange::default()
    });
    let mut terminal = Terminal::new(TestBackend::new(64, 16)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buf = terminal.backend().buffer();
    let rows: Vec<_> = (0..buf.area.bottom()).map(|y| row_text(buf, y)).collect();
    assert!(
        rows.iter()
            .any(|r| r.contains("▸ ▣ view_image · ui.png") && r.contains("640x480"))
    );

    let core = Core::new(PendingAdapter);
    chat.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let expanded = terminal.backend().buffer();
    let expanded_rows: Vec<_> = (0..expanded.area.bottom())
        .map(|y| row_text(expanded, y))
        .collect();
    assert!(
        expanded_rows
            .iter()
            .any(|r| r.contains("╭─ ▾ ▣ view_image") && r.contains("640x480"))
    );
    assert!(expanded_rows.iter().any(|r| r.contains("ui.png")));
}

#[tokio::test]
async fn live_write_stdin_cards_link_shell_commands_and_order_input_before_output() {
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("test-model".into());

    chat.view.paste("Start jobs");
    chat.handle_key(KeyCode::Enter.into(), &core);
    let started1 = events.try_recv().unwrap();
    let turn1 = started1.turn_id;
    chat.handle_turn_event(started1);

    for (call_id, command, summary) in [
        ("e0", "echo done", "exit 0"),
        ("e3", "", "running · session 3"),
        ("e1", "sleep 10", "running · session 1"),
        ("e2", "cargo run\n--release", "running · session 2"),
    ] {
        chat.handle_turn_event(TurnEvent {
            turn_id: turn1,
            kind: TurnEventKind::ToolCallStarted {
                call_id: call_id.into(),
                name: EXEC_COMMAND_TOOL.into(),
                arguments: json!({ "command": command, "working_dir": "." }),
            },
        });
        chat.handle_turn_event(TurnEvent {
            turn_id: turn1,
            kind: TurnEventKind::ToolCallFinished {
                call_id: call_id.into(),
                summary: summary.into(),
                is_error: false,
            },
        });
    }

    chat.handle_turn_event(TurnEvent {
        turn_id: turn1,
        kind: TurnEventKind::ToolCallStarted {
            call_id: "w1".into(),
            name: WRITE_STDIN_TOOL.into(),
            arguments: json!({ "session_id": 1, "input": "" }),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id: turn1,
        kind: TurnEventKind::ToolCallOutput {
            call_id: "w1".into(),
            delta: "still sleeping\n".into(),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id: turn1,
        kind: TurnEventKind::ToolCallFinished {
            call_id: "w1".into(),
            summary: "running · session 1".into(),
            is_error: false,
        },
    });
    core.cancel_turn(turn1);
    let exited1 = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    chat.handle_turn_event(exited1);

    chat.view.paste("Confirm job 2");
    chat.handle_key(KeyCode::Enter.into(), &core);
    let started2 = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    let turn2 = started2.turn_id;
    chat.handle_turn_event(started2);

    chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::ToolCallStarted {
            call_id: "w2".into(),
            name: WRITE_STDIN_TOOL.into(),
            arguments: json!({ "session_id": 2, "input": "yes\n" }),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::ToolCallOutput {
            call_id: "w2".into(),
            delta: "Confirmed.\n".into(),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::ToolCallFinished {
            call_id: "w2".into(),
            summary: "exit 0".into(),
            is_error: false,
        },
    });

    chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::ToolCallStarted {
            call_id: "w3".into(),
            name: WRITE_STDIN_TOOL.into(),
            arguments: json!({ "session_id": 3, "input": "" }),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::ToolCallOutput {
            call_id: "w3".into(),
            delta: "orphan output\n".into(),
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::ToolCallFinished {
            call_id: "w3".into(),
            summary: "exit 0".into(),
            is_error: false,
        },
    });
    chat.handle_turn_event(TurnEvent {
        turn_id: turn2,
        kind: TurnEventKind::Exited(TurnExitReason::Completed),
    });

    chat.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);
    let mut terminal = Terminal::new(TestBackend::new(72, 72)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buf = terminal.backend().buffer();
    let rows: Vec<_> = (0..buf.area.bottom()).map(|y| row_text(buf, y)).collect();
    let screen = rows.join("\n");

    assert!(!screen.contains("poll output"), "screen:\n{screen}");
    assert!(!screen.contains("↪"), "screen:\n{screen}");

    let card1_y = find_row(buf, "╭─ ▾ $ shell #1").expect("card #1 header");
    assert!(rows[card1_y as usize].contains("running · session 1"));
    let card1_cmd_y = find_row(buf, "$ sleep 10").expect("card #1 command");
    let card1_out_y = find_row(buf, "still sleeping").expect("card #1 output");
    assert!(card1_y < card1_cmd_y && card1_cmd_y < card1_out_y);
    assert!(rows[(card1_cmd_y + 1) as usize].contains('├'));
    for row in &rows[card1_y as usize..=card1_out_y as usize] {
        assert!(!row.contains("stdin ›"), "unexpected stdin row: {row}");
    }

    let card2_y = find_row(buf, "╭─ ▾ $ shell #2").expect("card #2 header");
    assert!(rows[card2_y as usize].contains("exit 0"));
    let card2_cmd_y = find_row(buf, "$ cargo run --release").expect("card #2 command");
    let card2_stdin_y = find_row(buf, "stdin › yes\\n").expect("card #2 stdin");
    let card2_out_y = find_row(buf, "Confirmed.").expect("card #2 output");
    assert!(card2_y < card2_cmd_y);
    assert_eq!(card2_stdin_y, card2_cmd_y + 1);
    assert!(rows[(card2_stdin_y + 1) as usize].contains('├'));
    assert_eq!(card2_out_y, card2_stdin_y + 2);
    let card2_bottom = rows[(card2_out_y + 1) as usize].trim_end();
    assert!(card2_bottom.contains('╰') && card2_bottom.ends_with('╯'));

    let cmd_x = (buf.area.left()..buf.area.right())
        .find(|&x| buf[(x, card2_cmd_y)].symbol() == "$")
        .unwrap();
    let stdin_x = (buf.area.left()..buf.area.right())
        .find(|&x| buf[(x, card2_stdin_y)].symbol() == "s")
        .unwrap();
    assert_eq!(buf[(cmd_x, card2_cmd_y)].fg, theme::dim().fg.unwrap());
    assert_eq!(
        buf[(stdin_x, card2_stdin_y)].fg,
        theme::user_line().fg.unwrap()
    );

    let card3_y = find_row(buf, "╭─ ▾ $ shell #3").expect("card #3 header");
    let card3_out_y = find_row(buf, "orphan output").expect("card #3 output");
    assert_eq!(card3_out_y, card3_y + 1);
}

#[test]
fn history_replay_links_write_stdin_cards_from_running_tool_results() {
    let history = vec![
        Message::User(UserMessage {
            content: vec![UserContent::Text(TextContent {
                text: "Run background".into(),
            })],
        }),
        Message::Assistant(AssistantMessage {
            content: vec![
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "e_exited".into(),
                    name: EXEC_COMMAND_TOOL.into(),
                    arguments: json!({ "command": "echo fake", "working_dir": "." }),
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "e1".into(),
                    name: EXEC_COMMAND_TOOL.into(),
                    arguments: json!({ "command": "python app.py", "working_dir": "." }),
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "e2".into(),
                    name: EXEC_COMMAND_TOOL.into(),
                    arguments: json!({ "command": "cargo test", "working_dir": "." }),
                }),
            ],
        }),
        Message::ToolResult(ToolResultMessage::text(
            "e_exited",
            EXEC_COMMAND_TOOL,
            "exit_code: 0\nsession_id: 2\noutput:\ndone",
            false,
        )),
        Message::ToolResult(ToolResultMessage::text(
            "e1",
            EXEC_COMMAND_TOOL,
            "status: running\nsession_id: 1\noutput:\nready",
            false,
        )),
        Message::ToolResult(ToolResultMessage::text(
            "e2",
            EXEC_COMMAND_TOOL,
            "status: running\nsession_id: 2\noutput:\nrunning tests",
            false,
        )),
        Message::User(UserMessage {
            content: vec![UserContent::Text(TextContent {
                text: "Stop tests".into(),
            })],
        }),
        Message::Assistant(AssistantMessage {
            content: vec![
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "w2".into(),
                    name: WRITE_STDIN_TOOL.into(),
                    arguments: json!({ "session_id": 2, "input": "\x03" }),
                }),
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "w9".into(),
                    name: WRITE_STDIN_TOOL.into(),
                    arguments: json!({ "session_id": 9, "input": "" }),
                }),
            ],
        }),
        Message::ToolResult(ToolResultMessage::text(
            "w2",
            WRITE_STDIN_TOOL,
            "exit_code: 130\noutput:\ninterrupted",
            false,
        )),
        Message::ToolResult(ToolResultMessage::text("w9", WRITE_STDIN_TOOL, "", false)),
    ];

    let core = Core::new(PendingAdapter);
    let mut chat = Chat::from_history("test-model".into(), &history);
    chat.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);
    let mut terminal = Terminal::new(TestBackend::new(72, 54)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buf = terminal.backend().buffer();
    let rows: Vec<_> = (0..buf.area.bottom()).map(|y| row_text(buf, y)).collect();
    let screen = rows.join("\n");

    let card2_y = find_row(buf, "╭─ ▾ $ shell #2").expect("replayed card #2");
    let card2_cmd_y = find_row(buf, "$ cargo test").expect("linked command");
    let card2_stdin_y = find_row(buf, "stdin › ^C").expect("ctrl-c stdin row");
    let card2_out_y = find_row(buf, "interrupted").expect("replayed output");
    assert!(card2_y < card2_cmd_y);
    assert_eq!(card2_stdin_y, card2_cmd_y + 1);
    assert!(rows[(card2_stdin_y + 1) as usize].contains('├'));
    assert!(card2_stdin_y + 1 < card2_out_y);
    assert!(!screen.contains("$ echo fake"), "screen:\n{screen}");
    assert!(!screen.contains("$ python app.py"), "screen:\n{screen}");

    let card9_y = find_row(buf, "╭─ ▾ $ shell #9").expect("compact unmatched card #9");
    assert!(rows[(card9_y + 1) as usize].contains('╰'));
    assert!(!screen.contains("poll output"), "screen:\n{screen}");
}

#[tokio::test]
async fn running_turn_marks_lagged_output() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    chat.view.paste("Stream output");
    chat.handle_key(KeyCode::Enter.into(), &core);
    assert!(!chat.view.exchanges[0].skipped_output);

    chat.mark_lagged();
    assert!(chat.view.exchanges[0].skipped_output);
}

#[test]
fn apply_patch_card_highlights_diff_colors_caps_head_and_shows_errors() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    let mut diff_card = ToolCard::from_call(
        "p1".into(),
        APPLY_PATCH_TOOL,
        &json!({
            "input": "*** Begin Patch\n*** Add File: src/new.rs\n+fn added() {}\n*** Update File: src/app.rs\n@@ fn run()\n keep()\n-old()\n+new()\n*** Delete File: src/old.rs\n*** End Patch"
        }),
    );
    diff_card.output = "A src/new.rs\nM src/app.rs\nD src/old.rs\n".into();
    diff_card.status = ToolCardStatus::Finished {
        summary: "3 files".into(),
        is_error: false,
    };

    let long_lines: String = (0..11).map(|i| format!("+line-{i}\n")).collect();
    let long_card = ToolCard::from_call(
        "p2".into(),
        APPLY_PATCH_TOOL,
        &json!({
            "input": format!("*** Begin Patch\n*** Add File: src/long.rs\n{long_lines}*** End Patch")
        }),
    );

    let eleven_lines: String = (0..10).map(|i| format!("+one-{i}\n")).collect();
    let one_omitted = ToolCard::from_call(
        "p3".into(),
        APPLY_PATCH_TOOL,
        &json!({
            "input": format!("*** Begin Patch\n*** Add File: src/eleven.rs\n{eleven_lines}*** End Patch")
        }),
    );

    let mut err_card = ToolCard::from_call(
        "p4".into(),
        APPLY_PATCH_TOOL,
        &json!({
            "input": "*** Begin Patch\n*** Add File: src/fail.rs\n+should_not_show\n*** End Patch"
        }),
    );
    err_card.output = "Failed to find expected lines\n".into();
    err_card.status = ToolCardStatus::Finished {
        summary: "patch failed".into(),
        is_error: true,
    };

    let mut fallback_card = ToolCard::from_call(
        "p5".into(),
        APPLY_PATCH_TOOL,
        &json!({ "input": "invalid patch" }),
    );
    fallback_card.output = "\nfirst_long_segment_value_alpha second_wrapped_token\n".into();

    chat.view.exchanges.push(Exchange {
        prompt: "Apply patches".into(),
        items: vec![
            ExchangeItem::ToolCall(diff_card),
            ExchangeItem::ToolCall(long_card),
            ExchangeItem::ToolCall(one_omitted),
            ExchangeItem::ToolCall(err_card),
            ExchangeItem::ToolCall(fallback_card),
        ],
        ..Exchange::default()
    });
    chat.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);

    let mut terminal = Terminal::new(TestBackend::new(72, 64)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buf = terminal.backend().buffer();
    let rows: Vec<_> = (0..buf.area.bottom()).map(|y| row_text(buf, y)).collect();
    let screen = rows.join("\n");

    let fg_of = |needle: &str, ch: &str| {
        let y = find_row(buf, needle)
            .unwrap_or_else(|| panic!("expected {needle:?} in screen:\n{screen}"));
        let x = (buf.area.left()..buf.area.right())
            .find(|&x| buf[(x, y)].symbol() == ch)
            .unwrap();
        buf[(x, y)].fg
    };

    assert_eq!(fg_of("A src/new.rs", "A"), theme::DIFF_ADD);
    assert_eq!(fg_of("+fn added() {}", "+"), theme::DIFF_ADD);
    assert_eq!(fg_of("M src/app.rs", "M"), theme::user_line().fg.unwrap());
    assert_eq!(fg_of("@@ fn run()", "@"), theme::dim().fg.unwrap());
    assert_eq!(fg_of("keep()", "k"), theme::body().fg.unwrap());
    assert_eq!(fg_of("-old()", "-"), theme::DIFF_REMOVE);
    assert_eq!(fg_of("+new()", "+"), theme::DIFF_ADD);
    assert_eq!(fg_of("D src/old.rs", "D"), theme::DIFF_REMOVE);

    let old_row = find_row(buf, "-old()").unwrap();
    let start_col = (buf.area.left()..buf.area.right())
        .find(|&x| buf[(x, old_row)].symbol() == "-")
        .unwrap();
    let end_col = start_col + "-old()".len() as u16 - 1;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), start_col),
        (MouseEventKind::Drag(MouseButton::Left), end_col),
        (MouseEventKind::Up(MouseButton::Left), end_col),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row: old_row,
            modifiers: Modifiers::NONE,
        }));
    }
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL), &core),
        KeyAction::Copy(text) if text == "-old()"
    ));

    let long_head_y = find_row(buf, "A src/long.rs").unwrap();
    let long_last_y = find_row(buf, "+line-8").unwrap();
    let long_omit_y = find_row(buf, "… 2 lines omitted").unwrap();
    assert!(long_head_y < long_last_y);
    assert_eq!(long_omit_y, long_last_y + 1);
    assert!(!screen.contains("+line-9"), "screen:\n{screen}");

    let one_last_y = find_row(buf, "+one-8").unwrap();
    let one_omit_y = find_row(buf, "… 1 line omitted").unwrap();
    assert_eq!(one_omit_y, one_last_y + 1);
    assert!(!screen.contains("+one-9"), "screen:\n{screen}");

    assert!(screen.contains("Failed to find expected lines"));
    assert!(!screen.contains("+should_not_show"));
    assert!(!screen.contains("0 lines omitted"), "screen:\n{screen}");

    let mut narrow_term = Terminal::new(TestBackend::new(36, 64)).unwrap();
    narrow_term
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let narrow_buf = narrow_term.backend().buffer();
    let wrapped_row = find_row(narrow_buf, "second_wrapped_token").unwrap();
    let w_start = (narrow_buf.area.left()..narrow_buf.area.right())
        .find(|&x| narrow_buf[(x, wrapped_row)].symbol() == "s")
        .unwrap();
    let w_end = w_start + "second_wrapped_token".len() as u16 - 1;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), w_start),
        (MouseEventKind::Drag(MouseButton::Left), w_end),
        (MouseEventKind::Up(MouseButton::Left), w_end),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row: wrapped_row,
            modifiers: Modifiers::NONE,
        }));
    }
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL), &core),
        KeyAction::Copy(text) if text == "second_wrapped_token"
    ));
}

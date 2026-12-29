use std::time::Duration;

use jarvix_core::{CompactionKind, CompactionOutcome, Core, TurnExitReason};
use ratatui::{Terminal, backend::TestBackend, style::Modifier};
use serde_json::json;
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};

use super::{PendingAdapter, SETTLE, find_row, row_text};
use crate::{
    apply_patch::APPLY_PATCH_TOOL,
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
    tui::{
        state::{Chat, Exchange, ExchangeItem, KeyAction, ToolCard, ToolCardKind, ToolCardStatus},
        theme, view,
    },
    view_image::VIEW_IMAGE_TOOL,
};

fn render_rows(chat: &mut Chat, width: u16, height: u16) -> (Vec<String>, ratatui::buffer::Buffer) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| view::render(frame, chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let rows = (0..buffer.area.bottom())
        .map(|y| row_text(&buffer, y))
        .collect();
    (rows, buffer)
}

fn click_row(chat: &mut Chat, row: u16) {
    let col = chat.view.transcript.area.left();
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column: col,
            row,
            modifiers: Modifiers::NONE,
        }));
    }
}

fn finished_shell(id: &str, cmd: &str, output: &str, summary: &str, is_error: bool) -> ToolCard {
    let mut card = ToolCard::from_call(
        id.into(),
        EXEC_COMMAND_TOOL,
        &json!({ "command": cmd, "working_dir": "." }),
    );
    card.output = output.into();
    card.status = ToolCardStatus::Finished {
        summary: summary.into(),
        is_error,
    };
    card
}

#[test]
fn expanded_question_cards_keep_the_question_visible_while_waiting_and_on_failure() {
    let mut chat = Chat::new("mock".into());
    let card = ToolCard::from_call(
        "question".into(),
        "ask_user",
        &json!({"questions":[{"question":"Which color?"}]}),
    );
    chat.view.exchanges.push(Exchange {
        prompt: "Choose".into(),
        items: vec![ExchangeItem::ToolCall(card)],
        ..Exchange::default()
    });
    let (_, waiting) = render_rows(&mut chat, 72, 16);
    assert!(find_row(&waiting, "Which color?").is_some());
    let ExchangeItem::ToolCall(card) = &mut chat.view.exchanges[0].items[0] else {
        unreachable!()
    };
    card.output = "Reply unavailable".into();
    card.status = ToolCardStatus::Finished {
        summary: "error".into(),
        is_error: true,
    };
    let (_, collapsed) = render_rows(&mut chat, 72, 16);
    click_row(&mut chat, find_row(&collapsed, "▸ ? ask_user").unwrap());
    let (_, expanded) = render_rows(&mut chat, 72, 16);
    assert!(find_row(&expanded, "Which color?").is_some());
    assert!(find_row(&expanded, "Reply unavailable").is_some());
}

#[test]
fn duration_and_activity_group_labels_cover_all_scales_and_fallbacks() {
    let cases = [
        (
            Some(Duration::from_millis(400)),
            0,
            true,
            "▸ Worked for <1s",
        ),
        (
            Some(Duration::from_secs(12)),
            1,
            false,
            "▸ Worked for 12s · 1 tool call",
        ),
        (
            Some(Duration::from_secs(60)),
            2,
            true,
            "▸ Worked for 1m · 2 tool calls",
        ),
        (
            Some(Duration::from_secs(83)),
            1,
            true,
            "▸ Worked for 1m 23s · 1 tool call",
        ),
        (Some(Duration::from_secs(3600)), 0, true, "▸ Worked for 1h"),
        (
            Some(Duration::from_secs(3900)),
            3,
            true,
            "▸ Worked for 1h 05m · 3 tool calls",
        ),
        (
            Some(Duration::from_secs(7325)),
            1,
            false,
            "▸ Worked for 2h 02m · 1 tool call",
        ),
        (None, 1, true, "▸ 1 tool call · thought"),
        (None, 2, false, "▸ 2 tool calls"),
        (None, 0, true, "▸ Thought"),
    ];
    for (worked, tools, thinking, expected) in cases {
        let mut items = Vec::new();
        if thinking {
            items.push(ExchangeItem::Thinking("plan".into()));
        }
        for i in 0..tools {
            items.push(ExchangeItem::ToolCall(finished_shell(
                &format!("c{i}"),
                "echo ok",
                "ok\n",
                "exit 0",
                false,
            )));
        }
        items.push(ExchangeItem::Reply("Answer".into()));
        let mut chat = Chat::new("test-model".into());
        chat.view.exchanges.push(Exchange {
            prompt: "Ask".into(),
            items,
            exit: Some(TurnExitReason::Completed),
            worked,
            ..Exchange::default()
        });
        let (rows, _) = render_rows(&mut chat, 72, 16);
        let screen = rows.join("\n");
        assert!(
            rows.iter().any(|row| row.trim() == expected),
            "expected {expected:?} in:\n{screen}"
        );
    }

    let mut chat = Chat::new("test-model".into());
    chat.view.exchanges.push(Exchange {
        prompt: "Multi group".into(),
        items: vec![
            ExchangeItem::Thinking("first thought".into()),
            ExchangeItem::ToolCall(finished_shell("c1", "ls", "", "exit 0", false)),
            ExchangeItem::Reply("Middle text".into()),
            ExchangeItem::Thinking(String::new()),
            ExchangeItem::ToolCall(finished_shell("c2", "pwd", "", "exit 0", false)),
            ExchangeItem::Notice("· Compacted".into()),
            ExchangeItem::ToolCall(finished_shell("c3", "id", "", "exit 0", false)),
            ExchangeItem::Reply("Final text".into()),
        ],
        exit: Some(TurnExitReason::Completed),
        worked: Some(Duration::from_secs(9)),
        ..Exchange::default()
    });
    chat.view.exchanges.push(Exchange {
        prompt: "Empty items only".into(),
        items: vec![
            ExchangeItem::Thinking(String::new()),
            ExchangeItem::Reply(String::new()),
            ExchangeItem::Notice(String::new()),
            ExchangeItem::UserPrompt {
                text: String::new(),
                image_count: 0,
            },
            ExchangeItem::Reply("Plain reply".into()),
        ],
        exit: Some(TurnExitReason::Completed),
        worked: Some(Duration::from_secs(2)),
        ..Exchange::default()
    });
    chat.view.exchanges.push(Exchange {
        prompt: "Trailing activity".into(),
        items: vec![ExchangeItem::ToolCall(finished_shell(
            "c4", "true", "", "exit 0", false,
        ))],
        exit: Some(TurnExitReason::Completed),
        worked: Some(Duration::from_secs(3)),
        ..Exchange::default()
    });
    let (rows, buf) = render_rows(&mut chat, 72, 34);
    let screen = rows.join("\n");
    assert!(
        screen.contains("▸ 1 tool call · thought"),
        "screen:\n{screen}"
    );
    assert!(screen.contains("Middle text"), "screen:\n{screen}");
    assert!(
        rows.iter().any(|r| r.trim() == "▸ 1 tool call"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("▸ Worked for 9s · 1 tool call"),
        "screen:\n{screen}"
    );
    assert!(
        !screen.contains("Worked for 2s") && !screen.contains("│ Thinking"),
        "empty items must not render:\n{screen}"
    );
    let empty_prompt_y = find_row(&buf, "Empty items only").unwrap();
    let plain_y = find_row(&buf, "Plain reply").unwrap();
    assert_eq!(plain_y, empty_prompt_y + 2);
    assert!(
        rows.iter()
            .any(|r| r.trim() == "▸ Worked for 3s · 1 tool call"),
        "screen:\n{screen}"
    );
}

#[test]
fn two_level_click_collapse_full_expansion_and_ctrl_o_toggling() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());
    let long_output: String = (1..=15).map(|n| format!("line-{n}\n")).collect();
    let mut err_patch = ToolCard::from_call(
        "p1".into(),
        APPLY_PATCH_TOOL,
        &json!({ "input": "invalid patch" }),
    );
    err_patch.output = "Invalid patch: missing header\n".into();
    err_patch.status = ToolCardStatus::Finished {
        summary: "invalid patch".into(),
        is_error: true,
    };

    chat.view.exchanges.push(Exchange {
        prompt: "Fix".into(),
        items: vec![
            ExchangeItem::Thinking("Plan step\nDetail".into()),
            ExchangeItem::ToolCall(finished_shell(
                "c1",
                "cargo test",
                &long_output,
                "exit 0",
                false,
            )),
            ExchangeItem::ToolCall(err_patch),
            ExchangeItem::Reply("Done.".into()),
        ],
        exit: Some(TurnExitReason::Completed),
        worked: Some(Duration::from_secs(75)),
        ..Exchange::default()
    });

    let (rows, buf) = render_rows(&mut chat, 72, 42);
    let screen = rows.join("\n");
    let group_y = find_row(&buf, "▸ Worked for 1m 15s · 2 tool calls").expect("group row");
    assert!(screen.contains("Done."), "screen:\n{screen}");
    assert!(!screen.contains("Plan step"), "screen:\n{screen}");
    assert!(!screen.contains("line-15"), "screen:\n{screen}");
    assert!(!screen.contains("invalid patch"), "screen:\n{screen}");

    // Drag-selecting across a collapsed group copies only visible prompt and reply.
    let prompt_y = find_row(&buf, "Fix").unwrap();
    let reply_y = find_row(&buf, "Done.").unwrap();
    let start_col = (buf.area.left()..buf.area.right())
        .find(|&x| buf[(x, prompt_y)].symbol() == "F")
        .unwrap();
    let end_col = (buf.area.left()..buf.area.right())
        .find(|&x| buf[(x, reply_y)].symbol() == ".")
        .unwrap();
    for (kind, col, row) in [
        (MouseEventKind::Down(MouseButton::Left), start_col, prompt_y),
        (MouseEventKind::Drag(MouseButton::Left), end_col, reply_y),
        (MouseEventKind::Up(MouseButton::Left), end_col, reply_y),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column: col,
            row,
            modifiers: Modifiers::NONE,
        }));
    }
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL), &core),
        KeyAction::Copy(text) if text == "Fix\n\nDone."
    ));

    // Pressing on a toggle row and dragging off cancels the click.
    let col = chat.view.transcript.area.left();
    chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row: group_y,
        modifiers: Modifiers::NONE,
    });
    chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: col,
        row: reply_y,
        modifiers: Modifiers::NONE,
    });
    chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: col,
        row: reply_y,
        modifiers: Modifiers::NONE,
    });
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(!chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row: buf.area.bottom() - 1,
        modifiers: Modifiers::NONE,
    }));
    let (still_collapsed, _) = render_rows(&mut chat, 72, 42);
    assert!(
        still_collapsed
            .iter()
            .any(|r| r.contains("▸ Worked for 1m 15s"))
    );

    // Level 2 expand shows Level 1 collapsed children indented by 2 spaces with 1-line spacing.
    click_row(&mut chat, group_y);
    let (l1_rows, l1_buf) = render_rows(&mut chat, 72, 42);
    let l1_screen = l1_rows.join("\n");
    let header_y = find_row(&l1_buf, "▾ Worked for 1m 15s · 2 tool calls").unwrap();
    let think_y = find_row(&l1_buf, "▸ Thinking · Plan step").unwrap();
    let shell_y = find_row(&l1_buf, "▸ $ shell · cargo test").unwrap();
    let patch_y = find_row(&l1_buf, "▸ ± apply_patch · Invalid patch: missing header").unwrap();
    assert_eq!(think_y, header_y + 2);
    assert_eq!(shell_y, think_y + 2);
    assert_eq!(patch_y, shell_y + 2);
    let header_x = (l1_buf.area.left()..l1_buf.area.right())
        .find(|&x| l1_buf[(x, header_y)].symbol() == "▾")
        .unwrap();
    let think_x = (l1_buf.area.left()..l1_buf.area.right())
        .find(|&x| l1_buf[(x, think_y)].symbol() == "▸")
        .unwrap();
    let shell_x = (l1_buf.area.left()..l1_buf.area.right())
        .find(|&x| l1_buf[(x, shell_y)].symbol() == "▸")
        .unwrap();
    assert_eq!(think_x, header_x + 2);
    assert_eq!(shell_x, header_x + 2);
    let think_t_x = (l1_buf.area.left()..l1_buf.area.right())
        .find(|&x| l1_buf[(x, think_y)].symbol() == "T")
        .unwrap();
    let think_p_x = (l1_buf.area.left()..l1_buf.area.right())
        .find(|&x| l1_buf[(x, think_y)].symbol() == "P")
        .unwrap();
    assert_eq!(l1_buf[(think_t_x, think_y)].fg, theme::INK_DIM);
    assert_eq!(l1_buf[(think_p_x, think_y)].fg, theme::INK_DIM);
    assert!(l1_rows[patch_y as usize].contains("invalid patch"));
    let err_badge_x = (l1_buf.area.left()..l1_buf.area.right())
        .find(|&x| l1_buf[(x, patch_y)].symbol() == "±")
        .unwrap();
    assert!(
        l1_buf[(err_badge_x, patch_y)]
            .modifier
            .contains(Modifier::BOLD)
    );
    assert!(!l1_screen.contains("line-1"), "screen:\n{l1_screen}");

    // Clicking shell card expands full 15 lines indented under group and keeps clean selection copy.
    click_row(&mut chat, shell_y);
    let (exp_rows, exp_buf) = render_rows(&mut chat, 72, 42);
    let exp_screen = exp_rows.join("\n");
    let shell_top_y = find_row(&exp_buf, "╭─ ▾ $ shell").unwrap();
    let shell_box_x = (exp_buf.area.left()..exp_buf.area.right())
        .find(|&x| exp_buf[(x, shell_top_y)].symbol() == "╭")
        .unwrap();
    assert_eq!(shell_box_x, header_x + 2);
    assert!(exp_screen.contains("line-1"), "screen:\n{exp_screen}");
    assert!(exp_screen.contains("line-15"), "screen:\n{exp_screen}");
    assert!(
        !exp_screen.contains("omitted"),
        "expanded finished card must not truncate:\n{exp_screen}"
    );
    assert!(exp_screen.contains("▸ Thinking · Plan step"));
    let line15_y = find_row(&exp_buf, "line-15").unwrap();
    let l15_start = (exp_buf.area.left()..exp_buf.area.right())
        .find(|&x| exp_buf[(x, line15_y)].symbol() == "l")
        .unwrap();
    let l15_end = l15_start + "line-15".len() as u16 - 1;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), l15_start),
        (MouseEventKind::Drag(MouseButton::Left), l15_end),
        (MouseEventKind::Up(MouseButton::Left), l15_end),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row: line15_y,
            modifiers: Modifiers::NONE,
        }));
    }
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL), &core),
        KeyAction::Copy(text) if text == "line-15"
    ));

    // Narrow viewports degrade nested group items safely without width underflow.
    let (w3_rows, _) = render_rows(&mut chat, 3, 20);
    assert!(w3_rows.iter().any(|r| r.contains('▸')));
    for w in [2, 6, 8] {
        let _ = render_rows(&mut chat, w, 12);
    }
    let _ = render_rows(&mut chat, 72, 42);

    // Clicking expanded card top border collapses it back.
    click_row(&mut chat, shell_top_y);
    let (re_rows, re_buf) = render_rows(&mut chat, 72, 42);
    assert!(!re_rows.join("\n").contains("line-15"));

    // Clicking thinking row expands it, clicking its ▾ Thinking header collapses it back.
    let think_y = find_row(&re_buf, "▸ Thinking · Plan step").unwrap();
    click_row(&mut chat, think_y);
    let (th_rows, th_buf) = render_rows(&mut chat, 72, 42);
    let th_screen = th_rows.join("\n");
    let th_header_y = find_row(&th_buf, "│ ▾ Thinking").unwrap();
    let th_t_x = (th_buf.area.left()..th_buf.area.right())
        .find(|&x| th_buf[(x, th_header_y)].symbol() == "T")
        .unwrap();
    assert_eq!(th_buf[(th_t_x, th_header_y)].fg, theme::INK_DIM);
    assert!(th_screen.contains("Detail"), "screen:\n{th_screen}");
    click_row(&mut chat, th_header_y);
    let (th_back, th_back_buf) = render_rows(&mut chat, 72, 42);
    assert!(!th_back.join("\n").contains("Detail"));

    // Ctrl+O expands all remaining collapsed cards & thinking; second Ctrl+O collapses all.
    let ctrl_o = KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL);
    chat.handle_key(ctrl_o, &core);
    let (all_open, _) = render_rows(&mut chat, 72, 52);
    let all_open_screen = all_open.join("\n");
    assert!(all_open_screen.contains("line-15") && all_open_screen.contains("Detail"));
    assert!(all_open_screen.contains("╭─ ▾ ± apply_patch"));

    chat.handle_key(ctrl_o, &core);
    let (all_closed, all_closed_buf) = render_rows(&mut chat, 72, 42);
    assert!(
        all_closed
            .join("\n")
            .contains("▸ Worked for 1m 15s · 2 tool calls")
    );
    assert!(!all_closed.join("\n").contains("▸ $ shell"));

    // Re-expand and collapse group directly via header click.
    let g_y = find_row(&all_closed_buf, "▸ Worked for 1m 15s").unwrap();
    click_row(&mut chat, g_y);
    let (_, open_buf) = render_rows(&mut chat, 72, 42);
    let g_open_y = find_row(&open_buf, "▾ Worked for 1m 15s").unwrap();
    click_row(&mut chat, g_open_y);
    let (closed_again, _) = render_rows(&mut chat, 72, 42);
    assert!(closed_again.join("\n").contains("▸ Worked for 1m 15s"));
    let _ = th_back_buf;
}

#[test]
fn running_turn_collapses_prior_items_while_keeping_active_items_expanded() {
    let mut chat = Chat::new("test-model".into());
    let running_shell = ToolCard::from_call(
        "c2".into(),
        EXEC_COMMAND_TOOL,
        &json!({ "command": "cargo check", "working_dir": "." }),
    );
    chat.view.exchanges.push(Exchange {
        prompt: "Build".into(),
        items: vec![
            ExchangeItem::Thinking("Old thought".into()),
            ExchangeItem::ToolCall(finished_shell("c1", "ls", "a\n", "exit 0", false)),
            ExchangeItem::ToolCall(running_shell),
            ExchangeItem::Thinking("Active thought".into()),
        ],
        exit: None,
        ..Exchange::default()
    });

    let (rows, _) = render_rows(&mut chat, 72, 30);
    let screen = rows.join("\n");
    assert!(
        screen.contains("▸ Thinking · Old thought"),
        "screen:\n{screen}"
    );
    assert!(screen.contains("▸ $ shell · ls"), "screen:\n{screen}");
    assert!(
        screen.contains("╭─ $ shell") && screen.contains("running…"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("│ Thinking") && screen.contains("Active thought"),
        "screen:\n{screen}"
    );
    assert!(
        !screen.contains("Worked for"),
        "running turn must not group-collapse:\n{screen}"
    );
}

#[test]
fn collapsed_card_summaries_cover_all_tool_kinds_and_width_boundaries() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    let mut stdin_input = ToolCard::from_call(
        "s1".into(),
        WRITE_STDIN_TOOL,
        &json!({ "session_id": 1, "input": "yes\n" }),
    );
    stdin_input.status = ToolCardStatus::Finished {
        summary: "exit 0".into(),
        is_error: false,
    };

    let mut stdin_cmd = ToolCard::from_call(
        "s2".into(),
        WRITE_STDIN_TOOL,
        &json!({ "session_id": 2, "input": "" }),
    );
    if let ToolCardKind::WriteStdin { command, .. } = &mut stdin_cmd.kind {
        *command = Some("cargo\nrun".into());
    }
    stdin_cmd.status = ToolCardStatus::Finished {
        summary: "exit 0".into(),
        is_error: false,
    };

    let mut stdin_empty = ToolCard::from_call(
        "s3".into(),
        WRITE_STDIN_TOOL,
        &json!({ "session_id": 3, "input": "" }),
    );
    stdin_empty.status = ToolCardStatus::Finished {
        summary: "exit 0".into(),
        is_error: false,
    };

    let mut patch_mixed = ToolCard::from_call(
        "p1".into(),
        APPLY_PATCH_TOOL,
        &json!({
            "input": "*** Begin Patch\n*** Add File: a.rs\n+one\n+two\n*** Update File: b.rs\n@@\n-old\n*** Delete File: c.rs\n*** End Patch"
        }),
    );
    patch_mixed.status = ToolCardStatus::Finished {
        summary: "3 files".into(),
        is_error: false,
    };

    let mut patch_del_only = ToolCard::from_call(
        "p2".into(),
        APPLY_PATCH_TOOL,
        &json!({ "input": "*** Begin Patch\n*** Delete File: gone.rs\n*** End Patch" }),
    );
    patch_del_only.status = ToolCardStatus::Finished {
        summary: "1 file".into(),
        is_error: false,
    };

    let mut patch_add_only = ToolCard::from_call(
        "p3".into(),
        APPLY_PATCH_TOOL,
        &json!({ "input": "*** Begin Patch\n*** Add File: add.rs\n+x\n+y\n*** End Patch" }),
    );
    patch_add_only.status = ToolCardStatus::Finished {
        summary: "1 file".into(),
        is_error: false,
    };

    let mut patch_sub_only = ToolCard::from_call(
        "p4".into(),
        APPLY_PATCH_TOOL,
        &json!({ "input": "*** Begin Patch\n*** Update File: sub.rs\n@@\n-gone\n*** End Patch" }),
    );
    patch_sub_only.status = ToolCardStatus::Finished {
        summary: "1 file".into(),
        is_error: false,
    };

    let mut view_img =
        ToolCard::from_call("v1".into(), VIEW_IMAGE_TOOL, &json!({ "path": "ui.png" }));
    view_img.status = ToolCardStatus::Finished {
        summary: "ok".into(),
        is_error: false,
    };

    let mut other = ToolCard::from_call("o1".into(), "custom_tool", &json!({ "a": 1 }));
    other.status = ToolCardStatus::Finished {
        summary: "done".into(),
        is_error: false,
    };

    chat.view.exchanges.push(Exchange {
        prompt: "Summaries".into(),
        items: vec![
            ExchangeItem::Thinking("   \n  ".into()),
            ExchangeItem::ToolCall(finished_shell("e1", "cargo\ntest", "", "exit 0", false)),
            ExchangeItem::ToolCall(stdin_input),
            ExchangeItem::ToolCall(stdin_cmd),
            ExchangeItem::ToolCall(stdin_empty),
            ExchangeItem::ToolCall(patch_mixed),
            ExchangeItem::ToolCall(patch_del_only),
            ExchangeItem::ToolCall(patch_add_only),
            ExchangeItem::ToolCall(patch_sub_only),
            ExchangeItem::ToolCall(view_img),
            ExchangeItem::ToolCall(other),
        ],
        exit: None,
        ..Exchange::default()
    });

    let (rows, _) = render_rows(&mut chat, 80, 34);
    let screen = rows.join("\n");
    assert!(screen.contains("▸ Thinking\n") || rows.iter().any(|r| r.trim() == "▸ Thinking"));
    assert!(
        screen.contains("▸ $ shell · cargo test"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("▸ $ shell #1 · stdin › yes\\n"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("▸ $ shell #2 · $ cargo run"),
        "screen:\n{screen}"
    );
    assert!(rows.iter().any(|r| r.contains("▸ $ shell #3")
        && !r.contains(" · ")
        && r.trim_end().ends_with("exit 0")));
    assert!(
        screen.contains("▸ ± apply_patch · A a.rs, M b.rs, D c.rs (+2 -1)"),
        "screen:\n{screen}"
    );
    assert!(
        rows.iter()
            .any(|r| r.contains("▸ ± apply_patch · D gone.rs") && !r.contains("(+0"))
    );
    assert!(
        screen.contains("▸ ± apply_patch · A add.rs (+2 -0)"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("▸ ± apply_patch · M sub.rs (+0 -1)"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("▸ ▣ view_image · ui.png"),
        "screen:\n{screen}"
    );
    assert!(
        screen.contains("▸ ⚙ custom_tool · {\"a\":1}"),
        "screen:\n{screen}"
    );

    // Width boundaries for collapsed single-line card layout.
    let mut single = Chat::new("test-model".into());
    single.view.exchanges.push(Exchange {
        prompt: "W".into(),
        items: vec![ExchangeItem::ToolCall(finished_shell(
            "w1",
            "cargo test --all",
            "out\n",
            "exit 0",
            false,
        ))],
        exit: None,
        ..Exchange::default()
    });
    // Body width 16 (9 + 6 + 2 - 1): truncated prefix only, no status.
    let (narrow_rows, _) = render_rows(&mut single, 20, 12);
    assert!(narrow_rows.iter().any(|r| r.contains("▸ $ shell")));
    assert!(!narrow_rows.iter().any(|r| r.contains("exit 0")));

    // Exact body width 17 (== 9 + 6 + 2): fits prefix + 2 spaces + status, no summary.
    let (exact_rows, _) = render_rows(&mut single, 21, 12);
    let exact_line = exact_rows.iter().find(|r| r.contains("▸ $ shell")).unwrap();
    assert!(
        exact_line.contains("▸ $ shell  exit 0"),
        "row: {exact_line:?}"
    );

    // Body width 20 (avail = 20 - 9 - 6 - 2 = 3, NOT > 3): prefix + right-aligned status, no summary.
    let (tight_rows, _) = render_rows(&mut single, 24, 12);
    let tight_line = tight_rows.iter().find(|r| r.contains("▸ $ shell")).unwrap();
    assert!(
        tight_line.contains("exit 0") && !tight_line.contains(" · "),
        "row: {tight_line:?}"
    );

    // Body width 21 (avail = 4 > 3): shows " · …" and right-aligned status.
    let (fit_rows, _) = render_rows(&mut single, 25, 12);
    let fit_line = fit_rows.iter().find(|r| r.contains("▸ $ shell")).unwrap();
    assert!(
        fit_line.contains(" · …") && fit_line.contains("exit 0"),
        "row: {fit_line:?}"
    );

    // Expanded finished card at very narrow width (< MIN_CARD_WIDTH) still toggles on click.
    single.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);
    let (tiny_rows, tiny_buf) = render_rows(&mut single, 10, 12);
    let tiny_y = find_row(&tiny_buf, "▾").expect("expanded narrow toggle");
    assert!(tiny_rows[tiny_y as usize].contains('▾'));
    click_row(&mut single, tiny_y);
    let (collapsed_tiny, _) = render_rows(&mut single, 10, 12);
    assert!(collapsed_tiny.iter().any(|r| r.contains('▸')));
}

#[test]
fn empty_chat_compaction_and_mouse_scroll_down_update_transcript() {
    let mut chat = Chat::new("test-model".into());
    chat.finish_compaction(CompactionOutcome {
        kind: CompactionKind::Summary,
        before_tokens: 1_000,
        after_tokens: 200,
    });
    assert_eq!(chat.view.exchanges.len(), 1);
    assert_eq!(chat.view.exchanges[0].items.len(), 1);

    chat.view.exchanges.push(Exchange {
        prompt: "Long".into(),
        items: vec![ExchangeItem::Reply(
            (1..=20)
                .map(|n| format!("paragraph-{n}"))
                .collect::<Vec<_>>()
                .join("\n\n"),
        )],
        exit: Some(TurnExitReason::Completed),
        ..Exchange::default()
    });
    let _ = render_rows(&mut chat, 40, 14);
    let pos = (
        chat.view.transcript.area.left(),
        chat.view.transcript.area.top(),
    );
    assert!(chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: pos.0,
        row: pos.1,
        modifiers: Modifiers::NONE,
    }));
    let scrolled_up = chat.view.transcript.scroll_percent();
    assert!(scrolled_up.is_some());
    assert!(chat.view.handle_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: pos.0,
        row: pos.1,
        modifiers: Modifiers::NONE,
    }));
    assert_eq!(chat.view.transcript.scroll_percent(), None);
}

#[test]
fn collapsed_whiteboard_patches_count_both_sides_and_fall_back_to_output() {
    for (patch, expected) in [
        ("@@\n-old\n+one\n+two", "+2 -1"),
        ("@@\n keep\n+new", "+1 -0"),
        ("@@\n-old\n keep", "+0 -1"),
        ("", "invalid patch"),
    ] {
        let mut card =
            ToolCard::from_call("edit".into(), "whiteboard_patch", &json!({"patch":patch}));
        card.status = ToolCardStatus::Finished {
            summary: "done".into(),
            is_error: false,
        };
        card.output = "invalid patch\nmore".into();
        let mut chat = Chat::new("mock".into());
        chat.view.exchanges.push(Exchange {
            prompt: "edit".into(),
            items: vec![ExchangeItem::ToolCall(card)],
            ..Default::default()
        });
        let (rows, _) = render_rows(&mut chat, 80, 14);
        assert!(rows.iter().any(|row| row.contains(expected)), "{rows:?}");
    }
}

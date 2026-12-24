mod archive;
mod ask_user;
mod collapse;
mod fixtures;
mod fork;
mod history;
mod images;
mod markdown;
mod models;
mod retry;
mod sessions;
use jarvix_core::{
    CompactionConfig, CompactionKind, CompactionOutcome, Core, ModelAdapter, ModelRequest,
    ModelStream, TurnEventKind, TurnExitReason,
};
use proptest::prelude::*;
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    layout::Position,
    style::{Color, Modifier},
    text::Span,
    widgets::ScrollDirection,
};
use serde_json::json;
use std::time::Duration;
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};

use super::{
    composer,
    state::{Activity, Chat, Exchange, ExchangeItem, KeyAction, Status, ToolCard, ToolCardStatus},
    theme, transcript, view,
};
use jarvix_transport::{
    apply_patch::APPLY_PATCH_TOOL,
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
};

const SETTLE: Duration = Duration::from_secs(1);

struct PendingAdapter;
impl ModelAdapter for PendingAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn row_text(buffer: &Buffer, y: u16) -> String {
    (buffer.area.left()..buffer.area.right())
        .map(|x| buffer[(x, y)].symbol())
        .collect()
}

fn find_row(buffer: &Buffer, needle: &str) -> Option<u16> {
    (buffer.area.top()..buffer.area.bottom()).find(|&y| row_text(buffer, y).contains(needle))
}

#[tokio::test]
async fn waits_for_the_current_turn_to_exit_before_submitting_the_next() {
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("test-model".into());
    let enter = KeyCode::Enter.into();
    let escape = KeyCode::Escape.into();

    chat.view.paste("First prompt");
    chat.handle_key(enter, &core);
    chat.handle_turn_event(events.try_recv().unwrap());
    assert!(matches!(chat.activity(), Some(Activity::Waiting)));
    assert!(chat.view.motion.is_running());

    chat.view.paste("Next prompt");
    chat.handle_key(escape, &core);
    assert!(matches!(chat.view.status(), Some(Status::Stop)));
    chat.handle_key(escape, &core);
    let exited = tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        exited.kind,
        TurnEventKind::Exited(TurnExitReason::Cancelled)
    );

    chat.handle_key(enter, &core);
    assert_eq!(chat.view.exchanges.len(), 1);
    assert_eq!(chat.view.input.lines(), &["Next prompt"]);

    chat.handle_turn_event(exited.clone());
    assert_eq!(chat.view.exchanges[0].exit, Some(TurnExitReason::Cancelled));
    assert!(chat.activity().is_none());
    assert!(!chat.view.motion.is_running());

    chat.handle_key(enter, &core);
    chat.handle_turn_event(events.try_recv().unwrap());
    chat.handle_turn_event(exited);
    assert_eq!(chat.view.exchanges.len(), 2);
    assert_eq!(chat.view.exchanges[1].prompt, "Next prompt");
    assert!(matches!(chat.activity(), Some(Activity::Waiting)));
}

#[test]
fn renders_the_landing_wordmark_and_positions_the_conversation_composer() {
    let mut terminal = Terminal::new(TestBackend::new(90, 30)).unwrap();
    let mut chat = Chat::new("deepseek::deepseek-flash".into());

    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();

    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(0, 0)].bg, Color::Reset);
    let art_top = find_row(buffer, "█").expect("JARVIX wordmark should be rendered");
    let landing_top = find_row(buffer, "╭").expect("composer box should be rendered");
    let landing_bottom = find_row(buffer, "╰").expect("composer bottom should be rendered");
    assert!(art_top < landing_top);
    assert!(landing_top >= 12);
    assert!(landing_bottom < buffer.area.bottom() - 4);

    chat.view.exchanges.push(Exchange {
        prompt: "First prompt".into(),
        ..Exchange::default()
    });
    terminal
        .draw(|frame| view::render(frame, &mut chat, Duration::ZERO))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert!(find_row(buffer, "First prompt").is_some());
    assert_eq!(find_row(buffer, "╰"), Some(buffer.area.bottom() - 2));
}

#[test]
fn scrollbar_reaches_both_ends_of_the_transcript() {
    let mut terminal = Terminal::new(TestBackend::new(28, 10)).unwrap();
    let mut chat = Chat::new("test-model".into());
    chat.view.exchanges.push(Exchange {
        prompt: "A prompt that wraps before the reply begins".into(),
        items: vec![ExchangeItem::Reply(
            "First line\nNext line\nThird line\nLast reply line".into(),
        )],
        ..Exchange::default()
    });

    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let area = chat.view.transcript.area;
    let track = area.right() - 1;
    let body_left = area.left();
    let first = area.top();
    let last = area.bottom() - 1;
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(body_left, last)].symbol(), "L");
    assert_eq!(buffer[(track, last)].symbol(), "┃");
    assert_eq!(buffer[(body_left, area.bottom())].symbol(), "╭");
    assert_eq!(buffer[(track, area.bottom())].symbol(), "╮");
    assert_eq!(buffer[(body_left, buffer.area.bottom() - 2)].symbol(), "╰");

    let wheel = Position::new(track, last);
    assert!(chat.view.transcript.scroll_at(wheel, -3));
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    assert_eq!(terminal.backend().buffer()[(track, last)].symbol(), "│");
    assert!(chat.view.transcript.scroll_percent().is_some());

    chat.view.transcript.scroll_page(ScrollDirection::Backward);
    chat.view.transcript.scroll_page(ScrollDirection::Backward);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(body_left, first)].symbol(), "┃");
    assert_eq!(buffer[(track, first)].symbol(), "┃");
    assert!(row_text(buffer, buffer.area.bottom() - 1).contains("↑ 0%"));

    chat.view.transcript.scroll_page(ScrollDirection::Forward);
    chat.view.transcript.scroll_page(ScrollDirection::Forward);
    chat.view.transcript.scroll_page(ScrollDirection::Forward);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(body_left, last)].symbol(), "L");
    assert_eq!(buffer[(track, last)].symbol(), "┃");
    assert_eq!(chat.view.transcript.scroll_percent(), None);

    terminal.backend_mut().resize(22, 11);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let area = chat.view.transcript.area;
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(area.left(), area.bottom() - 1)].symbol(), "L");
    assert_eq!(buffer[(area.right() - 1, area.bottom() - 1)].symbol(), "┃");
    assert_eq!(buffer[(area.right() - 1, area.bottom())].symbol(), "╮");

    terminal.backend_mut().resize(60, 24);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let area = chat.view.transcript.area;
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(area.left(), area.top())].symbol(), "┃");
    assert_eq!(buffer[(area.right() - 1, area.bottom() - 1)].symbol(), " ");
}

#[test]
fn scrolling_up_keeps_the_visible_rows_until_returning_to_the_bottom() {
    let mut terminal = Terminal::new(TestBackend::new(28, 10)).unwrap();
    let mut chat = Chat::new("test-model".into());
    chat.view.exchanges.push(Exchange {
        prompt: "Prompt".into(),
        items: vec![ExchangeItem::Reply(
            "First line\nSecond line\nThird line\nFourth line\nFifth line".into(),
        )],
        ..Exchange::default()
    });
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let area = chat.view.transcript.area;
    let top_left = (area.left(), area.top());
    assert_eq!(terminal.backend().buffer()[top_left].symbol(), " ");

    chat.view.transcript.scroll_page(ScrollDirection::Backward);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    assert_eq!(terminal.backend().buffer()[top_left].symbol(), "┃");

    let ExchangeItem::Reply(reply) = &mut chat.view.exchanges[0].items[0] else {
        unreachable!();
    };
    reply.push_str("\nSixth line");
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    assert_eq!(terminal.backend().buffer()[top_left].symbol(), "┃");

    chat.view.transcript.scroll_page(ScrollDirection::Forward);
    chat.view.transcript.scroll_page(ScrollDirection::Forward);
    let ExchangeItem::Reply(reply) = &mut chat.view.exchanges[0].items[0] else {
        unreachable!();
    };
    reply.push_str("\nNewest line");
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(top_left.0, area.bottom() - 1)].symbol(), "N");
    assert_eq!(buffer[(area.right() - 1, area.bottom() - 1)].symbol(), "┃");
}

#[test]
fn copying_a_transcript_selection_preserves_source_text_after_reflow() {
    let core = Core::new(PendingAdapter);
    let mut terminal = Terminal::new(TestBackend::new(24, 15)).unwrap();
    let mut chat = Chat::new("test-model".into());
    let message = "你好 alpha beta gamma delta\n  next line";
    chat.view.exchanges.push(Exchange {
        prompt: message.into(),
        items: vec![ExchangeItem::Reply("Tail".into())],
        ..Exchange::default()
    });
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();

    let left = chat.view.transcript.area.left();
    let first = find_row(terminal.backend().buffer(), "alpha").unwrap();
    let last = find_row(terminal.backend().buffer(), "next line").unwrap();
    assert!(last > first + 1);
    for (kind, column, row) in [
        (MouseEventKind::Down(MouseButton::Left), left + 12, last),
        (MouseEventKind::Drag(MouseButton::Left), left + 3, first),
        (MouseEventKind::Up(MouseButton::Left), left + 3, first),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: Modifiers::NONE
        }));
    }

    terminal.backend_mut().resize(56, 15);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let first = find_row(buffer, "alpha").unwrap();
    assert!(
        buffer[(left + 2, first)]
            .modifier
            .contains(Modifier::REVERSED)
    );
    assert!(!buffer[(left, first)].modifier.contains(Modifier::REVERSED));

    let copy = KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL);
    assert!(matches!(chat.handle_key(copy, &core), KeyAction::Copy(text) if text == message));

    let reply = find_row(buffer, "Tail").unwrap();
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), left + 1),
        (MouseEventKind::Drag(MouseButton::Left), left + 2),
        (MouseEventKind::Up(MouseButton::Left), left + 2),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row: reply,
            modifiers: Modifiers::NONE,
        }));
    }
    chat.view.exchanges[0].items.push(ExchangeItem::Thinking(
        "This arrived after the selection".into(),
    ));
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    assert!(matches!(chat.handle_key(copy, &core), KeyAction::Copy(text) if text == "ai"));
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(matches!(chat.handle_key(copy, &core), KeyAction::Continue));
    assert!(matches!(chat.handle_key(copy, &core), KeyAction::Quit));
}

#[test]
fn composer_grows_with_multiline_input_and_caps_height() {
    let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
    let mut chat = Chat::new("deepseek::deepseek-flash".into());
    chat.view.exchanges.push(Exchange {
        prompt: "Hello".into(),
        items: vec![ExchangeItem::Reply("Hi".into())],
        ..Exchange::default()
    });

    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let single_line_transcript = chat.view.transcript.area.height;

    chat.view.paste("line 1\nline 2\nline 3");
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let three_line_transcript = chat.view.transcript.area.height;
    assert_eq!(single_line_transcript - three_line_transcript, 2);

    chat.view.paste("\n4\n5\n6\n7\n8\n9");
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let capped_transcript = chat.view.transcript.area.height;
    assert_eq!(single_line_transcript - capped_transcript, 5);
}

#[test]
fn renders_monochrome_hierarchy_for_prompt_thinking_reply_and_error() {
    let core = Core::new(PendingAdapter);
    let mut terminal = Terminal::new(TestBackend::new(64, 22)).unwrap();
    let mut chat = Chat::new("deepseek::deepseek-flash".into());
    chat.view.exchanges.push(Exchange {
        prompt: "Explain tokio broadcast".into(),
        items: vec![
            ExchangeItem::Thinking("Review lagged semantics".into()),
            ExchangeItem::Reply("Receivers see RecvError::Lagged.".into()),
        ],
        exit: Some(TurnExitReason::Failed("network timeout".into())),
        ..Exchange::default()
    });

    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let collapsed = terminal.backend().buffer();
    assert!(
        (collapsed.area.top()..collapsed.area.bottom())
            .any(|y| row_text(collapsed, y).contains("▸ Thought"))
    );

    chat.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();

    assert!(!row_text(buffer, 0).contains("Jarvix"));
    assert!(!row_text(buffer, 0).contains("deepseek::deepseek-flash"));

    let area = chat.view.transcript.area;
    let prompt_y = area.top();
    assert_eq!(buffer[(area.left(), prompt_y)].symbol(), "┃");
    assert_eq!(buffer[(area.left(), prompt_y)].bg, Color::Reset);
    assert_eq!(buffer[(0, 0)].bg, Color::Reset);

    let full_transcript: Vec<_> = (area.top()..area.bottom())
        .map(|y| row_text(buffer, y))
        .collect();
    assert!(full_transcript.iter().any(|r| r.contains("│ ▾ Thinking")));
    assert!(
        full_transcript
            .iter()
            .any(|r| r.contains("│ Review lagged semantics"))
    );
    assert!(
        full_transcript
            .iter()
            .any(|r| r.contains("Receivers see RecvError::Lagged."))
    );
    assert!(full_transcript.iter().any(|r| r.contains("┃ Error")));
    assert!(
        full_transcript
            .iter()
            .any(|r| r.contains("┃ network timeout"))
    );

    let composer_top = area.bottom() + 1;
    assert_eq!(buffer[(area.left(), composer_top)].symbol(), "╭");
    assert_eq!(buffer[(area.left(), composer_top)].bg, Color::Reset);
    assert_eq!(buffer[(area.left() + 2, composer_top + 1)].symbol(), "›");
    assert_eq!(buffer[(area.left() + 2, composer_top + 1)].bg, Color::Reset);
}

#[test]
fn tool_cards_differentiate_tools_cap_output_and_copy_clean_text() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    let mut running_exec = ToolCard::from_call(
        "c0".into(),
        EXEC_COMMAND_TOOL,
        &json!({
            "command": "cargo build",
            "working_dir": "/repo",
            "timeout_ms": 5000
        }),
    );
    running_exec.output = (1..=14).map(|n| format!("line-{n}\n")).collect();

    let mut exec_card = ToolCard::from_call(
        "c1".into(),
        EXEC_COMMAND_TOOL,
        &json!({
            "command": "cargo test",
            "working_dir": "/repo",
            "timeout_ms": 5000
        }),
    );
    exec_card.output = (1..=14).map(|n| format!("done-{n}\n")).collect();
    exec_card.status = super::state::ToolCardStatus::Finished {
        summary: "exit 1".into(),
        is_error: true,
    };

    let mut stdin_card = ToolCard::from_call(
        "c2".into(),
        WRITE_STDIN_TOOL,
        &json!({
            "session_id": 1,
            "input": "\x03",
            "timeout_ms": 5000
        }),
    );
    stdin_card.output = "interrupted_payload\n".into();

    chat.view.exchanges.push(Exchange {
        prompt: "Run checks".into(),
        items: vec![
            ExchangeItem::ToolCall(running_exec),
            ExchangeItem::ToolCall(exec_card),
            ExchangeItem::ToolCall(stdin_card),
        ],
        ..Exchange::default()
    });

    let mut terminal = Terminal::new(TestBackend::new(72, 42)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rows: Vec<_> = (0..buffer.area.bottom())
        .map(|y| row_text(buffer, y))
        .collect();

    assert!(
        rows.iter()
            .any(|r| r.contains("╭─ $ shell") && r.contains("running…"))
    );
    assert!(rows.iter().any(|r| r.contains("… 4 lines omitted")));
    assert!(!rows.iter().any(|r| r.contains("line-4")));
    assert!(rows.iter().any(|r| r.contains("line-5")));
    assert!(rows.iter().any(|r| r.contains("line-14")));
    assert!(
        rows.iter()
            .any(|r| r.contains("▸ $ shell · cargo test") && r.contains("exit 1"))
    );
    assert!(!rows.iter().any(|r| r.contains("done-14")));
    assert!(
        rows.iter()
            .any(|r| r.contains("╭─ $ shell #1") && r.contains("running…"))
    );
    assert!(rows.iter().any(|r| r.contains("stdin › ^C")));

    // Selecting inside a bordered tool card must copy raw output without box borders.
    let payload_row = find_row(buffer, "interrupted_payload").unwrap();
    let start_col = (buffer.area.left()..buffer.area.right())
        .find(|&x| buffer[(x, payload_row)].symbol() == "i")
        .unwrap();
    let end_col = start_col + "interrupted_payload".len() as u16 - 1;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), start_col),
        (MouseEventKind::Drag(MouseButton::Left), end_col),
        (MouseEventKind::Up(MouseButton::Left), end_col),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row: payload_row,
            modifiers: Modifiers::NONE,
        }));
    }
    let copy = KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL);
    assert!(
        matches!(chat.handle_key(copy, &core), KeyAction::Copy(text) if text == "interrupted_payload")
    );

    // Narrow viewports degrade cards gracefully without clipping border corners past width.
    terminal.backend_mut().resize(6, 10);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let narrow = terminal.backend().buffer();
    let narrow_rows: Vec<_> = (0..narrow.area.bottom())
        .map(|y| row_text(narrow, y))
        .collect();
    assert!(narrow_rows.iter().any(|r| r.contains("…")));
}

#[test]
fn apply_patch_tool_card_renders_operations_and_copies_output() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());

    let running_card = ToolCard::from_call(
        "p1".into(),
        APPLY_PATCH_TOOL,
        &json!({
            "input": "*** Begin Patch\n*** Add File: src/new.rs\n+fn main() {}\n*** End Patch"
        }),
    );

    let mut done_card = ToolCard::from_call(
        "p2".into(),
        APPLY_PATCH_TOOL,
        &json!({
            "input": "*** Begin Patch\n*** Update File: Cargo.toml\n@@\n-a\n+b\n*** End Patch"
        }),
    );
    done_card.output = "M Cargo.toml\n".into();
    done_card.status = ToolCardStatus::Finished {
        summary: "1 file".into(),
        is_error: false,
    };

    chat.view.exchanges.push(Exchange {
        prompt: "Edit files".into(),
        items: vec![
            ExchangeItem::ToolCall(running_card),
            ExchangeItem::ToolCall(done_card),
        ],
        ..Exchange::default()
    });

    let mut terminal = Terminal::new(TestBackend::new(64, 24)).unwrap();
    chat.handle_key(KeyEvent::new(KeyCode::Char('o'), Modifiers::CONTROL), &core);
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let rows: Vec<_> = (0..buffer.area.bottom())
        .map(|y| row_text(buffer, y))
        .collect();

    assert!(
        rows.iter()
            .any(|r| r.contains("╭─ ± apply_patch") && r.contains("running…"))
    );
    assert!(rows.iter().any(|r| r.contains("A src/new.rs")));
    assert!(
        rows.iter()
            .any(|r| r.contains("╭─ ▾ ± apply_patch") && r.contains("1 file"))
    );
    assert!(!rows.iter().any(|r| r.contains("├")));

    let file_row = find_row(buffer, "M Cargo.toml").unwrap();
    let start_col = (buffer.area.left()..buffer.area.right())
        .find(|&x| buffer[(x, file_row)].symbol() == "M")
        .unwrap();
    let end_col = start_col + "M Cargo.toml".len() as u16 - 1;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), start_col),
        (MouseEventKind::Drag(MouseButton::Left), end_col),
        (MouseEventKind::Up(MouseButton::Left), end_col),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column,
            row: file_row,
            modifiers: Modifiers::NONE,
        }));
    }
    let copy = KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL);
    assert!(
        matches!(chat.handle_key(copy, &core), KeyAction::Copy(text) if text == "M Cargo.toml")
    );
}

fn printable_text() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 \u{4e00}-\u{9fff}.,!?-]{0,40}"
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn truncate_to_width_never_exceeds_target_cell_width(
        text in printable_text(),
        max_width in 0usize..64,
    ) {
        let out = transcript::truncate_to_width(&text, max_width);
        let original_width = Span::raw(text.as_str()).width();
        let truncated_width = Span::raw(out.as_str()).width();

        prop_assert!(truncated_width <= max_width);
        if original_width <= max_width {
            prop_assert_eq!(out, text);
        } else if max_width == 0 {
            prop_assert!(out.is_empty());
        } else {
            let prefix = out.strip_suffix('…');
            prop_assert!(prefix.is_some());
            prop_assert!(text.starts_with(prefix.unwrap()));
        }
    }

    #[test]
    fn composer_height_respects_bounds_and_is_monotonic(
        lines in prop::collection::vec(printable_text(), 0..=10),
        extra in printable_text(),
        width in 0u16..100,
        max_height in 0u16..30,
    ) {
        let mut editor = composer::new_editor();
        editor.insert_str(lines.join("\n"));
        let h1 = composer::height(&editor, width, max_height);
        if max_height == 0 {
            prop_assert_eq!(h1, 0);
        } else {
            prop_assert!((1..=max_height).contains(&h1));
        }

        editor.insert_newline();
        editor.insert_str(extra);
        let h2 = composer::height(&editor, width, max_height);
        prop_assert!(h1 <= h2);
        prop_assert!(h2 <= max_height);
    }

    #[test]
    fn tool_card_rendering_preserves_alignment_and_output_cap_for_arbitrary_inputs(
        is_stdin in any::<bool>(),
        cmd in printable_text(),
        cwd in printable_text(),
        line_count in 0usize..=20,
        width in 1u16..100,
        height in 1u16..40,
    ) {
        let mut card = if is_stdin {
            ToolCard::from_call(
                "c1".into(),
                WRITE_STDIN_TOOL,
                &json!({"session_id": 1, "input": cmd, "timeout_ms": 1000}),
            )
        } else {
            ToolCard::from_call(
                "c1".into(),
                EXEC_COMMAND_TOOL,
                &json!({"command": cmd, "working_dir": cwd, "timeout_ms": 1000}),
            )
        };
        card.output = (0..line_count).map(|i| format!("L{i}\n")).collect();

        let mut chat = Chat::new("test-model".into());
        chat.view.exchanges.push(Exchange {
            prompt: "p".into(),
            items: vec![ExchangeItem::ToolCall(card)],
            ..Exchange::default()
        });
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| view::render(frame, &mut chat, SETTLE))
            .unwrap();

        if width >= 36 && height >= 24 && line_count > 10 {
            let area = chat.view.transcript.area;
            let buffer = terminal.backend().buffer();
            let rows: Vec<_> = (area.top()..area.bottom())
                .map(|y| row_text(buffer, y))
                .collect();
            let omitted = line_count - 10;
            let expected_notice = if omitted == 1 {
                "… 1 line omitted".to_owned()
            } else {
                format!("… {omitted} lines omitted")
            };
            prop_assert!(
                rows.iter().any(|r| r.contains(&expected_notice)),
                "expected {expected_notice:?} in rows: {rows:?}",
            );
            let last_line = format!("L{}", line_count - 1);
            prop_assert!(rows.iter().any(|r| r.contains(&last_line)));
            prop_assert!(!rows.iter().any(|r| r.contains("│ L0 ")));

            let (tl, tr, bl, br) = ("╭", "╮", "╰", "╯");
            let top_y = (area.top()..area.bottom()).find(|&y| {
                buffer[(area.left(), y)].symbol() == tl
            });
            let bottom_y = (area.top()..area.bottom()).find(|&y| {
                buffer[(area.left(), y)].symbol() == bl
            });
            prop_assert!(top_y.is_some());
            prop_assert!(bottom_y.is_some());
            let top_right = (area.left()..area.right())
                .rfind(|&x| buffer[(x, top_y.unwrap())].symbol() == tr);
            let bottom_right = (area.left()..area.right())
                .rfind(|&x| buffer[(x, bottom_y.unwrap())].symbol() == br);
            prop_assert!(top_right.is_some());
            prop_assert_eq!(top_right, bottom_right);
        }
    }

    #[test]
    fn transcript_selection_copy_is_invariant_across_arbitrary_width_reflow(
        words in prop::collection::vec("[a-zA-Z0-9\u{4e00}-\u{9fff}]{2,6}", 2..=8),
        w1 in 24u16..70,
        w2 in 16u16..90,
    ) {
        let core = Core::new(PendingAdapter);
        let prompt = words.join(" ");
        let mut chat = Chat::new("test-model".into());
        chat.view.exchanges.push(Exchange {
            prompt: prompt.clone(),
            items: vec![ExchangeItem::Reply("ok".into())],
            ..Exchange::default()
        });
        let mut terminal = Terminal::new(TestBackend::new(w1, 20)).unwrap();
        terminal
            .draw(|frame| view::render(frame, &mut chat, SETTLE))
            .unwrap();

        let area = chat.view.transcript.area;
        let start = Position::new(area.left() + 2, area.top());
        let end_col = area.left() + 2 + (area.width.saturating_sub(5)).min(6);
        let end = Position::new(end_col, area.top());
        for (kind, pos) in [
            (MouseEventKind::Down(MouseButton::Left), start),
            (MouseEventKind::Drag(MouseButton::Left), end),
            (MouseEventKind::Up(MouseButton::Left), end),
        ] {
            chat.view.handle_mouse(MouseEvent {
                kind,
                column: pos.x,
                row: pos.y,
                modifiers: Modifiers::NONE,
            });
        }

        let copy = KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL);
        let KeyAction::Copy(before) = chat.handle_key(copy, &core) else {
            prop_assert!(false, "expected non-empty selection before resize");
            unreachable!();
        };

        terminal.backend_mut().resize(w2, 20);
        terminal
            .draw(|frame| view::render(frame, &mut chat, SETTLE))
            .unwrap();

        let KeyAction::Copy(after) = chat.handle_key(copy, &core) else {
            prop_assert!(false, "expected selection to survive resize");
            unreachable!();
        };

        prop_assert_eq!(&before, &after);
        prop_assert!(!before.is_empty());
        prop_assert!(prompt.contains(&before), "copied {before:?} not in {prompt:?}");
    }
}

#[test]
fn context_usage_hides_on_empty_session_and_renders_below_composer_bottom_right() {
    let mut chat = Chat::new("test-model".into());
    chat.set_compaction_config(CompactionConfig {
        context_window: Some(100_000),
        max_output_tokens: Some(8_192),
    });
    chat.set_context_tokens(42_000);
    assert_eq!(chat.view.context_tokens, 0);

    chat.view.context_tokens = 42_000;
    let mut terminal = Terminal::new(TestBackend::new(80, 16)).unwrap();
    let draw_screen = |term: &mut Terminal<TestBackend>, chat: &mut Chat| {
        term.draw(|frame| view::render(frame, chat, SETTLE))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let text = (0..16)
            .map(|y| row_text(&buf, y))
            .collect::<Vec<_>>()
            .join("\n");
        (buf, text)
    };
    let fg_of = |buf: &Buffer, y: u16, token: &str| {
        let row = row_text(buf, y);
        let x = row[..row.find(token).unwrap()].chars().count() as u16;
        buf[(x, y)].fg
    };

    assert!(!draw_screen(&mut terminal, &mut chat).1.contains("42%"));
    chat.show_error("empty session error".into());
    assert!(!draw_screen(&mut terminal, &mut chat).1.contains("42%"));

    let reply = (0..30)
        .map(|i| format!("Line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    chat.view.submit_error = None;
    chat.view.exchanges.push(Exchange {
        prompt: "hello".into(),
        items: vec![ExchangeItem::Reply(reply)],
        ..Exchange::default()
    });
    chat.set_context_tokens(42_000);
    assert_eq!(chat.view.context_tokens, 42_000);

    let (buf, _) = draw_screen(&mut terminal, &mut chat);
    let composer_bottom_y = (0..16)
        .find(|&y| row_text(&buf, y).contains('╰'))
        .expect("composer bottom border");
    let composer_bottom = row_text(&buf, composer_bottom_y);
    let status_y = composer_bottom_y + 1;
    let status_row = row_text(&buf, status_y);
    assert!(!composer_bottom.contains("42%"));
    assert!(status_row.trim_end().ends_with("42%"));
    assert_eq!(
        status_row.trim_end().chars().count() - 1,
        composer_bottom.chars().position(|ch| ch == '╯').unwrap()
    );

    for _ in 0..3 {
        chat.view.transcript.scroll_page(ScrollDirection::Backward);
    }
    let (scrolled_buf, _) = draw_screen(&mut terminal, &mut chat);
    let scrolled_row = row_text(&scrolled_buf, status_y);
    assert!(scrolled_row.trim_end().ends_with("↑ 0% · 42%"));

    chat.view.transcript.follow_latest();
    let config = CompactionConfig {
        context_window: Some(1_000_000),
        max_output_tokens: Some(64_000),
    };
    let prune_at = config.thresholds().unwrap().prune_at;
    chat.set_compaction_config(config);

    chat.set_context_tokens(prune_at - 1);
    let (dim_buf, _) = draw_screen(&mut terminal, &mut chat);
    assert_eq!(fg_of(&dim_buf, status_y, "83%"), theme::INK_DIM);

    chat.set_context_tokens(prune_at);
    let (warn_buf, _) = draw_screen(&mut terminal, &mut chat);
    assert_eq!(fg_of(&warn_buf, status_y, "83%"), theme::INK_STRONG);

    chat.begin_compaction();
    let (busy_buf, _) = draw_screen(&mut terminal, &mut chat);
    let busy_row = row_text(&busy_buf, status_y);
    assert!(busy_row.contains("· Compacting…") && busy_row.trim_end().ends_with("83%"));
    assert_eq!(fg_of(&busy_buf, status_y, "83%"), theme::INK_DIM);

    chat.finish_compaction(CompactionOutcome {
        kind: CompactionKind::Drop,
        before_tokens: 910_000,
        after_tokens: 600_000,
    });
    assert!(matches!(
        chat.view.exchanges.last().and_then(|e| e.items.last()),
        Some(ExchangeItem::Notice(n)) if n.contains("Trimmed oldest messages")
    ));
}

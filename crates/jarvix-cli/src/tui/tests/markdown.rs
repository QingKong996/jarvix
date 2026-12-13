use jarvix_core::Core;
use ratatui::{
    Terminal,
    backend::TestBackend,
    style::{Color, Modifier},
};
use serde_json::json;
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};

use super::{PendingAdapter, SETTLE, find_row, row_text};
use crate::{
    tui::{
        state::{Chat, Exchange, ExchangeItem, KeyAction, ToolCard, ToolCardStatus},
        view,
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
fn streaming_incomplete_markdown_renders_safely_at_narrow_widths() {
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
            .any(|r| r.contains("╭─ ▣ view_image") && r.contains("640x480"))
    );
    assert!(rows.iter().any(|r| r.contains("ui.png")));
}

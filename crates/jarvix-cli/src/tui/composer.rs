use jarvix_transport::ReasoningEffort;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Padding},
};
use ratatui_textarea::{Input, Key, TextArea, WrapMode};
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::theme;

const MAX_CONTENT_LINES: u16 = 6;
const MIN_BORDERED_WIDTH: u16 = 6;
const MIN_BORDERED_HEIGHT: u16 = 3;
const GUTTER_WIDTH: u16 = 2;

pub(super) fn new_editor() -> TextArea<'static> {
    let mut input = TextArea::default();
    input.set_style(theme::body());
    input.set_cursor_line_style(Style::new());
    input.set_cursor_style(theme::editor_cursor());
    input.set_selection_style(theme::editor_selection());
    input.set_wrap_mode(WrapMode::WordOrGlyph);
    input
}

pub(super) fn height(input: &TextArea<'_>, width: u16, max_height: u16) -> u16 {
    if max_height == 0 {
        return 0;
    }
    let bordered = max_height >= MIN_BORDERED_HEIGHT && width >= MIN_BORDERED_WIDTH;
    let chrome_width = if bordered {
        2 + 2 + GUTTER_WIDTH
    } else if width > GUTTER_WIDTH {
        GUTTER_WIDTH
    } else {
        0
    };
    let text_width = usize::from(width.saturating_sub(chrome_width).max(1));
    let lines = wrapped_line_count(input, text_width).clamp(1, MAX_CONTENT_LINES);
    if bordered {
        lines
            .saturating_add(2)
            .min(max_height)
            .max(MIN_BORDERED_HEIGHT)
    } else {
        lines.min(max_height).max(1)
    }
}

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    input: &TextArea<'_>,
    busy: bool,
    model: &str,
    effort: Option<ReasoningEffort>,
    recipient: Option<&str>,
) {
    if area.is_empty() {
        return;
    }

    let bordered = area.height >= MIN_BORDERED_HEIGHT && area.width >= MIN_BORDERED_WIDTH;
    let inner = if bordered {
        let mut block = Block::bordered()
            .border_type(BorderType::Rounded)
            .padding(Padding::horizontal(1))
            .border_style(theme::composer_border(busy));
        if let Some(id) = recipient {
            block = block.title_top(Line::styled(format!(" {id} "), theme::user_line()));
        }
        let border_budget = usize::from(area.width.saturating_sub(4));
        if let Some(badge) = model_badge(model, effort, busy, border_budget) {
            block = block.title_bottom(badge.right_aligned());
        }
        let inner = block.inner(area);
        frame.render_widget(block, area);
        inner
    } else {
        area
    };

    if inner.is_empty() {
        return;
    }

    if inner.width > GUTTER_WIDTH {
        let [gutter, editor] =
            Layout::horizontal([Constraint::Length(GUTTER_WIDTH), Constraint::Min(1)]).areas(inner);
        frame.render_widget(
            Line::from(Span::styled("›", theme::composer_prompt(busy))),
            gutter,
        );
        frame.render_widget(input, editor);
    } else {
        frame.render_widget(input, inner);
    }
}

fn model_badge(
    model: &str,
    effort: Option<ReasoningEffort>,
    busy: bool,
    max_width: usize,
) -> Option<Line<'static>> {
    let trimmed = model.trim();
    if trimmed.is_empty() || max_width < 6 {
        return None;
    }
    let model_style = if busy { theme::dim() } else { theme::muted() };
    let effort_style = if busy { theme::dim() } else { theme::body() };
    let inner_budget = max_width.saturating_sub(2);
    if let Some(effort) = effort {
        let tag = format!("[{}]", effort.as_str());
        let tag_width = Span::raw(tag.as_str()).width();
        if tag_width + 2 < inner_budget {
            let model_budget = inner_budget - tag_width - 1;
            let fitted_model = truncate_right(trimmed, model_budget);
            return Some(Line::from(vec![
                Span::raw(" "),
                Span::styled(fitted_model, model_style),
                Span::raw(" "),
                Span::styled(tag, effort_style),
                Span::raw(" "),
            ]));
        }
    }
    let fitted_model = truncate_right(trimmed, inner_budget);
    Some(Line::from(vec![
        Span::raw(" "),
        Span::styled(fitted_model, model_style),
        Span::raw(" "),
    ]))
}

fn truncate_right(text: &str, max_width: usize) -> String {
    if Span::raw(text).width() <= max_width {
        return text.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".into();
    }
    let limit = max_width - 1;
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let slice: &str = ch.encode_utf8(&mut buf);
        let ch_width = Span::raw(slice).width();
        if width + ch_width > limit {
            break;
        }
        out.push(ch);
        width += ch_width;
    }
    out.push('…');
    out
}

fn wrapped_line_count(input: &TextArea<'_>, width: usize) -> u16 {
    let mut total: usize = 0;
    for line in input.lines() {
        let rows = if line.is_empty() {
            1
        } else {
            textwrap::wrap(line, width).len().max(1)
        };
        total = total.saturating_add(rows);
        if total >= usize::from(MAX_CONTENT_LINES) {
            return MAX_CONTENT_LINES;
        }
    }
    total.max(1) as u16
}

pub(super) fn editor_input(
    KeyEvent {
        code, modifiers, ..
    }: KeyEvent,
) -> Input {
    let key = match code {
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Tab | KeyCode::BackTab => Key::Tab,
        KeyCode::Delete => Key::Delete,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Function(n) => Key::F(n),
        _ => Key::Null,
    };
    Input {
        key,
        ctrl: modifiers.contains(Modifiers::CONTROL),
        alt: modifiers.contains(Modifiers::ALT),
        shift: modifiers.contains(Modifiers::SHIFT) || code == KeyCode::BackTab,
    }
}

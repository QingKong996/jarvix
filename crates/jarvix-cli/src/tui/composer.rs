use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Padding},
};
use ratatui_textarea::{TextArea, WrapMode};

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

pub(super) fn render(frame: &mut Frame, area: Rect, input: &TextArea<'_>, busy: bool) {
    if area.is_empty() {
        return;
    }

    let bordered = area.height >= MIN_BORDERED_HEIGHT && area.width >= MIN_BORDERED_WIDTH;
    let inner = if bordered {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .padding(Padding::horizontal(1))
            .border_style(theme::composer_border(busy));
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

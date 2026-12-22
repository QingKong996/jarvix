use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::truncate_preview;
use crate::tui::{state::ForkPicker, theme};

pub(super) fn render(frame: &mut Frame, inner: Rect, picker: &ForkPicker) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    frame.render_widget(Line::styled("Fork", theme::brand()), header);
    if picker.points.is_empty() {
        frame.render_widget(Line::styled("No messages to fork", theme::dim()), body);
        frame.render_widget(Line::styled("esc", theme::dim()), footer);
        return;
    }
    let rows = usize::from(body.height);
    let start = (picker.selected + 1).saturating_sub(rows);
    let lines = picker
        .points
        .iter()
        .enumerate()
        .skip(start)
        .take(rows)
        .map(|(row, point)| {
            let (marker, style) = if row == picker.selected {
                ("▸ ", theme::brand())
            } else {
                ("  ", theme::body())
            };
            let prefix = point
                .turn_number
                .map_or_else(String::new, |turn| format!("#{turn}  "));
            let suffix = if point.is_latest { "  [latest]" } else { "" };
            let budget = usize::from(body.width)
                .saturating_sub(2 + prefix.len() + suffix.len())
                .max(1);
            let mut spans = vec![Span::styled(marker, style)];
            if !prefix.is_empty() {
                spans.push(Span::styled(prefix, theme::dim()));
            }
            spans.push(Span::styled(
                truncate_preview(&point.preview, budget),
                style,
            ));
            if !suffix.is_empty() {
                spans.push(Span::styled(suffix, theme::dim()));
            }
            Line::from(spans)
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(lines), body);
    frame.render_widget(
        Line::styled("↑↓ select  enter fork  esc", theme::dim()),
        footer,
    );
}

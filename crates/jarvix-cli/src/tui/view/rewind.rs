use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::truncate_preview;
use crate::tui::{
    state::{RewindPicker, RewindStep, format_local_time},
    theme,
};

pub(super) fn render(frame: &mut Frame, inner: Rect, picker: &RewindPicker) {
    let [header, body] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(inner);

    frame.render_widget(
        Paragraph::new(Line::from(Span::styled("Rewind", theme::brand()))),
        header,
    );

    if picker.entries.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("No checkpoints", theme::dim()))),
            body,
        );
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let max_rows = usize::from(body.height.max(1));
    let reserved_for_modes = match picker.step {
        RewindStep::SelectCheckpoint => 0,
        RewindStep::SelectMode { .. } => 5,
    };
    let list_budget = max_rows.saturating_sub(reserved_for_modes).max(1);
    let start = if picker.selected >= list_budget {
        picker.selected + 1 - list_budget
    } else {
        0
    };
    let end = (start + list_budget).min(picker.entries.len());

    let width = usize::from(body.width);
    for (idx, entry) in picker.entries[start..end].iter().enumerate() {
        let global_idx = start + idx;
        let selected = global_idx == picker.selected;
        let marker = if selected { "▸ " } else { "  " };
        let tag = entry.kind.tag();
        let time = format_local_time(entry.created_at);
        let diff_text = match entry.diff {
            Some(diff) => diff.format_compact(),
            None => "[chat only]".into(),
        };
        let diff_text = if entry.skipped.is_empty() {
            diff_text
        } else {
            format!("{diff_text} · Skipped {}", entry.skipped.join(", "))
        };
        let meta_width = marker.len() + tag.len() + 1 + diff_text.len() + time.len() + 6;
        let label_budget = width.saturating_sub(meta_width).max(12);
        let label = truncate_preview(&entry.label, label_budget);
        let label_style = if selected {
            theme::brand()
        } else {
            theme::body()
        };
        lines.push(Line::from(vec![
            Span::styled(marker, label_style),
            Span::styled(format!("{tag} "), theme::dim()),
            Span::styled(label, label_style),
            Span::styled(format!("  {diff_text}  {time}"), theme::dim()),
        ]));
    }

    if let RewindStep::SelectMode { mode_index } = picker.step
        && let Some(entry) = picker.selected_entry()
    {
        lines.push(Line::default());
        for (idx, mode) in entry.available_modes().into_iter().enumerate() {
            let active = idx == mode_index;
            let marker = if active { "  ▸ " } else { "    " };
            let style = if active { theme::brand() } else { theme::dim() };
            lines.push(Line::from(Span::styled(
                format!("{marker}{}", mode.label()),
                style,
            )));
        }
    }

    frame.render_widget(Paragraph::new(lines), body);
}

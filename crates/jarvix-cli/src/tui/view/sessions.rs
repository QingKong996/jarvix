use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::truncate_preview;
use crate::{
    session::{format_local_time, short_id},
    tui::{
        state::{
            ArchiveActionButton, ArchivePicker, DeleteConfirm, SessionActionButton, SessionPicker,
        },
        theme,
    },
};

pub(super) fn render_sessions(frame: &mut Frame, inner: Rect, picker: &SessionPicker) {
    let top_pad = u16::from(inner.height >= 14);
    let header_height = u16::from(inner.height >= 3);
    let gap_height = u16::from(inner.height >= 6);
    let footer_height = u16::from(inner.height >= 4);
    let [_, header, _, list_area, footer] = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Length(header_height),
        Constraint::Length(gap_height),
        Constraint::Min(1),
        Constraint::Length(footer_height),
    ])
    .areas(inner);

    if header_height > 0 {
        frame.render_widget(Line::styled("Sessions", theme::brand()), header);
    }

    if picker.entries.is_empty() {
        frame.render_widget(Line::styled("No sessions", theme::muted()), list_area);
    } else {
        let visible_rows = list_area.height as usize;
        let start = picker
            .selected
            .saturating_add(1)
            .saturating_sub(visible_rows);
        let width = list_area.width as usize;
        let lines: Vec<Line<'_>> = picker
            .entries
            .iter()
            .enumerate()
            .skip(start)
            .take(visible_rows)
            .map(|(index, entry)| {
                let selected = index == picker.selected;
                let row_confirm = picker
                    .confirm_delete
                    .as_ref()
                    .filter(|confirm| selected && confirm.id == entry.id);
                let actions = build_row_actions(
                    "[Archive]",
                    selected && picker.action == SessionActionButton::Archive,
                    selected && picker.action == SessionActionButton::Delete,
                    selected,
                    row_confirm,
                );
                render_row(
                    selected,
                    entry.id == picker.current_id,
                    &entry.id,
                    format_local_time(entry.updated_at),
                    entry.turns,
                    &entry.preview,
                    actions,
                    width,
                )
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), list_area);
    }

    if footer_height > 0 {
        let hints = if picker.confirm_delete.is_some() {
            "←→ select  y confirm  n/esc cancel"
        } else if picker.entries.is_empty() {
            "esc"
        } else {
            "↑↓ select  ←→ action  enter run  a archive  d delete  esc"
        };
        render_footer(frame, footer, picker.notice.as_deref(), hints);
    }
}

pub(super) fn render_archive(frame: &mut Frame, inner: Rect, picker: &ArchivePicker) {
    let top_pad = u16::from(inner.height >= 14);
    let header_height = u16::from(inner.height >= 3);
    let gap_height = u16::from(inner.height >= 6);
    let footer_height = u16::from(inner.height >= 4);
    let [_, header, _, list_area, footer] = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Length(header_height),
        Constraint::Length(gap_height),
        Constraint::Min(1),
        Constraint::Length(footer_height),
    ])
    .areas(inner);

    if header_height > 0 {
        frame.render_widget(Line::styled("Archive", theme::brand()), header);
    }

    if picker.entries.is_empty() {
        frame.render_widget(
            Line::styled("No archived sessions", theme::muted()),
            list_area,
        );
    } else {
        let visible_rows = list_area.height as usize;
        let start = picker
            .selected
            .saturating_add(1)
            .saturating_sub(visible_rows);
        let width = list_area.width as usize;
        let lines: Vec<Line<'_>> = picker
            .entries
            .iter()
            .enumerate()
            .skip(start)
            .take(visible_rows)
            .map(|(index, entry)| {
                let selected = index == picker.selected;
                let row_confirm = picker
                    .confirm_delete
                    .as_ref()
                    .filter(|confirm| selected && confirm.id == entry.id);
                let actions = build_row_actions(
                    "[Restore]",
                    selected && picker.action == ArchiveActionButton::Restore,
                    selected && picker.action == ArchiveActionButton::Delete,
                    selected,
                    row_confirm,
                );
                render_row(
                    selected,
                    false,
                    &entry.id,
                    format_local_time(entry.archived_at),
                    entry.turns,
                    &entry.preview,
                    actions,
                    width,
                )
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), list_area);
    }

    if footer_height > 0 {
        let hints = if picker.confirm_delete.is_some() {
            "←→ select  y confirm  n/esc cancel"
        } else if picker.entries.is_empty() {
            "esc"
        } else {
            "↑↓ select  ←→ action  enter run  r restore  d delete  esc"
        };
        render_footer(frame, footer, picker.notice.as_deref(), hints);
    }
}

fn build_row_actions(
    primary_label: &'static str,
    primary_focused: bool,
    delete_focused: bool,
    row_selected: bool,
    confirm: Option<&DeleteConfirm>,
) -> Vec<Span<'static>> {
    if let Some(confirm) = confirm {
        return vec![
            Span::styled(
                "[Cancel]",
                if confirm.confirm_focused {
                    theme::dim()
                } else {
                    theme::brand()
                },
            ),
            Span::raw("  "),
            Span::styled("[Confirm]", theme::danger(confirm.confirm_focused)),
        ];
    }
    let primary_style = if primary_focused {
        theme::brand()
    } else if row_selected {
        theme::muted()
    } else {
        theme::dim()
    };
    vec![
        Span::styled(primary_label, primary_style),
        Span::raw("  "),
        Span::styled("[Delete]", theme::danger(delete_focused)),
    ]
}

#[allow(clippy::too_many_arguments)]
fn render_row<'a>(
    selected: bool,
    current: bool,
    id: &'a str,
    time: String,
    turns: usize,
    preview: &'a str,
    actions: Vec<Span<'static>>,
    width: usize,
) -> Line<'a> {
    let prefix = if selected { "▸ " } else { "  " };
    let short = short_id(id);
    let turns = format!("{turns}t");
    let mut spans = vec![
        Span::styled(
            prefix,
            if selected {
                theme::brand()
            } else {
                theme::dim()
            },
        ),
        Span::styled(
            short,
            if selected {
                theme::user_line()
            } else {
                theme::muted()
            },
        ),
        Span::raw("  "),
        Span::styled(time, theme::dim()),
        Span::raw("  "),
        Span::styled(turns, theme::dim()),
    ];
    if current {
        spans.push(Span::styled(" ●", theme::notice()));
    }

    let action_width: usize = actions.iter().map(Span::width).sum();
    let mut used: usize = spans.iter().map(Span::width).sum();
    let show_actions = used + 2 + action_width <= width;
    let preview_limit = if show_actions {
        width.saturating_sub(used + 2 + action_width + 2)
    } else {
        width.saturating_sub(used + 2)
    };
    if !preview.is_empty() && preview_limit > 0 {
        let shown = truncate_preview(preview, preview_limit);
        let shown_width = Span::raw(shown.as_str()).width();
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            shown,
            if selected {
                theme::user_line()
            } else {
                theme::muted()
            },
        ));
        used += 2 + shown_width;
    }

    if show_actions {
        let pad = width.saturating_sub(used + action_width).max(2);
        spans.push(Span::raw(" ".repeat(pad)));
        spans.extend(actions);
    }
    Line::from(spans)
}

fn render_footer(frame: &mut Frame, area: Rect, notice: Option<&str>, hints: &str) {
    if let Some(notice) = notice {
        frame.render_widget(
            Line::styled(
                truncate_preview(notice, area.width as usize),
                theme::notice(),
            ),
            area,
        );
        return;
    }
    frame.render_widget(
        Line::styled(truncate_preview(hints, area.width as usize), theme::dim()),
        area,
    );
}

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::truncate_preview;
use crate::tui::{
    state::{SubagentsPanel, agent_label},
    theme,
};
use jarvix_transport::subagent::SubagentStatus;

const MIN_CONVERSATION_WITH_SIDEBAR_WIDTH: u16 = 92;

pub(super) fn sidebar_width(total_width: u16, visible: bool) -> u16 {
    if !visible || total_width < MIN_CONVERSATION_WITH_SIDEBAR_WIDTH {
        return 0;
    }
    if total_width >= 124 { 34 } else { 30 }
}

pub(super) fn render(frame: &mut Frame, area: Rect, panel: &mut SubagentsPanel) {
    if area.width < 12 || area.height < 3 {
        panel.clear_area();
        return;
    }

    let [content, _, rule_col] = Layout::horizontal([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    let rule_lines: Vec<Line<'static>> = (0..rule_col.height)
        .map(|_| Line::styled("│", Style::new().fg(theme::RULE)))
        .collect();
    frame.render_widget(Paragraph::new(rule_lines), rule_col);

    let [header_row, sep_row, body_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(content);

    let width = usize::from(content.width);
    let total = panel.count();
    let running = panel.running_count();
    let counter = if total == 0 {
        "0".to_owned()
    } else if running > 0 {
        format!("{running}/{total}")
    } else {
        total.to_string()
    };
    let title = "Subagents";
    let pad = width.saturating_sub(Span::raw(title).width() + Span::raw(&counter).width());
    frame.render_widget(
        Line::from(vec![
            Span::styled(title, theme::user_line().add_modifier(Modifier::BOLD)),
            Span::raw(" ".repeat(pad)),
            Span::styled(counter, theme::dim()),
        ]),
        header_row,
    );
    frame.render_widget(
        Line::styled("─".repeat(width), Style::new().fg(theme::RULE)),
        sep_row,
    );

    let (mut lines, starts) = build_rows(panel, width.saturating_sub(2));
    let selected = starts[panel.selected()];
    for (index, line) in lines.iter_mut().enumerate() {
        let marker = if index != selected {
            "  "
        } else if panel.focused() {
            "❯ "
        } else {
            "· "
        };
        line.spans
            .insert(0, Span::styled(marker, theme::user_line()));
        if index == selected && panel.focused() {
            line.style = theme::user_line().add_modifier(Modifier::BOLD | Modifier::REVERSED);
        }
    }
    let page = usize::from(body_area.height);
    let max_scroll = lines.len().saturating_sub(page);
    panel.set_layout(body_area, max_scroll, starts);
    let start = panel.scroll_offset().min(max_scroll);
    let visible: Vec<Line<'static>> = lines.into_iter().skip(start).take(page).collect();
    frame.render_widget(Paragraph::new(visible), body_area);
}

fn build_rows(panel: &SubagentsPanel, width: usize) -> (Vec<Line<'static>>, Vec<usize>) {
    let mut rows = vec![
        Line::styled("All", theme::body()),
        Line::styled("Main", theme::body()),
    ];
    let mut starts = vec![0, 1];
    for label in panel.saved_labels() {
        starts.push(rows.len());
        rows.push(Line::styled(truncate_preview(label, width), theme::muted()));
    }
    let detail_width = width.saturating_sub(2);
    for item in panel.items() {
        rows.push(Line::default());
        starts.push(rows.len());
        let (icon, icon_style, title_style) = status_styles(item.status);
        let mut label = agent_label(&item.id, item.name.as_deref());
        if item.depth > 2 {
            label.push_str(&format!(" ← {}", item.parent_agent_id));
        }
        let label = truncate_preview(&label, detail_width);
        rows.push(Line::from(vec![
            Span::styled(format!("{icon} "), icon_style),
            Span::styled(label, title_style),
        ]));

        let (meta, meta_style) = match item.status {
            SubagentStatus::Running => {
                let text = item
                    .current_activity
                    .clone()
                    .unwrap_or_else(|| "running".into());
                (text, theme::muted())
            }
            SubagentStatus::Failed => {
                let text = match &item.last_error {
                    Some(error) => format!("failed · {error}"),
                    None => "failed".into(),
                };
                (text, theme::danger(false))
            }
            other => (
                format!("{} · {}t", other.as_str(), item.turns_completed),
                theme::dim(),
            ),
        };
        rows.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(truncate_preview(&meta, detail_width), meta_style),
        ]));

        let preview = match item.status {
            SubagentStatus::Idle | SubagentStatus::Waiting | SubagentStatus::Interrupted => item
                .last_reply_preview
                .as_deref()
                .filter(|text| !text.is_empty())
                .unwrap_or(item.task_preview.as_str()),
            _ => item.task_preview.as_str(),
        };
        if !preview.is_empty() {
            rows.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(truncate_preview(preview, detail_width), theme::dim()),
            ]));
        }
    }
    (rows, starts)
}

fn status_styles(status: SubagentStatus) -> (&'static str, Style, Style) {
    match status {
        SubagentStatus::Running => (
            "●",
            theme::user_line().add_modifier(Modifier::BOLD),
            theme::user_line(),
        ),
        SubagentStatus::Waiting => ("◌", theme::muted(), theme::muted()),
        SubagentStatus::Idle => ("○", theme::dim(), theme::body()),
        SubagentStatus::Interrupted => ("◐", theme::notice(), theme::user_line()),
        SubagentStatus::Failed => ("!", theme::danger(true), theme::danger(false)),
        SubagentStatus::Killed => ("×", theme::dim(), theme::dim()),
    }
}

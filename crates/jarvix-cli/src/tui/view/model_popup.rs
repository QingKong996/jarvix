use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

use super::{
    super::{
        state::{EffortPicker, ModelPopup},
        theme,
    },
    truncate_preview,
};
use jarvix_transport::models::{format_cost, format_modalities, format_token_count};

const MAX_POPUP_ROWS: u16 = 8;

pub(super) fn render(
    frame: &mut Frame,
    bounds: Rect,
    composer_area: Rect,
    popup: &ModelPopup,
    prefer_below: bool,
) {
    if bounds.is_empty() || composer_area.width < 4 {
        return;
    }

    let indent = if composer_area.height >= 3 && composer_area.width >= 6 {
        "  "
    } else {
        ""
    };
    let width = composer_area.width as usize;

    let desired_body = match &popup.effort {
        None => {
            let count = popup.rows().len().max(1) as u16;
            let header = u16::from(!popup.query.is_empty());
            header + count.min(MAX_POPUP_ROWS) + 2
        }
        Some(picker) => 1 + (picker.choices.len().max(1) as u16).min(MAX_POPUP_ROWS) + 1,
    };

    let below_space = bounds.bottom().saturating_sub(composer_area.bottom());
    let above_space = composer_area.top().saturating_sub(bounds.top());
    let place_below = if prefer_below {
        below_space >= desired_body || below_space >= above_space
    } else {
        above_space < desired_body && below_space > above_space
    };

    let available = if place_below {
        below_space
    } else {
        above_space
    };
    if available == 0 {
        return;
    }

    let show_rule = !place_below && available > desired_body;
    let height = desired_body
        .saturating_add(u16::from(show_rule))
        .min(available);
    let y = if place_below {
        composer_area.bottom()
    } else {
        composer_area.top().saturating_sub(height)
    };
    let area = Rect::new(composer_area.x, y, composer_area.width, height);

    let mut lines: Vec<Line<'_>> = Vec::with_capacity(height as usize);
    if show_rule {
        lines.push(Line::styled(
            "─".repeat(width),
            Style::new().fg(theme::RULE),
        ));
    }

    let content_budget = height.saturating_sub(u16::from(show_rule)) as usize;
    let show_footer = content_budget >= 2;
    let body_budget = content_budget.saturating_sub(usize::from(show_footer));

    match &popup.effort {
        None => {
            push_model_list(&mut lines, popup, indent, width, body_budget);
        }
        Some(picker) => push_effort_list(&mut lines, picker, indent, width, body_budget),
    }

    if show_footer {
        lines.push(build_footer(popup, indent, width));
    }

    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines), area);
}

fn push_model_list<'a>(
    lines: &mut Vec<Line<'a>>,
    popup: &'a ModelPopup,
    indent: &'static str,
    width: usize,
    budget: usize,
) {
    if budget == 0 {
        return;
    }
    let mut rows_left = budget;
    let active = &popup.active;
    if rows_left >= 2 {
        let mut header = vec![Span::raw(indent), Span::styled("Main  ", theme::brand())];
        let effort = active.effort.map_or("default", |value| value.as_str());
        let used = header.iter().map(Span::width).sum::<usize>() + effort.len() + 3;
        let spec = truncate_preview(&active.spec, width.saturating_sub(used));
        header.push(Span::styled(format!("{spec} [{effort}]"), theme::muted()));
        lines.push(Line::from(header));
        rows_left -= 1;
    }
    if !popup.query.is_empty() && rows_left >= 2 {
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled("› ", theme::dim()),
            Span::styled(popup.query.as_str(), theme::user_line()),
        ]));
        rows_left -= 1;
    }

    let rows = popup.rows();
    if rows.is_empty() {
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled("No models", theme::muted()),
        ]));
        return;
    }

    let visible_rows = rows_left.min(usize::from(MAX_POPUP_ROWS));
    let start = popup
        .selected_model
        .saturating_add(1)
        .saturating_sub(visible_rows);

    let provider_col = rows
        .iter()
        .map(|item| Span::raw(format!("[{}]", item.provider_id)).width())
        .max()
        .unwrap_or(0)
        .min(width / 4);
    let model_col = rows
        .iter()
        .map(|item| Span::raw(item.model_id.as_str()).width())
        .max()
        .unwrap_or(0)
        .min(width / 3);

    for (row_idx, item) in rows.into_iter().enumerate().skip(start).take(visible_rows) {
        let selected = row_idx == popup.selected_model;
        let current = item.spec == active.spec;
        let label_style = if selected {
            theme::brand()
        } else {
            theme::muted()
        };
        let mut spans = vec![
            Span::raw(indent),
            Span::styled(if selected { "▸ " } else { "  " }, label_style),
            Span::styled(if current { "● " } else { "  " }, theme::notice()),
        ];
        let provider_tag = format!("[{}]", item.provider_id);
        let p_pad = provider_col
            .saturating_sub(Span::raw(provider_tag.as_str()).width())
            .saturating_add(2);
        spans.extend([
            Span::styled(provider_tag, theme::skill_tag(true, selected)),
            Span::raw(" ".repeat(p_pad)),
            Span::styled(item.model_id.as_str(), label_style),
        ]);
        let used: usize = spans.iter().map(Span::width).sum();
        let mut meta_parts = Vec::new();
        if let Some(ctx) = item.context_window {
            meta_parts.push(format!("{} ctx", format_token_count(ctx)));
        }
        if let Some(modalities) = format_modalities(&item.input_modalities) {
            meta_parts.push(modalities);
        }
        if let Some(cost) = item.cost.as_ref().and_then(format_cost) {
            meta_parts.push(cost);
        }
        if item.reasoning {
            meta_parts.push("[reasoning]".into());
        }
        if item.display_name != item.model_id {
            meta_parts.push(item.display_name.clone());
        }
        let meta = meta_parts.join("  ");
        let m_pad = model_col
            .saturating_sub(Span::raw(item.model_id.as_str()).width())
            .saturating_add(2);
        if !meta.is_empty() && used + m_pad < width {
            let remaining = width - used - m_pad;
            spans.push(Span::raw(" ".repeat(m_pad)));
            spans.push(Span::styled(
                truncate_preview(&meta, remaining),
                theme::dim(),
            ));
        }
        lines.push(Line::from(spans));
    }
}

pub(super) fn push_effort_list<'a>(
    lines: &mut Vec<Line<'a>>,
    picker: &EffortPicker,
    indent: &'static str,
    width: usize,
    budget: usize,
) {
    if budget == 0 {
        return;
    }
    let mut rows_left = budget;
    if rows_left >= 2 {
        let title = truncate_preview(
            &format!("{:?} · {}", picker.role, picker.spec),
            width.saturating_sub(indent.len() + 9),
        );
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(title, theme::brand()),
            Span::raw("  "),
            Span::styled("effort", theme::dim()),
        ]));
        rows_left -= 1;
    }

    let visible_rows = rows_left.min(usize::from(MAX_POPUP_ROWS));
    let start = picker
        .selected
        .saturating_add(1)
        .saturating_sub(visible_rows);
    for (idx, choice) in picker
        .choices
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_rows)
    {
        let selected = idx == picker.selected;
        let current = picker.current == Some(idx);
        let label = choice.label();
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(
                if selected { "▸ " } else { "  " },
                if selected {
                    theme::brand()
                } else {
                    theme::dim()
                },
            ),
            Span::styled(
                if current { "● " } else { "  " },
                if current {
                    theme::notice()
                } else {
                    theme::dim()
                },
            ),
            Span::styled(
                label,
                if selected {
                    theme::brand()
                } else {
                    theme::muted()
                },
            ),
        ]));
    }
}

fn build_footer<'a>(popup: &'a ModelPopup, indent: &'static str, width: usize) -> Line<'a> {
    let available = width.saturating_sub(indent.len());
    if let Some(notice) = &popup.notice {
        return Line::from(vec![
            Span::raw(indent),
            Span::styled(truncate_preview(notice, available), theme::notice()),
        ]);
    }
    let hints = match &popup.effort {
        None => "↑↓ select  enter next  ctrl+r refresh  esc",
        Some(_) => "↑↓ select  enter apply  esc back",
    };
    Line::from(vec![
        Span::raw(indent),
        Span::styled(truncate_preview(hints, available), theme::dim()),
    ])
}

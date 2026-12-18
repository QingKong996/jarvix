use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

use super::{
    super::{
        state::{ModelFormState, ModelPopup, ModelPopupStep},
        theme,
    },
    model_form::build_model_form_lines,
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

    let desired_body = match &popup.step {
        ModelPopupStep::SelectModel => {
            let count = popup.filtered_indices().len().max(1) as u16;
            let header = u16::from(!popup.query.is_empty());
            header + count.min(MAX_POPUP_ROWS) + 1
        }
        ModelPopupStep::SelectEffort { choices, .. } => {
            1 + (choices.len().max(1) as u16).min(MAX_POPUP_ROWS) + 1
        }
        ModelPopupStep::EditDetail(_) => 1 + 9 + 1,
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

    match &popup.step {
        ModelPopupStep::SelectModel => {
            push_model_list(&mut lines, popup, indent, width, body_budget);
        }
        ModelPopupStep::SelectEffort {
            model,
            choices,
            selected,
        } => {
            push_effort_list(
                &mut lines,
                popup,
                model,
                choices,
                *selected,
                indent,
                width,
                body_budget,
            );
        }
        ModelPopupStep::EditDetail(form) => {
            push_model_detail_form(&mut lines, form, indent, width, body_budget);
        }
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
    if !popup.query.is_empty() && rows_left >= 2 {
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled("› ", theme::dim()),
            Span::styled(popup.query.as_str(), theme::user_line()),
        ]));
        rows_left -= 1;
    }

    let indices = popup.filtered_indices();
    if indices.is_empty() {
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

    let provider_col = indices
        .iter()
        .map(|&idx| Span::raw(format!("[{}]", popup.models[idx].provider_id)).width())
        .max()
        .unwrap_or(0)
        .min(width / 4);
    let model_col = indices
        .iter()
        .map(|&idx| Span::raw(popup.models[idx].model_id.as_str()).width())
        .max()
        .unwrap_or(0)
        .min(width / 3);

    for (row_idx, &idx) in indices.iter().enumerate().skip(start).take(visible_rows) {
        let item = &popup.models[idx];
        let selected = row_idx == popup.selected_model;
        let active = item.spec == popup.active_model;
        let prefix = if selected { "▸ " } else { "  " };
        let marker = if active { "● " } else { "  " };
        let provider_tag = format!("[{}]", item.provider_id);
        let p_pad = provider_col
            .saturating_sub(Span::raw(provider_tag.as_str()).width())
            .saturating_add(2);

        let mut spans = vec![
            Span::raw(indent),
            Span::styled(
                prefix,
                if selected {
                    theme::brand()
                } else {
                    theme::dim()
                },
            ),
            Span::styled(
                marker,
                if active {
                    theme::notice()
                } else {
                    theme::dim()
                },
            ),
            Span::styled(provider_tag, theme::skill_tag(true, selected)),
            Span::raw(" ".repeat(p_pad)),
            Span::styled(
                item.model_id.as_str(),
                if selected {
                    theme::brand()
                } else {
                    theme::muted()
                },
            ),
        ];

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

#[allow(clippy::too_many_arguments)]
fn push_effort_list<'a>(
    lines: &mut Vec<Line<'a>>,
    popup: &'a ModelPopup,
    model: &'a jarvix_transport::models::ModelChoice,
    choices: &[Option<jarvix_transport::ReasoningEffort>],
    selected_idx: usize,
    indent: &'static str,
    width: usize,
    budget: usize,
) {
    if budget == 0 {
        return;
    }
    let mut rows_left = budget;
    if rows_left >= 2 {
        let title = truncate_preview(&model.spec, width.saturating_sub(indent.len() + 9));
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(title, theme::brand()),
            Span::raw("  "),
            Span::styled("effort", theme::dim()),
        ]));
        rows_left -= 1;
    }

    let visible_rows = rows_left.min(usize::from(MAX_POPUP_ROWS));
    let start = selected_idx.saturating_add(1).saturating_sub(visible_rows);
    for (idx, choice) in choices.iter().enumerate().skip(start).take(visible_rows) {
        let selected = idx == selected_idx;
        let current = model.spec == popup.active_model && *choice == popup.active_effort;
        let label = choice.map_or("default", |effort| effort.as_str());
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

fn push_model_detail_form<'a>(
    lines: &mut Vec<Line<'a>>,
    form: &'a ModelFormState,
    indent: &'static str,
    width: usize,
    budget: usize,
) {
    if budget == 0 {
        return;
    }
    let mut rows_left = budget;
    if rows_left >= 2 {
        let title = format!("Model · {}::{}", form.provider_id, form.model_id);
        lines.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(
                truncate_preview(&title, width.saturating_sub(indent.len())),
                theme::brand(),
            ),
        ]));
        rows_left -= 1;
    }
    let rows = build_model_form_lines(form, indent);
    let start = form.field.saturating_add(1).saturating_sub(rows_left);
    lines.extend(rows.into_iter().skip(start).take(rows_left));
}

fn build_footer<'a>(popup: &'a ModelPopup, indent: &'static str, width: usize) -> Line<'a> {
    let available = width.saturating_sub(indent.len());
    if let Some(notice) = &popup.notice {
        return Line::from(vec![
            Span::raw(indent),
            Span::styled(truncate_preview(notice, available), theme::notice()),
        ]);
    }
    let hints = match &popup.step {
        ModelPopupStep::SelectModel => "↑↓ select  enter next  ctrl+e edit  ctrl+r refresh  esc",
        ModelPopupStep::SelectEffort { .. } => "↑↓ select  enter apply  esc back",
        ModelPopupStep::EditDetail(_) => "↑↓ field  ←→ select  space toggle  enter save  esc back",
    };
    Line::from(vec![
        Span::raw(indent),
        Span::styled(truncate_preview(hints, available), theme::dim()),
    ])
}

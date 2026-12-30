use jarvix_transport::ReasoningEffort;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::Paragraph,
};

use super::super::{state::ModelFormState, theme};
use jarvix_transport::config::Modality;

#[derive(Clone, Copy)]
enum ModelFieldView<'a> {
    Text(&'a str),
    Bool(bool),
    Modalities,
    Efforts,
}

pub(super) fn render_model_form(frame: &mut Frame, area: Rect, form: &ModelFormState) {
    let mut lines = build_model_form_lines(form, "");
    let save_focused = form.field == lines.len();
    lines.push(Line::raw(""));
    lines.push(action_line("[Save]", save_focused));
    let active_row = form.field + usize::from(save_focused);
    let start = (active_row + 1).saturating_sub(area.height as usize);
    frame.render_widget(Paragraph::new(lines).scroll((start as u16, 0)), area);
}

pub(super) fn build_model_form_lines<'a>(
    form: &'a ModelFormState,
    indent: &'static str,
) -> Vec<Line<'a>> {
    const LABEL_COL: usize = 10;
    let rows = [
        ("Model ID", ModelFieldView::Text(form.model_id.as_str())),
        ("Name", ModelFieldView::Text(form.name.as_str())),
        (
            "Context",
            ModelFieldView::Text(form.context_window.as_str()),
        ),
        (
            "Max Output",
            ModelFieldView::Text(form.max_output_tokens.as_str()),
        ),
        ("Modalities", ModelFieldView::Modalities),
        ("In $/1M", ModelFieldView::Text(form.cost_input.as_str())),
        ("Out $/1M", ModelFieldView::Text(form.cost_output.as_str())),
        ("Reasoning", ModelFieldView::Bool(form.reasoning)),
        ("Efforts", ModelFieldView::Efforts),
        ("Subagent", ModelFieldView::Bool(form.subagent)),
    ];
    rows.into_iter()
        .enumerate()
        .map(|(index, (label, field))| {
            let active = index == form.field;
            let pad = LABEL_COL.saturating_sub(label.len()).saturating_add(2);
            let mut spans = Vec::new();
            if !indent.is_empty() {
                spans.push(Span::raw(indent));
            }
            spans.push(Span::styled(
                if active { "▸ " } else { "  " },
                if active { theme::brand() } else { theme::dim() },
            ));
            spans.push(Span::styled(
                label,
                if active {
                    theme::brand()
                } else {
                    theme::muted()
                },
            ));
            spans.push(Span::raw(" ".repeat(pad)));
            match field {
                ModelFieldView::Text(value) => {
                    spans.push(Span::styled(
                        if value.is_empty() { "—" } else { value },
                        if active {
                            theme::user_line()
                        } else if value.is_empty() {
                            theme::dim()
                        } else {
                            theme::body()
                        },
                    ));
                    if active {
                        spans.push(Span::styled("█", theme::dim()));
                    }
                }
                ModelFieldView::Bool(value) => {
                    push_choice_spans(&mut spans, &[("false", !value), ("true", value)], active);
                }
                ModelFieldView::Modalities => {
                    let items: Vec<_> = Modality::ALL
                        .iter()
                        .map(|modality| (modality.as_str(), form.has_modality(*modality)))
                        .collect();
                    push_multi_select_spans(&mut spans, &items, form.modality_cursor, active);
                }
                ModelFieldView::Efforts if !form.reasoning => {
                    spans.push(Span::styled("—", theme::dim()));
                }
                ModelFieldView::Efforts => {
                    let items: Vec<_> = ReasoningEffort::ALL
                        .iter()
                        .map(|effort| (effort.as_str(), form.has_effort(*effort)))
                        .collect();
                    push_multi_select_spans(&mut spans, &items, form.effort_cursor, active);
                }
            }
            Line::from(spans)
        })
        .collect()
}

pub(super) fn render_form_rows(
    frame: &mut Frame,
    area: Rect,
    rows: &[(&str, &str, bool)],
    actions: &[&str],
    active_field: usize,
) {
    let label_col = rows
        .iter()
        .map(|(label, _, _)| label.len())
        .max()
        .unwrap_or(0);
    let mut lines: Vec<Line<'_>> = rows
        .iter()
        .enumerate()
        .map(|(index, (label, value, editable))| {
            let active = index == active_field;
            let prefix = if active { "▸ " } else { "  " };
            let pad = label_col.saturating_sub(label.len()).saturating_add(2);
            let mut spans = vec![
                Span::styled(prefix, if active { theme::brand() } else { theme::dim() }),
                Span::styled(
                    *label,
                    if active {
                        theme::brand()
                    } else {
                        theme::muted()
                    },
                ),
                Span::raw(" ".repeat(pad)),
                Span::styled(
                    if value.is_empty() { "—" } else { *value },
                    if active {
                        theme::user_line()
                    } else if value.is_empty() {
                        theme::dim()
                    } else {
                        theme::body()
                    },
                ),
            ];
            if active && *editable {
                spans.push(Span::styled("█", theme::dim()));
            }
            Line::from(spans)
        })
        .collect();
    if !actions.is_empty() {
        lines.push(Line::raw(""));
        for (offset, label) in actions.iter().enumerate() {
            let active = rows.len() + offset == active_field;
            lines.push(action_line(label, active));
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn action_line(label: &str, active: bool) -> Line<'_> {
    Line::from(vec![
        Span::styled(
            if active { "▸ " } else { "  " },
            if active { theme::brand() } else { theme::dim() },
        ),
        Span::styled(
            label,
            if active {
                theme::brand()
            } else {
                theme::muted()
            },
        ),
    ])
}

fn push_choice_spans<'a>(
    spans: &mut Vec<Span<'a>>,
    choices: &[(&'static str, bool)],
    active: bool,
) {
    for (idx, (label, selected)) in choices.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("  "));
        }
        let text = if *selected {
            format!("[{label}]")
        } else {
            (*label).to_owned()
        };
        let style = match (active, *selected) {
            (true, true) => theme::editor_cursor(),
            (false, true) => theme::body(),
            _ => theme::dim(),
        };
        spans.push(Span::styled(text, style));
    }
}

fn push_multi_select_spans<'a>(
    spans: &mut Vec<Span<'a>>,
    items: &[(&'static str, bool)],
    cursor: usize,
    active: bool,
) {
    for (idx, (label, checked)) in items.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw(" "));
        }
        let focused = active && idx == cursor;
        let style = if focused {
            theme::editor_cursor()
        } else if *checked {
            if active {
                theme::user_line()
            } else {
                theme::body()
            }
        } else {
            theme::dim()
        };
        spans.push(Span::styled(
            format!("[{}] {label}", if *checked { "x" } else { " " }),
            style,
        ));
    }
}

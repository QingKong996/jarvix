use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::{
    super::{
        state::{
            ProviderFormState, ProviderMode, ProviderModelRow, ProviderModelsState, ProviderPicker,
        },
        theme,
    },
    model_form::{render_form_rows, render_model_form},
    truncate_preview,
};
use jarvix_transport::models::{
    ProviderListItem, format_cost, format_modalities, format_token_count,
};

enum DisplayRow<'a> {
    Section(&'static str),
    Empty(&'static str),
    Spacer,
    Custom {
        selectable_index: usize,
    },
    Provider {
        selectable_index: usize,
        item: &'a ProviderListItem,
    },
}

pub(super) fn render(frame: &mut Frame, inner: Rect, picker: &ProviderPicker) {
    let top_pad = u16::from(inner.height >= 14);
    let header_height = u16::from(inner.height >= 3);
    let active_query = match &picker.mode {
        ProviderMode::Browse if !picker.query.is_empty() => Some(picker.query.as_str()),
        ProviderMode::ProviderModels(state) if !state.query.is_empty() => {
            Some(state.query.as_str())
        }
        _ => None,
    };
    let sub_height = u16::from(inner.height >= 6 && active_query.is_some());
    let gap_height = u16::from(inner.height >= 6 && sub_height == 0);
    let footer_height = u16::from(inner.height >= 4);
    let [_, header, sub, _, body, footer] = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Length(header_height),
        Constraint::Length(sub_height),
        Constraint::Length(gap_height),
        Constraint::Min(1),
        Constraint::Length(footer_height),
    ])
    .areas(inner);

    if header_height > 0 {
        render_header(frame, header, picker);
    }
    if let Some(query) = active_query
        && sub_height > 0
    {
        frame.render_widget(
            Line::from(vec![
                Span::styled("› ", theme::dim()),
                Span::styled(query, theme::user_line()),
            ]),
            sub,
        );
    }

    match &picker.mode {
        ProviderMode::Browse => render_provider_sections(frame, body, picker),
        ProviderMode::ProviderForm(form) => render_provider_form(frame, body, picker, form),
        ProviderMode::ProviderModels(state) => render_provider_models(frame, body, state),
        ProviderMode::ModelForm { form, .. } => render_model_form(frame, body, form),
    }

    if footer_height > 0 {
        render_footer(frame, footer, picker);
    }
}

fn render_header(frame: &mut Frame, area: Rect, picker: &ProviderPicker) {
    let title = match &picker.mode {
        ProviderMode::Browse => "Providers".to_owned(),
        ProviderMode::ProviderForm(form) => {
            if form.id.trim().is_empty() {
                "Provider".to_owned()
            } else {
                format!("Provider · {}", form.id.trim())
            }
        }
        ProviderMode::ProviderModels(state) => format!("Models · {}", state.provider_id),
        ProviderMode::ModelForm { form, .. } => {
            if form.creating {
                format!("Add model · {}", form.provider_id)
            } else {
                let label = if form.model_id.trim().is_empty() {
                    form.original_model_id.as_deref().unwrap_or("")
                } else {
                    form.model_id.trim()
                };
                format!("Model · {}::{label}", form.provider_id)
            }
        }
    };
    frame.render_widget(Line::styled(title, theme::brand()), area);
}

fn render_provider_sections(frame: &mut Frame, area: Rect, picker: &ProviderPicker) {
    let configured = picker.configured_indices();
    let available = picker.available_indices();
    let show_custom = picker.show_custom_provider_row();

    let mut rows: Vec<DisplayRow<'_>> = Vec::new();
    let mut selectable_index = 0usize;

    let show_configured = !configured.is_empty() || picker.query.is_empty();
    let show_available = show_custom || !available.is_empty();

    if show_configured {
        rows.push(DisplayRow::Section("Configured"));
        if configured.is_empty() {
            rows.push(DisplayRow::Empty("(none)"));
        } else {
            for &idx in &configured {
                rows.push(DisplayRow::Provider {
                    selectable_index,
                    item: &picker.providers[idx],
                });
                selectable_index += 1;
            }
        }
    }

    if show_configured && show_available {
        rows.push(DisplayRow::Spacer);
    }

    if show_available {
        rows.push(DisplayRow::Section("Available"));
        if show_custom {
            rows.push(DisplayRow::Custom { selectable_index });
            selectable_index += 1;
        }
        for &idx in &available {
            rows.push(DisplayRow::Provider {
                selectable_index,
                item: &picker.providers[idx],
            });
            selectable_index += 1;
        }
    }

    if selectable_index == 0 {
        frame.render_widget(Line::styled("No providers", theme::muted()), area);
        return;
    }

    let visible_rows = area.height as usize;
    let selected_row = rows
        .iter()
        .position(|row| match row {
            DisplayRow::Custom { selectable_index }
            | DisplayRow::Provider {
                selectable_index, ..
            } => *selectable_index == picker.selected,
            _ => false,
        })
        .unwrap_or(0);
    let mut start = selected_row.saturating_add(1).saturating_sub(visible_rows);
    if start > 0
        && selected_row == start
        && matches!(rows.get(start - 1), Some(DisplayRow::Section(_)))
    {
        start -= 1;
    }

    let width = area.width as usize;
    let id_col = configured
        .iter()
        .chain(available.iter())
        .map(|&idx| Span::raw(picker.providers[idx].id.as_str()).width())
        .max()
        .unwrap_or(0)
        .min(width / 4);

    let lines: Vec<Line<'_>> = rows
        .iter()
        .skip(start)
        .take(visible_rows)
        .map(|row| match row {
            DisplayRow::Section(label) => Line::styled(*label, theme::muted()),
            DisplayRow::Empty(label) => {
                Line::from(vec![Span::raw("  "), Span::styled(*label, theme::dim())])
            }
            DisplayRow::Spacer => Line::raw(""),
            DisplayRow::Custom { selectable_index } => {
                let selected = *selectable_index == picker.selected;
                Line::from(vec![
                    Span::styled(
                        if selected { "▸ " } else { "  " },
                        if selected {
                            theme::brand()
                        } else {
                            theme::dim()
                        },
                    ),
                    Span::styled(
                        "+ Custom provider",
                        if selected {
                            theme::brand()
                        } else {
                            theme::user_line()
                        },
                    ),
                ])
            }
            DisplayRow::Provider {
                selectable_index,
                item,
            } => format_provider_row(item, *selectable_index == picker.selected, id_col, width),
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_provider_models(frame: &mut Frame, area: Rect, state: &ProviderModelsState) {
    let rows = state.rows();
    if rows.is_empty() {
        frame.render_widget(Line::styled("No models", theme::muted()), area);
        return;
    }

    let visible_rows = area.height as usize;
    let start = state
        .selected
        .saturating_add(1)
        .saturating_sub(visible_rows);
    let width = area.width as usize;
    let id_col = rows
        .iter()
        .filter_map(|row| match row {
            ProviderModelRow::Model(idx) => {
                Some(Span::raw(state.models[*idx].model_id.as_str()).width())
            }
            ProviderModelRow::AddModel | ProviderModelRow::FetchModels => None,
        })
        .max()
        .unwrap_or(0)
        .min(width / 3);

    let mut lines = Vec::new();
    for (row_idx, row) in rows.iter().enumerate().skip(start).take(visible_rows) {
        let selected = row_idx == state.selected;
        let prefix = if selected { "▸ " } else { "  " };
        match row {
            ProviderModelRow::AddModel => {
                lines.push(Line::from(vec![
                    Span::styled(
                        prefix,
                        if selected {
                            theme::brand()
                        } else {
                            theme::dim()
                        },
                    ),
                    Span::styled(
                        "+ Add model",
                        if selected {
                            theme::brand()
                        } else {
                            theme::user_line()
                        },
                    ),
                ]));
            }
            ProviderModelRow::FetchModels => {
                lines.push(Line::from(vec![
                    Span::styled(
                        prefix,
                        if selected {
                            theme::brand()
                        } else {
                            theme::dim()
                        },
                    ),
                    Span::styled(
                        "[Fetch /models]",
                        if selected {
                            theme::brand()
                        } else {
                            theme::user_line()
                        },
                    ),
                ]));
            }
            ProviderModelRow::Model(idx) => {
                let item = &state.models[*idx];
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
                        item.model_id.as_str(),
                        if selected {
                            theme::brand()
                        } else {
                            theme::muted()
                        },
                    ),
                ];
                let mut meta = Vec::new();
                if item.display_name != item.model_id {
                    meta.push(item.display_name.clone());
                }
                if let Some(ctx) = item.context_window {
                    meta.push(format!("{} ctx", format_token_count(ctx)));
                }
                if let Some(out) = item.max_output_tokens {
                    meta.push(format!("{} out", format_token_count(out)));
                }
                if let Some(modalities) = format_modalities(&item.input_modalities) {
                    meta.push(modalities);
                }
                if let Some(cost) = item.cost.as_ref().and_then(format_cost) {
                    meta.push(cost);
                }
                if item.reasoning {
                    if item.reasoning_efforts.is_empty() {
                        meta.push("[reasoning]".into());
                    } else {
                        let efforts = item
                            .reasoning_efforts
                            .iter()
                            .map(|effort| effort.as_str())
                            .collect::<Vec<_>>()
                            .join(",");
                        meta.push(format!("[reasoning:{efforts}]"));
                    }
                }
                let pad = id_col
                    .saturating_sub(Span::raw(item.model_id.as_str()).width())
                    .saturating_add(2);
                let used: usize = spans.iter().map(Span::width).sum();
                if !meta.is_empty() && used + pad < width {
                    let remaining = width - used - pad;
                    spans.push(Span::raw(" ".repeat(pad)));
                    spans.push(Span::styled(
                        truncate_preview(&meta.join("  "), remaining),
                        theme::dim(),
                    ));
                }
                lines.push(Line::from(spans));
            }
        }
    }
    frame.render_widget(Paragraph::new(lines), area);
}

fn format_provider_row<'a>(
    item: &'a ProviderListItem,
    selected: bool,
    id_col: usize,
    width: usize,
) -> Line<'a> {
    let prefix = if selected { "▸ " } else { "  " };
    let tag = if item.configured {
        "[configured]"
    } else if item.has_credentials {
        "[env]"
    } else {
        "[catalog]"
    };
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
            tag,
            theme::skill_tag(
                item.configured || item.has_credentials,
                selected || item.configured,
            ),
        ),
        Span::raw(" ".repeat(12usize.saturating_sub(tag.len()).saturating_add(2))),
        Span::styled(
            item.id.as_str(),
            if selected {
                theme::brand()
            } else {
                theme::muted()
            },
        ),
    ];

    let id_pad = id_col
        .saturating_sub(Span::raw(item.id.as_str()).width())
        .saturating_add(2);
    let used: usize = spans.iter().map(Span::width).sum();
    let mut detail_parts = vec![item.name.clone()];
    if let Some(url) = &item.base_url {
        detail_parts.push(url.clone());
    }
    if item.model_count > 0 {
        detail_parts.push(if item.model_count == 1 {
            "1 model".into()
        } else {
            format!("{} models", item.model_count)
        });
    }
    let detail = detail_parts.join("  ");
    if used + id_pad < width {
        let remaining = width - used - id_pad;
        spans.push(Span::raw(" ".repeat(id_pad)));
        spans.push(Span::styled(
            truncate_preview(&detail, remaining),
            theme::dim(),
        ));
    }
    Line::from(spans)
}

fn render_provider_form(
    frame: &mut Frame,
    area: Rect,
    picker: &ProviderPicker,
    form: &ProviderFormState,
) {
    let masked_key = if form.api_key.is_empty() {
        String::new()
    } else {
        "•".repeat(form.api_key.chars().count().min(16))
    };
    let rows = [
        ("ID", form.id.as_str(), true),
        ("Name", form.name.as_str(), true),
        ("Protocol", form.protocol.as_str(), false),
        ("Base URL", form.base_url.as_str(), true),
        ("API Key", masked_key.as_str(), true),
        ("API Key Env", form.api_key_env.as_str(), true),
    ];
    let models_label = format!("[Models ({})]", picker.model_count_for(&form.id));
    let actions = ["[Save]", models_label.as_str()];
    render_form_rows(frame, area, &rows, &actions, form.field);
}

fn render_footer(frame: &mut Frame, area: Rect, picker: &ProviderPicker) {
    if let Some(notice) = &picker.notice {
        frame.render_widget(Line::styled(notice.as_str(), theme::notice()), area);
        return;
    }
    let hints = match &picker.mode {
        ProviderMode::Browse => "↑↓ select  enter open  ctrl+n add model  ctrl+r refresh  esc",
        ProviderMode::ProviderForm(_) => "↑↓ field  ←→ protocol  enter confirm  esc back",
        ProviderMode::ProviderModels(_) => "↑↓ select  enter open  ctrl+f fetch  esc back",
        ProviderMode::ModelForm { .. } => "↑↓ field  ←→ select  space toggle  enter save  esc back",
    };
    frame.render_widget(
        Line::styled(truncate_preview(hints, area.width as usize), theme::dim()),
        area,
    );
}

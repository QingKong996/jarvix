use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Cell, Paragraph, Row, Table},
};

use super::{
    super::{
        state::{
            ProviderFormState, ProviderMode, ProviderModelColumn, ProviderModelRow,
            ProviderModelsState, ProviderPane, ProviderPicker,
        },
        theme,
    },
    model_form::{render_form_rows, render_model_form},
    model_popup::push_effort_list,
    truncate_preview,
};
use jarvix_transport::models::{
    ModelChoice, ProviderListItem, format_cost, format_modalities, format_token_count,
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
    if let Some(effort) = &picker.effort {
        let mut lines = Vec::new();
        push_effort_list(
            &mut lines,
            effort,
            "",
            inner.width as usize,
            inner.height.saturating_sub(1) as usize,
        );
        lines.push(Line::styled(
            "↑↓ select  enter apply  esc back",
            theme::dim(),
        ));
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }
    let [_, content, footer] = Layout::vertical([
        Constraint::Length(u16::from(inner.height >= 14)),
        Constraint::Min(1),
        Constraint::Length(u16::from(inner.height >= 4)),
    ])
    .areas(inner);

    match &picker.mode {
        ProviderMode::Browse => render_split(frame, content, picker),
        ProviderMode::ProviderForm(form) => {
            let title = if form.id.trim().is_empty() {
                "Provider".to_owned()
            } else {
                format!("Provider · {}", form.id.trim())
            };
            let body = pane_body(frame, content, &title, "", true);
            render_provider_form(frame, body, picker, form);
        }
        ProviderMode::ModelForm(form) => {
            let title = if form.creating {
                format!("Add model · {}", form.provider_id)
            } else {
                let label = if form.model_id.trim().is_empty() {
                    form.original_model_id.as_deref().unwrap_or("")
                } else {
                    form.model_id.trim()
                };
                format!("Model · {}::{label}", form.provider_id)
            };
            let body = pane_body(frame, content, &title, "", true);
            render_model_form(frame, body, form);
        }
    }
    render_footer(frame, footer, picker);
}

fn pane_body(frame: &mut Frame, area: Rect, title: &str, query: &str, focused: bool) -> Rect {
    let [header, filter, body] = Layout::vertical([
        Constraint::Length(u16::from(area.height >= 2)),
        Constraint::Length(u16::from(area.height >= 5)),
        Constraint::Min(1),
    ])
    .areas(area);
    let style = if focused {
        theme::brand()
    } else {
        theme::muted()
    };
    frame.render_widget(
        Line::styled(truncate_preview(title, header.width.into()), style),
        header,
    );
    if !query.is_empty() {
        frame.render_widget(
            Line::from(vec![
                Span::styled("› ", theme::dim()),
                Span::styled(query, theme::user_line()),
            ]),
            filter,
        );
    }
    body
}

fn render_split(frame: &mut Frame, area: Rect, picker: &ProviderPicker) {
    let providers_focused = picker.pane == ProviderPane::Providers;
    let (left, right) = if area.width < 72 {
        if providers_focused {
            (area, Rect::default())
        } else {
            (Rect::default(), area)
        }
    } else {
        let [left, divider, right] = Layout::horizontal([
            Constraint::Length((area.width / 3).clamp(27, 42)),
            Constraint::Length(3),
            Constraint::Min(1),
        ])
        .areas(area);
        let rule = Line::styled(" │", theme::dim());
        frame.render_widget(Paragraph::new(vec![rule; divider.height as usize]), divider);
        (left, right)
    };
    if !left.is_empty() {
        let body = pane_body(frame, left, "Providers", &picker.query, providers_focused);
        render_provider_sections(frame, body, picker);
    }
    if !right.is_empty()
        && let Some(state) = &picker.models
    {
        let title = format!("Models · {}", state.provider_id);
        let body = pane_body(frame, right, &title, &state.query, !providers_focused);
        render_provider_models(frame, body, state, picker);
    }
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
    let focused = picker.pane == ProviderPane::Providers;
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
                    marker(selected, focused),
                    Span::styled(
                        truncate_preview("+ Custom provider", width.saturating_sub(2)),
                        label_style(selected && focused),
                    ),
                ])
            }
            DisplayRow::Provider {
                selectable_index,
                item,
            } => format_provider_row(item, *selectable_index == picker.selected, focused, width),
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn marker(selected: bool, focused: bool) -> Span<'static> {
    Span::styled(
        if selected { "▸ " } else { "  " },
        if selected && focused {
            theme::brand()
        } else {
            theme::dim()
        },
    )
}

fn label_style(active: bool) -> Style {
    if active {
        theme::brand()
    } else {
        theme::body()
    }
}

fn format_provider_row(
    item: &ProviderListItem,
    selected: bool,
    focused: bool,
    width: usize,
) -> Line<'_> {
    let tag = if item.configured {
        "[configured]"
    } else if item.has_credentials {
        "[env]"
    } else {
        "[catalog]"
    };
    let mut spans = vec![marker(selected, focused)];
    let mut remaining = width.saturating_sub(2);
    if remaining >= tag.len() + 8 {
        spans.push(Span::styled(
            tag,
            theme::skill_tag(item.configured || item.has_credentials, selected && focused),
        ));
        spans.push(Span::raw(" "));
        remaining -= tag.len() + 1;
    }
    let count = format!(" ({})", item.model_count);
    let show_count = item.model_count > 0 && remaining >= count.len() + 6;
    if show_count {
        remaining -= count.len();
    }
    spans.push(Span::styled(
        truncate_preview(&item.id, remaining),
        label_style(selected && focused),
    ));
    if show_count {
        spans.push(Span::styled(count, theme::dim()));
    }
    Line::from(spans)
}

fn render_provider_models(
    frame: &mut Frame,
    area: Rect,
    state: &ProviderModelsState,
    picker: &ProviderPicker,
) {
    let (utility_width, subagent_width, gap) = match area.width {
        30.. => (10, 8, 2),
        22.. => (10, 3, 1),
        _ => (3, 3, 1),
    };
    let model_width = area
        .width
        .saturating_sub(utility_width + subagent_width + 2 * gap);
    let widths = [model_width, utility_width, subagent_width].map(Constraint::Length);
    let header = Row::new([
        "  Model",
        if utility_width >= 7 { "Utility" } else { "U" },
        if subagent_width >= 8 {
            "Subagent"
        } else {
            "Sub"
        },
    ])
    .style(theme::muted());
    let rows = state.rows();
    let visible = area.height.saturating_sub(1) as usize;
    let start = (state.selected + 1).saturating_sub(visible);
    let focused = picker.pane == ProviderPane::Models;
    let id_col = rows
        .iter()
        .filter_map(|row| match row {
            ProviderModelRow::Model(index) => {
                Some(Span::raw(&state.models[*index].model_id).width())
            }
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .min(model_width as usize / 2);
    let mut table_rows = Vec::new();
    if rows.is_empty() {
        table_rows.push(Row::new(["No models"]).style(theme::muted()));
    }
    for (index, row) in rows.iter().enumerate().skip(start).take(visible) {
        let selected = index == state.selected;
        let active = selected && focused;
        let prefix = marker(selected, focused);
        let ProviderModelRow::Model(model_index) = row else {
            let label = if *row == ProviderModelRow::AddModel {
                "+ Add model"
            } else {
                "[Fetch /models]"
            };
            let action = Span::styled(
                truncate_preview(label, model_width.saturating_sub(2).into()),
                label_style(active),
            );
            table_rows.push(Row::new([Line::from(vec![prefix, action])]));
            continue;
        };
        let model = &state.models[*model_index];
        let column = active.then_some(state.column);
        let mut name = model_label(
            model,
            model_width.saturating_sub(2).into(),
            id_col,
            column == Some(ProviderModelColumn::Model),
        );
        name.spans.insert(0, prefix);
        let utility = !picker.utility.inherited && model.spec == picker.utility.spec;
        let radio = match (utility, picker.utility.effort) {
            (true, Some(effort)) if utility_width >= 10 => format!("(●) {effort}"),
            (true, _) => "(●)".to_owned(),
            (false, _) => "( )".to_owned(),
        };
        table_rows.push(Row::new([
            Cell::from(name),
            Cell::from(radio).style(role_style(
                column == Some(ProviderModelColumn::Utility),
                utility,
            )),
            Cell::from(if model.subagent { "[x]" } else { "[ ]" }).style(role_style(
                column == Some(ProviderModelColumn::Subagent),
                model.subagent,
            )),
        ]));
    }
    let table = Table::new(table_rows, widths)
        .column_spacing(gap)
        .header(header);
    frame.render_widget(table, area);
}

fn role_style(focused: bool, enabled: bool) -> Style {
    if focused {
        theme::editor_cursor()
    } else if enabled {
        theme::notice()
    } else {
        theme::dim()
    }
}

fn model_label(item: &ModelChoice, width: usize, id_col: usize, focused: bool) -> Line<'static> {
    let id = Span::styled(
        truncate_preview(&item.model_id, width),
        label_style(focused),
    );
    let pad = id_col.saturating_sub(id.width()) + 2;
    let remaining = width.saturating_sub(id.width() + pad);
    if remaining < 2 {
        return Line::from(id);
    }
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

    Line::from(vec![
        id,
        Span::raw(" ".repeat(pad)),
        Span::styled(truncate_preview(&meta.join("  "), remaining), theme::dim()),
    ])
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
        ProviderMode::Browse if picker.pane == ProviderPane::Providers => {
            "↑↓ select  →/tab models  enter edit  ctrl+n add  ctrl+r refresh  esc"
        }
        ProviderMode::Browse
            if picker
                .models
                .as_ref()
                .is_some_and(|state| state.role_focused()) =>
        {
            "↑↓ select  ←→ column  tab providers  space/enter toggle  ctrl+f fetch  esc"
        }
        ProviderMode::Browse => {
            "↑↓ select  ←→ column  tab providers  enter open  ctrl+f fetch  esc"
        }
        ProviderMode::ProviderForm(_) => "↑↓ field  ←→ protocol  enter confirm  esc back",
        ProviderMode::ModelForm(_) => "↑↓ field  ←→ select  space toggle  enter save  esc back",
    };
    frame.render_widget(
        Line::styled(truncate_preview(hints, area.width as usize), theme::dim()),
        area,
    );
}

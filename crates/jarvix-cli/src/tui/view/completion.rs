use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

use super::truncate_preview;
use crate::tui::{state::CompletionMenu, theme};

const MAX_POPUP_ROWS: u16 = 8;

pub(super) fn render(
    frame: &mut Frame,
    bounds: Rect,
    composer_area: Rect,
    completion: &CompletionMenu,
    prefer_below: bool,
) {
    let count = (completion.items.len() as u16).min(MAX_POPUP_ROWS);
    if count == 0 || bounds.is_empty() || composer_area.width < 4 {
        return;
    }

    let below_space = bounds.bottom().saturating_sub(composer_area.bottom());
    let above_space = composer_area.top().saturating_sub(bounds.top());
    let place_below = if prefer_below {
        below_space >= count || below_space >= above_space
    } else {
        above_space < count && below_space > above_space
    };

    let available = if place_below {
        below_space
    } else {
        above_space
    };
    if available == 0 {
        return;
    }

    let show_rule = !place_below && available > count;
    let height = count.saturating_add(u16::from(show_rule)).min(available);
    let visible_rows = height.saturating_sub(u16::from(show_rule)) as usize;
    if visible_rows == 0 {
        return;
    }

    let y = if place_below {
        composer_area.bottom()
    } else {
        composer_area.top().saturating_sub(height)
    };
    let area = Rect::new(composer_area.x, y, composer_area.width, height);
    let indent = if composer_area.height >= 3 && composer_area.width >= 6 {
        "  "
    } else {
        ""
    };

    let start = completion
        .selected
        .saturating_add(1)
        .saturating_sub(visible_rows);
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(height as usize);
    if show_rule {
        lines.push(Line::styled(
            "─".repeat(composer_area.width as usize),
            Style::new().fg(theme::RULE),
        ));
    }
    let width = composer_area.width as usize;
    let name_col = completion
        .items
        .iter()
        .map(|item| Span::raw(item.name.as_str()).width())
        .max()
        .unwrap_or(0)
        .min(width / 3);
    let tag_col = completion
        .items
        .iter()
        .filter_map(|item| item.tag)
        .map(|tag| Span::raw(tag).width())
        .max()
        .unwrap_or(0);
    for (index, item) in completion
        .items
        .iter()
        .enumerate()
        .skip(start)
        .take(visible_rows)
    {
        let selected = index == completion.selected;
        let marker = if selected { "▸ " } else { "  " };
        let mut name = item.name.as_str();
        let mut name_width = Span::raw(name).width();
        let room = width.saturating_sub(indent.len() + 2);
        if item.summary.is_empty() && name_width > room {
            while name_width >= room && !name.is_empty() {
                let next = name.chars().next().unwrap().len_utf8();
                name_width = name_width.saturating_sub(Span::raw(&name[..next]).width());
                name = &name[next..];
            }
        }
        let mut spans = vec![
            Span::raw(indent),
            Span::styled(
                marker,
                if selected {
                    theme::brand()
                } else {
                    theme::dim()
                },
            ),
            Span::styled(
                if name.len() < item.name.len() {
                    format!("…{name}")
                } else {
                    item.name.clone()
                },
                if selected {
                    theme::brand()
                } else {
                    theme::muted()
                },
            ),
        ];
        let name_pad = name_col
            .saturating_sub(Span::raw(item.name.as_str()).width())
            .saturating_add(2);
        let mut used: usize = spans.iter().map(Span::width).sum();
        let (show_summary, summary_pad) = if tag_col > 0 {
            if let Some(tag) = item.tag {
                let tag_width = Span::raw(tag).width();
                if used + name_pad + tag_width <= width {
                    spans.push(Span::raw(" ".repeat(name_pad)));
                    spans.push(Span::styled(
                        tag,
                        theme::skill_tag(true, selected || tag == "[manual]"),
                    ));
                    used += name_pad + tag_width;
                    (true, tag_col.saturating_sub(tag_width).saturating_add(2))
                } else {
                    (false, 0)
                }
            } else {
                (true, name_pad.saturating_add(tag_col).saturating_add(2))
            }
        } else {
            (true, name_pad)
        };
        if show_summary && !item.summary.is_empty() && used + summary_pad < width {
            let remaining = width - used - summary_pad;
            spans.push(Span::raw(" ".repeat(summary_pad)));
            spans.push(Span::styled(
                truncate_preview(&item.summary, remaining),
                theme::dim(),
            ));
        }
        lines.push(Line::from(spans));
    }

    frame.render_widget(Clear, area);
    frame.render_widget(Paragraph::new(lines), area);
}

use super::truncate_preview;
use crate::tui::{
    state::{
        ViewState,
        ask_user::{Draft, Questionnaire},
    },
    theme,
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, BorderType, Padding, Paragraph},
};
use std::time::Duration;

pub(super) fn render(frame: &mut Frame, area: Rect, view: &mut ViewState, dt: Duration) {
    view.subagents.clear_area();
    if let Some(btw) = view.btw.as_mut() {
        btw.clear_areas();
    }
    let form = view.ask_user.as_mut().expect("active prompt");
    let width = usize::from(area.width.saturating_sub(4).max(1));
    let draft = form.drafts.get(form.tab);
    let (lines, focus, hints) = match draft {
        Some(draft) => question_lines(draft, width),
        None => (
            review_lines(form, width),
            0,
            "↑↓ Scroll   Enter Submit   Esc Skip",
        ),
    };
    let max_height = area.height.saturating_sub((area.height / 3).max(1));
    let height = u16::try_from(lines.len() + 2)
        .unwrap_or(u16::MAX)
        .min(max_height);
    let [transcript, card] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(height)]).areas(area);
    view.transcript.render(
        frame,
        transcript,
        view.exchanges.iter(),
        view.submit_error.as_deref(),
    );
    view.motion.process_transcript_enter(frame, transcript, dt);

    let body = if card.height >= 3 && card.width >= 6 {
        let navigation = if form.drafts.len() > 1 {
            "Tab Next   "
        } else {
            ""
        };
        let mut block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(theme::composer_border(false))
            .padding(Padding::horizontal(1))
            .title_bottom(Line::styled(
                format!(" {navigation}{hints} "),
                theme::muted(),
            ));
        if form.drafts.len() > 1 {
            block = block.title_top(tabs(form, width));
        }
        let body = block.inner(card);
        frame.render_widget(block, card);
        body
    } else {
        card
    };
    if body.is_empty() {
        return;
    }
    let max_scroll = lines.len().saturating_sub(usize::from(body.height));
    let offset = if draft.is_some() {
        (focus + 1).saturating_sub(usize::from(body.height))
    } else {
        form.review_scroll = form
            .review_scroll
            .min(u16::try_from(max_scroll).unwrap_or(u16::MAX));
        usize::from(form.review_scroll)
    };
    let custom_row = lines.len().saturating_sub(1 + offset);
    frame.render_widget(
        Paragraph::new(lines.into_iter().skip(offset).collect::<Vec<_>>()),
        body,
    );
    if let Some(draft) = draft.filter(|draft| draft.editing()) {
        let label_width = 10.min(body.width.saturating_sub(1));
        let editor = Rect::new(
            body.x + label_width,
            body.y + custom_row as u16,
            body.width - label_width,
            1,
        );
        frame.render_widget(&draft.custom, editor);
    }
}

fn tabs(form: &Questionnaire, width: usize) -> Line<'static> {
    let mut spans = Vec::new();
    let count = form.drafts.len() + 1;
    let visible = (width / 10).clamp(1, count);
    let start = form.tab.saturating_sub(visible / 2).min(count - visible);
    for index in start..start + visible {
        let label = match form.drafts.get(index) {
            Some(draft) => draft
                .question
                .header
                .as_deref()
                .map(str::trim)
                .filter(|header| !header.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Q{}", index + 1)),
            None => "Review".to_owned(),
        };
        let label = truncate_preview(&label, (width / visible).saturating_sub(2));
        let style = if index == form.tab {
            theme::editor_cursor()
        } else {
            theme::muted()
        };
        spans.push(Span::styled(format!(" {label} "), style));
    }
    Line::from(spans)
}

fn question_lines(draft: &Draft, width: usize) -> (Vec<Line<'static>>, usize, &'static str) {
    let mut lines = Vec::new();
    for part in textwrap::wrap(&draft.question.question, width) {
        lines.push(Line::styled(part.into_owned(), theme::brand()));
    }
    let mut focus = 0;
    let multi = draft.question.multi_select;
    for (index, option) in draft.question.options.iter().enumerate() {
        let focused = draft.cursor == index;
        let checked = draft.checked.contains(&index);
        let marker = match (multi, checked) {
            (true, true) => "[x] ",
            (true, false) => "[ ] ",
            (false, true) => "● ",
            (false, false) => "○ ",
        };
        let cursor = if focused { "› " } else { "  " };
        let style = if focused {
            theme::brand()
        } else {
            theme::body()
        };
        let prefix = format!("{cursor}{marker}");
        let indent = " ".repeat(Span::raw(&prefix).width());
        let available = width.saturating_sub(indent.len()).max(1);
        let mut label = textwrap::wrap(&option.label, available).into_iter();
        let first = label.next().unwrap_or_default();
        lines.push(Line::styled(format!("{prefix}{first}"), style));
        for part in label {
            lines.push(Line::styled(format!("{indent}{part}"), style));
        }
        if let Some(description) = &option.description {
            let last = lines.last_mut().expect("option label");
            let detail = Span::styled(format!("  {description}"), theme::muted());
            if last.width() + detail.width() <= width {
                last.push_span(detail);
            } else {
                for part in textwrap::wrap(description, available) {
                    lines.push(Line::styled(format!("{indent}{part}"), theme::muted()));
                }
            }
        }
        if focused {
            focus = lines.len() - 1;
        }
    }
    if draft.editing() {
        focus = lines.len();
        lines.push(Line::styled("› Other   ", theme::brand()));
    } else {
        let text = draft.custom.lines().join(" ");
        lines.push(Line::styled(format!("  Other   {text}"), theme::muted()));
    }
    let hints = if multi {
        "Space Toggle   Enter Confirm   Esc Skip"
    } else {
        "Enter Select   Esc Skip"
    };
    (lines, focus, hints)
}

fn review_lines(form: &Questionnaire, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for draft in &form.drafts {
        let answer = draft.answer();
        let mut values = answer.selected;
        values.extend(answer.custom);
        let text = if values.is_empty() {
            "Unanswered".into()
        } else {
            values.join(", ")
        };
        for part in textwrap::wrap(&draft.question.question, width) {
            lines.push(Line::styled(part.into_owned(), theme::brand()));
        }
        for part in textwrap::wrap(&text, width) {
            lines.push(Line::styled(part.into_owned(), theme::body()));
        }
    }
    lines
}

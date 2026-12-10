use std::time::Duration;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Margin, Rect},
    text::{Line, Span},
    widgets::Paragraph,
};

use super::{
    composer,
    state::{Activity, Chat, Status, ViewState},
    theme,
};

const LANDING_COMPOSER_MAX_WIDTH: u16 = 76;
const WORDMARK_FULL_WIDTH: u16 = 47;
const WORDMARK_COMPACT_WIDTH: u16 = 11;
const WORDMARK_LINES: [&str; 5] = [
    "     ██   █████   ██████   ██   ██  ██  ██   ██",
    "     ██  ██   ██  ██   ██  ██   ██  ██   ██ ██ ",
    "     ██  ███████  ██████   ██   ██  ██    ███  ",
    "██   ██  ██   ██  ██  ██    ██ ██   ██   ██ ██ ",
    " █████   ██   ██  ██   ██    ███    ██  ██   ██",
];

pub(crate) fn render(frame: &mut Frame, chat: &mut Chat, dt: Duration) {
    let area = frame.area();
    let margin_x = if area.width >= 60 {
        2
    } else if area.width >= 10 {
        1
    } else {
        0
    };
    let inner = area.inner(Margin::new(margin_x, 0));
    if inner.is_empty() {
        return;
    }

    if chat.view.is_landing() {
        render_landing(frame, inner, &mut chat.view, dt);
    } else {
        let activity = chat.activity();
        render_conversation(frame, inner, &mut chat.view, activity, dt);
    }
}

fn render_landing(frame: &mut Frame, inner: Rect, view: &mut ViewState, dt: Duration) {
    view.transcript.clear_area();

    let status_height = u16::from(inner.height >= 4);
    let [stage, status] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(status_height)]).areas(inner);

    let full_art = stage.width >= WORDMARK_FULL_WIDTH && stage.height >= 12;
    let wordmark_height = if full_art {
        WORDMARK_LINES.len() as u16
    } else if stage.height >= 5 {
        1
    } else {
        0
    };
    let gap = if full_art && stage.height >= 14 {
        2
    } else if wordmark_height > 0 && stage.height >= 6 {
        1
    } else {
        0
    };

    let composer_width = stage.width.min(LANDING_COMPOSER_MAX_WIDTH);
    let max_composer_height = stage.height.saturating_sub(wordmark_height + gap);
    let composer_height = composer::height(&view.input, composer_width, max_composer_height);

    let base_composer_height = if max_composer_height >= 3 && composer_width >= 6 {
        3
    } else {
        1
    };
    let base_hero = wordmark_height + gap + base_composer_height;
    let total_hero = wordmark_height + gap + composer_height;
    let top_spacer = (stage.height.saturating_sub(base_hero).saturating_mul(5) / 9)
        .min(stage.height.saturating_sub(total_hero));

    let [_, wordmark_row, _, composer_row, _] = Layout::vertical([
        Constraint::Length(top_spacer),
        Constraint::Length(wordmark_height),
        Constraint::Length(gap),
        Constraint::Length(composer_height),
        Constraint::Min(0),
    ])
    .areas(stage);

    let wordmark_width = if full_art {
        WORDMARK_FULL_WIDTH
    } else if stage.width >= WORDMARK_COMPACT_WIDTH {
        WORDMARK_COMPACT_WIDTH
    } else {
        6
    };
    let wordmark_area = center_horizontally(wordmark_row, wordmark_width);
    if wordmark_height > 0 {
        render_wordmark(frame, wordmark_area, full_art);
    }

    let composer_area = center_horizontally(composer_row, composer_width);
    composer::render(frame, composer_area, &view.input, false);

    view.motion.record_landing();
    render_status(frame, status, view, None, dt);
}

fn render_conversation(
    frame: &mut Frame,
    inner: Rect,
    view: &mut ViewState,
    activity: Option<Activity>,
    dt: Duration,
) {
    let top_pad = u16::from(inner.height >= 14);
    let status_height = u16::from(inner.height >= 4);
    let gap_height = u16::from(inner.height >= 16);
    let max_composer_height = inner
        .height
        .saturating_sub(top_pad + status_height + gap_height + 1);
    let composer_height = composer::height(&view.input, inner.width, max_composer_height);

    let [_, transcript, _, composer_area, status] = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Min(1),
        Constraint::Length(gap_height),
        Constraint::Length(composer_height),
        Constraint::Length(status_height),
    ])
    .areas(inner);

    view.transcript.render(
        frame,
        transcript,
        &view.exchanges,
        view.submit_error.as_deref(),
    );

    view.motion.process_transcript_enter(frame, transcript, dt);

    composer::render(frame, composer_area, &view.input, activity.is_some());
    render_status(frame, status, view, activity, dt);
}

fn render_wordmark(frame: &mut Frame, area: Rect, full: bool) {
    if area.is_empty() {
        return;
    }

    if full {
        let lines: Vec<_> = WORDMARK_LINES
            .iter()
            .enumerate()
            .map(|(row, text)| Line::styled(*text, theme::wordmark_line(row)).centered())
            .collect();
        frame.render_widget(Paragraph::new(lines), area);
    } else {
        let text = if area.width >= WORDMARK_COMPACT_WIDTH {
            "J A R V I X"
        } else {
            "Jarvix"
        };
        frame.render_widget(Line::styled(text, theme::brand()).centered(), area);
    }
}

fn center_horizontally(area: Rect, width: u16) -> Rect {
    let clamped = width.min(area.width);
    let offset = area.width.saturating_sub(clamped) / 2;
    Rect::new(area.x + offset, area.y, clamped, area.height)
}

fn render_status(
    frame: &mut Frame,
    area: Rect,
    view: &mut ViewState,
    activity: Option<Activity>,
    dt: Duration,
) {
    if area.is_empty() {
        return;
    }

    let (left_line, pulse_activity) = if let Some(status) = view.status() {
        let message = match status {
            Status::Quit => "Press Ctrl+C again to quit",
            Status::Stop => "Press Esc again to stop",
            Status::Copied => "Copied to clipboard",
            Status::CopyFailed => "Could not copy to clipboard",
        };
        (Some(Line::styled(message, theme::notice())), false)
    } else {
        let line = activity.map(|activity| {
            let label = match activity {
                Activity::Waiting => "· Waiting…",
                Activity::Thinking => "· Thinking…",
                Activity::RunningTool => "· Running…",
                Activity::Streaming => "· Generating…",
            };
            Line::styled(label, theme::muted())
        });
        let pulsing = line.is_some();
        (line, pulsing)
    };

    let scroll = view
        .transcript
        .scroll_percent()
        .map(|percent| format!("↑ {percent}%"));

    let left_area = match (left_line, scroll) {
        (Some(left_content), Some(scroll_label)) => {
            let right_width = Span::raw(scroll_label.as_str()).width() as u16;
            let left_width = left_content.width() as u16;
            if left_width.saturating_add(right_width).saturating_add(2) <= area.width {
                let [left, right] =
                    Layout::horizontal([Constraint::Min(0), Constraint::Length(right_width)])
                        .areas(area);
                frame.render_widget(left_content, left);
                frame.render_widget(
                    Line::styled(scroll_label, theme::dim()).right_aligned(),
                    right,
                );
                Some(left)
            } else {
                frame.render_widget(left_content, area);
                Some(area)
            }
        }
        (Some(left_content), None) => {
            frame.render_widget(left_content, area);
            Some(area)
        }
        (None, Some(scroll_label)) => {
            frame.render_widget(
                Line::styled(scroll_label, theme::dim()).right_aligned(),
                area,
            );
            None
        }
        (None, None) => None,
    };

    if pulse_activity && let Some(area) = left_area {
        view.motion.process_activity(frame, area, dt);
    }
}

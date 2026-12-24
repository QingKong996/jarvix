mod btw;
mod fork;
mod model_form;
mod model_popup;
mod provider;
mod rewind;
mod sessions;
mod subagents;

use std::{borrow::Cow, time::Duration};

use jarvix_transport::ReasoningEffort;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Margin, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

use super::{
    composer,
    state::{Activity, Chat, CompletionMenu, Status, ViewState},
    theme,
};

const LANDING_COMPOSER_MAX_WIDTH: u16 = 76;
const MAX_SLASH_POPUP_ROWS: u16 = 8;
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

    let active_model = chat.active_model_label().to_owned();
    let active_effort = chat.active_effort();
    if chat.view.providers.is_some() {
        clear_conversation_areas(&mut chat.view);
        if let Some(picker) = &chat.view.providers {
            provider::render(frame, inner, picker);
        }
    } else if chat.view.fork.is_some() {
        clear_conversation_areas(&mut chat.view);
        if let Some(picker) = &chat.view.fork {
            fork::render(frame, inner, picker);
        }
    } else if chat.view.rewind.is_some() {
        clear_conversation_areas(&mut chat.view);
        if let Some(picker) = &chat.view.rewind {
            rewind::render(frame, inner, picker);
        }
    } else if chat.view.skills.is_some() {
        chat.view.subagents.clear_area();
        if let Some(btw) = chat.view.btw.as_mut() {
            btw.clear_areas();
        }
        render_skills_picker(frame, inner, &mut chat.view, dt);
    } else if chat.view.archive.is_some() {
        clear_conversation_areas(&mut chat.view);
        if let Some(picker) = &chat.view.archive {
            sessions::render_archive(frame, inner, picker);
        }
    } else if chat.view.sessions.is_some() {
        clear_conversation_areas(&mut chat.view);
        if let Some(picker) = &chat.view.sessions {
            sessions::render_sessions(frame, inner, picker);
        }
    } else if chat.view.is_landing() {
        chat.view.subagents.clear_area();
        render_landing(
            frame,
            inner,
            &mut chat.view,
            &active_model,
            active_effort,
            dt,
        );
    } else {
        let activity = chat.activity();
        render_conversation(
            frame,
            inner,
            &mut chat.view,
            activity,
            &active_model,
            active_effort,
            dt,
        );
    }
}

fn clear_conversation_areas(view: &mut ViewState) {
    view.transcript.clear_area();
    view.subagents.clear_area();
    if let Some(btw) = view.btw.as_mut() {
        btw.clear_areas();
    }
}

fn render_landing(
    frame: &mut Frame,
    inner: Rect,
    view: &mut ViewState,
    active_model: &str,
    active_effort: Option<ReasoningEffort>,
    dt: Duration,
) {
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
    composer::render(
        frame,
        composer_area,
        &view.input,
        false,
        active_model,
        active_effort,
        view.subagents.recipient(),
    );

    if let Some(popup) = &view.model_popup {
        model_popup::render(frame, stage, composer_area, popup, true);
    } else if let Some(completion) = view.completion(false) {
        render_completion_popup(frame, stage, composer_area, &completion, true);
    }

    view.motion.record_landing();
    render_status(frame, status, view, None, None, dt);
}

fn render_conversation(
    frame: &mut Frame,
    inner: Rect,
    view: &mut ViewState,
    activity: Option<Activity>,
    active_model: &str,
    active_effort: Option<ReasoningEffort>,
    dt: Duration,
) {
    let top_pad = u16::from(inner.height >= 14);
    let status_height = u16::from(inner.height >= 4);
    let gap_height = u16::from(inner.height >= 16);

    let [_, main_row, status] = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Min(1),
        Constraint::Length(status_height),
    ])
    .areas(inner);

    let btw_open = view.btw.is_some();
    let allow_sidebar = btw::allows_subagents_sidebar(main_row.width, btw_open);
    let sb_width = if allow_sidebar {
        subagents::sidebar_width(main_row.width, view.subagents.is_visible())
    } else {
        0
    };
    let content_row = if sb_width > 0 {
        let [sidebar, _, conversation] = Layout::horizontal([
            Constraint::Length(sb_width),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(main_row);
        subagents::render(frame, sidebar, &mut view.subagents);
        conversation
    } else {
        view.subagents.clear_area();
        main_row
    };

    let btw_width = btw::split_width(content_row.width, btw_open);
    let (chat_col, btw_col) = if btw_width > 0 {
        let [conversation, _, sep_col, _, side] = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(btw_width),
        ])
        .areas(content_row);
        let rule_lines: Vec<Line<'static>> = (0..sep_col.height)
            .map(|_| Line::styled("│", Style::new().fg(theme::RULE)))
            .collect();
        frame.render_widget(Paragraph::new(rule_lines), sep_col);
        (Some(conversation), Some(side))
    } else if btw_open && view.btw_focused() {
        (None, Some(content_row))
    } else {
        (Some(content_row), None)
    };

    if let Some(chat_col) = chat_col {
        let max_composer_height = chat_col.height.saturating_sub(gap_height + 1);
        let composer_height = composer::height(&view.input, chat_col.width, max_composer_height);
        let [transcript, _, composer_area] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(gap_height),
            Constraint::Length(composer_height),
        ])
        .areas(chat_col);

        view.transcript.render(
            frame,
            transcript,
            view.subagents.visible(&view.exchanges),
            view.submit_error.as_deref(),
        );

        view.motion.process_transcript_enter(frame, transcript, dt);
        let main_unfocused = view.subagents.focused() || view.btw_focused();
        view.input.set_cursor_style(if main_unfocused {
            Style::default()
        } else {
            theme::editor_cursor()
        });

        composer::render(
            frame,
            composer_area,
            &view.input,
            activity.is_some() || view.btw_focused(),
            active_model,
            active_effort,
            view.subagents.recipient(),
        );
        let compacting = matches!(activity, Some(Activity::Compacting));
        if let Some(popup) = &view.model_popup {
            model_popup::render(frame, chat_col, composer_area, popup, false);
        } else if !view.btw_focused()
            && let Some(completion) = view.completion(compacting)
        {
            render_completion_popup(frame, chat_col, composer_area, &completion, false);
        }
    } else {
        view.transcript.clear_area();
    }

    let btw_completion = view.btw_completion();
    if let Some(side) = btw_col
        && let Some(btw_panel) = view.btw.as_mut()
    {
        btw::render(frame, side, btw_panel, gap_height, btw_completion.as_ref());
    } else if let Some(btw_panel) = view.btw.as_mut() {
        btw_panel.clear_areas();
    }
    let context_usage = (!view.exchanges.is_empty())
        .then_some(view.context_window)
        .flatten()
        .map(|window| (view.context_tokens, window, view.context_warn_at));
    render_status(frame, status, view, activity, context_usage, dt);
}

fn render_completion_popup(
    frame: &mut Frame,
    bounds: Rect,
    composer_area: Rect,
    completion: &CompletionMenu,
    prefer_below: bool,
) {
    let count = (completion.items.len() as u16).min(MAX_SLASH_POPUP_ROWS);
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

fn render_skills_picker(frame: &mut Frame, inner: Rect, view: &mut ViewState, dt: Duration) {
    view.transcript.clear_area();

    let top_pad = u16::from(inner.height >= 14);
    let status_height = u16::from(inner.height >= 4);
    let header_height = u16::from(inner.height >= 3);
    let gap_height = u16::from(inner.height >= 6);
    let [_, header, _, list_area, status] = Layout::vertical([
        Constraint::Length(top_pad),
        Constraint::Length(header_height),
        Constraint::Length(gap_height),
        Constraint::Min(1),
        Constraint::Length(status_height),
    ])
    .areas(inner);

    if header_height > 0 {
        frame.render_widget(Line::styled("Skills", theme::brand()), header);
    }

    if let Some(picker) = &view.skills {
        if picker.entries.is_empty() {
            frame.render_widget(Line::styled("No skills", theme::muted()), list_area);
        } else {
            let visible_rows = list_area.height as usize;
            let start = picker
                .selected
                .saturating_add(1)
                .saturating_sub(visible_rows);
            let width = list_area.width as usize;
            let name_col = picker
                .entries
                .iter()
                .map(|entry| Span::raw(entry.name.as_str()).width())
                .max()
                .unwrap_or(0)
                .min(width / 3);
            let tag_col = picker
                .entries
                .iter()
                .map(|entry| Span::raw(entry.invocation.tag()).width())
                .max()
                .unwrap_or(0);
            let lines: Vec<Line<'_>> = picker
                .entries
                .iter()
                .enumerate()
                .skip(start)
                .take(visible_rows)
                .map(|(index, entry)| {
                    let selected = index == picker.selected;
                    let prefix = if selected { "▸ " } else { "  " };
                    let check = if entry.enabled { "[x] " } else { "[ ] " };
                    let tag = entry.invocation.tag();
                    let name_style = match (selected, entry.enabled) {
                        (true, true) => theme::brand(),
                        (true, false) => theme::user_line(),
                        (false, true) => theme::muted(),
                        (false, false) => theme::dim(),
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
                            check,
                            if entry.enabled {
                                theme::brand()
                            } else {
                                theme::dim()
                            },
                        ),
                        Span::styled(entry.name.as_str(), name_style),
                    ];
                    let name_pad = name_col
                        .saturating_sub(Span::raw(entry.name.as_str()).width())
                        .saturating_add(2);
                    let mut used: usize = spans.iter().map(Span::width).sum();
                    let tag_width = Span::raw(tag).width();
                    let showed_tag = if used + name_pad + tag_width <= width {
                        let manual_only =
                            !entry.invocation.allows_model() && entry.invocation.allows_user();
                        spans.push(Span::raw(" ".repeat(name_pad)));
                        spans.push(Span::styled(
                            tag,
                            theme::skill_tag(entry.enabled, selected || manual_only),
                        ));
                        used += name_pad + tag_width;
                        true
                    } else {
                        false
                    };
                    let desc_pad = tag_col.saturating_sub(tag_width).saturating_add(2);
                    if showed_tag && !entry.description.is_empty() && used + desc_pad < width {
                        let remaining = width - used - desc_pad;
                        spans.push(Span::raw(" ".repeat(desc_pad)));
                        spans.push(Span::styled(
                            truncate_preview(&entry.description, remaining),
                            theme::dim(),
                        ));
                    }
                    Line::from(spans)
                })
                .collect();
            frame.render_widget(Paragraph::new(lines), list_area);
        }
    }

    render_status(frame, status, view, None, None, dt);
}

pub(super) fn truncate_preview(text: &str, max_width: usize) -> String {
    if Span::raw(text).width() <= max_width {
        return text.to_owned();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width == 1 {
        return "…".into();
    }
    let limit = max_width - 1;
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let slice: &str = ch.encode_utf8(&mut buf);
        let ch_width = Span::raw(slice).width();
        if width + ch_width > limit {
            break;
        }
        out.push(ch);
        width += ch_width;
    }
    out.push('…');
    out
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
    context_usage: Option<(u64, u64, Option<u64>)>,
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
            Status::NoClipboardImage => "No image in clipboard",
        };
        (Some(Line::styled(message, theme::notice())), false)
    } else {
        let line = activity.map(|activity| {
            let label: Cow<'static, str> = match activity {
                Activity::Waiting => "· Waiting…".into(),
                Activity::Thinking => "· Thinking…".into(),
                Activity::RunningTool => "· Running…".into(),
                Activity::Streaming => "· Generating…".into(),
                Activity::Retrying {
                    attempt,
                    max_attempts,
                    delay_secs,
                } => format!("· Retrying ({attempt}/{max_attempts}) in {delay_secs}s…").into(),
                Activity::Compacting => "· Compacting…".into(),
            };
            Line::styled(label, theme::muted())
        });
        let pulsing = line.is_some();
        (line, pulsing)
    };

    let queued = view.queued_command_summary();
    let btw_hidden =
        !view.has_overlay() && view.btw.as_ref().is_some_and(|btw| btw.area.is_empty());
    let right_line = status_right_line(
        queued.as_deref(),
        view.transcript.scroll_percent(),
        context_usage,
        view.running_subagents,
        btw_hidden,
        activity.is_some(),
    );

    let left_area = match (left_line, right_line) {
        (Some(left_content), Some(right_content)) => {
            let right_width = right_content.width() as u16;
            let left_width = left_content.width() as u16;
            if left_width.saturating_add(right_width).saturating_add(2) <= area.width {
                let [left, right] =
                    Layout::horizontal([Constraint::Min(0), Constraint::Length(right_width)])
                        .areas(area);
                frame.render_widget(left_content, left);
                frame.render_widget(right_content.right_aligned(), right);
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
        (None, Some(right_content)) => {
            frame.render_widget(right_content.right_aligned(), area);
            None
        }
        (None, None) => None,
    };

    if pulse_activity && let Some(area) = left_area {
        view.motion.process_activity(frame, area, dt);
    }
}

fn context_usage_span(
    tokens: u64,
    window: u64,
    warn_at: Option<u64>,
    busy: bool,
) -> Option<Span<'static>> {
    if tokens == 0 || window == 0 {
        return None;
    }
    let percent = ((tokens.saturating_mul(100)) / window).min(999);
    let warn = warn_at.is_some_and(|threshold| tokens >= threshold);
    let style = if !busy && warn {
        theme::notice()
    } else {
        theme::dim()
    };
    Some(Span::styled(format!("{percent}%"), style))
}

fn status_right_line(
    queued: Option<&str>,
    scroll_percent: Option<u8>,
    context_usage: Option<(u64, u64, Option<u64>)>,
    running_subagents: usize,
    btw_hidden: bool,
    busy: bool,
) -> Option<Line<'static>> {
    let mut parts: Vec<Span<'static>> = Vec::new();
    if let Some(queued) = queued {
        parts.push(Span::styled(queued.to_owned(), theme::muted()));
    }
    if btw_hidden {
        parts.push(Span::styled("btw", theme::muted()));
    }
    if running_subagents > 0 {
        let label = if running_subagents == 1 {
            "1 subagent".to_owned()
        } else {
            format!("{running_subagents} subagents")
        };
        parts.push(Span::styled(label, theme::muted()));
    }
    if let Some(percent) = scroll_percent {
        parts.push(Span::styled(format!("↑ {percent}%"), theme::dim()));
    }
    if let Some(context) = context_usage
        .and_then(|(tokens, window, warn_at)| context_usage_span(tokens, window, warn_at, busy))
    {
        parts.push(context);
    }
    if parts.is_empty() {
        return None;
    }
    let mut spans = Vec::with_capacity(parts.len() * 2 - 1);
    for (index, part) in parts.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", theme::dim()));
        }
        spans.push(part);
    }
    Some(Line::from(spans))
}

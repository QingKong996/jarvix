use std::borrow::Cow;

use ratatui::{
    style::Style,
    text::{Line, Span},
};

use super::{
    BlockId, MIN_CARD_WIDTH, TextPosition, TranscriptRow, collapse::ToggleTarget, truncate_to_width,
};
use crate::tui::{
    state::{ToolCard, ToolCardKind, ToolCardStatus},
    theme,
};

const MAX_TOOL_OUTPUT_LINES: usize = 10;

pub(super) fn push_tool_card<'a>(
    id: BlockId,
    card: &'a ToolCard,
    expanded: bool,
    toggle: Option<ToggleTarget>,
    rows: &mut Vec<TranscriptRow<'a>>,
    toggles: &mut Vec<(usize, ToggleTarget)>,
    width: usize,
) {
    let corners = ["╭", "╮", "╰", "╯"];
    let badge = match &card.kind {
        ToolCardKind::AskUser { .. } => "? ask_user".into(),
        ToolCardKind::ExecCommand { .. } => "$ shell".into(),
        ToolCardKind::WriteStdin { session_id, .. } => format!("$ shell #{session_id}"),
        ToolCardKind::ApplyPatch { .. } => "± apply_patch".into(),
        ToolCardKind::ViewImage { .. } => "▣ view_image".into(),
        ToolCardKind::SpawnSubagent { .. } => "↳ spawn_subagent".into(),
        ToolCardKind::SendMessage { to, .. } => format!("✉ send_message → {to}"),
        ToolCardKind::KillSubagent { .. } => "✕ kill_subagent".into(),
        ToolCardKind::WaitSubagent { .. } => "◷ wait_subagent".into(),
        ToolCardKind::ListSubagents => "≡ list_subagents".into(),
        ToolCardKind::WhiteboardRead { .. } => "▦ whiteboard_read".into(),
        ToolCardKind::WhiteboardAppend { .. } => "▦ whiteboard_append".into(),
        ToolCardKind::WhiteboardPatch { .. } => "± whiteboard_patch".into(),
        ToolCardKind::Other { name, .. } => format!("⚙ {name}"),
    };
    let status_text = match &card.status {
        ToolCardStatus::Running if matches!(card.kind, ToolCardKind::AskUser { .. }) => "waiting…",
        ToolCardStatus::Running => "running…",
        ToolCardStatus::Finished { summary, .. } => summary.as_str(),
    };
    let border = theme::card_border(card.is_error());
    let badge_style = theme::card_badge(card.is_error());
    let status_style = theme::card_status(card.is_running(), card.is_error());

    if !expanded {
        if let Some(target) = toggle {
            toggles.push((rows.len(), target));
        }
        push_collapsed_card(
            &badge,
            &collapsed_summary(card),
            status_text,
            width,
            badge_style,
            status_style,
            rows,
        );
        return;
    }

    let display_badge = if toggle.is_some() {
        format!("▾ {badge}")
    } else {
        badge
    };

    if width < MIN_CARD_WIDTH {
        if let Some(target) = toggle {
            toggles.push((rows.len(), target));
        }
        rows.push(TranscriptRow {
            line: Line::styled(truncate_to_width(&display_badge, width), badge_style),
            text: None,
            selectable_spans: None,
        });
        return;
    }

    let inner_width = width - 4;
    if let Some(target) = toggle {
        toggles.push((rows.len(), target));
    }
    rows.push(TranscriptRow {
        line: card_top_border(
            corners[0],
            corners[1],
            &display_badge,
            status_text,
            width,
            border,
            badge_style,
            status_style,
        ),
        text: None,
        selectable_spans: None,
    });

    let rows_before_body = rows.len();
    match &card.kind {
        ToolCardKind::AskUser { questions } => {
            if card.output.is_empty() || card.is_error() {
                for question in questions {
                    for line in textwrap::wrap(question, inner_width) {
                        push_card_row(
                            rows,
                            Span::styled(line, theme::user_line()),
                            inner_width,
                            border,
                            None,
                        );
                    }
                }
            }
        }
        ToolCardKind::ExecCommand {
            command,
            working_dir,
            ..
        } => {
            for line in textwrap::wrap(command, inner_width) {
                push_card_row(
                    rows,
                    Span::styled(line, theme::user_line()),
                    inner_width,
                    border,
                    None,
                );
            }
            if !working_dir.is_empty() {
                let cwd = truncate_to_width(&format!("in {working_dir}"), inner_width);
                push_card_row(
                    rows,
                    Span::styled(cwd, theme::dim()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::WriteStdin { command, input, .. } => {
            if let Some(cmd) = command {
                let preview = cmd.replace(['\r', '\n'], " ");
                push_card_row(
                    rows,
                    Span::styled(
                        truncate_to_width(&format!("$ {preview}"), inner_width),
                        theme::dim(),
                    ),
                    inner_width,
                    border,
                    None,
                );
            }
            if !input.is_empty() {
                let label = truncate_to_width(
                    &format!("stdin › {}", format_inline_input(input)),
                    inner_width,
                );
                push_card_row(
                    rows,
                    Span::styled(label, theme::user_line()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::ApplyPatch { .. } => {}
        ToolCardKind::ViewImage { path } => {
            if !path.is_empty() {
                push_card_row(
                    rows,
                    Span::styled(truncate_to_width(path, inner_width), theme::user_line()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::SpawnSubagent { name, task } => {
            if let Some(label) = name {
                push_card_row(
                    rows,
                    Span::styled(truncate_to_width(label, inner_width), theme::user_line()),
                    inner_width,
                    border,
                    None,
                );
            }
            for line in textwrap::wrap(task, inner_width).into_iter().take(3) {
                push_card_row(
                    rows,
                    Span::styled(line, theme::muted()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::SendMessage { content, .. } => {
            for line in textwrap::wrap(content, inner_width).into_iter().take(3) {
                push_card_row(
                    rows,
                    Span::styled(line, theme::user_line()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::KillSubagent { id } | ToolCardKind::WaitSubagent { targets: id } => {
            if !id.is_empty() {
                push_card_row(
                    rows,
                    Span::styled(truncate_to_width(id, inner_width), theme::user_line()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::ListSubagents | ToolCardKind::WhiteboardPatch { .. } => {}
        ToolCardKind::WhiteboardRead {
            start_line,
            end_line,
        } => {
            let range = match (start_line, end_line) {
                (Some(s), Some(e)) => Some(format!("lines {s}-{e}")),
                (Some(s), None) => Some(format!("from line {s}")),
                (None, Some(e)) => Some(format!("up to line {e}")),
                (None, None) => None,
            };
            if let Some(range) = range {
                push_card_row(
                    rows,
                    Span::styled(truncate_to_width(&range, inner_width), theme::dim()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::WhiteboardAppend { content } => {
            for line in textwrap::wrap(content, inner_width).into_iter().take(3) {
                push_card_row(
                    rows,
                    Span::styled(line, theme::muted()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
        ToolCardKind::Other { arguments, .. } => {
            for line in textwrap::wrap(arguments, inner_width).into_iter().take(3) {
                push_card_row(
                    rows,
                    Span::styled(line, theme::muted()),
                    inner_width,
                    border,
                    None,
                );
            }
        }
    }

    let has_header_rows = rows.len() > rows_before_body;
    let (body_text, is_patch_diff) = card.body_text();
    if !body_text.is_empty() {
        if has_header_rows {
            rows.push(TranscriptRow {
                line: Line::from(vec![
                    Span::styled("├", border),
                    Span::styled("─".repeat(width - 2), theme::card_divider()),
                    Span::styled("┤", border),
                ]),
                text: None,
                selectable_spans: None,
            });
        }

        let source = body_text.strip_suffix('\n').unwrap_or(body_text);
        let mut wrapped: Vec<(Cow<'a, str>, usize, Style)> = Vec::new();
        let mut paragraph_start = 0;
        for paragraph in source.split('\n') {
            let style = if is_patch_diff {
                diff_line_style(paragraph)
            } else {
                theme::body()
            };
            for segment in textwrap::wrap(paragraph, inner_width) {
                let byte = if segment.is_empty() {
                    paragraph_start
                } else {
                    segment.as_ptr() as usize - body_text.as_ptr() as usize
                };
                wrapped.push((segment, byte, style));
            }
            paragraph_start += paragraph.len() + 1;
        }

        let omitted = if card.is_running() {
            wrapped.len().saturating_sub(MAX_TOOL_OUTPUT_LINES)
        } else {
            0
        };
        let notice = (omitted > 0).then(|| {
            let text = if omitted == 1 {
                "… 1 line omitted".to_owned()
            } else {
                format!("… {omitted} lines omitted")
            };
            truncate_to_width(&text, inner_width)
        });
        if !is_patch_diff && let Some(notice) = notice.as_deref() {
            push_card_row(
                rows,
                Span::styled(notice.to_owned(), theme::dim()),
                inner_width,
                border,
                None,
            );
        }

        let visible = if omitted == 0 {
            &wrapped[..]
        } else if is_patch_diff {
            &wrapped[..MAX_TOOL_OUTPUT_LINES]
        } else {
            &wrapped[omitted..]
        };
        for &(ref segment, byte, style) in visible {
            push_card_row(
                rows,
                Span::styled(segment.clone(), style),
                inner_width,
                border,
                Some(TextPosition { block: id, byte }),
            );
        }

        if is_patch_diff && let Some(notice) = notice.as_deref() {
            push_card_row(
                rows,
                Span::styled(notice.to_owned(), theme::dim()),
                inner_width,
                border,
                None,
            );
        }
    }

    rows.push(TranscriptRow {
        line: Line::styled(
            format!("{}{}{}", corners[2], "─".repeat(width - 2), corners[3]),
            border,
        ),
        text: None,
        selectable_spans: None,
    });
}

#[allow(clippy::too_many_arguments)]
fn card_top_border<'a>(
    left: &'a str,
    right: &'a str,
    badge: &str,
    status: &str,
    width: usize,
    border: Style,
    badge_style: Style,
    status_style: Style,
) -> Line<'a> {
    let badge_w = Span::raw(badge).width();
    let status_w = Span::raw(status).width();
    if width >= 9 + badge_w + status_w {
        let fill = width - 8 - badge_w - status_w;
        Line::from(vec![
            Span::styled(format!("{left}─ "), border),
            Span::styled(badge.to_owned(), badge_style),
            Span::styled(format!(" {} ", "─".repeat(fill)), border),
            Span::styled(status.to_owned(), status_style),
            Span::styled(format!(" ─{right}"), border),
        ])
    } else if width >= 6 + badge_w {
        let fill = width - 5 - badge_w;
        Line::from(vec![
            Span::styled(format!("{left}─ "), border),
            Span::styled(badge.to_owned(), badge_style),
            Span::styled(format!(" {}{right}", "─".repeat(fill)), border),
        ])
    } else {
        let trimmed = truncate_to_width(badge, width.saturating_sub(5));
        let fill = width.saturating_sub(5 + Span::raw(trimmed.as_str()).width());
        Line::from(vec![
            Span::styled(format!("{left}─ "), border),
            Span::styled(trimmed, badge_style),
            Span::styled(format!(" {}{right}", "─".repeat(fill)), border),
        ])
    }
}

fn push_card_row<'a>(
    rows: &mut Vec<TranscriptRow<'a>>,
    content: Span<'a>,
    inner_width: usize,
    border: Style,
    text: Option<TextPosition>,
) {
    let pad = inner_width.saturating_sub(content.width());
    rows.push(TranscriptRow {
        line: Line::from(vec![
            Span::styled("│ ", border),
            content,
            Span::raw(" ".repeat(pad)),
            Span::styled(" │", border),
        ]),
        selectable_spans: text.map(|_| 1..2),
        text,
    });
}

fn push_collapsed_card(
    badge: &str,
    summary: &str,
    status: &str,
    width: usize,
    badge_style: Style,
    status_style: Style,
    rows: &mut Vec<TranscriptRow<'_>>,
) {
    let prefix = format!("▸ {badge}");
    let prefix_w = Span::raw(&prefix).width();
    let status_w = Span::raw(status).width();
    if width < prefix_w + status_w + 2 {
        rows.push(TranscriptRow {
            line: Line::styled(truncate_to_width(&prefix, width), badge_style),
            text: None,
            selectable_spans: None,
        });
        return;
    }
    let mut spans = vec![Span::styled(prefix, badge_style)];
    let mut used = prefix_w;
    let avail = width - prefix_w - status_w - 2;
    if !summary.is_empty() && avail > 3 {
        let detail = format!(" · {}", truncate_to_width(summary, avail - 3));
        used += Span::raw(&detail).width();
        spans.push(Span::styled(detail, theme::muted()));
    }
    let pad = width - used - status_w;
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(status.to_owned(), status_style));
    rows.push(TranscriptRow {
        line: Line::from(spans),
        text: None,
        selectable_spans: None,
    });
}

fn collapsed_summary(card: &ToolCard) -> String {
    match &card.kind {
        ToolCardKind::AskUser { questions } => {
            if card.output.is_empty() {
                single_line(&questions.join(" · "))
            } else {
                first_non_empty_line(&card.output)
            }
        }
        ToolCardKind::ExecCommand { command, .. } => single_line(command),
        ToolCardKind::WriteStdin { command, input, .. } => {
            if !input.is_empty() {
                format!("stdin › {}", format_inline_input(input))
            } else if let Some(cmd) = command {
                format!("$ {}", single_line(cmd))
            } else {
                String::new()
            }
        }
        ToolCardKind::ApplyPatch { diff } => {
            if !diff.is_empty() {
                patch_diff_summary(diff)
            } else {
                first_non_empty_line(&card.output)
            }
        }
        ToolCardKind::ViewImage { path } => path.clone(),
        ToolCardKind::SpawnSubagent { name, task } => match name {
            Some(label) => format!("{label}: {}", single_line(task)),
            None => single_line(task),
        },
        ToolCardKind::SendMessage { content, .. } => single_line(content),
        ToolCardKind::KillSubagent { id } | ToolCardKind::WaitSubagent { targets: id } => {
            id.clone()
        }
        ToolCardKind::ListSubagents => first_non_empty_line(&card.output),
        ToolCardKind::WhiteboardRead {
            start_line,
            end_line,
        } => match (start_line, end_line) {
            (Some(s), Some(e)) => format!("L{s}-L{e}"),
            (Some(s), None) => format!("L{s}.."),
            (None, Some(e)) => format!("..L{e}"),
            (None, None) => String::new(),
        },
        ToolCardKind::WhiteboardAppend { content } => single_line(content),
        ToolCardKind::WhiteboardPatch { diff } => {
            if !diff.is_empty() {
                let mut added = 0_usize;
                let mut removed = 0_usize;
                for line in diff.lines() {
                    if line.starts_with('+') {
                        added += 1;
                    } else if line.starts_with('-') {
                        removed += 1;
                    }
                }
                if added == 0 && removed == 0 {
                    String::new()
                } else {
                    format!("+{added} -{removed}")
                }
            } else {
                first_non_empty_line(&card.output)
            }
        }
        ToolCardKind::Other { arguments, .. } => single_line(arguments),
    }
}

fn patch_diff_summary(diff: &str) -> String {
    let mut files = Vec::new();
    let mut added = 0_usize;
    let mut removed = 0_usize;
    for line in diff.lines() {
        if line.starts_with("A ") || line.starts_with("M ") || line.starts_with("D ") {
            files.push(line);
        } else if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    let head = files.join(", ");
    if added == 0 && removed == 0 {
        head
    } else {
        format!("{head} (+{added} -{removed})")
    }
}

fn single_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ").trim().to_owned()
}

fn first_non_empty_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

fn diff_line_style(line: &str) -> Style {
    if line.starts_with('+') || line.starts_with("A ") {
        theme::diff_add()
    } else if line.starts_with('-') || line.starts_with("D ") {
        theme::diff_remove()
    } else if line.starts_with("M ") {
        theme::user_line()
    } else if line.starts_with("@@") {
        theme::dim()
    } else {
        theme::body()
    }
}

fn format_inline_input(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x03' => out.push_str("^C"),
            c if c.is_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

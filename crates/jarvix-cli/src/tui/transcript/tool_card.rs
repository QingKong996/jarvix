use std::borrow::Cow;

use ratatui::{
    style::Style,
    text::{Line, Span},
};

use super::{BlockId, MIN_CARD_WIDTH, TextPosition, TranscriptRow, truncate_to_width};
use crate::tui::{
    state::{ToolCard, ToolCardKind, ToolCardStatus},
    theme,
};

const MAX_TOOL_OUTPUT_LINES: usize = 10;

pub(super) fn push_tool_card<'a>(
    id: BlockId,
    card: &'a ToolCard,
    rows: &mut Vec<TranscriptRow<'a>>,
    width: usize,
) {
    let corners = ["╭", "╮", "╰", "╯"];
    let badge = match &card.kind {
        ToolCardKind::ExecCommand { .. } => "$ shell".into(),
        ToolCardKind::WriteStdin { session_id, .. } => format!("$ shell #{session_id}"),
        ToolCardKind::ApplyPatch { .. } => "± apply_patch".into(),
        ToolCardKind::ViewImage { .. } => "▣ view_image".into(),
        ToolCardKind::Other { name, .. } => format!("⚙ {name}"),
    };
    let status_text = match &card.status {
        ToolCardStatus::Running => "running…",
        ToolCardStatus::Finished { summary, .. } => summary.as_str(),
    };
    let border = theme::card_border(card.is_error());
    let badge_style = theme::card_badge(card.is_error());
    let status_style = theme::card_status(card.is_running(), card.is_error());

    if width < MIN_CARD_WIDTH {
        rows.push(TranscriptRow {
            line: Line::styled(truncate_to_width(&badge, width), badge_style),
            text: None,
            selectable_spans: None,
        });
        return;
    }

    let inner_width = width - 4;
    rows.push(TranscriptRow {
        line: card_top_border(
            corners[0],
            corners[1],
            &badge,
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
            let mut byte = paragraph_start;
            for segment in textwrap::wrap(paragraph, inner_width) {
                if !segment.is_empty() {
                    byte = segment.as_ptr() as usize - body_text.as_ptr() as usize;
                }
                let end = byte + segment.len();
                wrapped.push((segment, byte, style));
                byte = end;
            }
            paragraph_start += paragraph.len() + 1;
        }

        let omitted = wrapped.len().saturating_sub(MAX_TOOL_OUTPUT_LINES);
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

        let visible = if is_patch_diff {
            &wrapped[..wrapped.len().min(MAX_TOOL_OUTPUT_LINES)]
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

use std::{borrow::Cow, collections::HashMap, ops::Range};

use ratatui::{
    style::Style,
    text::{Line, Span, Text},
};
use tui_markdown::{
    Options as MarkdownOptions,
    pulldown_cmark::{Event, Options as ParseOptions, Parser},
};

use super::{BlockId, MIN_CARD_WIDTH, TextPosition, TranscriptRow, truncate_to_width};
use crate::tui::theme;

#[derive(Default)]
pub(super) struct MarkdownCache {
    entries: HashMap<BlockId, CachedMarkdown>,
}

struct CachedMarkdown {
    source: String,
    width: usize,
    lines: Vec<MarkdownLine>,
}

#[derive(Clone)]
struct CodePrefix {
    spans: Vec<Span<'static>>,
    text: String,
    width: usize,
}

enum MarkdownLine {
    Normal {
        plain: String,
        styled_ranges: Vec<(Range<usize>, Style)>,
    },
    CodeStart {
        prefix: CodePrefix,
        lang: String,
    },
    CodeLine {
        prefix: CodePrefix,
        code: String,
        styled_ranges: Vec<(Range<usize>, Style)>,
    },
    CodeEnd {
        prefix: CodePrefix,
    },
}

impl MarkdownCache {
    pub(super) fn plain_text(&self, id: BlockId, markdown: &str, width: usize) -> String {
        if let Some(cached) = self
            .entries
            .get(&id)
            .filter(|cached| cached.width == width && cached.source == markdown)
        {
            markdown_lines_plain_text(&cached.lines)
        } else {
            let lines = parse_markdown_lines(markdown, width);
            markdown_lines_plain_text(&lines)
        }
    }

    pub(super) fn push_rows<'a>(
        &mut self,
        id: BlockId,
        markdown: &str,
        rows: &mut Vec<TranscriptRow<'a>>,
        width: usize,
    ) {
        let needs_parse = self
            .entries
            .get(&id)
            .is_none_or(|cached| cached.width != width || cached.source != markdown);
        if needs_parse {
            self.entries.insert(
                id,
                CachedMarkdown {
                    source: markdown.to_owned(),
                    width,
                    lines: parse_markdown_lines(markdown, width),
                },
            );
        }
        let lines = &self.entries.get(&id).expect("cached markdown").lines;
        push_markdown_rows(id, lines, rows, width);
    }
}

fn render_markdown(markdown: &str, width: usize) -> Text<'_> {
    let mut parse_opts = ParseOptions::empty();
    parse_opts.insert(ParseOptions::ENABLE_TABLES);
    parse_opts.insert(ParseOptions::ENABLE_STRIKETHROUGH);
    parse_opts.insert(ParseOptions::ENABLE_TASKLISTS);
    parse_opts.insert(ParseOptions::ENABLE_GFM);
    parse_opts.insert(ParseOptions::ENABLE_FOOTNOTES);
    parse_opts.insert(ParseOptions::ENABLE_MATH);
    let events = Parser::new_ext(markdown, parse_opts).map(|event| match event {
        Event::SoftBreak => Event::HardBreak,
        other => other,
    });
    let options = MarkdownOptions::new(theme::MarkdownStyleSheet)
        .table_width(width.min(usize::from(u16::MAX)) as u16);
    options.render_events(events)
}

fn parse_markdown_lines(markdown: &str, width: usize) -> Vec<MarkdownLine> {
    let rendered = render_markdown(markdown, width);
    let mut items = Vec::with_capacity(rendered.lines.len());
    let mut active_code: Option<CodePrefix> = None;

    for line in rendered.lines {
        if let Some(prefix) = &active_code {
            let is_closing = line
                .spans
                .last()
                .is_some_and(|span| span.content == theme::CODE_FENCE_SENTINEL)
                && line.spans[..line.spans.len() - 1]
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
                    == prefix.text;
            if is_closing {
                let prefix = active_code.take().expect("active code block");
                items.push(MarkdownLine::CodeEnd { prefix });
                continue;
            }

            let base_style = theme::user_line().patch(line.style);
            let (raw, raw_ranges) = flatten_styled_spans(line.spans, base_style);
            let (code, styled_ranges) = if let Some(stripped) = raw.strip_prefix(&prefix.text) {
                let shift = prefix.text.len();
                let ranges = raw_ranges
                    .into_iter()
                    .filter_map(|(r, style)| {
                        let start = r.start.saturating_sub(shift);
                        let end = r.end.saturating_sub(shift);
                        (start < end).then_some((start..end, style))
                    })
                    .collect();
                (stripped.to_owned(), ranges)
            } else if prefix.text.starts_with(&raw) {
                // `tui-markdown` omits list indentation on blank lines inside a code block.
                (String::new(), Vec::new())
            } else {
                (raw, raw_ranges)
            };
            items.push(MarkdownLine::CodeLine {
                prefix: prefix.clone(),
                code,
                styled_ranges,
            });
            continue;
        }

        if let Some(last) = line.spans.last()
            && let Some(lang) = last.content.strip_prefix(theme::CODE_FENCE_SENTINEL)
        {
            let prefix_spans: Vec<Span<'static>> = line.spans[..line.spans.len() - 1]
                .iter()
                .map(|span| Span::styled(span.content.as_ref().to_owned(), theme::muted()))
                .collect();
            let prefix_text: String = prefix_spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect();
            let prefix_width: usize = prefix_spans.iter().map(Span::width).sum();
            let prefix = CodePrefix {
                spans: prefix_spans,
                text: prefix_text,
                width: prefix_width,
            };
            active_code = Some(prefix.clone());
            items.push(MarkdownLine::CodeStart {
                prefix,
                lang: lang.to_owned(),
            });
            continue;
        }

        let base_style = theme::body().patch(line.style);
        let (plain, styled_ranges) = flatten_styled_spans(line.spans, base_style);
        items.push(MarkdownLine::Normal {
            plain,
            styled_ranges,
        });
    }

    if let Some(prefix) = active_code.take() {
        items.push(MarkdownLine::CodeEnd { prefix });
    }
    items
}

fn flatten_styled_spans(
    spans: Vec<Span<'_>>,
    base_style: Style,
) -> (String, Vec<(Range<usize>, Style)>) {
    let mut text = String::new();
    let mut ranges = Vec::with_capacity(spans.len());
    for span in spans {
        if span.content.is_empty() {
            continue;
        }
        let start = text.len();
        text.push_str(&span.content);
        let end = text.len();
        ranges.push((start..end, base_style.patch(span.style)));
    }
    (text, ranges)
}

fn markdown_lines_plain_text(lines: &[MarkdownLine]) -> String {
    let mut out = String::new();
    let mut first = true;
    for item in lines {
        let text = match item {
            MarkdownLine::Normal { plain, .. } => plain.as_str(),
            MarkdownLine::CodeLine { code, .. } => code.as_str(),
            MarkdownLine::CodeStart { .. } | MarkdownLine::CodeEnd { .. } => continue,
        };
        if !first {
            out.push('\n');
        }
        out.push_str(text);
        first = false;
    }
    out
}

fn push_markdown_rows<'a>(
    id: BlockId,
    lines: &[MarkdownLine],
    rows: &mut Vec<TranscriptRow<'a>>,
    width: usize,
) {
    let border = theme::card_border(false);
    let mut line_start = 0_usize;

    for item in lines {
        match item {
            MarkdownLine::CodeStart { prefix, lang } => {
                let box_width = width.saturating_sub(prefix.width);
                if box_width >= MIN_CARD_WIDTH {
                    let mut spans = prefix.spans.clone();
                    spans.extend(code_block_top_border(lang, box_width, border));
                    rows.push(TranscriptRow {
                        line: Line::from(spans),
                        text: None,
                        selectable_spans: None,
                    });
                }
            }
            MarkdownLine::CodeEnd { prefix } => {
                let box_width = width.saturating_sub(prefix.width);
                if box_width >= MIN_CARD_WIDTH {
                    let mut spans = prefix.spans.clone();
                    spans.push(Span::styled(
                        format!("╰{}╯", "─".repeat(box_width - 2)),
                        border,
                    ));
                    rows.push(TranscriptRow {
                        line: Line::from(spans),
                        text: None,
                        selectable_spans: None,
                    });
                }
            }
            MarkdownLine::CodeLine {
                prefix,
                code,
                styled_ranges,
            } => {
                let box_width = width.saturating_sub(prefix.width);
                let framed = box_width >= MIN_CARD_WIDTH;
                let wrap_width = if framed { box_width - 4 } else { width.max(1) };

                if code.is_empty() {
                    if framed {
                        push_code_box_row(
                            rows,
                            &prefix.spans,
                            Vec::new(),
                            wrap_width,
                            border,
                            TextPosition {
                                block: id,
                                byte: line_start,
                            },
                        );
                    } else {
                        rows.push(TranscriptRow {
                            line: Line::default(),
                            text: Some(TextPosition {
                                block: id,
                                byte: line_start,
                            }),
                            selectable_spans: Some(0..0),
                        });
                    }
                    line_start += 1;
                    continue;
                }

                let mut seg_byte = 0_usize;
                for segment in textwrap::wrap(code, wrap_width) {
                    if let Cow::Borrowed(borrowed) = &segment
                        && !borrowed.is_empty()
                    {
                        seg_byte = borrowed.as_ptr() as usize - code.as_ptr() as usize;
                    }
                    let seg_end = seg_byte + segment.len();
                    let spans = slice_styled_spans(code, seg_byte..seg_end, styled_ranges);
                    let pos = TextPosition {
                        block: id,
                        byte: line_start + seg_byte,
                    };
                    if framed {
                        push_code_box_row(rows, &prefix.spans, spans, wrap_width, border, pos);
                    } else {
                        let span_count = spans.len();
                        rows.push(TranscriptRow {
                            line: Line::from(spans),
                            text: Some(pos),
                            selectable_spans: Some(0..span_count),
                        });
                    }
                    seg_byte = seg_end;
                }
                line_start += code.len() + 1;
            }
            MarkdownLine::Normal {
                plain,
                styled_ranges,
            } => {
                if plain.is_empty() {
                    rows.push(TranscriptRow {
                        line: Line::default(),
                        text: Some(TextPosition {
                            block: id,
                            byte: line_start,
                        }),
                        selectable_spans: Some(0..0),
                    });
                    line_start += 1;
                    continue;
                }

                let mut seg_byte = 0_usize;
                for segment in textwrap::wrap(plain, width) {
                    if let Cow::Borrowed(borrowed) = &segment
                        && !borrowed.is_empty()
                    {
                        seg_byte = borrowed.as_ptr() as usize - plain.as_ptr() as usize;
                    }
                    let seg_end = seg_byte + segment.len();
                    let spans = slice_styled_spans(plain, seg_byte..seg_end, styled_ranges);
                    let span_count = spans.len();
                    rows.push(TranscriptRow {
                        line: Line::from(spans),
                        text: Some(TextPosition {
                            block: id,
                            byte: line_start + seg_byte,
                        }),
                        selectable_spans: Some(0..span_count),
                    });
                    seg_byte = seg_end;
                }
                line_start += plain.len() + 1;
            }
        }
    }
}

fn code_block_top_border(lang: &str, width: usize, border: Style) -> Vec<Span<'static>> {
    let lang = lang.trim();
    if lang.is_empty() || width < 7 {
        return vec![Span::styled(format!("╭{}╮", "─".repeat(width - 2)), border)];
    }
    let label = truncate_to_width(lang, width - 6);
    let label_w = Span::raw(label.as_str()).width();
    let fill = width.saturating_sub(5 + label_w);
    vec![
        Span::styled("╭─ ", border),
        Span::styled(label, theme::muted()),
        Span::styled(format!(" {}╮", "─".repeat(fill)), border),
    ]
}

fn push_code_box_row<'a>(
    rows: &mut Vec<TranscriptRow<'a>>,
    prefix: &[Span<'static>],
    content: Vec<Span<'a>>,
    inner_width: usize,
    border: Style,
    text: TextPosition,
) {
    let content_width: usize = content.iter().map(Span::width).sum();
    let pad = inner_width.saturating_sub(content_width);
    let start_idx = prefix.len() + 1;
    let end_idx = start_idx + content.len();
    let mut spans = Vec::with_capacity(prefix.len() + content.len() + 3);
    spans.extend(prefix.iter().cloned());
    spans.push(Span::styled("│ ", border));
    spans.extend(content);
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(" │", border));
    rows.push(TranscriptRow {
        line: Line::from(spans),
        selectable_spans: Some(start_idx..end_idx),
        text: Some(text),
    });
}

fn slice_styled_spans(
    plain: &str,
    range: Range<usize>,
    styled_ranges: &[(Range<usize>, Style)],
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for (span_range, style) in styled_ranges {
        let start = range.start.max(span_range.start);
        let end = range.end.min(span_range.end);
        if start < end {
            spans.push(Span::styled(plain[start..end].to_owned(), *style));
        }
    }
    spans
}

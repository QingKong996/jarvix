use std::{borrow::Cow, ops::Range};

use jarvix_core::TurnExitReason;
use ratatui::{
    Frame,
    buffer::CellWidth,
    layout::{Constraint, Layout, Position, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, ScrollDirection, Scrollbar, ScrollbarOrientation, ScrollbarState},
};

use super::{
    state::{Exchange, ExchangeItem, ToolCard, ToolCardKind, ToolCardStatus},
    theme,
};

const RAIL_WIDTH: usize = 2;
const MIN_CARD_WIDTH: usize = 8;
const MAX_TOOL_OUTPUT_LINES: usize = 10;

#[derive(Default)]
pub(super) struct TranscriptViewport {
    pub(super) area: Rect,
    offset: Option<usize>,
    max_offset: usize,
    body: Rect,
    visible: Vec<VisibleRow>,
    selection: Option<Selection>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BlockSlot {
    Prompt,
    Item(usize),
    Notice,
    Cancelled,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BlockId {
    exchange: usize,
    slot: BlockSlot,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct TextPosition {
    block: BlockId,
    byte: usize,
}

struct Selection {
    anchor: Range<TextPosition>,
    range: Range<TextPosition>,
    dragging: bool,
}

#[derive(Default)]
struct VisibleRow {
    text: Option<TextPosition>,
    targets: Vec<MouseTarget>,
}

struct MouseTarget {
    columns: Range<u16>,
    bytes: Range<usize>,
}

impl VisibleRow {
    fn target_at(&self, column: u16) -> Option<Range<TextPosition>> {
        let position = self.text?;
        let bytes = if let Some(target) = self
            .targets
            .iter()
            .find(|target| column < target.columns.end)
        {
            if target.columns.contains(&column) {
                target.bytes.clone()
            } else {
                target.bytes.start..target.bytes.start
            }
        } else {
            let end = self.targets.last().map_or(0, |target| target.bytes.end);
            end..end
        };
        let start = TextPosition {
            byte: position.byte + bytes.start,
            ..position
        };
        let end = TextPosition {
            byte: position.byte + bytes.end,
            ..position
        };
        Some(start..end)
    }
}

impl TranscriptViewport {
    pub(super) fn clear_area(&mut self) {
        *self = Self::default();
    }

    pub(super) fn follow_latest(&mut self) {
        self.offset = None;
        self.clear_selection();
    }

    pub(super) fn scroll_percent(&self) -> Option<u8> {
        let offset = self.offset?;
        if self.max_offset == 0 {
            return None;
        }
        Some(((offset.saturating_mul(100)) / self.max_offset).min(100) as u8)
    }

    pub(super) fn scroll_page(&mut self, direction: ScrollDirection) {
        let page = self.area.height.saturating_sub(1).max(1) as isize;
        self.scroll_by(match direction {
            ScrollDirection::Forward => page,
            ScrollDirection::Backward => -page,
        });
    }

    pub(super) fn scroll_at(&mut self, position: Position, lines: isize) -> bool {
        if !self.area.contains(position) {
            return false;
        }
        self.scroll_by(lines);
        true
    }

    pub(super) fn start_selection(&mut self, position: Position) -> bool {
        let cleared = self.clear_selection();
        if !self.body.contains(position) {
            return cleared;
        }
        let Some(anchor) = self.target_at(position) else {
            return cleared;
        };
        self.selection = Some(Selection {
            range: anchor.start..anchor.start,
            anchor,
            dragging: true,
        });
        true
    }

    pub(super) fn move_selection(&mut self, position: Position, dragging: bool) -> bool {
        let end = self.target_at(position);
        let Some(selection) = self
            .selection
            .as_mut()
            .filter(|selection| selection.dragging)
        else {
            return false;
        };
        if let Some(end) = end
            && (dragging || !selection.range.is_empty() || selection.anchor != end)
        {
            selection.range =
                selection.anchor.start.min(end.start)..selection.anchor.end.max(end.end);
        }
        selection.dragging = dragging;
        if !dragging && selection.range.is_empty() {
            self.clear_selection();
        }
        true
    }

    pub(super) fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    pub(super) fn has_selection(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|selection| !selection.range.is_empty())
    }

    pub(super) fn selected_text(
        &self,
        exchanges: &[Exchange],
        submit_error: Option<&str>,
    ) -> Option<String> {
        let range = &self.selection.as_ref()?.range;
        if range.is_empty() {
            return None;
        }
        let Range { start, end } = range;
        let mut selected = String::new();
        for block in transcript_blocks(exchanges, submit_error)
            .into_iter()
            .filter(|block| (start.block..=end.block).contains(&block.id))
        {
            if block.id != start.block {
                selected.push_str("\n\n");
            }
            let from = if block.id == start.block {
                start.byte
            } else {
                0
            };
            let text = block.text();
            let to = if block.id == end.block {
                end.byte
            } else {
                text.len()
            };
            selected.push_str(text.get(from..to)?);
        }
        (!selected.is_empty()).then_some(selected)
    }

    pub(super) fn render(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        exchanges: &[Exchange],
        submit_error: Option<&str>,
    ) {
        self.area = area;
        if area.is_empty() {
            self.clear_area();
            return;
        }

        let track_width = u16::from(area.width >= 3);
        let gap_width = u16::from(area.width >= 6);
        let [body, _, track] = Layout::horizontal([
            Constraint::Min(1),
            Constraint::Length(gap_width),
            Constraint::Length(track_width),
        ])
        .areas(area);

        self.body = body;
        let lines = transcript_lines(exchanges, submit_error, usize::from(body.width));
        let page = usize::from(body.height);
        self.max_offset = lines.len().saturating_sub(page);
        self.offset = self.offset.filter(|&offset| offset < self.max_offset);
        let first_row = self.first_row();
        self.visible.clear();
        let visible: Vec<_> = lines
            .into_iter()
            .skip(first_row)
            .take(page)
            .map(|row| {
                self.visible.push(row.hit_targets(body.width));
                row.line
            })
            .collect();
        frame.render_widget(Paragraph::new(visible), body);
        self.highlight_selection(frame);

        if self.max_offset > 0 && !track.is_empty() {
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(theme::scrollbar_track())
                .thumb_symbol("┃")
                .thumb_style(theme::scrollbar_thumb());
            // Ratatui counts valid first-row positions, including both endpoints.
            let mut state = ScrollbarState::new(self.max_offset + 1)
                .position(first_row)
                .viewport_content_length(page);
            frame.render_stateful_widget(scrollbar, track, &mut state);
        }
    }

    fn scroll_by(&mut self, lines: isize) {
        let offset = self.first_row().saturating_add_signed(lines);
        self.offset = (offset < self.max_offset).then_some(offset);
    }

    fn first_row(&self) -> usize {
        self.offset.unwrap_or(self.max_offset)
    }

    fn target_at(&self, position: Position) -> Option<Range<TextPosition>> {
        let row = usize::from(position.y.saturating_sub(self.body.y));
        let column = position.x.saturating_sub(self.body.x);
        self.visible
            .get(row)
            .and_then(|row| row.target_at(column))
            .or_else(|| {
                self.visible
                    .iter()
                    .skip(row)
                    .find_map(|row| row.target_at(0))
                    .map(|range| range.start..range.start)
            })
            .or_else(|| {
                self.visible
                    .iter()
                    .take(row)
                    .rev()
                    .find_map(|row| row.target_at(u16::MAX))
            })
    }

    fn highlight_selection(&self, frame: &mut Frame) {
        let Some(selection) = &self.selection else {
            return;
        };
        let Range { start, end } = &selection.range;
        if start == end {
            return;
        }
        for (row_number, row) in self.visible.iter().enumerate() {
            let Some(position) = row.text else {
                continue;
            };
            if !(start.block..=end.block).contains(&position.block) {
                continue;
            }
            let mut selected = row.targets.iter().filter(|target| {
                let glyph_start = TextPosition {
                    byte: position.byte + target.bytes.start,
                    ..position
                };
                let glyph_end = TextPosition {
                    byte: position.byte + target.bytes.end,
                    ..position
                };
                glyph_start < *end && *start < glyph_end
            });
            let Some(first) = selected.next() else {
                continue;
            };
            let last = selected.next_back().unwrap_or(first);
            let area = Rect::new(
                self.body.x + first.columns.start,
                self.body.y + row_number as u16,
                last.columns.end - first.columns.start,
                1,
            );
            frame
                .buffer_mut()
                .set_style(area, theme::editor_selection());
        }
    }
}

#[derive(Default)]
struct TranscriptRow<'a> {
    line: Line<'a>,
    text: Option<TextPosition>,
    selectable_span: Option<usize>,
}

impl TranscriptRow<'_> {
    fn hit_targets(&self, width: u16) -> VisibleRow {
        let mut row = VisibleRow {
            text: self.text,
            ..VisibleRow::default()
        };
        if self.text.is_none() || self.line.spans.is_empty() {
            return row;
        }

        let mut column = 0_u16;
        let target_span = self.selectable_span.unwrap_or(self.line.spans.len() - 1);
        for (index, span) in self.line.spans.iter().enumerate() {
            for grapheme in span.styled_graphemes(Style::default()) {
                let symbol = grapheme.symbol;
                let cells = symbol.cell_width();
                if cells == 0 || cells > width {
                    continue;
                }
                let next = column.saturating_add(cells);
                if next > width {
                    return row;
                }
                if index == target_span {
                    let byte = symbol.as_ptr() as usize - span.content.as_ptr() as usize;
                    row.targets.push(MouseTarget {
                        columns: column..next,
                        bytes: byte..byte + symbol.len(),
                    });
                }
                column = next;
            }
        }
        row
    }
}

enum BlockContent<'a> {
    Prompt(&'a str),
    Thinking(&'a str),
    Reply(&'a str),
    ToolCard(&'a ToolCard),
    Notice(&'a str),
    Cancelled(&'a str),
    Error(&'a str),
}

struct TranscriptBlock<'a> {
    id: BlockId,
    content: BlockContent<'a>,
}

impl<'a> TranscriptBlock<'a> {
    fn text(&self) -> &'a str {
        match self.content {
            BlockContent::Prompt(text)
            | BlockContent::Thinking(text)
            | BlockContent::Reply(text)
            | BlockContent::Notice(text)
            | BlockContent::Cancelled(text)
            | BlockContent::Error(text) => text,
            BlockContent::ToolCard(card) => &card.output,
        }
    }
}

fn transcript_blocks<'a>(
    exchanges: &'a [Exchange],
    submit_error: Option<&'a str>,
) -> Vec<TranscriptBlock<'a>> {
    let mut blocks = Vec::new();
    let mut push = |exchange, slot, content| {
        blocks.push(TranscriptBlock {
            id: BlockId { exchange, slot },
            content,
        });
    };
    for (exchange, entry) in exchanges.iter().enumerate() {
        push(
            exchange,
            BlockSlot::Prompt,
            BlockContent::Prompt(&entry.prompt),
        );
        for (index, item) in entry.items.iter().enumerate() {
            match item {
                ExchangeItem::Thinking(text) if !text.is_empty() => {
                    push(
                        exchange,
                        BlockSlot::Item(index),
                        BlockContent::Thinking(text),
                    );
                }
                ExchangeItem::Reply(text) if !text.is_empty() => {
                    push(exchange, BlockSlot::Item(index), BlockContent::Reply(text));
                }
                ExchangeItem::ToolCall(card) => {
                    push(
                        exchange,
                        BlockSlot::Item(index),
                        BlockContent::ToolCard(card),
                    );
                }
                ExchangeItem::Thinking(_) | ExchangeItem::Reply(_) => {}
            }
        }
        if entry.skipped_output {
            push(
                exchange,
                BlockSlot::Notice,
                BlockContent::Notice("· Some streamed output was skipped"),
            );
        }
        match &entry.exit {
            Some(TurnExitReason::Cancelled) => {
                push(
                    exchange,
                    BlockSlot::Cancelled,
                    BlockContent::Cancelled("· Cancelled"),
                );
            }
            Some(TurnExitReason::Failed(error)) => {
                push(exchange, BlockSlot::Error, BlockContent::Error(error));
            }
            _ => {}
        }
    }
    if let Some(error) = submit_error {
        push(
            exchanges.len(),
            BlockSlot::Error,
            BlockContent::Error(error),
        );
    }
    blocks
}

fn transcript_lines<'a>(
    exchanges: &'a [Exchange],
    submit_error: Option<&'a str>,
    width: usize,
) -> Vec<TranscriptRow<'a>> {
    let mut rows = Vec::new();
    for block in transcript_blocks(exchanges, submit_error) {
        if !rows.is_empty() {
            rows.push(TranscriptRow::default());
        }
        block.push_rows(&mut rows, width);
    }
    rows
}

impl<'a> TranscriptBlock<'a> {
    fn push_rows(self, rows: &mut Vec<TranscriptRow<'a>>, width: usize) {
        if let BlockContent::ToolCard(card) = self.content {
            push_tool_card(self.id, card, rows, width);
            return;
        }

        let text = self.text();
        let (rail, label, style, unwrap_single) = match self.content {
            BlockContent::Prompt(_) => (
                Some(Span::styled("┃ ", theme::user_rail())),
                None,
                theme::user_line(),
                false,
            ),
            BlockContent::Thinking(_) => (
                Some(Span::styled("│ ", theme::thinking_rail())),
                Some(Span::styled("Thinking", theme::dim())),
                theme::muted(),
                false,
            ),
            BlockContent::Error(_) => (
                Some(Span::styled("┃ ", theme::error_rail())),
                Some(Span::styled("Error", theme::error_title())),
                theme::body(),
                false,
            ),
            BlockContent::Reply(_) => (None, None, theme::body(), false),
            BlockContent::Notice(_) => (None, None, theme::dim(), false),
            BlockContent::Cancelled(_) => (None, None, theme::dim(), true),
            BlockContent::ToolCard(_) => unreachable!(),
        };
        let rail = rail.filter(|_| width > RAIL_WIDTH);
        let content_width = width - rail.as_ref().map_or(0, |_| RAIL_WIDTH);
        let line = |content| Line::from_iter(rail.iter().cloned().chain([content]));
        if let Some(label) = label {
            rows.push(TranscriptRow {
                line: line(label),
                text: None,
                selectable_span: None,
            });
        }

        let mut push = |segment, byte| {
            rows.push(TranscriptRow {
                line: line(Span::styled(segment, style)),
                text: Some(TextPosition {
                    block: self.id,
                    byte,
                }),
                selectable_span: None,
            });
        };
        if unwrap_single {
            push(text.into(), 0);
            return;
        }

        let mut paragraph_start = 0;
        for paragraph in text.split('\n') {
            let mut byte = paragraph_start;
            for segment in textwrap::wrap(paragraph, content_width) {
                // Default wrapping borrows the source text for nonempty rows.
                if !segment.is_empty() {
                    byte = segment.as_ptr() as usize - text.as_ptr() as usize;
                }
                let end = byte + segment.len();
                push(segment, byte);
                byte = end;
            }
            paragraph_start += paragraph.len() + 1;
        }
    }
}

fn push_tool_card<'a>(
    id: BlockId,
    card: &'a ToolCard,
    rows: &mut Vec<TranscriptRow<'a>>,
    width: usize,
) {
    let (corners, badge): ([&str; 4], String) = match &card.kind {
        ToolCardKind::ExecCommand { .. } => (["╭", "╮", "╰", "╯"], "$ shell".into()),
        ToolCardKind::WriteStdin { session_id, .. } => {
            (["┌", "┐", "└", "┘"], format!("↪ session #{session_id}"))
        }
        ToolCardKind::Other { name, .. } => (["╭", "╮", "╰", "╯"], format!("⚙ {name}")),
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
            selectable_span: None,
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
        selectable_span: None,
    });

    match &card.kind {
        ToolCardKind::ExecCommand {
            command,
            working_dir,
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
        ToolCardKind::WriteStdin { input, .. } => {
            let (label, style) = if input.is_empty() {
                ("poll output".to_owned(), theme::dim())
            } else if input == "\x03" {
                ("^C".to_owned(), theme::user_line())
            } else {
                (
                    truncate_to_width(&format!("> {}", format_inline_input(input)), inner_width),
                    theme::user_line(),
                )
            };
            push_card_row(rows, Span::styled(label, style), inner_width, border, None);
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

    if !card.output.is_empty() {
        rows.push(TranscriptRow {
            line: Line::from(vec![
                Span::styled("├", border),
                Span::styled("─".repeat(width - 2), theme::card_divider()),
                Span::styled("┤", border),
            ]),
            text: None,
            selectable_span: None,
        });

        let source = card.output.strip_suffix('\n').unwrap_or(&card.output);
        let mut wrapped: Vec<(Cow<'a, str>, usize)> = Vec::new();
        let mut paragraph_start = 0;
        for paragraph in source.split('\n') {
            let mut byte = paragraph_start;
            for segment in textwrap::wrap(paragraph, inner_width) {
                if !segment.is_empty() {
                    byte = segment.as_ptr() as usize - card.output.as_ptr() as usize;
                }
                let end = byte + segment.len();
                wrapped.push((segment, byte));
                byte = end;
            }
            paragraph_start += paragraph.len() + 1;
        }

        let start = if wrapped.len() > MAX_TOOL_OUTPUT_LINES {
            let omitted = wrapped.len() - MAX_TOOL_OUTPUT_LINES;
            let notice = if omitted == 1 {
                "… 1 line omitted".to_owned()
            } else {
                format!("… {omitted} lines omitted")
            };
            push_card_row(
                rows,
                Span::styled(truncate_to_width(&notice, inner_width), theme::dim()),
                inner_width,
                border,
                None,
            );
            wrapped.len() - MAX_TOOL_OUTPUT_LINES
        } else {
            0
        };

        for (segment, byte) in wrapped.into_iter().skip(start) {
            push_card_row(
                rows,
                Span::styled(segment, theme::body()),
                inner_width,
                border,
                Some(TextPosition { block: id, byte }),
            );
        }
    }

    rows.push(TranscriptRow {
        line: Line::styled(
            format!("{}{}{}", corners[2], "─".repeat(width - 2), corners[3]),
            border,
        ),
        text: None,
        selectable_span: None,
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
        selectable_span: text.map(|_| 1),
        text,
    });
}

pub(super) fn truncate_to_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if Span::raw(text).width() <= max_width {
        return text.to_owned();
    }
    if max_width == 1 {
        return "…".into();
    }
    let limit = max_width - 1;
    let mut out = String::new();
    let mut used = 0;
    for grapheme in Span::raw(text).styled_graphemes(Style::default()) {
        let w = usize::from(grapheme.symbol.cell_width());
        if used + w > limit {
            break;
        }
        out.push_str(grapheme.symbol);
        used += w;
    }
    out.push('…');
    out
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

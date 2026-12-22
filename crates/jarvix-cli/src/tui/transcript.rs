mod collapse;
mod markdown;
mod tool_card;

use std::{borrow::Cow, collections::HashMap, ops::Range};

use ratatui::{
    Frame,
    buffer::CellWidth,
    layout::{Constraint, Layout, Position, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Paragraph, ScrollDirection, Scrollbar, ScrollbarOrientation, ScrollbarState},
};

use self::{
    collapse::{CollapseState, ToggleTarget, push_activity_group_row, push_collapsed_thinking_row},
    markdown::MarkdownCache,
    tool_card::push_tool_card,
};
use super::{
    state::{Exchange, ToolCard},
    theme,
};

const RAIL_WIDTH: usize = 2;
const GROUP_INDENT: usize = 2;
const MIN_CARD_WIDTH: usize = 8;

#[derive(Default)]
pub(super) struct TranscriptViewport {
    pub(super) area: Rect,
    offset: Option<usize>,
    max_offset: usize,
    body: Rect,
    visible: Vec<VisibleRow>,
    selection: Option<Selection>,
    collapse: CollapseState,
    pressed_toggle: Option<ToggleTarget>,
    markdown_cache: MarkdownCache,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum BlockSlot {
    Section,
    Prompt,
    Group(usize),
    Item(usize),
    Notice,
    Cancelled,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
    toggle: Option<ToggleTarget>,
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

    pub(super) fn hide_area(&mut self) {
        self.area = Rect::default();
        self.body = Rect::default();
        self.visible.clear();
        self.pressed_toggle = None;
        self.selection = None;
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

    pub(super) fn mouse_down(&mut self, position: Position) -> bool {
        self.pressed_toggle = self.toggle_at(position);
        let started = self.start_selection(position);
        started || self.pressed_toggle.is_some()
    }

    pub(super) fn mouse_up(&mut self, position: Position) -> bool {
        let pressed = self.pressed_toggle.take();
        let moved = self.move_selection(position, false);
        if !self.has_selection()
            && let Some(target) = pressed
            && self.toggle_at(position).as_ref() == Some(&target)
        {
            self.toggle(target);
            return true;
        }
        moved
    }

    pub(super) fn toggle_all_collapsed<'a>(
        &mut self,
        exchanges: impl IntoIterator<Item = &'a Exchange>,
    ) {
        self.collapse.toggle_all(exchanges);
        self.clear_selection();
    }

    fn toggle_at(&self, position: Position) -> Option<ToggleTarget> {
        if !self.body.contains(position) {
            return None;
        }
        let row = usize::from(position.y - self.body.y);
        self.visible.get(row)?.toggle.clone()
    }

    fn toggle(&mut self, target: ToggleTarget) {
        self.collapse.toggle(target);
        self.clear_selection();
    }

    fn start_selection(&mut self, position: Position) -> bool {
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

    pub(super) fn selected_text<'a>(
        &self,
        exchanges: impl IntoIterator<Item = &'a Exchange>,
        submit_error: Option<&'a str>,
    ) -> Option<String> {
        let range = &self.selection.as_ref()?.range;
        if range.is_empty() {
            return None;
        }
        let Range { start, end } = range;
        let width = usize::from(self.body.width);
        let mut selected = String::new();
        for block in self
            .collapse
            .transcript_blocks(exchanges, submit_error)
            .into_iter()
            .filter(|block| {
                !block.content.is_compact() && (start.block..=end.block).contains(&block.id)
            })
        {
            if block.id != start.block {
                selected.push_str("\n\n");
            }
            let text = block.text(width, &self.markdown_cache);
            let from = if block.id == start.block {
                text.floor_char_boundary(start.byte.min(text.len()))
            } else {
                0
            };
            let to = if block.id == end.block {
                text.ceil_char_boundary(end.byte.min(text.len()))
            } else {
                text.len()
            };
            if from <= to {
                selected.push_str(text.get(from..to)?);
            }
        }
        (!selected.is_empty()).then_some(selected)
    }

    pub(super) fn render<'a>(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        exchanges: impl IntoIterator<Item = &'a Exchange>,
        submit_error: Option<&'a str>,
    ) {
        self.area = area;
        if area.is_empty() {
            self.hide_area();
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
        let (lines, toggles) = transcript_lines(
            &self.collapse,
            exchanges,
            submit_error,
            usize::from(body.width),
            &mut self.markdown_cache,
        );
        let toggle_map: HashMap<usize, ToggleTarget> = toggles.into_iter().collect();
        let page = usize::from(body.height);
        self.max_offset = lines.len().saturating_sub(page);
        self.offset = self.offset.filter(|&offset| offset < self.max_offset);
        let first_row = self.first_row();
        self.visible.clear();
        let visible: Vec<_> = lines
            .into_iter()
            .enumerate()
            .skip(first_row)
            .take(page)
            .map(|(row_idx, row)| {
                let mut visible_row = row.hit_targets(body.width);
                visible_row.toggle = toggle_map.get(&row_idx).cloned();
                self.visible.push(visible_row);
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
    selectable_spans: Option<Range<usize>>,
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
        let mut selectable_byte = 0_usize;
        let target_spans = self
            .selectable_spans
            .clone()
            .unwrap_or(self.line.spans.len() - 1..self.line.spans.len());
        for (index, span) in self.line.spans.iter().enumerate() {
            let is_target = target_spans.contains(&index);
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
                if is_target {
                    let byte = selectable_byte
                        + (symbol.as_ptr() as usize - span.content.as_ptr() as usize);
                    row.targets.push(MouseTarget {
                        columns: column..next,
                        bytes: byte..byte + symbol.len(),
                    });
                }
                column = next;
            }
            if is_target {
                selectable_byte += span.content.len();
            }
        }
        row
    }
}

enum BlockContent<'a> {
    Prompt {
        text: &'a str,
        image_count: usize,
    },
    ActivityGroup {
        label: String,
        expanded: bool,
        toggle: ToggleTarget,
    },
    Thinking {
        text: &'a str,
        expanded: bool,
        toggle: Option<ToggleTarget>,
    },
    Reply(&'a str),
    ToolCard {
        card: &'a ToolCard,
        expanded: bool,
        toggle: Option<ToggleTarget>,
    },
    Notice(&'a str),
    Cancelled(&'a str),
    Error(&'a str),
}

impl BlockContent<'_> {
    fn is_compact(&self) -> bool {
        matches!(
            self,
            Self::ActivityGroup { .. }
                | Self::Thinking {
                    expanded: false,
                    ..
                }
                | Self::ToolCard {
                    expanded: false,
                    ..
                }
        )
    }
}

struct TranscriptBlock<'a> {
    id: BlockId,
    content: BlockContent<'a>,
    indent: u8,
}

impl<'a> TranscriptBlock<'a> {
    fn text(&self, width: usize, cache: &MarkdownCache) -> Cow<'a, str> {
        match &self.content {
            BlockContent::Prompt { text, .. }
            | BlockContent::Thinking { text, .. }
            | BlockContent::Notice(text)
            | BlockContent::Cancelled(text)
            | BlockContent::Error(text) => Cow::Borrowed(text),
            BlockContent::ActivityGroup { .. } => Cow::Borrowed(""),
            BlockContent::Reply(text) => Cow::Owned(cache.plain_text(self.id, text, width)),
            BlockContent::ToolCard { card, .. } => Cow::Borrowed(card.body_text().0),
        }
    }

    fn push_rows(
        self,
        rows: &mut Vec<TranscriptRow<'a>>,
        toggles: &mut Vec<(usize, ToggleTarget)>,
        width: usize,
        cache: &mut MarkdownCache,
    ) {
        let indent = (0..=usize::from(self.indent))
            .rev()
            .map(|level| level * GROUP_INDENT)
            .find(|&spaces| spaces == 0 || width > spaces)
            .unwrap_or(0);
        let start_row = rows.len();
        self.push_unindented_rows(rows, toggles, width - indent, cache);
        if indent > 0 {
            let pad = " ".repeat(indent);
            for row in &mut rows[start_row..] {
                row.line.spans.insert(0, Span::raw(pad.clone()));
                if let Some(range) = &mut row.selectable_spans {
                    *range = range.start + 1..range.end + 1;
                }
            }
        }
    }

    fn push_unindented_rows(
        self,
        rows: &mut Vec<TranscriptRow<'a>>,
        toggles: &mut Vec<(usize, ToggleTarget)>,
        width: usize,
        cache: &mut MarkdownCache,
    ) {
        match self.content {
            BlockContent::ActivityGroup {
                label,
                expanded,
                toggle,
            } => {
                push_activity_group_row(&label, expanded, toggle, rows, toggles, width);
                return;
            }
            BlockContent::ToolCard {
                card,
                expanded,
                toggle,
            } => {
                push_tool_card(self.id, card, expanded, toggle, rows, toggles, width);
                return;
            }
            BlockContent::Thinking {
                text,
                expanded: false,
                toggle: Some(toggle),
            } => {
                push_collapsed_thinking_row(text, toggle, rows, toggles, width);
                return;
            }
            BlockContent::Reply(markdown) => {
                cache.push_rows(self.id, markdown, rows, width);
                return;
            }
            _ => {}
        }

        let (text, rail, label, label_toggle, style, unwrap_single, prompt_images) =
            match self.content {
                BlockContent::Prompt { text, image_count } => (
                    text,
                    Some(Span::styled("┃ ", theme::user_rail())),
                    None,
                    None,
                    theme::user_line(),
                    false,
                    image_count,
                ),
                BlockContent::Thinking { text, toggle, .. } => (
                    text,
                    Some(Span::styled("│ ", theme::thinking_rail())),
                    Some(Span::styled(
                        if toggle.is_some() {
                            "▾ Thinking"
                        } else {
                            "Thinking"
                        },
                        theme::dim(),
                    )),
                    toggle,
                    theme::muted(),
                    false,
                    0,
                ),
                BlockContent::Error(text) => (
                    text,
                    Some(Span::styled("┃ ", theme::error_rail())),
                    Some(Span::styled("Error", theme::error_title())),
                    None,
                    theme::body(),
                    false,
                    0,
                ),
                BlockContent::Notice(text) => (text, None, None, None, theme::dim(), false, 0),
                BlockContent::Cancelled(text) => (text, None, None, None, theme::dim(), true, 0),
                BlockContent::ActivityGroup { .. }
                | BlockContent::Reply(_)
                | BlockContent::ToolCard { .. } => unreachable!(),
            };
        let rail = rail.filter(|_| width > RAIL_WIDTH);
        let content_width = width - rail.as_ref().map_or(0, |_| RAIL_WIDTH);
        let line = |content| Line::from_iter(rail.iter().cloned().chain([content]));
        if let Some(label) = label {
            if let Some(target) = label_toggle {
                toggles.push((rows.len(), target));
            }
            rows.push(TranscriptRow {
                line: line(label),
                text: None,
                selectable_spans: None,
            });
        }

        let mut push = |segment: Cow<'a, str>, byte| {
            let (line, selectable_spans) = if prompt_images != 0 {
                prompt_segment_line(rail.as_ref(), segment.as_ref(), prompt_images)
            } else {
                (line(Span::styled(segment, style)), None)
            };
            rows.push(TranscriptRow {
                line,
                text: Some(TextPosition {
                    block: self.id,
                    byte,
                }),
                selectable_spans,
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

fn prompt_segment_line<'a>(
    rail: Option<&Span<'static>>,
    segment: &str,
    image_count: usize,
) -> (Line<'a>, Option<Range<usize>>) {
    let mut spans: Vec<Span<'a>> = rail.cloned().into_iter().collect();
    let content_start = spans.len();
    let tags: Vec<String> = (1..=image_count)
        .map(|idx| format!("[Image #{idx}]"))
        .collect();
    let mut rest = segment;
    while let Some((pos, len)) = tags
        .iter()
        .filter_map(|tag| rest.find(tag.as_str()).map(|pos| (pos, tag.len())))
        .min_by_key(|(pos, _)| *pos)
    {
        let (before, after_start) = rest.split_at(pos);
        if !before.is_empty() {
            spans.push(Span::styled(before.to_owned(), theme::user_line()));
        }
        let (tag, next) = after_start.split_at(len);
        spans.push(Span::styled(tag.to_owned(), theme::muted()));
        rest = next;
    }
    if !rest.is_empty() {
        spans.push(Span::styled(rest.to_owned(), theme::user_line()));
    }
    let content_end = spans.len();
    (Line::from(spans), Some(content_start..content_end))
}

fn transcript_lines<'a>(
    collapse: &CollapseState,
    exchanges: impl IntoIterator<Item = &'a Exchange>,
    submit_error: Option<&'a str>,
    width: usize,
    cache: &mut MarkdownCache,
) -> (Vec<TranscriptRow<'a>>, Vec<(usize, ToggleTarget)>) {
    let mut rows = Vec::new();
    let mut toggles = Vec::new();
    for block in collapse.transcript_blocks(exchanges, submit_error) {
        if !rows.is_empty() {
            rows.push(TranscriptRow::default());
        }
        block.push_rows(&mut rows, &mut toggles, width, cache);
    }
    (rows, toggles)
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

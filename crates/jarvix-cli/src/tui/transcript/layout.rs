use std::{
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
};

use ratatui::text::{Line, Span};

use super::{MarkdownCache, ToggleTarget, TranscriptBlock, TranscriptRow, VisibleRow};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct TranscriptLayout {
    blocks: Vec<BlockLayout>,
}

#[derive(Default)]
struct BlockLayout {
    fingerprint: Option<u64>,
    range: Range<usize>,
    rendered: Option<Box<BlockRows<'static>>>,
}

#[derive(Default)]
struct BlockRows<'a> {
    rows: Vec<TranscriptRow<'a>>,
    toggles: Vec<(usize, ToggleTarget)>,
}

impl<'a> BlockRows<'a> {
    fn render(&mut self, block: &TranscriptBlock<'a>, width: usize, cache: &mut MarkdownCache) {
        self.rows.clear();
        self.toggles.clear();
        block
            .clone()
            .push_rows(&mut self.rows, &mut self.toggles, width, cache);
    }

    fn into_owned(self) -> Box<BlockRows<'static>> {
        Box::new(BlockRows {
            rows: self
                .rows
                .into_iter()
                .map(TranscriptRow::into_owned)
                .collect(),
            toggles: self.toggles,
        })
    }
}

impl TranscriptRow<'_> {
    fn into_owned(self) -> TranscriptRow<'static> {
        let line = Line {
            spans: self
                .line
                .spans
                .into_iter()
                .map(|span| Span::styled(span.content.into_owned(), span.style))
                .collect(),
            ..self.line
        };
        TranscriptRow {
            line,
            text: self.text,
            selectable_spans: self.selectable_spans,
        }
    }
}

impl TranscriptLayout {
    pub(super) fn text_row(&self, visible: &VisibleRow) -> Option<&TranscriptRow<'static>> {
        let (block, row) = visible.source?;
        self.blocks[block].rendered.as_ref()?.rows.get(row)
    }

    pub(super) fn measure(
        &mut self,
        blocks: &[TranscriptBlock<'_>],
        width: usize,
        cache: &mut MarkdownCache,
    ) -> usize {
        self.blocks.resize_with(blocks.len(), BlockLayout::default);
        let mut scratch = BlockRows::default();
        let mut end = 0;
        for (index, (block, layout)) in blocks.iter().zip(&mut self.blocks).enumerate() {
            let start = end + usize::from(end != 0);
            // Compact headers always occupy one row, even for large tool outputs.
            if block.content.is_compact() {
                end = start + 1;
                *layout = BlockLayout {
                    range: start..end,
                    ..BlockLayout::default()
                };
                continue;
            }
            let mut hasher = DefaultHasher::new();
            (width, block).hash(&mut hasher);
            let fingerprint = Some(hasher.finish());
            if layout.fingerprint == fingerprint {
                end = start + layout.range.len();
            } else {
                scratch.render(block, width, cache);
                end = start + scratch.rows.len();
                layout.fingerprint = fingerprint;
                if layout.rendered.is_some() || index + 1 == blocks.len() {
                    layout.rendered = Some(std::mem::take(&mut scratch).into_owned());
                }
            }
            layout.range = start..end;
        }
        end
    }

    pub(super) fn visible_lines<'a>(
        &mut self,
        blocks: &[TranscriptBlock<'a>],
        page: Range<usize>,
        width: u16,
        cache: &mut MarkdownCache,
        visible: &mut Vec<VisibleRow>,
    ) -> Vec<Line<'a>> {
        visible.clear();
        visible.resize_with(page.len(), VisibleRow::default);
        let mut lines = vec![Line::default(); page.len()];
        let mut scratch = BlockRows::default();
        for (block_index, (block, layout)) in blocks.iter().zip(&mut self.blocks).enumerate() {
            let start = layout.range.start.max(page.start);
            let end = layout.range.end.min(page.end);
            if start >= end {
                layout.rendered = None;
                continue;
            }
            let rendered: &BlockRows<'a> = if block.content.is_compact() {
                scratch.render(block, usize::from(width), cache);
                &scratch
            } else {
                layout.rendered.get_or_insert_with(|| {
                    let mut rows = BlockRows::default();
                    rows.render(block, usize::from(width), cache);
                    rows.into_owned()
                })
            };
            for index in start..end {
                let row_index = index - layout.range.start;
                let row = &rendered.rows[row_index];
                lines[index - page.start] = row.line.clone();
                if row.text.is_some() {
                    visible[index - page.start].source = Some((block_index, row_index));
                }
            }
            for (index, target) in &rendered.toggles {
                let index = layout.range.start + index;
                if page.contains(&index) {
                    visible[index - page.start].toggle = Some(target.clone());
                }
            }
        }
        lines
    }
}

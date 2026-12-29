use std::{collections::HashSet, time::Duration};

use jarvix_transport::TurnExitReason;
use ratatui::text::{Line, Span};

use super::{BlockContent, BlockId, BlockSlot, TranscriptBlock, TranscriptRow, truncate_to_width};
use crate::tui::{
    state::{Exchange, ExchangeItem, ExchangeSection},
    theme,
};

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum ToggleTarget {
    Section(String),
    Group(usize, usize),
    Item(usize, usize),
}

#[derive(Default)]
pub(super) struct CollapseState {
    expanded_sections: HashSet<String>,
    expanded_groups: HashSet<(usize, usize)>,
    expanded_items: HashSet<(usize, usize)>,
}

impl CollapseState {
    pub(super) fn toggle(&mut self, target: ToggleTarget) {
        match target {
            ToggleTarget::Section(id) => {
                if !self.expanded_sections.remove(&id) {
                    self.expanded_sections.insert(id);
                }
            }
            ToggleTarget::Group(ex, idx) => {
                if !self.expanded_groups.remove(&(ex, idx)) {
                    self.expanded_groups.insert((ex, idx));
                }
            }
            ToggleTarget::Item(ex, idx) => {
                if !self.expanded_items.remove(&(ex, idx)) {
                    self.expanded_items.insert((ex, idx));
                }
            }
        }
    }

    pub(super) fn toggle_all<'a>(&mut self, exchanges: impl IntoIterator<Item = &'a Exchange>) {
        let mut sections = Vec::new();
        let mut groups = Vec::new();
        let mut items = Vec::new();
        for (ex_idx, entry) in exchanges.into_iter().enumerate() {
            if let Some(ExchangeSection::Header { id, .. }) = &entry.section {
                sections.push(id.clone());
                continue;
            }
            if entry.exit.is_some() {
                for group in activity_groups(&entry.items) {
                    groups.push((ex_idx, group.start));
                }
            }
            for (item_idx, item) in entry.items.iter().enumerate() {
                if is_collapsible_item(entry, item_idx, item) {
                    items.push((ex_idx, item_idx));
                }
            }
        }
        let any_collapsed = sections.iter().any(|s| !self.expanded_sections.contains(s))
            || groups.iter().any(|g| !self.expanded_groups.contains(g))
            || items.iter().any(|i| !self.expanded_items.contains(i));
        if any_collapsed {
            self.expanded_sections.extend(sections);
            self.expanded_groups.extend(groups);
            self.expanded_items.extend(items);
        } else {
            self.expanded_sections.clear();
            self.expanded_groups.clear();
            self.expanded_items.clear();
        }
    }

    pub(super) fn transcript_blocks<'a>(
        &self,
        exchanges: impl IntoIterator<Item = &'a Exchange>,
        submit_error: Option<&'a str>,
    ) -> Vec<TranscriptBlock<'a>> {
        let mut blocks = Vec::new();
        let mut count = 0;
        let mut section_expanded: Option<bool> = None;
        for (exchange, entry) in exchanges.into_iter().enumerate() {
            count += 1;
            match &entry.section {
                Some(ExchangeSection::Header { id, label }) => {
                    let expanded = self.expanded_sections.contains(id);
                    section_expanded = Some(expanded);
                    blocks.push(TranscriptBlock {
                        id: BlockId {
                            exchange,
                            slot: BlockSlot::Section,
                        },
                        content: BlockContent::ActivityGroup {
                            label: label.clone(),
                            expanded,
                            toggle: ToggleTarget::Section(id.clone()),
                        },
                        indent: 0,
                    });
                    continue;
                }
                Some(ExchangeSection::Member) => {
                    if section_expanded == Some(false) {
                        continue;
                    }
                }
                None => section_expanded = None,
            }
            let base_indent = u8::from(section_expanded == Some(true));
            if !entry.prompt.is_empty() {
                blocks.push(TranscriptBlock {
                    id: BlockId {
                        exchange,
                        slot: BlockSlot::Prompt,
                    },
                    content: BlockContent::Prompt {
                        text: &entry.prompt,
                        image_count: entry.image_count,
                    },
                    indent: base_indent,
                });
            }
            if entry.exit.is_some() {
                let groups = activity_groups(&entry.items);
                let mut cursor = 0;
                for (g_idx, group) in groups.iter().enumerate() {
                    for item_idx in cursor..group.start {
                        self.push_exchange_item(
                            &mut blocks,
                            exchange,
                            entry,
                            item_idx,
                            base_indent,
                        );
                    }
                    let worked = (g_idx + 1 == groups.len())
                        .then_some(entry.worked)
                        .flatten();
                    let expanded = self.expanded_groups.contains(&(exchange, group.start));
                    blocks.push(TranscriptBlock {
                        id: BlockId {
                            exchange,
                            slot: BlockSlot::Group(group.start),
                        },
                        content: BlockContent::ActivityGroup {
                            label: format_activity_group_label(group, worked),
                            expanded,
                            toggle: ToggleTarget::Group(exchange, group.start),
                        },
                        indent: base_indent,
                    });
                    if expanded {
                        for item_idx in group.start..group.end {
                            self.push_exchange_item(
                                &mut blocks,
                                exchange,
                                entry,
                                item_idx,
                                base_indent + 1,
                            );
                        }
                    }
                    cursor = group.end;
                }
                for item_idx in cursor..entry.items.len() {
                    self.push_exchange_item(&mut blocks, exchange, entry, item_idx, base_indent);
                }
            } else {
                for index in 0..entry.items.len() {
                    self.push_exchange_item(&mut blocks, exchange, entry, index, base_indent);
                }
            }
            if entry.skipped_output {
                blocks.push(TranscriptBlock {
                    id: BlockId {
                        exchange,
                        slot: BlockSlot::Notice,
                    },
                    content: BlockContent::Notice("· Some streamed output was skipped"),
                    indent: base_indent,
                });
            }
            match &entry.exit {
                Some(TurnExitReason::Cancelled) => {
                    blocks.push(TranscriptBlock {
                        id: BlockId {
                            exchange,
                            slot: BlockSlot::Cancelled,
                        },
                        content: BlockContent::Cancelled("· Cancelled"),
                        indent: base_indent,
                    });
                }
                Some(TurnExitReason::Failed(error)) => {
                    blocks.push(TranscriptBlock {
                        id: BlockId {
                            exchange,
                            slot: BlockSlot::Error,
                        },
                        content: BlockContent::Error(error),
                        indent: base_indent,
                    });
                }
                _ => {}
            }
        }
        if let Some(error) = submit_error {
            blocks.push(TranscriptBlock {
                id: BlockId {
                    exchange: count,
                    slot: BlockSlot::Error,
                },
                content: BlockContent::Error(error),
                indent: 0,
            });
        }
        blocks
    }

    fn push_exchange_item<'a>(
        &self,
        blocks: &mut Vec<TranscriptBlock<'a>>,
        exchange: usize,
        entry: &'a Exchange,
        index: usize,
        indent: u8,
    ) {
        let item = &entry.items[index];
        let id = BlockId {
            exchange,
            slot: BlockSlot::Item(index),
        };
        let collapsible = is_collapsible_item(entry, index, item);
        let expanded = !collapsible || self.expanded_items.contains(&(exchange, index));
        let toggle = collapsible.then_some(ToggleTarget::Item(exchange, index));
        let text_indent = indent.min(1);
        match item {
            ExchangeItem::Thinking(text) if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Thinking {
                        text,
                        expanded,
                        toggle,
                    },
                    indent,
                });
            }
            ExchangeItem::Reply(text) if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Reply(text),
                    indent: text_indent,
                });
            }
            ExchangeItem::ToolCall(card) => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::ToolCard {
                        card,
                        expanded,
                        toggle,
                    },
                    indent,
                });
            }
            ExchangeItem::Notice(text) if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Notice(text),
                    indent: text_indent,
                });
            }
            ExchangeItem::UserPrompt { text, image_count } if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Prompt {
                        text,
                        image_count: *image_count,
                    },
                    indent: text_indent,
                });
            }
            ExchangeItem::Thinking(_)
            | ExchangeItem::Reply(_)
            | ExchangeItem::Notice(_)
            | ExchangeItem::UserPrompt { .. } => {}
        }
    }
}

pub(super) struct ActivityGroup {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) tool_calls: usize,
    pub(super) has_thinking: bool,
}

pub(super) fn activity_groups(items: &[ExchangeItem]) -> Vec<ActivityGroup> {
    let mut groups = Vec::new();
    let mut current: Option<ActivityGroup> = None;
    for (index, item) in items.iter().map(Some).chain([None]).enumerate() {
        match item {
            Some(ExchangeItem::ToolCall(_) | ExchangeItem::Thinking(_)) => {
                let group = current.get_or_insert(ActivityGroup {
                    start: index,
                    end: 0,
                    tool_calls: 0,
                    has_thinking: false,
                });
                group.end = index + 1;
                match item {
                    Some(ExchangeItem::ToolCall(_)) => group.tool_calls += 1,
                    Some(ExchangeItem::Thinking(text)) if !text.is_empty() => {
                        group.has_thinking = true;
                    }
                    _ => {}
                }
            }
            Some(
                ExchangeItem::Reply(_) | ExchangeItem::Notice(_) | ExchangeItem::UserPrompt { .. },
            )
            | None => {
                if let Some(group) = current.take()
                    && (group.tool_calls > 0 || group.has_thinking)
                {
                    groups.push(group);
                }
            }
        }
    }
    groups
}

pub(super) fn is_collapsible_item(entry: &Exchange, index: usize, item: &ExchangeItem) -> bool {
    match item {
        ExchangeItem::ToolCall(card) => !card.is_running(),
        ExchangeItem::Thinking(text) => {
            !text.is_empty() && (entry.exit.is_some() || index + 1 < entry.active_len())
        }
        ExchangeItem::Reply(_) | ExchangeItem::Notice(_) | ExchangeItem::UserPrompt { .. } => false,
    }
}

pub(super) fn format_worked_duration(duration: Duration) -> String {
    let total_secs = duration.as_secs();
    if total_secs == 0 {
        return "<1s".into();
    }
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        if mins > 0 {
            format!("{hours}h {mins:02}m")
        } else {
            format!("{hours}h")
        }
    } else if mins > 0 {
        if secs > 0 {
            format!("{mins}m {secs:02}s")
        } else {
            format!("{mins}m")
        }
    } else {
        format!("{secs}s")
    }
}

pub(super) fn format_activity_group_label(
    group: &ActivityGroup,
    worked: Option<Duration>,
) -> String {
    let tools = match group.tool_calls {
        0 => None,
        1 => Some("1 tool call".to_owned()),
        n => Some(format!("{n} tool calls")),
    };
    match (worked, tools, group.has_thinking) {
        (Some(duration), Some(tools), _) => {
            format!("Worked for {} · {tools}", format_worked_duration(duration))
        }
        (Some(duration), None, _) => format!("Worked for {}", format_worked_duration(duration)),
        (None, Some(tools), true) => format!("{tools} · thought"),
        (None, Some(tools), false) => tools,
        (None, None, _) => "Thought".into(),
    }
}

pub(super) fn push_activity_group_row<'a>(
    label: &str,
    expanded: bool,
    toggle: ToggleTarget,
    rows: &mut Vec<TranscriptRow<'a>>,
    toggles: &mut Vec<(usize, ToggleTarget)>,
    width: usize,
) {
    let marker = if expanded { "▾ " } else { "▸ " };
    let text = truncate_to_width(&format!("{marker}{label}"), width);
    toggles.push((rows.len(), toggle));
    rows.push(TranscriptRow {
        line: Line::styled(text, theme::muted()),
        text: None,
        selectable_spans: None,
    });
}

pub(super) fn push_collapsed_thinking_row<'a>(
    text: &str,
    toggle: ToggleTarget,
    rows: &mut Vec<TranscriptRow<'a>>,
    toggles: &mut Vec<(usize, ToggleTarget)>,
    width: usize,
) {
    let snippet = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let label = if snippet.is_empty() {
        "▸ Thinking".to_owned()
    } else {
        format!("▸ Thinking · {snippet}")
    };
    toggles.push((rows.len(), toggle));
    rows.push(TranscriptRow {
        line: Line::from(Span::styled(truncate_to_width(&label, width), theme::dim())),
        text: None,
        selectable_spans: None,
    });
}

use std::{collections::HashSet, time::Duration};

use jarvix_core::TurnExitReason;
use ratatui::text::{Line, Span};

use super::{BlockContent, BlockId, BlockSlot, TranscriptBlock, TranscriptRow, truncate_to_width};
use crate::tui::{
    state::{Exchange, ExchangeItem},
    theme,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ToggleTarget {
    Group(usize, usize),
    Item(usize, usize),
}

#[derive(Default)]
pub(super) struct CollapseState {
    expanded_groups: HashSet<(usize, usize)>,
    expanded_items: HashSet<(usize, usize)>,
}

impl CollapseState {
    pub(super) fn toggle(&mut self, target: ToggleTarget) {
        let (set, key) = match target {
            ToggleTarget::Group(ex, idx) => (&mut self.expanded_groups, (ex, idx)),
            ToggleTarget::Item(ex, idx) => (&mut self.expanded_items, (ex, idx)),
        };
        if !set.remove(&key) {
            set.insert(key);
        }
    }

    pub(super) fn toggle_all(&mut self, exchanges: &[Exchange]) {
        let mut groups = Vec::new();
        let mut items = Vec::new();
        for (ex_idx, entry) in exchanges.iter().enumerate() {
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
        let any_collapsed = groups.iter().any(|g| !self.expanded_groups.contains(g))
            || items.iter().any(|i| !self.expanded_items.contains(i));
        if any_collapsed {
            self.expanded_groups.extend(groups);
            self.expanded_items.extend(items);
        } else {
            self.expanded_groups.clear();
            self.expanded_items.clear();
        }
    }

    pub(super) fn transcript_blocks<'a>(
        &self,
        exchanges: &'a [Exchange],
        submit_error: Option<&'a str>,
    ) -> Vec<TranscriptBlock<'a>> {
        let mut blocks = Vec::new();
        for (exchange, entry) in exchanges.iter().enumerate() {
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
                    nested: false,
                });
            }
            if entry.exit.is_some() {
                let groups = activity_groups(&entry.items);
                let mut cursor = 0;
                for (g_idx, group) in groups.iter().enumerate() {
                    for item_idx in cursor..group.start {
                        self.push_exchange_item(&mut blocks, exchange, entry, item_idx, false);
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
                        nested: false,
                    });
                    if expanded {
                        for item_idx in group.start..group.end {
                            self.push_exchange_item(&mut blocks, exchange, entry, item_idx, true);
                        }
                    }
                    cursor = group.end;
                }
                for item_idx in cursor..entry.items.len() {
                    self.push_exchange_item(&mut blocks, exchange, entry, item_idx, false);
                }
            } else {
                for index in 0..entry.items.len() {
                    self.push_exchange_item(&mut blocks, exchange, entry, index, false);
                }
            }
            if entry.skipped_output {
                blocks.push(TranscriptBlock {
                    id: BlockId {
                        exchange,
                        slot: BlockSlot::Notice,
                    },
                    content: BlockContent::Notice("· Some streamed output was skipped"),
                    nested: false,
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
                        nested: false,
                    });
                }
                Some(TurnExitReason::Failed(error)) => {
                    blocks.push(TranscriptBlock {
                        id: BlockId {
                            exchange,
                            slot: BlockSlot::Error,
                        },
                        content: BlockContent::Error(error),
                        nested: false,
                    });
                }
                _ => {}
            }
        }
        if let Some(error) = submit_error {
            blocks.push(TranscriptBlock {
                id: BlockId {
                    exchange: exchanges.len(),
                    slot: BlockSlot::Error,
                },
                content: BlockContent::Error(error),
                nested: false,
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
        nested: bool,
    ) {
        let item = &entry.items[index];
        let id = BlockId {
            exchange,
            slot: BlockSlot::Item(index),
        };
        let collapsible = is_collapsible_item(entry, index, item);
        let expanded = !collapsible || self.expanded_items.contains(&(exchange, index));
        let toggle = collapsible.then_some(ToggleTarget::Item(exchange, index));
        match item {
            ExchangeItem::Thinking(text) if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Thinking {
                        text,
                        expanded,
                        toggle,
                    },
                    nested,
                });
            }
            ExchangeItem::Reply(text) if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Reply(text),
                    nested: false,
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
                    nested,
                });
            }
            ExchangeItem::Notice(text) if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Notice(text),
                    nested: false,
                });
            }
            ExchangeItem::UserPrompt { text, image_count } if !text.is_empty() => {
                blocks.push(TranscriptBlock {
                    id,
                    content: BlockContent::Prompt {
                        text,
                        image_count: *image_count,
                    },
                    nested: false,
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

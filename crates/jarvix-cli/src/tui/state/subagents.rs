use std::sync::Arc;

use jarvix_core::{Message, TurnExitReason, UserMessage};
use jarvix_session::Session;
use ratatui::layout::{Position, Rect};
use termina::event::{KeyCode, Modifiers};

use super::{
    Chat, Exchange, ExchangeItem, ExchangeSection, KeyAction, ToolCard, ToolCardStatus, ViewState,
    exchanges_from_history,
};
use crate::subagent::{LiveStep, LiveStepItem, SubagentListItem, SubagentManager, SubagentStatus};

pub(crate) struct QueuedCommand {
    pub(crate) label: String,
    pub(crate) action: KeyAction,
}

#[derive(Default, PartialEq, Eq)]
enum Filter {
    All,
    #[default]
    Main,
    Child(String),
}

struct SavedConversation {
    session: Arc<Session>,
    label: String,
    id: String,
    child_header: Exchange,
    section_header: Exchange,
    exchanges: Vec<Exchange>,
}

fn turn_count_label(turns: usize) -> String {
    if turns == 1 {
        "1 turn".into()
    } else {
        format!("{turns} turns")
    }
}

fn saved_section_summary(label: &str, turns: usize) -> String {
    if turns > 0 {
        format!("{label} · saved · {}", turn_count_label(turns))
    } else {
        format!("{label} · saved")
    }
}

fn live_section_summary(item: &SubagentListItem) -> String {
    let mut parts = vec![
        agent_label(&item.id, item.name.as_deref()),
        item.status.as_str().to_owned(),
    ];
    match item.status {
        SubagentStatus::Running => {
            if let Some(activity) = &item.current_activity {
                parts.push(activity.clone());
            }
        }
        SubagentStatus::Failed => {
            if let Some(err) = &item.last_error {
                parts.push(err.clone());
            }
        }
        _ if item.turns_completed > 0 => {
            parts.push(turn_count_label(item.turns_completed as usize));
        }
        _ => {}
    }
    parts.join(" · ")
}

fn mark_section_members(exchanges: &mut [Exchange]) {
    for exchange in exchanges {
        exchange.section = Some(ExchangeSection::Member);
    }
}

fn conversation_for_live(
    item: &SubagentListItem,
    messages: &[Message],
    raw_len: usize,
    collapsed: bool,
) -> Vec<Exchange> {
    let label = agent_label(&item.id, item.name.as_deref());
    let header = if collapsed {
        Exchange {
            section: Some(ExchangeSection::Header {
                id: item.id.clone(),
                label: live_section_summary(item),
            }),
            ..Exchange::default()
        }
    } else {
        Exchange {
            items: vec![ExchangeItem::Notice(label)],
            ..Exchange::default()
        }
    };
    let mut rows = vec![header];
    if item.status == SubagentStatus::Running {
        let mut split = item.pending.start().min(messages.len());
        if split < messages.len() && !matches!(messages[split], Message::User(_)) {
            split = messages[..split]
                .iter()
                .rposition(|m| matches!(m, Message::User(_)))
                .unwrap_or(0);
        }
        rows.extend(exchanges_from_history(&messages[..split]));
        let mut active = exchanges_from_history(&messages[split..]);
        if active.is_empty() {
            if rows.len() > 1
                && let Some(last) = rows.last_mut()
            {
                last.exit = None;
            }
        } else {
            for exchange in &mut active {
                exchange.exit = None;
            }
            rows.extend(active);
        }
        append_live_step(&mut rows, &item.live_step, raw_len);
        if collapsed {
            mark_section_members(&mut rows[1..]);
        }
        return rows;
    }

    let mut history = exchanges_from_history(messages);
    if let Some(last) = history.last_mut() {
        last.worked = item.last_worked;
        match item.status {
            SubagentStatus::Failed => {
                if let Some(err) = &item.last_error {
                    last.exit = Some(TurnExitReason::Failed(err.clone()));
                }
            }
            SubagentStatus::Interrupted => {
                last.exit = Some(TurnExitReason::Cancelled);
            }
            _ => {}
        }
    }
    if collapsed {
        mark_section_members(&mut history);
    }
    rows.extend(history);
    rows
}

fn append_live_step(rows: &mut Vec<Exchange>, live_step: &LiveStep, raw_len: usize) {
    if live_step.items.is_empty() || raw_len != live_step.committed_len {
        return;
    }
    if rows.len() == 1 {
        rows.push(Exchange::default());
    }
    for step_item in &live_step.items {
        match step_item {
            LiveStepItem::Thinking(text) => rows.last_mut().unwrap().append_thinking(text),
            LiveStepItem::Reply(text) => rows.last_mut().unwrap().append_reply(text),
            LiveStepItem::ToolCall {
                call_id,
                name,
                arguments,
                output,
                finished,
            } => {
                let mut card = ToolCard::from_call(call_id.clone(), name, arguments);
                card.output = output.clone();
                if let Some((summary, is_error)) = finished {
                    card.record_running_summary(summary);
                    card.status = ToolCardStatus::Finished {
                        summary: summary.clone(),
                        is_error: *is_error,
                    };
                }
                card.link_shell_command(rows);
                rows.last_mut().unwrap().push_tool_call(card);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct SubagentsPanel {
    saved: Vec<SavedConversation>,
    live: Vec<Arc<Session>>,
    displayed: Vec<Exchange>,
    filter: Filter,
    focused: bool,
    starts: Vec<usize>,
    reveal: bool,
    items: Vec<SubagentListItem>,
    visibility_override: Option<bool>,
    scroll: usize,
    max_scroll: usize,
    area: Rect,
}

impl SubagentsPanel {
    pub(crate) fn restore(&mut self, sessions: Vec<Session>) {
        self.saved = sessions
            .into_iter()
            .filter_map(|session| {
                let meta = session.meta().subagent.as_ref()?;
                let label = agent_label(&meta.agent_id, meta.name.as_deref());
                let mut exchanges = exchanges_from_history(&session.messages());
                mark_section_members(&mut exchanges);
                let summary = saved_section_summary(&label, exchanges.len());
                Some(SavedConversation {
                    child_header: Exchange {
                        items: vec![ExchangeItem::Notice(label.clone())],
                        ..Exchange::default()
                    },
                    section_header: Exchange {
                        section: Some(ExchangeSection::Header {
                            id: meta.agent_id.clone(),
                            label: summary,
                        }),
                        ..Exchange::default()
                    },
                    exchanges,
                    label,
                    id: meta.agent_id.clone(),
                    session: Arc::new(session),
                })
            })
            .collect();
    }

    pub(crate) fn saved_labels(&self) -> impl Iterator<Item = &str> {
        self.saved.iter().map(|s| s.label.as_str())
    }

    pub(crate) fn count(&self) -> usize {
        self.items.len() + self.saved.len()
    }

    fn ids(&self) -> impl Iterator<Item = &str> {
        self.saved
            .iter()
            .map(|s| s.id.as_str())
            .chain(self.items.iter().map(|i| i.id.as_str()))
    }

    pub(crate) fn selected(&self) -> usize {
        match &self.filter {
            Filter::Main => 1,
            Filter::All => 0,
            Filter::Child(id) => self.ids().position(|s| s == id).map_or(1, |n| n + 2),
        }
    }

    pub(crate) fn recipient(&self) -> Option<&str> {
        match &self.filter {
            Filter::Child(id) => Some(id),
            Filter::All | Filter::Main => None,
        }
    }

    pub(crate) fn focused(&self) -> bool {
        self.focused
    }

    fn select(&mut self, index: usize) {
        self.filter = match index {
            0 => Filter::All,
            1 => Filter::Main,
            _ => self
                .ids()
                .nth(index - 2)
                .map_or(Filter::Main, |id| Filter::Child(id.into())),
        };
        self.refresh();
    }

    fn refresh(&mut self) {
        self.displayed.clear();
        if self.filter == Filter::Main {
            return;
        }
        let collapsed = self.filter == Filter::All;
        for (item, session) in self.items.iter().zip(&self.live) {
            if self.includes(&item.id) {
                let mut messages = session.messages();
                let raw_len = messages.len();
                if item.status == SubagentStatus::Running {
                    item.pending.append_uncommitted(&mut messages);
                }
                self.displayed
                    .extend(conversation_for_live(item, &messages, raw_len, collapsed));
            }
        }
    }

    fn includes(&self, id: &str) -> bool {
        match &self.filter {
            Filter::Main => false,
            Filter::All => true,
            Filter::Child(target) => target == id,
        }
    }

    pub(crate) fn visible<'a>(
        &'a self,
        main: &'a [Exchange],
    ) -> impl Iterator<Item = &'a Exchange> {
        let show_main = !matches!(self.filter, Filter::Child(_));
        let collapsed = self.filter == Filter::All;
        main.iter()
            .take(if show_main { main.len() } else { 0 })
            .chain(
                self.saved
                    .iter()
                    .filter(|s| self.includes(&s.id))
                    .flat_map(move |s| {
                        let header = if collapsed {
                            &s.section_header
                        } else {
                            &s.child_header
                        };
                        std::iter::once(header).chain(&s.exchanges)
                    }),
            )
            .chain(&self.displayed)
    }

    pub(crate) fn items(&self) -> &[SubagentListItem] {
        &self.items
    }

    pub(crate) fn running_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.status == SubagentStatus::Running)
            .count()
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visibility_override.unwrap_or(self.count() > 0)
    }

    pub(crate) fn toggle(&mut self) {
        self.visibility_override = Some(!self.is_visible());
        self.clear_area();
    }

    pub(crate) fn set_layout(&mut self, area: Rect, max_scroll: usize, starts: Vec<usize>) {
        let changed = self.starts != starts || area.height != self.area.height;
        self.starts = starts;
        if self.reveal || (self.focused && changed) {
            let idx = self.selected();
            let start = self.starts[idx];
            let end = self
                .starts
                .get(idx + 1)
                .copied()
                .unwrap_or(max_scroll + usize::from(area.height));
            self.scroll = self
                .scroll
                .max(end.saturating_sub(usize::from(area.height)))
                .min(start);
            self.reveal = false;
        }
        self.area = area;
        self.max_scroll = max_scroll;
        self.scroll = self.scroll.min(max_scroll);
    }

    pub(crate) fn clear_area(&mut self) {
        self.area = Rect::default();
        self.focused = false;
        self.filter = Filter::Main;
        self.displayed.clear();
        self.scroll = 0;
    }

    pub(crate) fn scroll_offset(&self) -> usize {
        self.scroll
    }

    pub(crate) fn scroll_at(&mut self, position: Position, delta: isize) -> bool {
        if !self.area.contains(position) {
            return false;
        }
        self.scroll = self
            .scroll
            .saturating_add_signed(delta)
            .min(self.max_scroll);
        true
    }
}

pub(crate) fn agent_label(id: &str, name: Option<&str>) -> String {
    name.map_or_else(|| id.to_owned(), |name| format!("{id} · {name}"))
}

impl ViewState {
    pub(super) fn sidebar_key(&mut self, shortcut: (KeyCode, Modifiers), compacting: bool) -> bool {
        if self.has_overlay() || self.subagents.area.is_empty() {
            return false;
        }
        if !self.subagents.focused {
            if shortcut != (KeyCode::Left, Modifiers::NONE)
                || self.input.cursor() != (0, 0)
                || self.completion(compacting).is_some()
            {
                return false;
            }
            self.subagents.focused = true;
            self.subagents.reveal = true;
            self.transcript.clear_selection();
            return true;
        }
        let index = self.subagents.selected();
        match shortcut {
            (KeyCode::Up, Modifiers::NONE) => self.choose(index.saturating_sub(1)),
            (KeyCode::Down, Modifiers::NONE) => {
                self.choose((index + 1).min(self.subagents.count() + 1))
            }
            (KeyCode::Left, Modifiers::NONE) => self.subagents.reveal = true,
            (KeyCode::Right | KeyCode::Enter | KeyCode::Escape, Modifiers::NONE)
            | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL) => self.subagents.focused = false,
            _ => {
                self.subagents.focused = false;
                return false;
            }
        }
        true
    }

    fn choose(&mut self, index: usize) {
        if self.subagents.selected() != index {
            self.subagents.select(index);
            self.transcript = Default::default();
        }
        self.subagents.reveal = true;
    }

    pub(super) fn sidebar_click(&mut self, pos: Position) -> bool {
        self.subagents.focused = self.subagents.area.contains(pos);
        if !self.subagents.focused {
            return false;
        }
        let line = usize::from(pos.y - self.subagents.area.y) + self.subagents.scroll;
        let index = self
            .subagents
            .starts
            .partition_point(|&start| start <= line)
            .saturating_sub(1);
        self.choose(index);
        true
    }
}

impl Chat {
    pub(crate) fn send_to_subagent(
        &mut self,
        manager: &SubagentManager,
        id: &str,
    ) -> Result<(), String> {
        let input = self.view.build_submission();
        let message = if input.content.is_empty() {
            UserMessage::text(input.display_prompt)
        } else {
            UserMessage {
                content: input.content,
            }
        };
        let saved = self
            .view
            .subagents
            .saved
            .iter()
            .find(|s| s.id == id)
            .map(|s| Arc::clone(&s.session));
        manager.send_user_message(id, message, saved)?;
        self.view.record_input_history(&input.history_text);
        self.view.clear_input();
        self.view.submit_error = None;
        self.view.transcript.follow_latest();
        self.sync_subagents(manager.conversations(crate::subagent::MAIN_AGENT_ID));
        Ok(())
    }

    pub(crate) fn sync_subagents(&mut self, entries: Vec<(SubagentListItem, Arc<Session>)>) {
        let panel = &mut self.view.subagents;
        let previous = panel.selected();
        (panel.items, panel.live) = entries.into_iter().unzip();
        panel
            .saved
            .retain(|s| !panel.items.iter().any(|item| item.id == s.id));
        if matches!(&panel.filter, Filter::Child(id) if !panel.ids().any(|s| s == id))
            || panel.count() == 0
        {
            panel.clear_area();
        }
        panel.reveal |= panel.focused && previous != panel.selected();
        panel.refresh();
        self.view.running_subagents = self.view.subagents.running_count();
    }

    pub(crate) fn reset_subagents(&mut self) {
        self.view.subagents = Default::default();
        self.view.running_subagents = 0;
    }

    pub(crate) fn pop_queued_command(&mut self) -> Option<KeyAction> {
        if self.is_busy() || self.view.has_overlay() {
            return None;
        }
        self.view.queued_commands.pop_front().map(|cmd| cmd.action)
    }

    pub(super) fn dispatch_slash_action(&mut self, label: String, action: KeyAction) -> KeyAction {
        if matches!(action, KeyAction::ToggleSubagentsSidebar) {
            self.view.subagents.toggle();
            return KeyAction::Continue;
        }
        if !self.is_busy() {
            return action;
        }
        if self.is_running() && !self.compacting && is_immediate_while_running(&action) {
            return action;
        }
        self.view
            .queued_commands
            .push_back(QueuedCommand { label, action });
        KeyAction::Continue
    }
}

impl ViewState {
    pub(crate) fn queued_command_summary(&self) -> Option<String> {
        let first = self.queued_commands.front()?;
        let rest = self.queued_commands.len().saturating_sub(1);
        if rest == 0 {
            Some(format!("queued: {}", first.label))
        } else {
            Some(format!("queued: {} (+{rest})", first.label))
        }
    }
}

fn is_immediate_while_running(action: &KeyAction) -> bool {
    matches!(
        action,
        KeyAction::ToggleSubagentsSidebar
            | KeyAction::OpenModels
            | KeyAction::OpenProvider
            | KeyAction::OpenSkills
    )
}

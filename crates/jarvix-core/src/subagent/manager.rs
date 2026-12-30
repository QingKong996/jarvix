mod conversations;
mod spawn;
pub use conversations::{LiveStep, LiveStepItem, PendingPrompts};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::{
    CompactionConfig, ModelAdapter, ModelOptions, ReasoningEffort, SubagentSessionMeta, Tool,
    UserMessage,
};
use tokio::sync::{Notify, mpsc};

use super::{
    CLEANUP_HINT, MAIN_AGENT_ID, SubagentHost, format_agent_message, format_subagent_event,
    runner::SubagentControl, tools::agent_tools, whiteboard::Whiteboard,
};
use crate::{ConversationSession, truncate_middle_out};

const MAX_ACTIVE_SUBAGENTS: usize = 16;
pub(super) const MAX_STORED_REPLY_BYTES: usize = 16 * 1024;
const MAX_PREVIEW_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentStatus {
    Running,
    Waiting,
    Idle,
    Interrupted,
    Failed,
    Killed,
}

impl SubagentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Idle => "idle",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
            Self::Killed => "killed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SubagentModelContext {
    pub models: Vec<SubagentModel>,
    pub agents_prompt: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SubagentModel {
    pub model: String,
    pub display_name: String,
    pub reasoning_efforts: Vec<ReasoningEffort>,
    pub options: ModelOptions,
    pub compaction: CompactionConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnedSubagent {
    pub model: String,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub id: String,
    pub name: Option<String>,
    pub status: SubagentStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendMessageOutcome {
    pub from: String,
    pub to: String,
    pub recipient_status: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KillOutcome {
    pub id: String,
    pub previous_status: SubagentStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentListItem {
    pub id: String,
    pub parent_agent_id: String,
    pub depth: usize,
    pub name: Option<String>,
    pub status: SubagentStatus,
    pub is_self: bool,
    pub task_preview: String,
    pub pending: PendingPrompts,
    pub live_step: LiveStep,
    pub current_activity: Option<String>,
    pub turns_completed: u64,
    pub last_worked: Option<Duration>,
    pub last_reply_preview: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MainInboxItem {
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainSubagentEvent {
    Wakeup,
    StateChanged,
}

pub(super) struct SubagentSlot {
    pub(super) meta: SubagentSessionMeta,
    task: String,
    session: Arc<dyn ConversationSession>,
    supports_images: bool,
    pending: PendingPrompts,
    live_step: LiveStep,
    turn_started_at: Option<Instant>,
    last_worked: Option<Duration>,
    pub(super) status: SubagentStatus,
    pub(super) current_activity: Option<String>,
    pub(super) turns_completed: u64,
    pub(super) last_reply: Option<String>,
    pub(super) last_error: Option<String>,
    pub(super) waiters: Vec<String>,
    deferred_notice: Option<(String, String)>,
    control: Option<Arc<SubagentControl>>,
}

#[derive(Default)]
pub(super) struct SubagentTable {
    next_id: u64,
    parent: Option<String>,
    pub(super) slots: Vec<SubagentSlot>,
}

pub(super) struct SubagentManagerInner {
    adapter: Arc<dyn ModelAdapter>,
    host: Box<dyn SubagentHost>,
    whiteboard: Arc<Whiteboard>,
    model_context: Mutex<SubagentModelContext>,
    max_active_subagents: usize,
    pub(super) table: Mutex<SubagentTable>,
    pub(super) state_notify: Notify,
    main_inbox: Mutex<VecDeque<MainInboxItem>>,
    events: mpsc::UnboundedSender<MainSubagentEvent>,
}

impl Drop for SubagentManagerInner {
    fn drop(&mut self) {
        if let Ok(mut table) = self.table.lock() {
            for slot in &mut table.slots {
                if let Some(control) = slot.control.take() {
                    control.request_kill();
                }
            }
        }
        self.state_notify.notify_waiters();
    }
}

#[derive(Clone)]
pub struct SubagentManager {
    pub(super) inner: Arc<SubagentManagerInner>,
}

impl SubagentManager {
    pub fn new(
        adapter: Arc<dyn ModelAdapter>,
        host: Box<dyn SubagentHost>,
        whiteboard: Arc<Whiteboard>,
        model_context: SubagentModelContext,
        parent: Option<String>,
    ) -> (Self, mpsc::UnboundedReceiver<MainSubagentEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let manager = Self {
            inner: Arc::new(SubagentManagerInner {
                adapter,
                host,
                whiteboard,
                model_context: Mutex::new(model_context),
                max_active_subagents: MAX_ACTIVE_SUBAGENTS,
                table: Mutex::new(SubagentTable {
                    parent,
                    ..Default::default()
                }),
                state_notify: Notify::new(),
                main_inbox: Mutex::new(VecDeque::new()),
                events: tx,
            }),
        };
        (manager, rx)
    }

    pub fn whiteboard(&self) -> Arc<Whiteboard> {
        Arc::clone(&self.inner.whiteboard)
    }

    pub fn main_tools(&self) -> Vec<Arc<dyn Tool>> {
        agent_tools(self, MAIN_AGENT_ID, 1)
    }

    pub fn update_models(&self, models: Vec<SubagentModel>) {
        self.inner
            .model_context
            .lock()
            .expect("model context lock poisoned")
            .models = models;
    }

    pub(super) fn models(&self) -> Vec<SubagentModel> {
        self.inner
            .model_context
            .lock()
            .expect("model context lock poisoned")
            .models
            .clone()
    }

    pub fn update_agents_prompt(&self, prompt: Option<String>) {
        let mut ctx = self
            .inner
            .model_context
            .lock()
            .expect("model context lock poisoned");
        ctx.agents_prompt = prompt;
    }

    pub fn send_message(
        &self,
        from: &str,
        to: &str,
        content: String,
    ) -> Result<SendMessageOutcome, String> {
        let to = to.trim();
        if to.is_empty() {
            return Err("recipient `to` must not be empty".into());
        }
        if content.trim().is_empty() {
            return Err("message `content` must not be empty".into());
        }
        if from == to {
            return Err(format!("cannot send a message to self (`{from}`)"));
        }

        let mut table = self
            .inner
            .table
            .lock()
            .expect("subagent table lock poisoned");
        let name = table
            .caller(from)?
            .and_then(|slot| slot.meta.name.as_deref());
        let body = format_agent_message(from, name, &content);
        let recipient_status = if to == MAIN_AGENT_ID {
            self.inner.push_main_inbox(MainInboxItem { body });
            "notified"
        } else {
            table.deliver(to, UserMessage::text(body))?;
            self.inner.notify_state_changed();
            SubagentStatus::Running.as_str()
        };
        Ok(SendMessageOutcome {
            from: from.to_owned(),
            to: to.to_owned(),
            recipient_status,
        })
    }

    pub fn kill(&self, id: &str) -> Result<KillOutcome, String> {
        self.kill_from(MAIN_AGENT_ID, id)
    }

    pub(super) fn kill_from(&self, caller: &str, id: &str) -> Result<KillOutcome, String> {
        let id = id.trim();
        if id.is_empty() {
            return Err("subagent `id` must not be empty".into());
        }
        let (previous_status, control) = {
            let mut table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            table.caller(caller)?;
            let Some(slot) = table.slots.iter_mut().find(|slot| slot.meta.agent_id == id) else {
                return Err(format!("unknown subagent `{id}`"));
            };
            slot.ensure_descendant(caller)?;
            let previous = slot.status;
            if previous == SubagentStatus::Killed {
                return Ok(KillOutcome {
                    id: slot.meta.agent_id.clone(),
                    previous_status: previous,
                });
            }
            slot.pending = PendingPrompts::default();
            slot.live_step = LiveStep::default();
            slot.turn_started_at = None;
            slot.status = SubagentStatus::Killed;
            slot.current_activity = None;
            (previous, slot.control.take())
        };
        if let Some(control) = control {
            control.request_kill();
        }
        self.inner.notify_state_changed();
        Ok(KillOutcome {
            id: id.to_owned(),
            previous_status,
        })
    }

    pub fn running_count(&self) -> usize {
        self.inner
            .table
            .lock()
            .expect("subagent table lock poisoned")
            .slots
            .iter()
            .filter(|slot| slot.status == SubagentStatus::Running)
            .count()
    }

    pub fn has_running(&self) -> bool {
        self.running_count() > 0
    }

    pub fn interrupt_running(&self) -> usize {
        let controls: Vec<Arc<SubagentControl>> = {
            let mut table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            let mut out = Vec::new();
            for slot in &mut table.slots {
                if slot.status == SubagentStatus::Running {
                    slot.live_step = LiveStep::default();
                    slot.last_worked = slot.turn_started_at.take().map(|start| start.elapsed());
                    slot.status = SubagentStatus::Interrupted;
                    slot.current_activity = None;
                    if let Some(control) = slot.control.as_ref() {
                        out.push(Arc::clone(control));
                    }
                }
            }
            out
        };
        self.inner
            .main_inbox
            .lock()
            .expect("main inbox lock poisoned")
            .clear();
        let count = controls.len();
        for control in controls {
            control.request_interrupt();
        }
        if count > 0 {
            self.inner.notify_state_changed();
        }
        count
    }

    pub fn kill_all(&self) {
        let controls: Vec<Arc<SubagentControl>> = {
            let mut table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            let mut out = Vec::new();
            for slot in &mut table.slots {
                if slot.status != SubagentStatus::Killed {
                    slot.pending = PendingPrompts::default();
                    slot.live_step = LiveStep::default();
                    slot.turn_started_at = None;
                    slot.status = SubagentStatus::Killed;
                    slot.current_activity = None;
                }
                if let Some(control) = slot.control.take() {
                    out.push(control);
                }
            }
            out
        };
        self.inner
            .main_inbox
            .lock()
            .expect("main inbox lock poisoned")
            .clear();
        for control in controls {
            control.request_kill();
        }
        self.inner.notify_state_changed();
    }

    pub fn switch_session(&self, session_id: &str) {
        self.kill_all();
        {
            let mut table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            table.next_id = 0;
            if let Some(parent_id) = &mut table.parent {
                *parent_id = session_id.to_owned();
            }
            table.slots.clear();
        }
        self.inner.whiteboard.switch_session(session_id);
        self.inner.notify_state_changed();
    }

    pub(super) fn take_main_inbox(&self) -> Vec<MainInboxItem> {
        self.inner
            .main_inbox
            .lock()
            .expect("main inbox lock poisoned")
            .drain(..)
            .collect()
    }

    pub(super) fn requeue_main_inbox_front(&self, items: Vec<MainInboxItem>) {
        if items.is_empty() {
            return;
        }
        let mut inbox = self
            .inner
            .main_inbox
            .lock()
            .expect("main inbox lock poisoned");
        for item in items.into_iter().rev() {
            inbox.push_front(item);
        }
    }

    pub(crate) fn has_pending_main_inbox(&self) -> bool {
        !self
            .inner
            .main_inbox
            .lock()
            .expect("main inbox lock poisoned")
            .is_empty()
    }
}

impl SubagentSlot {
    pub(super) fn is_descendant_of(&self, caller: &str) -> bool {
        caller == MAIN_AGENT_ID
            || self
                .meta
                .ancestors
                .iter()
                .any(|ancestor| ancestor == caller)
    }

    pub(super) fn ensure_descendant(&self, caller: &str) -> Result<(), String> {
        if self.is_descendant_of(caller) {
            Ok(())
        } else {
            Err(format!(
                "`{}` is not a descendant of `{caller}`",
                self.meta.agent_id
            ))
        }
    }
}

impl SubagentTable {
    pub(super) fn caller(&self, id: &str) -> Result<Option<&SubagentSlot>, String> {
        if id == MAIN_AGENT_ID {
            return Ok(None);
        }
        self.slots
            .iter()
            .find(|slot| slot.meta.agent_id == id && slot.control.is_some())
            .map(Some)
            .ok_or_else(|| format!("agent `{id}` is no longer available"))
    }

    pub(super) fn is_idle_leaf(&self, slot: &SubagentSlot) -> bool {
        slot.status == SubagentStatus::Idle
            && !self.slots.iter().any(|other| {
                other.status != SubagentStatus::Killed
                    && other.is_descendant_of(&slot.meta.agent_id)
            })
    }

    pub(super) fn report_recipient(&self, index: usize) -> &str {
        self.slots[index]
            .meta
            .ancestors
            .iter()
            .rev()
            .find(|ancestor| {
                self.slots
                    .iter()
                    .any(|slot| slot.meta.agent_id == **ancestor && slot.control.is_some())
            })
            .map_or(MAIN_AGENT_ID, String::as_str)
    }
}

impl SubagentManagerInner {
    fn route_notice(&self, table: &mut SubagentTable, index: usize, body: String) {
        let recipient = table.report_recipient(index).to_owned();
        let slot = &mut table.slots[index];
        if slot.waiters.contains(&recipient) {
            slot.deferred_notice = Some((recipient, body));
        } else if recipient == MAIN_AGENT_ID {
            self.push_main_inbox(MainInboxItem { body });
        } else {
            table
                .deliver(&recipient, UserMessage::text(body))
                .expect("live ancestor must accept text under the table lock");
        }
    }

    pub(super) fn finish_wait(
        &self,
        table: &mut SubagentTable,
        caller: &str,
        ids: &[String],
        delivered: bool,
    ) {
        for index in 0..table.slots.len() {
            let slot = &mut table.slots[index];
            if !ids.contains(&slot.meta.agent_id) {
                continue;
            }
            if let Some(position) = slot.waiters.iter().position(|id| id == caller) {
                slot.waiters.swap_remove(position);
            }
            if slot
                .deferred_notice
                .as_ref()
                .is_some_and(|(to, _)| to == caller)
                && let Some((_, body)) = slot.deferred_notice.take()
                && (!delivered || table.report_recipient(index) != caller)
            {
                self.route_notice(table, index, body);
                self.notify_state_changed();
            }
        }
    }

    fn emit(&self, event: MainSubagentEvent) {
        let _ = self.events.send(event);
    }

    fn notify_state_changed(&self) {
        self.state_notify.notify_waiters();
        self.emit(MainSubagentEvent::StateChanged);
    }

    pub(super) fn push_main_inbox(&self, item: MainInboxItem) {
        self.main_inbox
            .lock()
            .expect("main inbox lock poisoned")
            .push_back(item);
        self.emit(MainSubagentEvent::Wakeup);
    }

    pub(super) fn on_turn_started(&self, id: &str) {
        let mut table = self.table.lock().expect("subagent table lock poisoned");
        if let Some(slot) = table.slots.iter_mut().find(|slot| slot.meta.agent_id == id)
            && slot.status != SubagentStatus::Killed
        {
            slot.status = SubagentStatus::Running;
            slot.turn_started_at = Some(Instant::now());
            slot.last_worked = None;
            slot.live_step.reset(slot.session.message_count());
            slot.current_activity = Some("thinking".into());
            slot.last_error = None;
        }
        drop(table);
        self.notify_state_changed();
    }

    pub(super) fn on_turn_completed(
        &self,
        id: &str,
        reply: Option<String>,
        waiting: bool,
        messaged: &[String],
    ) {
        {
            let mut table = self.table.lock().expect("subagent table lock poisoned");
            let Some(index) = table.slots.iter().position(|slot| slot.meta.agent_id == id) else {
                return;
            };
            let slot = &mut table.slots[index];
            let Some(control) = &slot.control else { return };
            slot.turns_completed += 1;
            slot.live_step = LiveStep::default();
            slot.last_worked = slot.turn_started_at.take().map(|start| start.elapsed());
            slot.current_activity = None;
            slot.last_error = None;
            slot.last_reply = reply
                .as_deref()
                .filter(|_| !waiting)
                .map(|text| truncate_middle_out(text, MAX_STORED_REPLY_BYTES));

            if control.inbox_is_empty() {
                slot.pending = PendingPrompts::default();
                slot.status = if waiting {
                    SubagentStatus::Waiting
                } else {
                    SubagentStatus::Idle
                };
            } else {
                slot.status = SubagentStatus::Running;
            }
            if !waiting
                && !messaged
                    .iter()
                    .any(|to| to == table.report_recipient(index))
            {
                let slot = &table.slots[index];
                let summary = slot
                    .last_reply
                    .as_deref()
                    .unwrap_or("(completed with no text output)");
                let hint = table.is_idle_leaf(slot).then_some(CLEANUP_HINT);
                let body = format_subagent_event(
                    id,
                    slot.meta.name.as_deref(),
                    "completed",
                    summary,
                    hint,
                );
                self.route_notice(&mut table, index, body);
            }
        }
        self.notify_state_changed();
    }

    pub(super) fn on_turn_interrupted(&self, id: &str, reply: Option<String>) {
        let mut table = self.table.lock().expect("subagent table lock poisoned");
        if let Some(slot) = table.slots.iter_mut().find(|slot| slot.meta.agent_id == id)
            && slot.status != SubagentStatus::Killed
        {
            slot.status = SubagentStatus::Interrupted;
            slot.live_step = LiveStep::default();
            slot.last_worked = slot.turn_started_at.take().map(|start| start.elapsed());
            slot.current_activity = None;
            if let Some(text) = reply {
                slot.last_reply = Some(truncate_middle_out(&text, MAX_STORED_REPLY_BYTES));
            }
        }
        drop(table);
        self.notify_state_changed();
    }

    pub(super) fn on_turn_failed(&self, id: &str, reason: String) {
        {
            let mut table = self.table.lock().expect("subagent table lock poisoned");
            let Some(index) = table.slots.iter().position(|slot| slot.meta.agent_id == id) else {
                return;
            };
            let slot = &mut table.slots[index];
            if slot.status == SubagentStatus::Killed {
                return;
            }
            slot.status = SubagentStatus::Failed;
            slot.live_step = LiveStep::default();
            slot.last_worked = slot.turn_started_at.take().map(|start| start.elapsed());
            slot.current_activity = None;
            slot.last_error = Some(reason.clone());
            let body =
                format_subagent_event(id, slot.meta.name.as_deref(), "failed", &reason, None);
            self.route_notice(&mut table, index, body);
        }
        self.notify_state_changed();
    }
}

fn preview_single_line(text: &str, max_chars: usize) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

mod conversations;
pub(crate) use conversations::{LiveStep, LiveStepItem, PendingPrompts};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use jarvix_core::{CompactionConfig, Core, ModelAdapter, ModelOptions, Tool, UserMessage};
use tokio::{
    runtime::Handle,
    sync::{Notify, mpsc},
};

use super::{
    MAIN_AGENT_ID, format_agent_message, format_subagent_event,
    runner::{ActorConfig, SubagentControl, run_subagent_actor},
    subagent_system_prompt,
    tools::{main_tools, subagent_tools},
    whiteboard::Whiteboard,
};
use crate::{
    apply_patch::ApplyPatchTool,
    session_store::{SessionStore, SessionStoreError},
    shell::{ShellRuntime, truncate_middle_out},
    view_image::ViewImageTool,
};

const MAX_ACTIVE_SUBAGENTS: usize = 16;
pub(super) const MAX_STORED_REPLY_BYTES: usize = 16 * 1024;
const MAX_PREVIEW_CHARS: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubagentStatus {
    Running,
    Waiting,
    Idle,
    Interrupted,
    Failed,
    Killed,
}

impl SubagentStatus {
    pub(crate) fn as_str(self) -> &'static str {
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
pub(crate) struct SubagentModelContext {
    pub(crate) model: String,
    pub(crate) options: ModelOptions,
    pub(crate) compaction: CompactionConfig,
    pub(crate) agents_prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpawnedSubagent {
    pub(crate) id: String,
    pub(crate) name: Option<String>,
    pub(crate) status: SubagentStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SendMessageOutcome {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) recipient_status: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KillOutcome {
    pub(crate) id: String,
    pub(crate) previous_status: SubagentStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubagentListItem {
    pub(crate) id: String,
    pub(crate) name: Option<String>,
    pub(crate) status: SubagentStatus,
    pub(crate) is_self: bool,
    pub(crate) task_preview: String,
    pub(crate) pending: PendingPrompts,
    pub(crate) live_step: LiveStep,
    pub(crate) current_activity: Option<String>,
    pub(crate) turns_completed: u64,
    pub(crate) last_worked: Option<Duration>,
    pub(crate) last_reply_preview: Option<String>,
    pub(crate) last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MainInboxItem {
    pub(crate) body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MainSubagentEvent {
    Wakeup,
    StateChanged,
}

pub(super) struct SubagentSlot {
    pub(super) id: String,
    pub(super) name: Option<String>,
    task: String,
    session: Arc<jarvix_session::Session>,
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
    pub(super) waiters: usize,
    pub(super) deferred_notice: Option<String>,
    control: Option<Arc<SubagentControl>>,
}

#[derive(Default)]
pub(super) struct SubagentTable {
    next_id: u64,
    session: Option<(SessionStore, String)>,
    pub(super) slots: Vec<SubagentSlot>,
}

pub(super) struct SubagentManagerInner {
    adapter: Arc<dyn ModelAdapter>,
    cwd: PathBuf,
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
pub(crate) struct SubagentManager {
    pub(super) inner: Arc<SubagentManagerInner>,
}

impl SubagentManager {
    pub(crate) fn new(
        adapter: Arc<dyn ModelAdapter>,
        cwd: PathBuf,
        whiteboard: Arc<Whiteboard>,
        model_context: SubagentModelContext,
    ) -> (Self, mpsc::UnboundedReceiver<MainSubagentEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let manager = Self {
            inner: Arc::new(SubagentManagerInner {
                adapter,
                cwd,
                whiteboard,
                model_context: Mutex::new(model_context),
                max_active_subagents: MAX_ACTIVE_SUBAGENTS,
                table: Mutex::new(SubagentTable::default()),
                state_notify: Notify::new(),
                main_inbox: Mutex::new(VecDeque::new()),
                events: tx,
            }),
        };
        (manager, rx)
    }

    pub(crate) fn bind_session_store(&self, store: SessionStore, parent_id: &str) {
        let mut table = self
            .inner
            .table
            .lock()
            .expect("subagent table lock poisoned");
        table.session = Some((store, parent_id.to_owned()));
    }

    pub(crate) fn whiteboard(&self) -> Arc<Whiteboard> {
        Arc::clone(&self.inner.whiteboard)
    }

    pub(crate) fn main_tools(&self) -> Vec<Arc<dyn Tool>> {
        main_tools(self.clone())
    }

    pub(crate) fn update_model_context(
        &self,
        model: String,
        options: ModelOptions,
        compaction: CompactionConfig,
    ) {
        let mut ctx = self
            .inner
            .model_context
            .lock()
            .expect("model context lock poisoned");
        ctx.model = model;
        ctx.options = options;
        ctx.compaction = compaction;
    }

    pub(crate) fn update_agents_prompt(&self, prompt: Option<String>) {
        let mut ctx = self
            .inner
            .model_context
            .lock()
            .expect("model context lock poisoned");
        ctx.agents_prompt = prompt;
    }

    pub(crate) fn spawn(
        &self,
        task: String,
        name: Option<String>,
    ) -> Result<SpawnedSubagent, String> {
        let task = task.trim().to_owned();
        if task.is_empty() {
            return Err("task must not be empty".into());
        }
        let name = name
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let message = UserMessage::text(format_agent_message(MAIN_AGENT_ID, None, &task));
        self.start_child(message, task, name, None)
    }

    fn start_child(
        &self,
        message: UserMessage,
        task: String,
        name: Option<String>,
        saved: Option<Arc<jarvix_session::Session>>,
    ) -> Result<SpawnedSubagent, String> {
        let runtime =
            Handle::try_current().map_err(|_| "spawning a subagent requires a Tokio runtime")?;

        let ctx = self
            .inner
            .model_context
            .lock()
            .expect("model context lock poisoned")
            .clone();
        if ctx.model.trim().is_empty() {
            return Err("active model is not configured".into());
        }

        let mut table = self
            .inner
            .table
            .lock()
            .expect("subagent table lock poisoned");
        if message.has_images() && !ctx.options.supports_images {
            return Err("Subagent model does not support images".into());
        }
        let (id, session) = {
            let active_count = table
                .slots
                .iter()
                .filter(|slot| slot.status != SubagentStatus::Killed)
                .count();
            if active_count >= self.inner.max_active_subagents {
                return Err(format!(
                    "maximum active subagents ({}) reached; kill an existing subagent before spawning another",
                    self.inner.max_active_subagents
                ));
            }
            if let Some(session) = saved {
                let meta = session
                    .meta()
                    .subagent
                    .as_ref()
                    .ok_or("Missing subagent metadata")?;
                if table
                    .session
                    .as_ref()
                    .is_none_or(|(_, parent)| parent != &meta.parent_session_id)
                    || table.slots.iter().any(|s| s.id == meta.agent_id)
                {
                    return Err("Subagent session is no longer available".into());
                }
                (meta.agent_id.clone(), Some(session))
            } else {
                loop {
                    table.next_id += 1;
                    let id = format!("sa-{}", table.next_id);
                    let Some((store, parent_id)) = &table.session else {
                        break (id, None);
                    };
                    match store.create_subagent(
                        &self.inner.cwd,
                        &ctx.model,
                        parent_id,
                        &id,
                        name.clone(),
                    ) {
                        Ok(session) => break (id, Some(Arc::new(session))),
                        Err(SessionStoreError::Io(error))
                            if error.kind() == std::io::ErrorKind::AlreadyExists =>
                        {
                            continue;
                        }
                        Err(error) => {
                            return Err(format!("failed to create subagent session: {error}"));
                        }
                    }
                }
            }
        };

        let shell = ShellRuntime::new();
        let system = subagent_system_prompt(
            &shell.system_prompt(),
            &id,
            name.as_deref(),
            ctx.agents_prompt.as_deref(),
        );
        let core = Core::new(Arc::clone(&self.inner.adapter))
            .with_system(system)
            .with_tools(shell.tools())
            .with_tool(ApplyPatchTool::new(self.inner.cwd.clone()))
            .with_tool(ViewImageTool::new(self.inner.cwd.clone()))
            .with_tools(subagent_tools(self.clone(), id.clone()));
        let session = session.unwrap_or_else(|| Arc::new(jarvix_session::Session::in_memory()));
        let core = Arc::new(core.with_session(Arc::clone(&session)));
        let pending = PendingPrompts::new(&session, &message);
        let control = Arc::new(SubagentControl::new(Arc::clone(&core), message));

        table.slots.push(SubagentSlot {
            supports_images: ctx.options.supports_images,
            pending,
            live_step: LiveStep::default(),
            turn_started_at: None,
            last_worked: None,
            session,
            id: id.clone(),
            name: name.clone(),
            task,
            status: SubagentStatus::Running,
            current_activity: Some("starting".into()),
            turns_completed: 0,
            last_reply: None,
            last_error: None,
            waiters: 0,
            deferred_notice: None,
            control: Some(Arc::clone(&control)),
        });
        drop(table);

        let actor = ActorConfig {
            id: id.clone(),
            core,
            control,
            manager: Arc::downgrade(&self.inner),
            model: ctx.model,
            options: ctx.options,
            compaction: ctx.compaction,
        };
        runtime.spawn(run_subagent_actor(actor));
        self.inner.notify_state_changed();

        Ok(SpawnedSubagent {
            id,
            name,
            status: SubagentStatus::Running,
        })
    }

    pub(crate) fn send_message(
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

        let from_name = self
            .inner
            .table
            .lock()
            .expect("subagent table lock poisoned")
            .slots
            .iter()
            .find(|slot| slot.id == from)
            .and_then(|slot| slot.name.clone());
        let body = format_agent_message(from, from_name.as_deref(), &content);
        let recipient_status = if to == MAIN_AGENT_ID {
            self.inner.push_main_inbox(MainInboxItem { body });
            "notified"
        } else {
            self.deliver(to, UserMessage::text(body))?;
            SubagentStatus::Running.as_str()
        };
        Ok(SendMessageOutcome {
            from: from.to_owned(),
            to: to.to_owned(),
            recipient_status,
        })
    }

    pub(crate) fn kill(&self, id: &str) -> Result<KillOutcome, String> {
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
            let Some(slot) = table.slots.iter_mut().find(|slot| slot.id == id) else {
                return Err(format!("unknown subagent `{id}`"));
            };
            let previous = slot.status;
            if previous == SubagentStatus::Killed {
                return Ok(KillOutcome {
                    id: slot.id.clone(),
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

    pub(crate) fn running_count(&self) -> usize {
        self.inner
            .table
            .lock()
            .expect("subagent table lock poisoned")
            .slots
            .iter()
            .filter(|slot| slot.status == SubagentStatus::Running)
            .count()
    }

    pub(crate) fn has_running(&self) -> bool {
        self.running_count() > 0
    }

    pub(crate) fn interrupt_running(&self) -> usize {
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

    pub(crate) fn kill_all(&self) {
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

    pub(crate) fn switch_session(&self, session_id: &str) {
        self.kill_all();
        {
            let mut table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            table.next_id = 0;
            if let Some((_, parent_id)) = &mut table.session {
                *parent_id = session_id.to_owned();
            }
            table.slots.clear();
        }
        self.inner.whiteboard.switch_session(session_id);
        self.inner.notify_state_changed();
    }

    pub(crate) fn take_main_inbox(&self) -> Vec<MainInboxItem> {
        self.inner
            .main_inbox
            .lock()
            .expect("main inbox lock poisoned")
            .drain(..)
            .collect()
    }

    pub(crate) fn requeue_main_inbox_front(&self, items: Vec<MainInboxItem>) {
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
    fn route_notice(&mut self, body: String) -> Option<String> {
        if self.waiters == 0 {
            return Some(body);
        }
        self.deferred_notice = Some(body);
        None
    }
}

impl SubagentManagerInner {
    pub(super) fn cancel_wait(&self, ids: &[String]) {
        let mut table = self.table.lock().expect("subagent table lock poisoned");
        for slot in &mut table.slots {
            if ids.contains(&slot.id) && slot.waiters > 0 {
                slot.waiters -= 1;
                if slot.waiters == 0
                    && let Some(body) = slot.deferred_notice.take()
                {
                    self.push_main_inbox(MainInboxItem { body });
                }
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

    fn push_main_inbox(&self, item: MainInboxItem) {
        self.main_inbox
            .lock()
            .expect("main inbox lock poisoned")
            .push_back(item);
        self.emit(MainSubagentEvent::Wakeup);
    }

    pub(super) fn on_turn_started(&self, id: &str) {
        let mut table = self.table.lock().expect("subagent table lock poisoned");
        if let Some(slot) = table.slots.iter_mut().find(|slot| slot.id == id)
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
        has_more_inbox: bool,
        messaged_main: bool,
        messaged_peer: bool,
    ) {
        let auto_notify = {
            let mut table = self.table.lock().expect("subagent table lock poisoned");
            let Some(slot) = table.slots.iter_mut().find(|slot| slot.id == id) else {
                return;
            };
            if slot.status == SubagentStatus::Killed {
                return;
            }
            slot.turns_completed += 1;
            slot.live_step = LiveStep::default();
            slot.last_worked = slot.turn_started_at.take().map(|start| start.elapsed());
            slot.current_activity = None;
            slot.last_error = None;
            slot.last_reply = reply
                .as_deref()
                .map(|text| truncate_middle_out(text, MAX_STORED_REPLY_BYTES));

            if !has_more_inbox {
                slot.pending = PendingPrompts::default();
            }
            if has_more_inbox {
                slot.status = SubagentStatus::Running;
                None
            } else if messaged_main {
                slot.status = SubagentStatus::Idle;
                None
            } else if messaged_peer {
                slot.status = SubagentStatus::Waiting;
                None
            } else {
                slot.status = SubagentStatus::Idle;
                let summary = slot
                    .last_reply
                    .as_deref()
                    .unwrap_or("(completed with no text output)");
                let body =
                    format_subagent_event(&slot.id, slot.name.as_deref(), "completed", summary);
                slot.route_notice(body)
            }
        };

        if let Some(body) = auto_notify {
            self.push_main_inbox(MainInboxItem { body });
        }
        self.notify_state_changed();
    }

    pub(super) fn on_turn_interrupted(&self, id: &str, reply: Option<String>) {
        let mut table = self.table.lock().expect("subagent table lock poisoned");
        if let Some(slot) = table.slots.iter_mut().find(|slot| slot.id == id)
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
        let notify = {
            let mut table = self.table.lock().expect("subagent table lock poisoned");
            let Some(slot) = table.slots.iter_mut().find(|slot| slot.id == id) else {
                return;
            };
            if slot.status == SubagentStatus::Killed {
                return;
            }
            slot.status = SubagentStatus::Failed;
            slot.live_step = LiveStep::default();
            slot.last_worked = slot.turn_started_at.take().map(|start| start.elapsed());
            slot.current_activity = None;
            slot.last_error = Some(reason.clone());
            slot.route_notice(format_subagent_event(
                &slot.id,
                slot.name.as_deref(),
                "failed",
                &reason,
            ))
        };
        if let Some(body) = notify {
            self.push_main_inbox(MainInboxItem { body });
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

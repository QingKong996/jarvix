use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::{
    CompactionConfig, Core, DeliverWakeupError, ModelOptions, TurnEventKind, TurnExitReason,
    TurnRequest, UserMessage,
};
use serde_json::Value;
use tokio::sync::{Notify, broadcast::error::RecvError};

use super::{MAIN_AGENT_ID, SEND_MESSAGE_TOOL, manager::SubagentManagerInner};

pub(super) struct SubagentControl {
    inbox: Mutex<VecDeque<UserMessage>>,
    notify: Notify,
    killed: AtomicBool,
    interrupt_requested: AtomicBool,
    core: Mutex<Option<Arc<Core>>>,
}

impl SubagentControl {
    pub(super) fn new(core: Arc<Core>, initial_task: UserMessage) -> Self {
        let mut inbox = VecDeque::new();
        inbox.push_back(initial_task);
        Self {
            inbox: Mutex::new(inbox),
            notify: Notify::new(),
            killed: AtomicBool::new(false),
            interrupt_requested: AtomicBool::new(false),
            core: Mutex::new(Some(core)),
        }
    }

    pub(super) fn push_inbox(&self, message: UserMessage) {
        self.interrupt_requested.store(false, Ordering::SeqCst);
        self.inbox
            .lock()
            .expect("subagent inbox lock poisoned")
            .push_back(message);
        self.notify.notify_waiters();
    }

    pub(super) fn inbox_is_empty(&self) -> bool {
        self.inbox
            .lock()
            .expect("subagent inbox lock poisoned")
            .is_empty()
    }

    pub(super) fn request_interrupt(&self) {
        self.interrupt_requested.store(true, Ordering::SeqCst);
        self.inbox
            .lock()
            .expect("subagent inbox lock poisoned")
            .clear();
        if let Some(core) = self
            .core
            .lock()
            .expect("subagent core lock poisoned")
            .as_ref()
        {
            core.cancel_active_turn();
        }
        self.notify.notify_waiters();
    }

    pub(super) fn request_kill(&self) {
        self.interrupt_requested.store(false, Ordering::SeqCst);
        self.inbox
            .lock()
            .expect("subagent inbox lock poisoned")
            .clear();
        let core = self
            .core
            .lock()
            .expect("subagent core lock poisoned")
            .take();
        if let Some(core) = core {
            core.cancel_active_turn();
        }
        self.killed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn is_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    fn take_interrupt_requested(&self) -> bool {
        self.interrupt_requested.swap(false, Ordering::SeqCst)
    }

    fn is_interrupt_requested(&self) -> bool {
        self.interrupt_requested.load(Ordering::SeqCst)
    }

    fn next_message(&self) -> Option<UserMessage> {
        self.inbox
            .lock()
            .expect("subagent inbox lock poisoned")
            .pop_front()
    }

    fn try_deliver_to_running(&self, core: &Core) {
        let mut inbox = self.inbox.lock().expect("subagent inbox lock poisoned");
        while let Some(message) = inbox.front() {
            match core.deliver_wakeup(message.clone()) {
                Ok(()) | Err(DeliverWakeupError::EmptyPrompt) => {
                    inbox.pop_front();
                }
                Err(_) => break,
            }
        }
    }
}

pub(super) struct ActorConfig {
    pub(super) id: String,
    pub(super) core: Arc<Core>,
    pub(super) control: Arc<SubagentControl>,
    pub(super) manager: Weak<SubagentManagerInner>,
    pub(super) model: String,
    pub(super) options: ModelOptions,
    pub(super) compaction: CompactionConfig,
}

pub(super) async fn run_subagent_actor(config: ActorConfig) {
    let ActorConfig {
        id,
        core,
        control,
        manager,
        model,
        options,
        compaction,
    } = config;

    loop {
        if control.is_killed() {
            return;
        }

        let prompt = loop {
            let notified = control.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if control.is_killed() {
                return;
            }
            if control.take_interrupt_requested() {
                if let Some(mgr) = manager.upgrade() {
                    mgr.on_turn_interrupted(&id, None);
                }
                notified.await;
                continue;
            }
            if let Some(message) = control.next_message() {
                break message;
            }
            notified.await;
        };

        let Some(mgr) = manager.upgrade() else {
            return;
        };
        if control.take_interrupt_requested() {
            mgr.on_turn_interrupted(&id, None);
            continue;
        }

        mgr.on_turn_started(&id);
        let mut events = core.subscribe();
        let request = TurnRequest::new(model.clone(), prompt.text_body())
            .with_content(prompt.content)
            .with_options(options.clone())
            .with_compaction(compaction);
        let turn_id = match core.take_turn(request) {
            Ok(turn_id) => turn_id,
            Err(error) => {
                mgr.on_turn_failed(&id, error.to_string());
                continue;
            }
        };

        drop(mgr);

        let mut current_step_reply = String::new();
        let mut last_reply = String::new();
        let mut pending_sends: HashMap<String, String> = HashMap::new();
        let mut messaged_main = false;
        let mut messaged_peer = false;

        let exit_reason = loop {
            let notified = control.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            if control.is_killed() {
                core.cancel_turn(turn_id);
                return;
            }
            if control.is_interrupt_requested() {
                core.cancel_turn(turn_id);
            } else if !control.inbox_is_empty() {
                control.try_deliver_to_running(&core);
            }

            tokio::select! {
                biased;
                _ = notified => {}
                event = events.recv() => {
                    let Some(mgr) = manager.upgrade() else { return };
                    match event {
                        Ok(event) if event.turn_id == turn_id => match event.kind {
                            TurnEventKind::Started | TurnEventKind::StepCompleted { .. } => {
                                if !current_step_reply.trim().is_empty() {
                                    last_reply = std::mem::take(&mut current_step_reply);
                                } else {
                                    current_step_reply.clear();
                                }
                                mgr.reset_live_step(&id, Some("thinking".into()));
                            }
                            TurnEventKind::ThinkingDelta(delta) => {
                                mgr.push_thinking_delta(&id, &delta);
                            }
                            TurnEventKind::TextDelta(delta) => {
                                current_step_reply.push_str(&delta);
                                mgr.push_text_delta(&id, &delta);
                            }
                            TurnEventKind::ToolCallStarted {
                                call_id,
                                name,
                                arguments,
                            } => {
                                if name == SEND_MESSAGE_TOOL
                                    && let Some(to) = arguments
                                        .get("to")
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|value| !value.is_empty())
                                {
                                    pending_sends.insert(call_id.clone(), to.to_owned());
                                }
                                mgr.push_tool_call_started(&id, call_id, name, arguments);
                            }
                            TurnEventKind::ToolCallOutput { call_id, delta } => {
                                mgr.push_tool_call_output(&id, &call_id, &delta);
                            }
                            TurnEventKind::ToolCallFinished {
                                call_id,
                                summary,
                                is_error,
                            } => {
                                if let Some(to) = pending_sends.remove(&call_id)
                                    && !is_error
                                {
                                    if to == MAIN_AGENT_ID {
                                        messaged_main = true;
                                    } else {
                                        messaged_peer = true;
                                    }
                                }
                                mgr.push_tool_call_finished(&id, &call_id, summary, is_error);
                            }
                            TurnEventKind::Retrying {
                                attempt,
                                max_attempts,
                                ..
                            } => {
                                current_step_reply.clear();
                                mgr.reset_live_step(
                                    &id,
                                    Some(format!("retrying {attempt}/{max_attempts}")),
                                );
                            }
                            TurnEventKind::Compacted(_) => {
                                mgr.reset_live_step(&id, Some("thinking".into()));
                            }
                            TurnEventKind::WakeupDelivered(_) => {
                                pending_sends.clear();
                                messaged_main = false;
                                messaged_peer = false;
                                if !current_step_reply.trim().is_empty() {
                                    last_reply = std::mem::take(&mut current_step_reply);
                                } else {
                                    current_step_reply.clear();
                                }
                                mgr.reset_live_step(&id, Some("thinking".into()));
                            }
                            TurnEventKind::Exited(reason) => break reason,
                            TurnEventKind::StepRolledBack => {
                                current_step_reply.clear();
                                mgr.reset_live_step(&id, Some("thinking".into()));
                            }
                            TurnEventKind::Usage(_) | TurnEventKind::UserSteered(_) | TurnEventKind::AskUserChanged(_) => {}
                        },
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => {
                            break TurnExitReason::Failed("subagent event stream closed".into());
                        }
                    }
                }
            }
        };

        if !current_step_reply.trim().is_empty() {
            last_reply = current_step_reply;
        }

        if control.is_killed() {
            return;
        }

        let Some(mgr) = manager.upgrade() else {
            return;
        };
        let reply_opt = (!last_reply.trim().is_empty()).then_some(last_reply);
        if control.take_interrupt_requested() || exit_reason == TurnExitReason::Cancelled {
            mgr.on_turn_interrupted(&id, reply_opt);
            continue;
        }

        match exit_reason {
            TurnExitReason::Completed => {
                let has_more_inbox = !control.inbox_is_empty();
                mgr.on_turn_completed(&id, reply_opt, has_more_inbox, messaged_main, messaged_peer);
            }
            TurnExitReason::Failed(reason) => {
                mgr.on_turn_failed(&id, reason);
            }
            TurnExitReason::Cancelled => {
                mgr.on_turn_interrupted(&id, reply_opt);
            }
        }
    }
}

use std::sync::Arc;

use crate::ConversationSession;
use crate::{Message, UserMessage};
use serde_json::Value;

use super::{
    MAX_PREVIEW_CHARS, MainSubagentEvent, SubagentListItem, SubagentManager, SubagentManagerInner,
    SubagentStatus, preview_single_line,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveStep {
    pub committed_len: usize,
    pub items: Vec<LiveStepItem>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveStepItem {
    Thinking(String),
    Reply(String),
    ToolCall {
        call_id: String,
        name: String,
        arguments: Value,
        output: String,
        finished: Option<(String, bool)>,
    },
}

impl LiveStep {
    pub(super) fn reset(&mut self, committed_len: usize) {
        self.committed_len = committed_len;
        self.items.clear();
    }

    fn begin_if_empty(&mut self, committed_len: usize) {
        if self.items.is_empty() {
            self.committed_len = committed_len;
        }
    }

    fn append_thinking(&mut self, delta: &str) {
        if let Some(LiveStepItem::Thinking(text)) = self.items.last_mut() {
            text.push_str(delta);
        } else {
            self.items.push(LiveStepItem::Thinking(delta.to_owned()));
        }
    }

    fn append_reply(&mut self, delta: &str) {
        if let Some(LiveStepItem::Reply(text)) = self.items.last_mut() {
            text.push_str(delta);
        } else {
            self.items.push(LiveStepItem::Reply(delta.to_owned()));
        }
    }

    fn push_tool_call(&mut self, call_id: String, name: String, arguments: Value) {
        self.items.push(LiveStepItem::ToolCall {
            call_id,
            name,
            arguments,
            output: String::new(),
            finished: None,
        });
    }

    fn append_tool_output(&mut self, call_id: &str, delta: &str) {
        if let Some(LiveStepItem::ToolCall { output, .. }) = self.items.iter_mut().rev().find(
            |item| matches!(item, LiveStepItem::ToolCall { call_id: id, .. } if id == call_id),
        ) {
            output.push_str(delta);
        }
    }

    fn finish_tool_call(&mut self, call_id: &str, summary: String, is_error: bool) {
        if let Some(LiveStepItem::ToolCall { finished, .. }) = self.items.iter_mut().rev().find(
            |item| matches!(item, LiveStepItem::ToolCall { call_id: id, .. } if id == call_id),
        ) {
            *finished = Some((summary, is_error));
        }
    }
}

impl SubagentManagerInner {
    fn update_running(&self, id: &str, update: impl FnOnce(&mut super::SubagentSlot)) {
        let changed = {
            let mut table = self.table.lock().expect("subagent table lock poisoned");
            if let Some(slot) = table.slots.iter_mut().find(|slot| slot.id == id)
                && slot.status == SubagentStatus::Running
            {
                update(slot);
                true
            } else {
                false
            }
        };
        if changed {
            self.emit(MainSubagentEvent::StateChanged);
        }
    }

    pub(in super::super) fn reset_live_step(&self, id: &str, activity: Option<String>) {
        self.update_running(id, |slot| {
            slot.live_step.reset(slot.session.message_count());
            slot.current_activity = activity;
        });
    }

    pub(in super::super) fn push_thinking_delta(&self, id: &str, delta: &str) {
        self.update_running(id, |slot| {
            slot.live_step.begin_if_empty(slot.session.message_count());
            slot.live_step.append_thinking(delta);
            slot.current_activity = Some("thinking".into());
        });
    }

    pub(in super::super) fn push_text_delta(&self, id: &str, delta: &str) {
        self.update_running(id, |slot| {
            slot.live_step.begin_if_empty(slot.session.message_count());
            slot.live_step.append_reply(delta);
            slot.current_activity = Some("responding".into());
        });
    }

    pub(in super::super) fn push_tool_call_started(
        &self,
        id: &str,
        call_id: String,
        name: String,
        arguments: Value,
    ) {
        self.update_running(id, |slot| {
            slot.live_step.begin_if_empty(slot.session.message_count());
            slot.current_activity = Some(format!("calling {name}"));
            slot.live_step.push_tool_call(call_id, name, arguments);
        });
    }

    pub(in super::super) fn push_tool_call_output(&self, id: &str, call_id: &str, delta: &str) {
        self.update_running(id, |slot| {
            slot.live_step.append_tool_output(call_id, delta);
        });
    }

    pub(in super::super) fn push_tool_call_finished(
        &self,
        id: &str,
        call_id: &str,
        summary: String,
        is_error: bool,
    ) {
        self.update_running(id, |slot| {
            slot.live_step.finish_tool_call(call_id, summary, is_error);
            slot.current_activity = Some("thinking".into());
        });
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingPrompts {
    start: usize,
    messages: Vec<Arc<UserMessage>>,
}

impl PendingPrompts {
    pub(super) fn new(session: &dyn ConversationSession, message: &UserMessage) -> Self {
        Self {
            start: session.message_count(),
            messages: vec![Arc::new(message.clone())],
        }
    }

    pub fn start(&self) -> usize {
        self.start
    }

    pub fn uncommitted(&self, history: &[Message]) -> &[Arc<UserMessage>] {
        let committed = history
            .iter()
            .skip(self.start)
            .filter(|m| matches!(m, Message::User(_)))
            .take(self.messages.len())
            .count();
        self.messages.get(committed..).unwrap_or_default()
    }

    pub fn append_uncommitted(&self, history: &mut Vec<Message>) {
        history.extend(
            self.uncommitted(history)
                .iter()
                .map(|m| Message::User((**m).clone())),
        );
    }
}

impl SubagentManager {
    pub fn send_user_message(&self, id: &str, message: UserMessage) -> Result<(), String> {
        if !message.has_images() && message.text_body().trim().is_empty() {
            return Err("Message must not be empty".into());
        }
        let parent = {
            let table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            if table.slots.iter().any(|slot| slot.id == id) {
                drop(table);
                return self.deliver(id, message);
            }
            table.parent.clone()
        };
        let saved = match parent {
            Some(parent) => self.inner.host.load_session(&parent, id)?,
            None => None,
        };
        if let Some(saved) = saved {
            let session = saved.session;
            let meta = session
                .subagent()
                .filter(|m| m.agent_id == id)
                .ok_or("Invalid subagent session")?;
            let task = message.text_body();
            self.start_child(
                message,
                task,
                meta.name.clone(),
                &saved.model,
                meta.reasoning_effort,
                Some(session),
            )?;
            Ok(())
        } else {
            self.deliver(id, message)
        }
    }

    pub(super) fn deliver(&self, to: &str, message: UserMessage) -> Result<(), String> {
        let mut table = self
            .inner
            .table
            .lock()
            .expect("subagent table lock poisoned");
        let Some(target) = table.slots.iter_mut().find(|slot| slot.id == to) else {
            return Err(format!("unknown subagent `{to}`"));
        };
        if target.status == SubagentStatus::Killed {
            return Err(format!("subagent `{to}` is already killed"));
        }
        let Some(control) = target.control.as_ref().map(Arc::clone) else {
            return Err(format!("subagent `{to}` is no longer available"));
        };

        if message.has_images() && !target.supports_images {
            return Err("Subagent model does not support images".into());
        }
        if target.status != SubagentStatus::Running {
            target.pending = PendingPrompts::new(target.session.as_ref(), &message);
            target.status = SubagentStatus::Running;
            target.current_activity = Some("starting".into());
            target.last_error = None;
        } else {
            target.pending.messages.push(Arc::new(message.clone()));
        }
        control.push_inbox(message);
        drop(table);
        self.inner.notify_state_changed();
        Ok(())
    }

    pub fn list(&self, requester: &str) -> Vec<SubagentListItem> {
        self.conversations(requester)
            .into_iter()
            .map(|(item, _)| item)
            .collect()
    }

    pub fn conversations(
        &self,
        requester: &str,
    ) -> Vec<(SubagentListItem, Arc<dyn ConversationSession>)> {
        let table = self
            .inner
            .table
            .lock()
            .expect("subagent table lock poisoned");
        table
            .slots
            .iter()
            .map(|slot| {
                (
                    SubagentListItem {
                        id: slot.id.clone(),
                        name: slot.name.clone(),
                        status: slot.status,
                        is_self: slot.id == requester,
                        pending: slot.pending.clone(),
                        live_step: slot.live_step.clone(),
                        task_preview: preview_single_line(&slot.task, MAX_PREVIEW_CHARS),
                        current_activity: slot.current_activity.clone(),
                        turns_completed: slot.turns_completed,
                        last_worked: slot.last_worked,
                        last_reply_preview: slot
                            .last_reply
                            .as_deref()
                            .map(|reply| preview_single_line(reply, MAX_PREVIEW_CHARS)),
                        last_error: slot.last_error.clone(),
                    },
                    Arc::clone(&slot.session),
                )
            })
            .collect()
    }
}

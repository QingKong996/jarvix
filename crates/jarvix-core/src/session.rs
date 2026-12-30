use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalState {
    pub text: String,
    pub status: GoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSessionMeta {
    pub parent_session_id: String,
    pub agent_id: String,
    /// Original ancestors from the first worker to the direct parent. Main is implicit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ancestors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<crate::ReasoningEffort>,
}

impl SubagentSessionMeta {
    pub fn parent_agent_id(&self) -> &str {
        self.ancestors
            .last()
            .map_or(crate::subagent::MAIN_AGENT_ID, String::as_str)
    }

    pub fn depth(&self) -> usize {
        self.ancestors.len() + 2
    }
}
use std::sync::{Arc, Mutex};

use crate::Message;

pub trait ConversationSession: Send + Sync {
    fn id(&self) -> Option<&str> {
        None
    }

    fn subagent(&self) -> Option<&SubagentSessionMeta> {
        None
    }

    fn message_count(&self) -> usize {
        self.messages().len()
    }

    fn messages(&self) -> Vec<Message>;

    fn message_snapshot(&self) -> Arc<Vec<Message>> {
        Arc::new(self.messages())
    }

    fn append(&self, messages: &[Message]);

    fn append_owned(&self, messages: Vec<Message>) {
        self.append(&messages);
    }

    fn replace(&self, messages: Vec<Message>);

    fn goal(&self) -> Option<GoalState> {
        None
    }

    fn set_goal(&self, _goal: Option<GoalState>) -> Result<(), String> {
        Ok(())
    }

    fn on_step_completed(
        &self,
        _summary: &str,
        _history_len: usize,
        _snapshot: Option<&crate::StepSnapshot>,
    ) {
    }
}

#[derive(Default)]
pub(crate) struct MemorySession {
    id: Option<String>,
    messages: Mutex<Arc<Vec<Message>>>,
}

impl MemorySession {
    pub(crate) fn with_id(id: Option<String>, messages: Vec<Message>) -> Self {
        Self {
            id,
            messages: Mutex::new(Arc::new(messages)),
        }
    }
}

impl ConversationSession for MemorySession {
    fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    fn message_count(&self) -> usize {
        self.messages
            .lock()
            .expect("memory session lock poisoned")
            .len()
    }

    fn messages(&self) -> Vec<Message> {
        self.message_snapshot().as_ref().clone()
    }

    fn message_snapshot(&self) -> Arc<Vec<Message>> {
        self.messages
            .lock()
            .expect("memory session lock poisoned")
            .clone()
    }

    fn append(&self, messages: &[Message]) {
        if messages.is_empty() {
            return;
        }
        let mut history = self.messages.lock().expect("memory session lock poisoned");
        Arc::make_mut(&mut history).extend_from_slice(messages);
    }

    fn append_owned(&self, messages: Vec<Message>) {
        if messages.is_empty() {
            return;
        }
        let mut history = self.messages.lock().expect("memory session lock poisoned");
        if history.is_empty() {
            *Arc::make_mut(&mut history) = messages;
        } else {
            Arc::make_mut(&mut history).extend(messages);
        }
    }

    fn replace(&self, messages: Vec<Message>) {
        *self.messages.lock().expect("memory session lock poisoned") = Arc::new(messages);
    }
}

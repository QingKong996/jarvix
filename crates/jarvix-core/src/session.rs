use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSessionMeta {
    pub parent_session_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<crate::ReasoningEffort>,
}
use std::sync::Mutex;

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

    fn append(&self, messages: &[Message]);

    fn replace(&self, messages: Vec<Message>);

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
    messages: Mutex<Vec<Message>>,
}

impl MemorySession {
    pub(crate) fn with_id(id: Option<String>, messages: Vec<Message>) -> Self {
        Self {
            id,
            messages: Mutex::new(messages),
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
        self.messages
            .lock()
            .expect("memory session lock poisoned")
            .clone()
    }

    fn append(&self, messages: &[Message]) {
        if messages.is_empty() {
            return;
        }
        self.messages
            .lock()
            .expect("memory session lock poisoned")
            .extend_from_slice(messages);
    }

    fn replace(&self, messages: Vec<Message>) {
        *self.messages.lock().expect("memory session lock poisoned") = messages;
    }
}

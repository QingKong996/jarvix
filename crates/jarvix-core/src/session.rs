use std::sync::Mutex;

use crate::Message;

pub trait ConversationSession: Send + Sync {
    fn id(&self) -> Option<&str> {
        None
    }

    fn messages(&self) -> Vec<Message>;

    fn append(&self, messages: &[Message]);

    fn replace(&self, messages: Vec<Message>);

    fn on_step_completed(&self, _summary: &str, _history_len: usize, _snapshot: Option<&str>) {}
}

#[derive(Default)]
pub(crate) struct MemorySession {
    messages: Mutex<Vec<Message>>,
}

impl ConversationSession for MemorySession {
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

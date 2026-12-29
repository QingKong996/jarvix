#[cfg(test)]
mod tests;

use std::{
    fmt,
    sync::{Arc, Mutex},
};

use chrono::{SecondsFormat, Utc};
use jarvix_core::{ConversationSession, GoalState, Message, TitleContext};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::warn;
use uuid::Uuid;

pub const SESSION_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointKind {
    Turn,
    Step,
    Backup,
}

impl CheckpointKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turn => "turn",
            Self::Step => "step",
            Self::Backup => "backup",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "turn" => Some(Self::Turn),
            "step" => Some(Self::Step),
            "backup" => Some(Self::Backup),
            _ => None,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::Turn => "[turn]",
            Self::Step => "[step]",
            Self::Backup => "[backup]",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCheckpoint {
    pub id: String,
    pub kind: CheckpointKind,
    pub turn_seq: u64,
    pub history_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_hash: Option<String>,
    pub project_id: jarvix_core::ProjectId,
    pub roots: jarvix_core::WorkspaceRoots,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub created_at: String,
}

pub use jarvix_core::SubagentSessionMeta;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleSource {
    Auto,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub version: u32,
    pub id: String,
    pub project_id: jarvix_core::ProjectId,
    pub model: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<SubagentSessionMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_source: Option<TitleSource>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SessionError {
    #[error("checkpoint not found: {0}")]
    CheckpointNotFound(String),
    #[error("{0}")]
    Persistence(String),
}

pub trait SessionPersistence: Send + Sync {
    fn on_append(
        &self,
        meta: &SessionMeta,
        all_messages: &[Message],
        appended: &[Message],
    ) -> Result<(), String>;

    fn on_replace(&self, meta: &SessionMeta, messages: &[Message]) -> Result<(), String>;

    fn on_goal_changed(
        &self,
        _meta: &SessionMeta,
        _messages: &[Message],
        _goal: Option<&GoalState>,
    ) -> Result<(), String> {
        Ok(())
    }

    fn on_model_changed(&self, model: &str, history_len: usize) -> Result<(), String>;

    fn on_checkpoint(
        &self,
        meta: &SessionMeta,
        checkpoint: &SessionCheckpoint,
    ) -> Result<(), String>;

    fn history_at_checkpoint(&self, checkpoint_id: &str) -> Result<Option<Vec<Message>>, String>;

    fn ensure_materialized(
        &self,
        _meta: &SessionMeta,
        _messages: &[Message],
    ) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug)]
struct SessionState {
    meta: SessionMeta,
    model: Arc<str>,
    messages: Arc<Vec<Message>>,
    checkpoints: Vec<SessionCheckpoint>,
    active_turn_seq: Option<u64>,
    title_capture: Option<TitleContext>,
    goal: Option<GoalState>,
}

pub struct Session {
    id: String,
    subagent: Option<SubagentSessionMeta>,
    persistence: Option<Arc<dyn SessionPersistence>>,
    state: Mutex<SessionState>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("meta", &self.meta())
            .field("has_persistence", &self.persistence.is_some())
            .finish()
    }
}

impl Session {
    pub fn in_memory() -> Self {
        let meta = SessionMeta {
            version: SESSION_VERSION,
            id: Uuid::new_v4().to_string(),
            project_id: Uuid::new_v4().to_string().try_into().expect("valid UUID"),
            model: String::new(),
            parent_session_id: None,
            subagent: None,
            title: None,
            title_source: None,
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        Self::new(meta, None)
    }

    pub fn new(meta: SessionMeta, persistence: Option<Arc<dyn SessionPersistence>>) -> Self {
        Self::restore(meta, Vec::new(), Vec::new(), persistence)
    }

    pub fn restore(
        meta: SessionMeta,
        messages: Vec<Message>,
        checkpoints: Vec<SessionCheckpoint>,
        persistence: Option<Arc<dyn SessionPersistence>>,
    ) -> Self {
        let model = meta.model.clone();
        Self::restore_with_model(meta, model, messages, checkpoints, persistence)
    }

    pub fn restore_with_model(
        meta: SessionMeta,
        model: String,
        messages: Vec<Message>,
        checkpoints: Vec<SessionCheckpoint>,
        persistence: Option<Arc<dyn SessionPersistence>>,
    ) -> Self {
        Self {
            id: meta.id.clone(),
            subagent: meta.subagent.clone(),
            persistence,
            state: Mutex::new(SessionState {
                meta,
                model: model.into(),
                messages: Arc::new(messages),
                checkpoints,
                active_turn_seq: None,
                title_capture: None,
                goal: None,
            }),
        }
    }

    pub fn with_restored_goal(mut self, goal: Option<GoalState>) -> Self {
        if self.subagent.is_none() {
            self.state
                .get_mut()
                .expect("session state lock poisoned")
                .goal = goal;
        }
        self
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn ensure_persisted(&self) -> Result<(), SessionError> {
        let state = self.state.lock().expect("session state lock poisoned");
        if let Some(persistence) = &self.persistence {
            persistence
                .ensure_materialized(&state.meta, &state.messages)
                .map_err(SessionError::Persistence)?;
        }
        Ok(())
    }

    pub fn meta(&self) -> SessionMeta {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .meta
            .clone()
    }

    pub fn sync_title(&self, meta: &SessionMeta) {
        let mut state = self.state.lock().expect("session state lock poisoned");
        if meta.id == self.id {
            state.meta.title.clone_from(&meta.title);
            state.meta.title_source = meta.title_source;
        }
    }

    pub fn model(&self) -> String {
        self.model_snapshot().to_string()
    }

    pub fn model_snapshot(&self) -> Arc<str> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .model
            .clone()
    }

    pub fn switch_model(&self, model: &str) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        if state.model.as_ref() == model {
            return Ok(());
        }
        if let Some(persistence) = &self.persistence {
            persistence
                .on_model_changed(model, state.messages.len())
                .map_err(SessionError::Persistence)?;
        }
        state.model = Arc::from(model);
        Ok(())
    }

    pub fn message_count(&self) -> usize {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .messages
            .len()
    }

    pub fn capture_title_turn(&self) {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .title_capture = Some(TitleContext::default());
    }

    pub fn take_title_turn(&self) -> Option<TitleContext> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .title_capture
            .take()
    }

    pub fn title_context(&self) -> Option<TitleContext> {
        let state = self.state.lock().expect("session state lock poisoned");
        let start = if state.meta.parent_session_id.is_some() {
            state
                .checkpoints
                .iter()
                .find(|cp| cp.kind == CheckpointKind::Turn)?
                .history_len
        } else {
            0
        };
        jarvix_core::TitleContext::from_history(state.messages.get(start..)?)
    }

    pub fn messages(&self) -> Vec<Message> {
        self.message_snapshot().as_ref().clone()
    }

    pub fn push(&self, message: Message) -> Result<(), SessionError> {
        self.append_messages(std::iter::once(message))
    }

    pub fn append(&self, messages: &[Message]) -> Result<(), SessionError> {
        self.append_messages(messages.iter().cloned())
    }

    fn append_messages(
        &self,
        batch: impl ExactSizeIterator<Item = Message>,
    ) -> Result<(), SessionError> {
        if batch.len() == 0 {
            return Ok(());
        }
        let mut state = self.state.lock().expect("session state lock poisoned");
        let SessionState {
            messages,
            title_capture,
            meta,
            ..
        } = &mut *state;
        let start = messages.len();
        Arc::make_mut(messages).extend(batch);
        let appended = &messages[start..];
        if let Some(context) = title_capture {
            context.observe(appended);
        }
        if let Some(persistence) = &self.persistence {
            persistence
                .on_append(meta, messages, appended)
                .map_err(SessionError::Persistence)?;
        }
        Ok(())
    }

    pub fn replace(&self, messages: Vec<Message>) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        state.messages = Arc::new(messages);
        if let Some(persistence) = &self.persistence {
            persistence
                .on_replace(&state.meta, &state.messages)
                .map_err(SessionError::Persistence)?;
        }
        Ok(())
    }

    pub fn checkpoints(&self) -> Vec<SessionCheckpoint> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .clone()
    }

    pub fn find_checkpoint(&self, id: &str) -> Option<SessionCheckpoint> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .iter()
            .find(|cp| cp.id == id)
            .cloned()
    }

    pub fn last_tree_hash(&self) -> Option<String> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .iter()
            .rev()
            .find_map(|cp| cp.tree_hash.clone())
    }

    pub fn next_turn_seq(&self) -> u64 {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .checkpoints
            .iter()
            .map(|cp| cp.turn_seq)
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn begin_turn_checkpoint(&self, checkpoint: SessionCheckpoint) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        state.active_turn_seq = Some(checkpoint.turn_seq);
        self.record_checkpoint_locked(&mut state, checkpoint)
    }

    pub fn take_active_turn_seq(&self) -> Option<u64> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .active_turn_seq
            .take()
    }

    pub fn record_checkpoint(&self, checkpoint: SessionCheckpoint) -> Result<(), SessionError> {
        let mut state = self.state.lock().expect("session state lock poisoned");
        self.record_checkpoint_locked(&mut state, checkpoint)
    }

    pub fn history_at_checkpoint(&self, checkpoint_id: &str) -> Result<Vec<Message>, SessionError> {
        let state = self.state.lock().expect("session state lock poisoned");
        if let Some(persistence) = &self.persistence
            && let Some(replayed) = persistence
                .history_at_checkpoint(checkpoint_id)
                .map_err(SessionError::Persistence)?
        {
            return Ok(replayed);
        }
        let cp = state
            .checkpoints
            .iter()
            .find(|cp| cp.id == checkpoint_id)
            .ok_or_else(|| SessionError::CheckpointNotFound(checkpoint_id.to_owned()))?;
        let end = cp.history_len.min(state.messages.len());
        Ok(state.messages[..end].to_vec())
    }

    fn record_checkpoint_locked(
        &self,
        state: &mut SessionState,
        checkpoint: SessionCheckpoint,
    ) -> Result<(), SessionError> {
        if let Some(persistence) = &self.persistence {
            persistence
                .on_checkpoint(&state.meta, &checkpoint)
                .map_err(SessionError::Persistence)?;
        }
        state.checkpoints.push(checkpoint);
        Ok(())
    }
}

impl ConversationSession for Session {
    fn goal(&self) -> Option<GoalState> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .goal
            .clone()
    }

    fn set_goal(&self, goal: Option<GoalState>) -> Result<(), String> {
        if self.subagent.is_some() {
            return Ok(());
        }
        let mut state = self.state.lock().expect("session state lock poisoned");
        if state.goal == goal {
            return Ok(());
        }
        if let Some(persistence) = &self.persistence {
            persistence.on_goal_changed(&state.meta, &state.messages, goal.as_ref())?;
        }
        state.goal = goal;
        Ok(())
    }

    fn message_count(&self) -> usize {
        self.message_count()
    }
    fn subagent(&self) -> Option<&SubagentSessionMeta> {
        self.subagent.as_ref()
    }

    fn id(&self) -> Option<&str> {
        Some(self.id())
    }

    fn messages(&self) -> Vec<Message> {
        Session::messages(self)
    }

    fn message_snapshot(&self) -> Arc<Vec<Message>> {
        self.state
            .lock()
            .expect("session state lock poisoned")
            .messages
            .clone()
    }

    fn append(&self, messages: &[Message]) {
        if let Err(error) = Session::append(self, messages) {
            warn!("failed to persist appended session messages: {error}");
        }
    }

    fn append_owned(&self, messages: Vec<Message>) {
        if let Err(error) = self.append_messages(messages.into_iter()) {
            warn!("failed to persist appended session messages: {error}");
        }
    }

    fn replace(&self, messages: Vec<Message>) {
        if let Err(error) = Session::replace(self, messages) {
            warn!("failed to persist replaced session messages: {error}");
        }
    }

    fn on_step_completed(
        &self,
        summary: &str,
        history_len: usize,
        snapshot: Option<&jarvix_core::StepSnapshot>,
    ) {
        let Some(snapshot) = snapshot else {
            return;
        };
        let mut state = self.state.lock().expect("session state lock poisoned");
        let Some(turn_seq) = state.active_turn_seq else {
            return;
        };
        let checkpoint = SessionCheckpoint {
            id: Uuid::new_v4().to_string(),
            kind: CheckpointKind::Step,
            turn_seq,
            history_len,
            tree_hash: Some(snapshot.tree_hash.clone()),
            project_id: snapshot.project_id.clone(),
            roots: snapshot.roots.clone(),
            label: collapse_preview(summary),
            prompt: None,
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        };
        if let Err(error) = self.record_checkpoint_locked(&mut state, checkpoint) {
            warn!("failed to record step checkpoint: {error}");
        }
    }
}

fn collapse_preview(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

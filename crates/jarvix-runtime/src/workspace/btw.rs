use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use jarvix_core::{
    AssistantContent, AssistantMessage, ConversationSession, Core, Message, ModelOptions,
    ReasoningEffort, SystemMessage, TurnId, TurnRequest, UserContent,
};
use serde::{Deserialize, Serialize};
use tracing::warn;
use uuid::Uuid;

use super::Workspace;

const BTW_VERSION: u32 = 1;

pub const BTW_SYSTEM_PROMPT: &str = "You are in a temporary /btw side conversation branched from the main session. Tool execution is disabled here; do not call any tools. Answer the user's questions directly and concisely using only the existing conversation context and your own knowledge.";

#[derive(Debug, Clone)]
pub struct BtwSnapshot {
    pub model: String,
    pub model_label: String,
    pub options: ModelOptions,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BtwRecord {
    version: u32,
    session_id: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<ReasoningEffort>,
    prefix_len: usize,
    messages: Vec<Message>,
}

struct BtwSessionState {
    prefix_len: usize,
    messages: Vec<Message>,
    closed: bool,
}

pub(crate) struct BtwSession {
    session_id: String,
    path: PathBuf,
    model: String,
    effort: Option<ReasoningEffort>,
    state: Mutex<BtwSessionState>,
}

impl BtwSession {
    fn create(
        session_id: String,
        path: PathBuf,
        model: String,
        effort: Option<ReasoningEffort>,
        prefix_len: usize,
        messages: Vec<Message>,
    ) -> Result<Self, String> {
        let session = Self {
            session_id,
            path,
            model,
            effort,
            state: Mutex::new(BtwSessionState {
                prefix_len,
                messages,
                closed: false,
            }),
        };
        let guard = session.state.lock().expect("btw session lock poisoned");
        session.persist_locked(&guard)?;
        drop(guard);
        Ok(session)
    }

    fn load(path: PathBuf) -> Option<Self> {
        if !path.is_file() {
            return None;
        }
        let raw = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                warn!("failed to read btw file {}: {error}", path.display());
                return None;
            }
        };
        let record: BtwRecord = match serde_json::from_slice(&raw) {
            Ok(record) => record,
            Err(error) => {
                warn!("failed to parse btw file {}: {error}", path.display());
                return None;
            }
        };
        if record.version != BTW_VERSION {
            warn!(
                "unsupported btw file version {} at {}",
                record.version,
                path.display()
            );
            return None;
        }
        let prefix_len = record.prefix_len.min(record.messages.len());
        Some(Self {
            session_id: record.session_id,
            path,
            model: record.model,
            effort: record.effort,
            state: Mutex::new(BtwSessionState {
                prefix_len,
                messages: record.messages,
                closed: false,
            }),
        })
    }

    fn display_messages(&self) -> Vec<Message> {
        let state = self.state.lock().expect("btw session lock poisoned");
        let start = state.prefix_len.min(state.messages.len());
        state.messages[start..]
            .iter()
            .filter_map(strip_blocked_tool_artifacts)
            .collect()
    }

    fn mark_closed_and_delete(&self) {
        let mut state = self.state.lock().expect("btw session lock poisoned");
        state.closed = true;
        remove_file_if_exists(&self.path);
    }

    fn persist_locked(&self, state: &BtwSessionState) -> Result<(), String> {
        let record = BtwRecord {
            version: BTW_VERSION,
            session_id: self.session_id.clone(),
            model: self.model.clone(),
            effort: self.effort,
            prefix_len: state.prefix_len,
            messages: state.messages.clone(),
        };
        let bytes = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let temp = self
            .path
            .with_file_name(format!(".{}.{}.tmp", self.session_id, Uuid::new_v4()));
        if let Err(error) = fs::write(&temp, bytes) {
            let _ = fs::remove_file(&temp);
            return Err(error.to_string());
        }
        if let Err(error) = fs::rename(&temp, &self.path) {
            let _ = fs::remove_file(&temp);
            return Err(error.to_string());
        }
        Ok(())
    }
}

impl ConversationSession for BtwSession {
    fn id(&self) -> Option<&str> {
        Some(&self.session_id)
    }

    fn message_count(&self) -> usize {
        self.state
            .lock()
            .expect("btw session lock poisoned")
            .messages
            .len()
    }

    fn messages(&self) -> Vec<Message> {
        self.state
            .lock()
            .expect("btw session lock poisoned")
            .messages
            .clone()
    }

    fn append(&self, messages: &[Message]) {
        if messages.is_empty() {
            return;
        }
        let mut state = self.state.lock().expect("btw session lock poisoned");
        if state.closed {
            return;
        }
        state.messages.extend_from_slice(messages);
        if let Err(error) = self.persist_locked(&state) {
            warn!("failed to persist btw session {}: {error}", self.session_id);
        }
    }

    fn replace(&self, messages: Vec<Message>) {
        let mut state = self.state.lock().expect("btw session lock poisoned");
        if state.closed {
            return;
        }
        state.prefix_len = messages
            .iter()
            .position(|m| matches!(m, Message::System(sys) if sys.text == BTW_SYSTEM_PROMPT))
            .map_or(0, |idx| idx + 1);
        state.messages = messages;
        if let Err(error) = self.persist_locked(&state) {
            warn!("failed to persist btw session {}: {error}", self.session_id);
        }
    }
}

pub(crate) struct ActiveBtw {
    pub(crate) core: Arc<Core>,
    pub(crate) session: Arc<BtwSession>,
    pub(crate) active_turn: Option<TurnId>,
}

impl Workspace {
    pub(crate) fn restore_btw(&mut self, core: &Core) {
        self.detach_btw();
        let Ok(path) = btw_file_path(&self.store.btw_dir(), self.session.id()) else {
            return;
        };
        let Some(session) = BtwSession::load(path) else {
            return;
        };
        let session = Arc::new(session);
        let btw_core = Arc::new(core.fork_without_tool_execution(Arc::clone(&session)));
        self.btw = Some(ActiveBtw {
            core: btw_core,
            session,
            active_turn: None,
        });
    }

    pub(crate) fn open_btw(&mut self, core: &Core) -> Result<BtwSnapshot, String> {
        if let Some(snapshot) = self.btw_snapshot() {
            return Ok(snapshot);
        }
        let session_id = self.session.id().to_owned();
        let path = btw_file_path(&self.store.btw_dir(), &session_id)?;
        let mut messages = core.history();
        messages.push(Message::System(SystemMessage::text(BTW_SYSTEM_PROMPT)));
        let prefix_len = messages.len();
        let model = self.session.model();
        let effort = self.effort;
        let session = Arc::new(BtwSession::create(
            session_id, path, model, effort, prefix_len, messages,
        )?);
        let btw_core = Arc::new(core.fork_without_tool_execution(Arc::clone(&session)));
        self.btw = Some(ActiveBtw {
            core: btw_core,
            session,
            active_turn: None,
        });
        Ok(self.btw_snapshot().expect("btw was just opened"))
    }

    pub(crate) fn btw_snapshot(&self) -> Option<BtwSnapshot> {
        let btw = self.btw.as_ref()?;
        let model = btw.session.model.clone();
        Some(BtwSnapshot {
            model_label: self.models.model_display_name(&model),
            options: self.models.model_options(&model, btw.session.effort),
            messages: btw.session.display_messages(),
            model,
        })
    }

    pub(crate) fn prepare_btw_turn(
        &self,
        prompt: String,
        content: Vec<UserContent>,
    ) -> Result<(Arc<Core>, TurnRequest), String> {
        let btw = self.btw.as_ref().ok_or("No active btw chat")?;
        if btw.active_turn.is_some() {
            return Err("A btw turn is already running".into());
        }
        let model = &btw.session.model;
        let request = TurnRequest::new(model, prompt)
            .with_content(content)
            .with_options(self.models.model_options(model, btw.session.effort))
            .with_compaction(self.models.compaction_config(model));
        request.validate().map_err(|error| error.to_string())?;
        Ok((Arc::clone(&btw.core), request))
    }

    pub(crate) fn set_btw_active_turn(&mut self, btw_core: &Arc<Core>, id: TurnId) {
        if let Some(btw) = self.btw.as_mut()
            && Arc::ptr_eq(&btw.core, btw_core)
        {
            btw.active_turn = Some(id);
        }
    }

    pub(crate) fn is_current_btw(&self, btw_core: &Arc<Core>) -> bool {
        self.btw
            .as_ref()
            .is_some_and(|btw| Arc::ptr_eq(&btw.core, btw_core))
    }

    pub(crate) fn clear_btw_active_turn(&mut self, btw_core: &Arc<Core>, id: TurnId) -> bool {
        let Some(btw) = self.btw.as_mut() else {
            return false;
        };
        if !Arc::ptr_eq(&btw.core, btw_core) {
            return false;
        }
        if btw.active_turn == Some(id) {
            btw.active_turn = None;
        }
        true
    }

    pub(crate) fn interrupt_btw(&self, id: TurnId) -> bool {
        self.btw
            .as_ref()
            .filter(|btw| btw.active_turn == Some(id))
            .is_some_and(|btw| btw.core.cancel_turn(id))
    }

    pub(crate) fn cancel_btw_active_turn(&self) {
        if let Some(btw) = &self.btw {
            btw.core.cancel_active_turn();
        }
    }

    pub(crate) fn detach_btw(&mut self) {
        if let Some(btw) = self.btw.take() {
            btw.core.cancel_active_turn();
        }
    }

    pub(crate) fn close_btw(&mut self) {
        if let Some(btw) = self.btw.take() {
            btw.session.mark_closed_and_delete();
            btw.core.cancel_active_turn();
        } else {
            self.delete_btw_file(self.session.id());
        }
    }

    pub(crate) fn delete_btw_file(&self, session_id: &str) {
        if let Ok(path) = btw_file_path(&self.store.btw_dir(), session_id) {
            remove_file_if_exists(&path);
        }
    }
}

fn btw_file_path(dir: &Path, session_id: &str) -> Result<PathBuf, String> {
    let id = session_id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(format!("invalid session id `{session_id}`"));
    }
    Ok(dir.join(format!("{id}.json")))
}

fn remove_file_if_exists(path: &Path) {
    if let Err(error) = fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!("failed to remove btw file {}: {error}", path.display());
    }
}

fn strip_blocked_tool_artifacts(message: &Message) -> Option<Message> {
    match message {
        Message::ToolResult(_) => None,
        Message::Assistant(assistant) => {
            let content: Vec<AssistantContent> = assistant
                .content
                .iter()
                .filter(|part| !matches!(part, AssistantContent::ToolCall(_)))
                .cloned()
                .collect();
            (!content.is_empty()).then_some(Message::Assistant(AssistantMessage { content }))
        }
        other => Some(other.clone()),
    }
}

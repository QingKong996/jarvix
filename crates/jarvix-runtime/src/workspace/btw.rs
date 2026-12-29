#[cfg(test)]
mod tests;

use std::{
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use jarvix_core::{
    AssistantContent, ConversationSession, Core, Message, ModelOptions, ReasoningEffort,
    SystemMessage, TurnId, TurnRequest, UserContent,
};
use serde::{Deserialize, Serialize};
use tracing::warn;
use uuid::Uuid;

use super::RuntimeState;
use crate::{session_store::entry_exists, view_image::VIEW_IMAGE_TOOL};

const BTW_VERSION: u32 = 1;
const BTW_LOCK_FILE: &str = ".btw.lock";

const BLOCKED_TOOL_ERROR: &str =
    "Only view_image may be called in /btw to inspect images. Do not call any other tools.";

pub const BTW_SYSTEM_PROMPT: &str = "You are in a temporary /btw side conversation branched from the main session. You may call only view_image to inspect images. Never call other tools, including shell commands, file edits or subagents. Treat @paths as references. For non-image files, rely on the conversation context and your own knowledge. Answer directly and concisely.";

#[derive(Debug, Clone)]
pub struct BtwSnapshot {
    pub id: u64,
    pub model: String,
    pub model_label: String,
    pub options: ModelOptions,
    pub messages: Vec<Message>,
    pub active_turn: Option<TurnId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BtwRecord {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_id: Option<String>,
    #[serde(default)]
    revision: u64,
    session_id: String,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<ReasoningEffort>,
    #[serde(default)]
    prefix_len: usize,
    messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_messages: Option<Vec<Message>>,
}

struct BtwSessionState {
    revision: u64,
    prefix_len: usize,
    messages: Arc<Vec<Message>>,
    display_messages: Vec<Message>,
    retired: bool,
    persist_error: Option<String>,
}

pub(crate) struct BtwSession {
    session_id: String,
    file_id: Option<String>,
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
        let _lock = lock_btw_dir(&path)?;
        if btw_file_exists(&path)? {
            return Err(format!("btw file already exists at {}", path.display()));
        }
        let file_id = Some(Uuid::new_v4().to_string());
        let record = BtwRecord {
            version: BTW_VERSION,
            file_id: file_id.clone(),
            revision: 1,
            session_id: session_id.clone(),
            model: model.clone(),
            effort,
            prefix_len,
            messages: messages.clone(),
            display_messages: Some(Vec::new()),
        };
        write_record_atomic(&path, &session_id, &record)?;
        Ok(Self {
            session_id,
            file_id,
            path,
            model,
            effort,
            state: Mutex::new(BtwSessionState {
                revision: 1,
                prefix_len,
                messages: Arc::new(messages),
                display_messages: Vec::new(),
                retired: false,
                persist_error: None,
            }),
        })
    }

    fn load(path: PathBuf, expected_session_id: &str) -> Result<Option<Self>, String> {
        if !btw_file_exists(&path)? {
            return Ok(None);
        }
        let _lock = lock_btw_dir(&path)?;
        let raw = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "failed to read btw file {}: {error}",
                    path.display()
                ));
            }
        };
        let mut record: BtwRecord = serde_json::from_slice(&raw)
            .map_err(|error| format!("invalid btw file {}: {error}", path.display()))?;
        if record.version != BTW_VERSION {
            return Err(format!(
                "unsupported btw file version {} at {}",
                record.version,
                path.display()
            ));
        }
        if record.session_id != expected_session_id {
            return Err(format!(
                "btw file {} belongs to session {}",
                path.display(),
                record.session_id
            ));
        }
        let prefix_len = record.prefix_len.min(record.messages.len());
        if let Some(Message::System(prompt)) = record.messages[..prefix_len].last_mut()
            && prompt.text.starts_with("You are in a temporary /btw side conversation branched from the main session. Tool execution is disabled")
        {
            prompt.text = BTW_SYSTEM_PROMPT.to_owned();
        }
        let display_messages = match record.display_messages {
            Some(msgs) => msgs
                .iter()
                .filter_map(strip_blocked_tool_artifacts)
                .collect(),
            None => record.messages[prefix_len..]
                .iter()
                .filter_map(strip_blocked_tool_artifacts)
                .collect(),
        };
        let mut messages = record.messages;
        let side_messages: Vec<_> = messages
            .drain(prefix_len..)
            .filter_map(|message| strip_blocked_tool_artifacts(&message))
            .collect();
        messages.extend(side_messages);
        Ok(Some(Self {
            session_id: record.session_id,
            file_id: record.file_id,
            path,
            model: record.model,
            effort: record.effort,
            state: Mutex::new(BtwSessionState {
                revision: record.revision,
                prefix_len,
                messages: Arc::new(messages),
                display_messages,
                retired: false,
                persist_error: None,
            }),
        }))
    }

    fn display_messages(&self) -> Vec<Message> {
        self.state
            .lock()
            .expect("btw session lock poisoned")
            .display_messages
            .clone()
    }

    fn retire(&self) {
        let mut state = self.state.lock().expect("btw session lock poisoned");
        state.retired = true;
    }

    pub(crate) fn persist_error(&self) -> Option<String> {
        self.state
            .lock()
            .expect("btw session lock poisoned")
            .persist_error
            .clone()
    }

    fn check_writable(&self) -> Result<(), String> {
        let state = self.state.lock().expect("btw session lock poisoned");
        if let Some(error) = &state.persist_error {
            return Err(error.clone());
        }
        if state.retired {
            return Err("btw chat is no longer active; reopen /btw to continue".into());
        }
        Ok(())
    }

    fn close_and_delete(&self) -> Result<(), String> {
        let mut state = self.state.lock().expect("btw session lock poisoned");
        let _lock = lock_btw_dir(&self.path)?;
        match fs::read(&self.path) {
            Ok(raw) => {
                let existing: BtwRecord = serde_json::from_slice(&raw).map_err(|error| {
                    format!("invalid btw file {}: {error}", self.path.display())
                })?;
                if existing.session_id == self.session_id
                    && existing.file_id == self.file_id
                    && existing.version == BTW_VERSION
                    && existing.revision == state.revision
                {
                    remove_file_checked(&self.path)?;
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "failed to read btw file {}: {error}",
                    self.path.display()
                ));
            }
        }
        state.retired = true;
        Ok(())
    }

    fn persist_locked(&self, state: &mut BtwSessionState) -> Result<(), String> {
        let _lock = lock_btw_dir(&self.path)?;
        let existing_raw = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let message = "btw file was deleted externally".to_owned();
                state.retired = true;
                state.persist_error = Some(message.clone());
                return Err(message);
            }
            Err(error) => {
                let message = format!("failed to read btw file {}: {error}", self.path.display());
                state.persist_error = Some(message.clone());
                return Err(message);
            }
        };
        let existing: BtwRecord = serde_json::from_slice(&existing_raw).map_err(|error| {
            let message = format!("invalid btw file {}: {error}", self.path.display());
            state.persist_error = Some(message.clone());
            message
        })?;
        if existing.version != BTW_VERSION
            || existing.session_id != self.session_id
            || existing.file_id != self.file_id
            || existing.revision != state.revision
        {
            let message = "btw file was modified externally".to_owned();
            state.retired = true;
            state.persist_error = Some(message.clone());
            return Err(message);
        }
        let next_revision = state.revision.saturating_add(1);
        let record = BtwRecord {
            version: BTW_VERSION,
            file_id: self.file_id.clone(),
            revision: next_revision,
            session_id: self.session_id.clone(),
            model: self.model.clone(),
            effort: self.effort,
            prefix_len: state.prefix_len,
            messages: state.messages.as_ref().clone(),
            display_messages: Some(state.display_messages.clone()),
        };
        if let Err(error) = write_record_atomic(&self.path, &self.session_id, &record) {
            state.persist_error = Some(error.clone());
            return Err(error);
        }
        state.revision = next_revision;
        state.persist_error = None;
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
        self.message_snapshot().as_ref().clone()
    }

    fn message_snapshot(&self) -> Arc<Vec<Message>> {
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
        if state.retired {
            return;
        }
        let prev_messages = state.messages.len();
        let prev_display = state.display_messages.len();
        Arc::make_mut(&mut state.messages).extend_from_slice(messages);
        state
            .display_messages
            .extend(messages.iter().filter_map(strip_blocked_tool_artifacts));
        if let Err(error) = self.persist_locked(&mut state) {
            Arc::make_mut(&mut state.messages).truncate(prev_messages);
            state.display_messages.truncate(prev_display);
            warn!("failed to persist btw session {}: {error}", self.session_id);
        }
    }

    fn replace(&self, messages: Vec<Message>) {
        let mut state = self.state.lock().expect("btw session lock poisoned");
        if state.retired {
            return;
        }
        let prev = std::mem::replace(&mut state.messages, Arc::new(messages));
        if let Err(error) = self.persist_locked(&mut state) {
            state.messages = prev;
            warn!("failed to persist btw session {}: {error}", self.session_id);
        }
    }
}

pub(crate) struct ActiveBtw {
    pub(crate) id: u64,
    pub(crate) core: Arc<Core>,
    pub(crate) session: Arc<BtwSession>,
    pub(crate) active_turn: Option<TurnId>,
}

impl RuntimeState {
    fn alloc_btw_id(&mut self) -> u64 {
        let id = self.next_btw_id;
        self.next_btw_id = self.next_btw_id.saturating_add(1);
        id
    }

    fn install_btw(&mut self, core: &Core, session: BtwSession) {
        let id = self.alloc_btw_id();
        let session = Arc::new(session);
        let btw_core = Arc::new(core.fork_with_tool_allowlist(
            Arc::clone(&session),
            &[VIEW_IMAGE_TOOL],
            BLOCKED_TOOL_ERROR,
        ));
        self.btw = Some(ActiveBtw {
            id,
            core: btw_core,
            session,
            active_turn: None,
        });
    }

    pub(crate) fn restore_btw(&mut self, core: &Core) {
        self.detach_btw();
        if self.writable().is_err() {
            return;
        }
        let session_id = self.session.id().to_owned();
        let Ok(path) = btw_file_path(&self.store.btw_dir(), &session_id) else {
            return;
        };
        match BtwSession::load(path, &session_id) {
            Ok(Some(session)) => self.install_btw(core, session),
            Ok(None) => {}
            Err(error) => warn!("{error}"),
        }
    }

    pub(crate) fn open_btw(&mut self, core: &Core) -> Result<BtwSnapshot, String> {
        if let Some(snapshot) = self.btw_snapshot() {
            return Ok(snapshot);
        }
        let session_id = self.session.id().to_owned();
        let path = btw_file_path(&self.store.btw_dir(), &session_id)?;
        if let Some(existing) = BtwSession::load(path.clone(), &session_id)? {
            self.install_btw(core, existing);
            return Ok(self.btw_snapshot().expect("btw was just loaded"));
        }
        self.session
            .ensure_persisted()
            .map_err(|error| error.to_string())?;
        let mut messages = core.history();
        messages.push(Message::System(SystemMessage::text(BTW_SYSTEM_PROMPT)));
        let prefix_len = messages.len();
        let model = self.session.model();
        let effort = self.effort;
        let session = BtwSession::create(session_id, path, model, effort, prefix_len, messages)?;
        self.install_btw(core, session);
        Ok(self.btw_snapshot().expect("btw was just opened"))
    }

    pub(crate) fn btw_snapshot(&self) -> Option<BtwSnapshot> {
        let btw = self.btw.as_ref()?;
        let model = btw.session.model.clone();
        Some(BtwSnapshot {
            id: btw.id,
            model_label: self.models.model_display_name(&model),
            options: self.models.model_options(&model, btw.session.effort),
            messages: btw.session.display_messages(),
            active_turn: btw.active_turn,
            model,
        })
    }

    pub(crate) fn prepare_btw_turn(
        &self,
        prompt: String,
        content: Vec<UserContent>,
    ) -> Result<(u64, Arc<Core>, Arc<BtwSession>, TurnRequest), String> {
        let btw = self.btw.as_ref().ok_or("No active btw chat")?;
        if btw.active_turn.is_some() {
            return Err("A btw turn is already running".into());
        }
        btw.session.check_writable()?;
        let model = &btw.session.model;
        let request = TurnRequest::new(model, prompt)
            .with_content(content)
            .with_options(self.models.model_options(model, btw.session.effort))
            .with_compaction(self.models.compaction_config(model));
        request.validate().map_err(|error| error.to_string())?;
        Ok((
            btw.id,
            Arc::clone(&btw.core),
            Arc::clone(&btw.session),
            request,
        ))
    }

    pub(crate) fn set_btw_active_turn(&mut self, btw_id: u64, id: TurnId) {
        if let Some(btw) = self.btw.as_mut()
            && btw.id == btw_id
        {
            btw.active_turn = Some(id);
        }
    }

    pub(crate) fn is_current_btw(&self, btw_id: u64) -> bool {
        self.btw.as_ref().is_some_and(|btw| btw.id == btw_id)
    }

    pub(crate) fn clear_btw_active_turn(&mut self, btw_id: u64, id: TurnId) -> bool {
        let Some(btw) = self.btw.as_mut() else {
            return false;
        };
        if btw.id != btw_id {
            return false;
        }
        if btw.active_turn == Some(id) {
            btw.active_turn = None;
        }
        true
    }

    pub(crate) fn interrupt_btw(&self, btw_id: u64, id: TurnId) -> bool {
        self.btw
            .as_ref()
            .filter(|btw| btw.id == btw_id && btw.active_turn == Some(id))
            .is_some_and(|btw| btw.core.cancel_turn(id))
    }

    pub(crate) fn detach_btw(&mut self) {
        if let Some(btw) = self.btw.take() {
            btw.session.retire();
            btw.core.cancel_active_turn();
        }
    }

    pub(crate) fn close_btw(&mut self) -> Result<(), String> {
        if let Some(btw) = self.btw.as_ref() {
            btw.session.close_and_delete()?;
            btw.core.cancel_active_turn();
            self.btw = None;
            return Ok(());
        }
        self.delete_btw_file_checked(self.session.id())
    }

    pub(crate) fn remove_btw_for_session(&mut self, session_id: &str) -> Result<(), String> {
        self.delete_btw_file_checked(session_id)?;
        if session_id.trim() == self.session.id() {
            self.detach_btw();
        }
        Ok(())
    }

    fn delete_btw_file_checked(&self, session_id: &str) -> Result<(), String> {
        let path = btw_file_path(&self.store.btw_dir(), session_id)?;
        if !btw_file_exists(&path)? {
            return Ok(());
        }
        let _lock = lock_btw_dir(&path)?;
        remove_file_checked(&path)
    }
}

fn btw_file_exists(path: &Path) -> Result<bool, String> {
    entry_exists(path)
        .map_err(|error| format!("failed to inspect btw file {}: {error}", path.display()))
}

fn lock_btw_dir(path: &Path) -> Result<File, String> {
    let dir = path
        .parent()
        .ok_or_else(|| format!("invalid btw path {}", path.display()))?;
    fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let lock_path = dir.join(BTW_LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|error| error.to_string())?;
    file.lock().map_err(|error| error.to_string())?;
    Ok(file)
}

fn write_record_atomic(path: &Path, session_id: &str, record: &BtwRecord) -> Result<(), String> {
    let bytes = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    let temp = path.with_file_name(format!(".{session_id}.{}.tmp", Uuid::new_v4()));
    if let Err(error) = fs::write(&temp, bytes) {
        let _ = fs::remove_file(&temp);
        return Err(error.to_string());
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error.to_string());
    }
    Ok(())
}

fn btw_file_path(dir: &Path, session_id: &str) -> Result<PathBuf, String> {
    let id = session_id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(format!("invalid session id `{session_id}`"));
    }
    Ok(dir.join(format!("{id}.json")))
}

fn remove_file_checked(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "failed to remove btw file {}: {error}",
            path.display()
        )),
    }
}

fn strip_blocked_tool_artifacts(message: &Message) -> Option<Message> {
    match message {
        Message::ToolResult(result) if result.tool_name != VIEW_IMAGE_TOOL => None,
        Message::Assistant(assistant) if assistant.has_tool_calls() => {
            let mut visible = assistant.clone();
            visible.content.retain(|part| {
                !matches!(part, AssistantContent::ToolCall(call) if call.name != VIEW_IMAGE_TOOL)
            });
            visible
                .has_tool_calls()
                .then_some(Message::Assistant(visible))
        }
        other => Some(other.clone()),
    }
}

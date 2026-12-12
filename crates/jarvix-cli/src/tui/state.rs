mod items;
pub(super) mod model_form;
mod model_popup;
mod overlays;
mod provider_models;
mod provider_picker;
mod turns;

use std::time::Duration;

use jarvix_core::{
    CompactionConfig, CompactionOutcome, Core, Message, ModelOptions, ReasoningEffort, TurnEvent,
    TurnRequest,
};
use ratatui::{layout::Position, widgets::ScrollDirection};
use ratatui_textarea::{CursorMove, Input, Key, TextArea};
use statig::blocking::{IntoStateMachineExt as _, StateMachine};
use termina::event::{
    KeyCode, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind,
};
use tokio::time::Instant;

pub(super) use self::{
    items::{Exchange, ExchangeItem, ToolCard, ToolCardKind, ToolCardStatus},
    model_form::ModelFormState,
    model_popup::{ModelPopup, ModelPopupStep},
    overlays::{CompletionMenu, SessionPicker, SkillsPicker},
    provider_models::{ProviderModelRow, ProviderModelsState},
    provider_picker::{ProviderFormState, ProviderMode, ProviderPicker},
};
use self::{
    overlays::{CompletionKind, detect_completion, exchanges_from_history, resolve_slash_command},
    turns::{TurnInput, TurnState, Turns, format_compaction_notice},
};
use super::{composer, motion::Motion, transcript::TranscriptViewport};
use crate::{
    config::ModelConfig,
    models::{ModelChoice, ModelsSnapshot, ProviderDraft},
    session::SessionSummary,
    skills::SkillEntry,
};

const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
const MOUSE_SCROLL_LINES: isize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Quit,
    Stop,
    Copied,
    CopyFailed,
}

pub(crate) enum KeyAction {
    Continue,
    Quit,
    Copy(String),
    Compact(Option<String>),
    OpenSessions,
    ResumeSession(String),
    OpenSkills,
    ApplySkills(Vec<SkillEntry>),
    OpenModels,
    OpenProvider,
    SelectModel {
        spec: String,
        reasoning_effort: Option<ReasoningEffort>,
    },
    SaveProvider {
        draft: ProviderDraft,
    },
    OpenProviderModels {
        draft: ProviderDraft,
        save_first: bool,
    },
    SaveModelDetail {
        provider_id: String,
        original_model_id: Option<String>,
        model_id: String,
        detail: Box<ModelConfig>,
    },
    SyncProviderModels(String),
    RefreshCatalog,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Waiting,
    Thinking,
    RunningTool,
    Streaming,
    Compacting,
}

pub(crate) struct Chat {
    model: String,
    model_label: String,
    model_options: ModelOptions,
    compaction_config: CompactionConfig,
    compacting: bool,
    turns: StateMachine<Turns>,
    pub(crate) view: ViewState,
}

pub(crate) struct ViewState {
    pub(super) input: TextArea<'static>,
    pub(super) exchanges: Vec<Exchange>,
    pub(super) sessions: Option<SessionPicker>,
    pub(super) skills: Option<SkillsPicker>,
    pub(super) model_popup: Option<ModelPopup>,
    pub(super) providers: Option<ProviderPicker>,
    available_skills: Vec<SkillEntry>,
    slash_selected: usize,
    slash_dismissed: bool,
    status: Option<(Status, Instant)>,
    pub(super) submit_error: Option<String>,
    pub(super) context_tokens: u64,
    pub(super) context_window: Option<u64>,
    pub(super) transcript: TranscriptViewport,
    pub(super) motion: Motion,
}

impl Chat {
    pub(crate) fn new(model: String) -> Self {
        let model_label = default_model_label(&model);
        Self {
            model,
            model_label,
            model_options: ModelOptions::default(),
            compaction_config: CompactionConfig::default(),
            compacting: false,
            turns: Turns.state_machine(),
            view: ViewState {
                input: composer::new_editor(),
                exchanges: Vec::new(),
                sessions: None,
                skills: None,
                model_popup: None,
                providers: None,
                available_skills: Vec::new(),
                slash_selected: 0,
                slash_dismissed: false,
                status: None,
                submit_error: None,
                context_tokens: 0,
                context_window: None,
                transcript: TranscriptViewport::default(),
                motion: Motion::default(),
            },
        }
    }

    pub(crate) fn from_history(model: String, history: &[Message]) -> Self {
        let mut chat = Self::new(model);
        chat.view.exchanges = exchanges_from_history(history);
        chat.view.transcript.follow_latest();
        chat
    }

    pub(crate) fn active_model(&self) -> &str {
        &self.model
    }

    pub(crate) fn active_model_label(&self) -> &str {
        &self.model_label
    }

    pub(crate) fn active_effort(&self) -> Option<ReasoningEffort> {
        self.model_options.reasoning_effort
    }

    pub(crate) fn set_model_label(&mut self, label: String) {
        self.model_label = label;
    }

    pub(crate) fn set_model_config(&mut self, model: String, options: ModelOptions) {
        self.model_label = default_model_label(&model);
        self.model = model;
        self.model_options = options;
    }

    pub(crate) fn set_model_options(&mut self, options: ModelOptions) {
        self.model_options = options;
    }

    pub(crate) fn active_model_options(&self) -> ModelOptions {
        self.model_options.clone()
    }

    pub(crate) fn set_compaction_config(&mut self, config: CompactionConfig) {
        self.compaction_config = config;
        self.view.context_window = config.context_window;
    }

    pub(crate) fn active_compaction_config(&self) -> CompactionConfig {
        self.compaction_config
    }

    pub(crate) fn set_context_tokens(&mut self, tokens: u64) {
        self.view.context_tokens = tokens;
    }

    pub(crate) fn begin_compaction(&mut self) {
        self.compacting = true;
        self.view.submit_error = None;
        self.view.motion.start_activity();
    }

    pub(crate) fn finish_compaction(&mut self, outcome: CompactionOutcome) {
        self.compacting = false;
        self.view.motion.stop_activity();
        self.view.context_tokens = outcome.after_tokens;
        let notice = ExchangeItem::Notice(format_compaction_notice(&outcome));
        if let Some(exchange) = self.view.exchanges.last_mut() {
            exchange.items.push(notice);
        } else {
            self.view.exchanges.push(Exchange {
                prompt: String::new(),
                items: vec![notice],
                exit: None,
                skipped_output: false,
            });
        }
        self.view.transcript.follow_latest();
    }

    pub(crate) fn fail_compaction(&mut self, error: String) {
        self.compacting = false;
        self.view.motion.stop_activity();
        self.view.submit_error = Some(error);
    }

    pub(crate) fn open_sessions(&mut self, entries: Vec<SessionSummary>, current_id: String) {
        let selected = entries
            .iter()
            .position(|entry| entry.id == current_id)
            .unwrap_or(0);
        self.view.transcript.clear_selection();
        self.view.submit_error = None;
        self.view.skills = None;
        self.view.model_popup = None;
        self.view.providers = None;
        self.view.sessions = Some(SessionPicker {
            entries,
            selected,
            current_id,
        });
    }

    pub(crate) fn close_sessions(&mut self) {
        self.view.sessions = None;
    }

    pub(crate) fn set_skills(&mut self, entries: Vec<SkillEntry>) {
        self.view.available_skills = entries;
    }

    pub(crate) fn open_skills(&mut self, entries: Vec<SkillEntry>) {
        self.view.available_skills = entries.clone();
        self.view.transcript.clear_selection();
        self.view.submit_error = None;
        self.view.sessions = None;
        self.view.model_popup = None;
        self.view.providers = None;
        self.view.skills = Some(SkillsPicker {
            entries,
            selected: 0,
            dirty: false,
        });
    }

    pub(crate) fn open_models(&mut self, snapshot: ModelsSnapshot) {
        self.view.transcript.clear_selection();
        self.view.submit_error = None;
        self.view.sessions = None;
        self.view.skills = None;
        self.view.providers = None;
        self.view.model_popup = Some(ModelPopup::new(
            snapshot,
            self.model.clone(),
            self.model_options.reasoning_effort,
        ));
    }

    pub(crate) fn open_provider(&mut self, snapshot: ModelsSnapshot) {
        self.view.transcript.clear_selection();
        self.view.submit_error = None;
        self.view.sessions = None;
        self.view.skills = None;
        self.view.model_popup = None;
        self.view.providers = Some(ProviderPicker::new(snapshot));
    }

    pub(crate) fn update_models_snapshot(&mut self, snapshot: ModelsSnapshot) {
        if let Some(popup) = self.view.model_popup.as_mut() {
            popup.update_snapshot(snapshot.clone(), self.model.clone());
        }
        if let Some(picker) = self.view.providers.as_mut() {
            picker.update_snapshot(snapshot);
        }
    }

    pub(crate) fn set_models_notice(&mut self, notice: impl Into<String>) {
        let message = notice.into();
        if let Some(popup) = self.view.model_popup.as_mut() {
            popup.notice = Some(message.clone());
        }
        if let Some(picker) = self.view.providers.as_mut() {
            picker.notice = Some(message);
        }
    }

    pub(crate) fn select_saved_provider(&mut self, id: &str) {
        if let Some(picker) = self.view.providers.as_mut() {
            picker.return_to_browse();
            picker.select_provider(id);
        }
    }

    pub(crate) fn open_provider_models(&mut self, provider_id: String, models: Vec<ModelChoice>) {
        if let Some(picker) = self.view.providers.as_mut() {
            picker.open_provider_models(provider_id, models);
        }
    }

    pub(crate) fn active_provider_models_id(&self) -> Option<&str> {
        self.view.providers.as_ref()?.active_models_provider()
    }

    pub(crate) fn update_provider_models(&mut self, provider_id: &str, models: Vec<ModelChoice>) {
        if let Some(picker) = self.view.providers.as_mut() {
            picker.update_provider_models(provider_id, models);
        }
    }

    pub(crate) fn finish_model_detail_save(&mut self, provider_id: &str, models: Vec<ModelChoice>) {
        if let Some(popup) = self.view.model_popup.as_mut() {
            popup.return_to_models();
        }
        if let Some(picker) = self.view.providers.as_mut() {
            picker.finish_model_save(provider_id, models);
        }
    }

    pub(crate) fn load_session(&mut self, model: String, history: &[Message]) {
        self.model_label = default_model_label(&model);
        self.model = model;
        self.turns = Turns.state_machine();
        self.view.sessions = None;
        self.view.skills = None;
        self.view.model_popup = None;
        self.view.providers = None;
        self.view.submit_error = None;
        self.view.exchanges = exchanges_from_history(history);
        self.view.transcript.clear_area();
        self.view.transcript.follow_latest();
    }

    pub(crate) fn show_error(&mut self, message: String) {
        self.view.sessions = None;
        self.view.skills = None;
        self.view.model_popup = None;
        self.view.providers = None;
        self.view.transcript.clear_selection();
        self.view.submit_error = Some(message);
    }

    fn is_running(&self) -> bool {
        matches!(self.turns.state(), TurnState::Running { .. })
    }

    fn is_busy(&self) -> bool {
        self.is_running() || self.compacting
    }

    pub(crate) fn pending_submit_prompt(&self, key: KeyEvent) -> Option<String> {
        if self.is_busy()
            || self.view.sessions.is_some()
            || self.view.skills.is_some()
            || self.view.model_popup.is_some()
            || self.view.providers.is_some()
        {
            return None;
        }
        let submit = matches!(
            (key.code, key.modifiers),
            (KeyCode::Enter, Modifiers::NONE) | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL)
        );
        if !submit || self.view.completion(false).is_some() {
            return None;
        }
        let prompt = self.view.input.lines().join("\n");
        if prompt.trim().is_empty() || resolve_slash_command(&prompt).is_some() {
            return None;
        }
        Some(prompt)
    }

    pub(crate) fn activity(&self) -> Option<Activity> {
        if self.compacting {
            return Some(Activity::Compacting);
        }
        if !self.is_running() {
            return None;
        }
        let exchange = self.view.exchanges.last()?;
        match exchange.items.last() {
            Some(ExchangeItem::ToolCall(card)) if card.is_running() => Some(Activity::RunningTool),
            Some(ExchangeItem::ToolCall(_)) => Some(Activity::Waiting),
            Some(ExchangeItem::Reply(_)) => Some(Activity::Streaming),
            Some(ExchangeItem::Thinking(_)) => Some(Activity::Thinking),
            Some(ExchangeItem::Notice(_)) | None => Some(Activity::Waiting),
        }
    }

    pub(crate) fn handle_turn_event(&mut self, event: TurnEvent) {
        self.turns
            .handle_with_context(&TurnInput::Event(event), &mut self.view);
    }

    pub(super) fn mark_lagged(&mut self) {
        self.turns
            .handle_with_context(&TurnInput::Lagged, &mut self.view);
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent, core: &Core) -> KeyAction {
        let running = self.is_running();
        let busy = self.is_busy();
        let view = &mut self.view;
        let shortcut = (key.code, key.modifiers);
        match shortcut {
            (KeyCode::Char('c' | 'C'), Modifiers::CONTROL) if view.transcript.has_selection() => {
                if key.kind == KeyEventKind::Press
                    && let Some(text) = view
                        .transcript
                        .selected_text(&view.exchanges, view.submit_error.as_deref())
                {
                    return KeyAction::Copy(text);
                }
                return KeyAction::Continue;
            }
            (KeyCode::Escape, Modifiers::NONE) if view.transcript.clear_selection() => {
                view.clear_status();
                return KeyAction::Continue;
            }
            _ => {}
        }
        let action = match shortcut {
            (KeyCode::Char('c' | 'C'), Modifiers::CONTROL) => Some(Status::Quit),
            (KeyCode::Escape, Modifiers::NONE) if running => Some(Status::Stop),
            _ => None,
        };
        if let Some(action) = action {
            if key.kind != KeyEventKind::Press || !view.confirm(action) {
                return KeyAction::Continue;
            }
            if action == Status::Stop {
                self.turns
                    .handle_with_context(&TurnInput::Cancel(core), view);
                return KeyAction::Continue;
            }
            return KeyAction::Quit;
        }

        view.clear_status();
        if let Some(picker) = view.providers.as_mut() {
            let (close, action) = picker.handle_key(shortcut);
            if close {
                view.providers = None;
            }
            return action;
        }
        if let Some(popup) = view.model_popup.as_mut() {
            let (close, action) = popup.handle_key(shortcut);
            if close {
                view.model_popup = None;
            }
            return action;
        }
        if let Some(picker) = view.skills.as_mut() {
            match shortcut {
                (KeyCode::Escape, Modifiers::NONE) => {
                    let picker = view.skills.take().expect("skills picker open");
                    if picker.dirty {
                        return KeyAction::ApplySkills(picker.entries);
                    }
                }
                (KeyCode::Up, Modifiers::NONE) | (KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                    picker.selected = picker.selected.saturating_sub(1);
                }
                (KeyCode::Down, Modifiers::NONE) | (KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                    if picker.selected + 1 < picker.entries.len() {
                        picker.selected += 1;
                    }
                }
                (KeyCode::Char(' '), Modifiers::NONE) | (KeyCode::Enter, Modifiers::NONE) => {
                    if let Some(entry) = picker.entries.get_mut(picker.selected) {
                        entry.enabled = !entry.enabled;
                        picker.dirty = true;
                    }
                }
                _ => {}
            }
            return KeyAction::Continue;
        }
        if let Some(picker) = view.sessions.as_mut() {
            match shortcut {
                (KeyCode::Escape, Modifiers::NONE) => {
                    view.sessions = None;
                }
                (KeyCode::Up, Modifiers::NONE) | (KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                    picker.selected = picker.selected.saturating_sub(1);
                }
                (KeyCode::Down, Modifiers::NONE) | (KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                    if picker.selected + 1 < picker.entries.len() {
                        picker.selected += 1;
                    }
                }
                (KeyCode::Enter, Modifiers::NONE) => {
                    if let Some(entry) = picker.entries.get(picker.selected) {
                        let id = entry.id.clone();
                        view.sessions = None;
                        return KeyAction::ResumeSession(id);
                    }
                    view.sessions = None;
                }
                _ => {}
            }
            return KeyAction::Continue;
        }
        if let Some(completion) = view.completion(busy) {
            match shortcut {
                (KeyCode::Tab, Modifiers::NONE) | (KeyCode::Down, Modifiers::NONE) => {
                    view.slash_selected = (completion.selected + 1) % completion.items.len();
                    return KeyAction::Continue;
                }
                (KeyCode::BackTab, _)
                | (KeyCode::Tab, Modifiers::SHIFT)
                | (KeyCode::Up, Modifiers::NONE) => {
                    view.slash_selected = if completion.selected == 0 {
                        completion.items.len() - 1
                    } else {
                        completion.selected - 1
                    };
                    return KeyAction::Continue;
                }
                (KeyCode::Escape, Modifiers::NONE) => {
                    view.slash_dismissed = true;
                    return KeyAction::Continue;
                }
                (KeyCode::Char(' '), Modifiers::NONE) => {
                    let name = completion.items[completion.selected].name.clone();
                    match completion.kind {
                        CompletionKind::Slash => view.set_input(&format!("{name} ")),
                        CompletionKind::Skill {
                            replace_chars,
                            trailing_space,
                        } => view.accept_skill_completion(&name, replace_chars, trailing_space),
                    }
                    return KeyAction::Continue;
                }
                (KeyCode::Enter, Modifiers::NONE)
                | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL) => {
                    let name = completion.items[completion.selected].name.clone();
                    match completion.kind {
                        CompletionKind::Slash => {
                            view.clear_input();
                            view.submit_error = None;
                            if let Some(action) = resolve_slash_command(&name) {
                                return action;
                            }
                        }
                        CompletionKind::Skill {
                            replace_chars,
                            trailing_space,
                        } => view.accept_skill_completion(&name, replace_chars, trailing_space),
                    }
                    return KeyAction::Continue;
                }
                _ => {}
            }
        }
        match shortcut {
            (KeyCode::Enter, Modifiers::NONE) | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL) => {
                if !busy {
                    let prompt = view.input.lines().join("\n");
                    if let Some(action) = resolve_slash_command(&prompt) {
                        view.clear_input();
                        view.submit_error = None;
                        return action;
                    }
                    let request = TurnRequest {
                        model: self.model.clone(),
                        prompt,
                        options: self.model_options.clone(),
                        compaction: Some(self.compaction_config),
                    };
                    self.turns
                        .handle_with_context(&TurnInput::Submit(core, request), view);
                }
            }
            (KeyCode::Enter, Modifiers::SHIFT)
            | (KeyCode::Enter, Modifiers::ALT)
            | (KeyCode::Char('j' | 'J'), Modifiers::CONTROL) => {
                view.input.insert_newline();
                view.reset_slash();
            }
            (KeyCode::PageUp, Modifiers::NONE) => {
                view.transcript.scroll_page(ScrollDirection::Backward);
            }
            (KeyCode::PageDown, Modifiers::NONE) => {
                view.transcript.scroll_page(ScrollDirection::Forward);
            }
            _ => {
                view.transcript.clear_selection();
                if view.input.input(editor_input(key)) {
                    view.reset_slash();
                }
            }
        }
        KeyAction::Continue
    }
}

impl ViewState {
    pub(super) fn is_landing(&self) -> bool {
        self.exchanges.is_empty() && self.submit_error.is_none()
    }

    pub(super) fn completion(&self, running: bool) -> Option<CompletionMenu> {
        if running
            || self.sessions.is_some()
            || self.skills.is_some()
            || self.model_popup.is_some()
            || self.providers.is_some()
            || self.slash_dismissed
        {
            return None;
        }
        let cursor = self.input.cursor();
        detect_completion(
            self.input.lines(),
            (cursor.0, cursor.1),
            &self.available_skills,
            self.slash_selected,
        )
    }

    fn accept_skill_completion(&mut self, token: &str, replace_chars: usize, trailing_space: bool) {
        for _ in 0..replace_chars {
            self.input.delete_char();
        }
        if trailing_space {
            self.input.insert_str(format!("{token} "));
        } else {
            self.input.insert_str(token);
            self.input.move_cursor(CursorMove::Forward);
        }
        self.reset_slash();
    }

    fn reset_slash(&mut self) {
        self.slash_selected = 0;
        self.slash_dismissed = false;
    }

    fn clear_input(&mut self) {
        self.input = composer::new_editor();
        self.reset_slash();
    }

    fn set_input(&mut self, text: &str) {
        self.clear_input();
        self.input.insert_str(text);
    }

    pub(super) fn status(&self) -> Option<Status> {
        self.status.map(|(status, _)| status)
    }

    pub(super) fn status_deadline(&self) -> Option<Instant> {
        self.status.map(|(_, deadline)| deadline)
    }

    pub(super) fn clear_status(&mut self) {
        self.status = None;
    }

    pub(super) fn show_copy_result(&mut self, copied: bool) {
        self.show_status(if copied {
            Status::Copied
        } else {
            Status::CopyFailed
        });
    }

    pub(crate) fn paste(&mut self, text: &str) {
        self.clear_status();
        if let Some(picker) = self.providers.as_mut() {
            picker.paste(text);
            return;
        }
        if let Some(popup) = self.model_popup.as_mut() {
            popup.paste(text);
            return;
        }
        self.transcript.clear_selection();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.input.insert_str(normalized);
        self.reset_slash();
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
        if self.sessions.is_some()
            || self.skills.is_some()
            || self.model_popup.is_some()
            || self.providers.is_some()
        {
            return false;
        }
        let position = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => self.transcript.scroll_at(position, -MOUSE_SCROLL_LINES),
            MouseEventKind::ScrollDown => self.transcript.scroll_at(position, MOUSE_SCROLL_LINES),
            MouseEventKind::Down(MouseButton::Left) => self.transcript.start_selection(position),
            MouseEventKind::Drag(MouseButton::Left) => {
                self.transcript.move_selection(position, true)
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.transcript.move_selection(position, false)
            }
            _ => false,
        }
    }

    fn confirm(&mut self, action: Status) -> bool {
        if self
            .status
            .is_some_and(|(status, deadline)| status == action && Instant::now() < deadline)
        {
            self.clear_status();
            return true;
        }
        self.show_status(action);
        false
    }

    fn show_status(&mut self, status: Status) {
        self.status = Some((status, Instant::now() + STATUS_TIMEOUT));
    }
}

fn default_model_label(spec: &str) -> String {
    spec.split_once("::")
        .map_or(spec, |(_, model_id)| model_id)
        .to_owned()
}

fn editor_input(
    KeyEvent {
        code, modifiers, ..
    }: KeyEvent,
) -> Input {
    let key = match code {
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Tab | KeyCode::BackTab => Key::Tab,
        KeyCode::Delete => Key::Delete,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Function(n) => Key::F(n),
        _ => Key::Null,
    };
    Input {
        key,
        ctrl: modifiers.contains(Modifiers::CONTROL),
        alt: modifiers.contains(Modifiers::ALT),
        shift: modifiers.contains(Modifiers::SHIFT) || code == KeyCode::BackTab,
    }
}

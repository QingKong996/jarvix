mod actions;
pub(super) mod attachments;
mod btw;
pub(super) mod history;
mod items;
pub(super) mod model_form;
mod model_popup;
mod overlays;
mod provider_models;
mod provider_picker;
mod rewind;
mod sessions;
mod subagents;
pub(super) mod turns;

use std::{collections::VecDeque, path::PathBuf, time::Duration};

use jarvix_transport::{
    CompactionConfig, CompactionOutcome, Message, ModelOptions, ReasoningEffort, TurnEvent,
};
use ratatui::{layout::Position, widgets::ScrollDirection};
use ratatui_textarea::{CursorMove, TextArea};
use statig::blocking::{IntoStateMachineExt as _, StateMachine};
use termina::event::{
    KeyCode, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind,
};
use tokio::time::Instant;

pub(crate) use self::{
    actions::{Activity, KeyAction, Status},
    history::{InputHistory, PromptHistoryStore},
    sessions::{format_local_time, short_id},
};
use self::{
    attachments::PendingImage,
    overlays::{CompletionKind, detect_completion, exchanges_from_history, resolve_slash_command},
    turns::{TurnInput, TurnState, Turns, format_compaction_notice},
};
pub(super) use self::{
    btw::{BtwCloseConfirm, BtwPanel},
    items::{Exchange, ExchangeItem, ExchangeSection, ToolCard, ToolCardKind, ToolCardStatus},
    model_form::ModelFormState,
    model_popup::{ModelPopup, ModelPopupStep},
    overlays::{CompletionMenu, SkillsPicker},
    provider_models::{ProviderModelRow, ProviderModelsState},
    provider_picker::{ProviderFormState, ProviderMode, ProviderPicker},
    rewind::{RewindEntry, RewindMode, RewindPicker, RewindStep},
    sessions::{
        ArchiveActionButton, ArchivePicker, DeleteConfirm, SessionActionButton, SessionPicker,
    },
    subagents::{QueuedCommand, SubagentsPanel, agent_label},
};
use super::{composer, motion::Motion, transcript::TranscriptViewport};
use jarvix_transport::{
    models::{ModelChoice, ModelsSnapshot},
    skills::SkillEntry,
};

const STATUS_TIMEOUT: Duration = Duration::from_secs(2);
const MOUSE_SCROLL_LINES: isize = 3;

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
    pub(super) attachments: Vec<PendingImage>,
    pub(super) next_image_id: usize,
    pub(super) cwd: Option<PathBuf>,
    pub(super) exchanges: Vec<Exchange>,
    pub(super) sessions: Option<SessionPicker>,
    pub(super) archive: Option<ArchivePicker>,
    pub(super) rewind: Option<RewindPicker>,
    pub(super) skills: Option<SkillsPicker>,
    pub(super) model_popup: Option<ModelPopup>,
    pub(super) providers: Option<ProviderPicker>,
    available_skills: Vec<SkillEntry>,
    input_history: InputHistory,
    slash_selected: usize,
    slash_dismissed: bool,
    status: Option<(Status, Instant)>,
    pub(super) retrying: Option<(u32, u32, u64)>,
    deferred_submit: Option<(jarvix_transport::TurnId, attachments::PreparedSubmission)>,
    pub(super) submit_error: Option<String>,
    pub(super) context_tokens: u64,
    pub(super) context_window: Option<u64>,
    pub(super) context_warn_at: Option<u64>,
    pub(super) running_subagents: usize,
    pub(super) subagents: SubagentsPanel,
    pub(super) btw: Option<BtwPanel>,
    pub(super) queued_commands: VecDeque<QueuedCommand>,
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
                attachments: Vec::new(),
                next_image_id: 1,
                cwd: None,
                exchanges: Vec::new(),
                sessions: None,
                archive: None,
                rewind: None,
                skills: None,
                model_popup: None,
                providers: None,
                available_skills: Vec::new(),
                input_history: InputHistory::default(),
                slash_selected: 0,
                slash_dismissed: false,
                status: None,
                retrying: None,
                deferred_submit: None,
                submit_error: None,
                context_tokens: 0,
                context_window: None,
                context_warn_at: None,
                running_subagents: 0,
                subagents: SubagentsPanel::default(),
                btw: None,
                queued_commands: VecDeque::new(),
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
        self.view.context_warn_at = self
            .active_compaction_config()
            .thresholds()
            .map(|t| t.prune_at);
    }

    pub(crate) fn active_compaction_config(&self) -> CompactionConfig {
        self.compaction_config
    }

    pub(crate) fn set_context_tokens(&mut self, tokens: u64) {
        self.view.context_tokens = if self.view.exchanges.is_empty() {
            0
        } else {
            tokens
        };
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
                items: vec![notice],
                ..Exchange::default()
            });
        }
        self.view.transcript.follow_latest();
    }

    pub(crate) fn fail_compaction(&mut self, error: String) {
        self.compacting = false;
        self.view.motion.stop_activity();
        self.view.submit_error = Some(error);
    }

    pub(crate) fn open_rewind(&mut self, entries: Vec<RewindEntry>) {
        self.view.clear_overlays();
        self.view.rewind = Some(RewindPicker::new(entries));
    }

    pub(crate) fn apply_rewind_view(
        &mut self,
        history: Option<&[Message]>,
        prefill_prompt: Option<&str>,
        notice: String,
    ) {
        self.view.clear_overlays();
        if let Some(history) = history {
            self.turns = Turns.state_machine();
            self.view.retrying = None;
            self.view.exchanges = exchanges_from_history(history);
            self.view.clear_attachments();
            self.view.transcript.clear_area();
            if let Some(prompt) = prefill_prompt
                && !prompt.trim().is_empty()
            {
                self.view.set_input(prompt);
            }
        }
        let item = ExchangeItem::Notice(notice);
        if let Some(exchange) = self.view.exchanges.last_mut() {
            exchange.items.push(item);
        } else {
            self.view.exchanges.push(Exchange {
                items: vec![item],
                ..Exchange::default()
            });
        }
        self.view.transcript.follow_latest();
    }

    pub(crate) fn set_input_history(&mut self, history: InputHistory) {
        self.view.input_history = history;
    }

    pub(crate) fn set_cwd(&mut self, cwd: PathBuf) {
        self.view.cwd = Some(cwd);
    }

    pub(crate) fn set_skills(&mut self, entries: Vec<SkillEntry>) {
        self.view.available_skills = entries;
    }

    pub(crate) fn open_skills(&mut self, entries: Vec<SkillEntry>) {
        self.view.available_skills = entries.clone();
        self.view.clear_overlays();
        self.view.skills = Some(SkillsPicker {
            entries,
            selected: 0,
            dirty: false,
        });
    }

    pub(crate) fn open_models(&mut self, snapshot: ModelsSnapshot) {
        self.view.clear_overlays();
        self.view.model_popup = Some(ModelPopup::new(
            snapshot,
            self.model.clone(),
            self.model_options.reasoning_effort,
        ));
    }

    pub(crate) fn open_provider(&mut self, snapshot: ModelsSnapshot) {
        self.view.clear_overlays();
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
        self.view.retrying = None;
        self.view.queued_commands.clear();
        self.view.clear_overlays();
        self.view.clear_attachments();
        self.view.exchanges = exchanges_from_history(history);
        self.view.transcript.clear_area();
        self.view.transcript.follow_latest();
    }

    pub(crate) fn show_error(&mut self, message: String) {
        self.view.clear_overlays();
        self.view.submit_error = Some(message);
    }

    pub(super) fn is_running(&self) -> bool {
        matches!(self.turns.state(), TurnState::Running { .. })
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.is_running() || self.compacting
    }

    pub(crate) fn activity(&self) -> Option<Activity> {
        if self.compacting {
            return Some(Activity::Compacting);
        }
        if !self.is_running() {
            return None;
        }
        if let Some((attempt, max_attempts, delay_secs)) = self.view.retrying {
            return Some(Activity::Retrying {
                attempt,
                max_attempts,
                delay_secs,
            });
        }
        let exchange = self.view.exchanges.last()?;
        match exchange.active_items().last() {
            Some(ExchangeItem::ToolCall(card)) if card.is_running() => Some(Activity::RunningTool),
            Some(ExchangeItem::ToolCall(_)) => Some(Activity::Waiting),
            Some(ExchangeItem::Reply(_)) => Some(Activity::Streaming),
            Some(ExchangeItem::Thinking(_)) => Some(Activity::Thinking),
            Some(ExchangeItem::Notice(_) | ExchangeItem::UserPrompt { .. }) | None => {
                Some(Activity::Waiting)
            }
        }
    }

    pub(crate) fn handle_turn_event(&mut self, event: TurnEvent) {
        self.turns
            .handle_with_context(&TurnInput::Event(event), &mut self.view);
    }

    pub(super) fn mark_lagged(&mut self) {
        self.turns
            .handle_with_context(&TurnInput::Lagged, &mut self.view);
        if let Some(btw) = self.view.btw.as_mut() {
            btw.mark_lagged();
        }
    }

    pub(crate) fn on_key(&mut self, key: KeyEvent, client: &dyn turns::TurnClient) -> KeyAction {
        let running = self.is_running();
        let compacting = self.compacting;
        let view = &mut self.view;
        if let Some(action) = view.handle_btw_key(key) {
            return action;
        }
        let shortcut = (key.code, key.modifiers);
        if view.sidebar_key(shortcut, compacting) {
            view.clear_status();
            return KeyAction::Continue;
        }
        if view.try_focus_btw_from_main(shortcut, compacting) {
            return KeyAction::Continue;
        }
        match shortcut {
            (KeyCode::Char('c' | 'C'), Modifiers::CONTROL) if view.transcript.has_selection() => {
                if key.kind == KeyEventKind::Press
                    && let Some(text) = view.transcript.selected_text(
                        view.subagents.visible(&view.exchanges),
                        view.submit_error.as_deref(),
                    )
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
            (KeyCode::Escape, Modifiers::NONE)
                if !view.has_overlay() && (running || view.running_subagents > 0) =>
            {
                Some(Status::Stop)
            }
            _ => None,
        };
        if let Some(action) = action {
            if key.kind != KeyEventKind::Press || !view.confirm(action) {
                return KeyAction::Continue;
            }
            if action == Status::Stop {
                view.queued_commands.clear();
                if running {
                    self.turns
                        .handle_with_context(&TurnInput::Cancel(client), view);
                }
                return KeyAction::InterruptSubagents;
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
        if let Some(picker) = view.rewind.as_mut() {
            let (close, action) = picker.handle_key(shortcut);
            if close {
                view.rewind = None;
            }
            return action;
        }
        if let Some(picker) = view.skills.as_mut() {
            let (close, action) = picker.handle_key(shortcut);
            if close {
                view.skills = None;
            }
            return action;
        }
        if let Some(picker) = view.archive.as_mut() {
            let (close, action) = picker.handle_key(shortcut);
            if close {
                view.archive = None;
            }
            return action;
        }
        if let Some(picker) = view.sessions.as_mut() {
            let (close, action) = picker.handle_key(shortcut);
            if close {
                view.sessions = None;
            }
            return action;
        }
        if let Some(completion) = view.completion(compacting) {
            match shortcut {
                (KeyCode::Down, Modifiers::NONE) => {
                    view.slash_selected = (completion.selected + 1) % completion.items.len();
                    return KeyAction::Continue;
                }
                (KeyCode::Up, Modifiers::NONE) => {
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
                (KeyCode::Tab, Modifiers::NONE) | (KeyCode::Char(' '), Modifiers::NONE) => {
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
                                return self.dispatch_slash_action(name, action);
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
            (KeyCode::Char('b' | 'B'), Modifiers::CONTROL) => {
                view.subagents.toggle();
            }
            (KeyCode::Enter, Modifiers::NONE) | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL) => {
                if let Some(action) = self.submit_or_steer(key, client) {
                    return action;
                }
            }
            (KeyCode::Char('v' | 'V'), Modifiers::ALT) => {
                return KeyAction::PasteClipboard {
                    allow_text_fallback: false,
                };
            }
            (KeyCode::Char('v' | 'V'), Modifiers::CONTROL) => {
                return KeyAction::PasteClipboard {
                    allow_text_fallback: true,
                };
            }
            (KeyCode::Backspace, Modifiers::NONE) if view.delete_attachment_before_cursor() => {
                view.transcript.clear_selection();
            }
            (KeyCode::Delete, Modifiers::NONE) if view.delete_attachment_after_cursor() => {
                view.transcript.clear_selection();
            }
            (KeyCode::Left, Modifiers::NONE) if view.move_cursor_over_attachment(true) => {
                view.transcript.clear_selection();
            }
            (KeyCode::Right, Modifiers::NONE) if view.move_cursor_over_attachment(false) => {
                view.transcript.clear_selection();
            }
            (KeyCode::Enter, Modifiers::SHIFT)
            | (KeyCode::Enter, Modifiers::ALT)
            | (KeyCode::Char('j' | 'J'), Modifiers::CONTROL) => {
                view.input.insert_newline();
                view.reset_composer_state();
            }
            (KeyCode::Up, Modifiers::NONE) => {
                view.transcript.clear_selection();
                view.navigate_history(true);
            }
            (KeyCode::Down, Modifiers::NONE) => {
                view.transcript.clear_selection();
                view.navigate_history(false);
            }
            (KeyCode::PageUp, Modifiers::NONE) => {
                view.transcript.scroll_page(ScrollDirection::Backward);
            }
            (KeyCode::PageDown, Modifiers::NONE) => {
                view.transcript.scroll_page(ScrollDirection::Forward);
            }
            (KeyCode::Char('o' | 'O'), Modifiers::CONTROL) => {
                view.transcript
                    .toggle_all_collapsed(view.subagents.visible(&view.exchanges));
            }
            _ => {
                view.transcript.clear_selection();
                if view.input.input(composer::editor_input(key)) {
                    view.reconcile_attachments();
                    view.reset_composer_state();
                }
            }
        }
        KeyAction::Continue
    }
}

impl ViewState {
    pub(super) fn is_landing(&self) -> bool {
        self.exchanges.is_empty() && self.submit_error.is_none() && self.btw.is_none()
    }

    pub(super) fn has_overlay(&self) -> bool {
        self.sessions.is_some()
            || self.archive.is_some()
            || self.rewind.is_some()
            || self.skills.is_some()
            || self.model_popup.is_some()
            || self.providers.is_some()
    }

    pub(super) fn clear_overlays(&mut self) {
        self.transcript.clear_selection();
        self.submit_error = None;
        self.sessions = None;
        self.archive = None;
        self.rewind = None;
        self.skills = None;
        self.model_popup = None;
        self.providers = None;
    }

    pub(super) fn completion(&self, running: bool) -> Option<CompletionMenu> {
        if running || self.has_overlay() || self.slash_dismissed {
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
        self.reset_composer_state();
    }

    pub(super) fn reset_composer_state(&mut self) {
        self.slash_selected = 0;
        self.slash_dismissed = false;
        self.input_history.reset_navigation();
    }

    pub(super) fn record_input_history(&mut self, prompt: &str) {
        self.input_history.record(prompt);
    }

    fn navigate_history(&mut self, up: bool) {
        if self.input_history.navigate(&mut self.input, up) {
            self.reconcile_attachments();
            self.slash_selected = 0;
            self.slash_dismissed = true;
        }
    }

    fn clear_input(&mut self) {
        self.input = composer::new_editor();
        self.clear_attachments();
        self.reset_composer_state();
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

    pub(super) fn show_no_clipboard_image(&mut self) {
        self.show_status(Status::NoClipboardImage);
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
        if self.has_overlay() {
            return false;
        }
        if let Some(handled) = self.handle_btw_mouse(mouse) {
            return handled;
        }
        let unfocused_btw = matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self.unfocus_btw_on_outside_click();
        let position = Position::new(mouse.column, mouse.row);
        let handled = match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.subagents.scroll_at(position, -MOUSE_SCROLL_LINES)
                    || self.transcript.scroll_at(position, -MOUSE_SCROLL_LINES)
            }
            MouseEventKind::ScrollDown => {
                self.subagents.scroll_at(position, MOUSE_SCROLL_LINES)
                    || self.transcript.scroll_at(position, MOUSE_SCROLL_LINES)
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.sidebar_click(position) || self.transcript.mouse_down(position)
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                self.transcript.move_selection(position, true)
            }
            MouseEventKind::Up(MouseButton::Left) => self.transcript.mouse_up(position),
            _ => false,
        };
        handled || unfocused_btw
    }

    pub(super) fn confirm(&mut self, action: Status) -> bool {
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

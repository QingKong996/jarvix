mod overlays;

use std::time::Duration;

use jarvix_core::{Core, Message, TurnEvent, TurnEventKind, TurnExitReason, TurnId, TurnRequest};
use ratatui::{layout::Position, widgets::ScrollDirection};
use ratatui_textarea::{CursorMove, Input, Key, TextArea};
use serde_json::Value;
use statig::{
    Outcome::{self, Handled, Transition},
    blocking::{IntoStateMachineExt as _, StateMachine},
    state_machine,
};
use termina::event::{
    KeyCode, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind,
};
use tokio::time::Instant;

use self::overlays::{
    CompletionKind, detect_completion, exchanges_from_history, resolve_slash_command,
};
pub(super) use self::overlays::{CompletionMenu, SessionPicker, SkillsPicker};
use super::{composer, motion::Motion, transcript::TranscriptViewport};
use crate::{
    apply_patch::{APPLY_PATCH_TOOL, preview_patch_operations},
    session::SessionSummary,
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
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
    OpenSessions,
    ResumeSession(String),
    OpenSkills,
    ApplySkills(Vec<SkillEntry>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Waiting,
    Thinking,
    RunningTool,
    Streaming,
}

#[derive(Default)]
pub(super) struct Exchange {
    pub(super) prompt: String,
    pub(super) items: Vec<ExchangeItem>,
    pub(super) exit: Option<TurnExitReason>,
    pub(super) skipped_output: bool,
}

pub(super) enum ExchangeItem {
    Thinking(String),
    Reply(String),
    ToolCall(ToolCard),
}

pub(super) struct ToolCard {
    pub(super) call_id: String,
    pub(super) kind: ToolCardKind,
    pub(super) output: String,
    pub(super) status: ToolCardStatus,
}

pub(super) enum ToolCardKind {
    ExecCommand {
        command: String,
        working_dir: String,
    },
    WriteStdin {
        session_id: u64,
        input: String,
    },
    ApplyPatch {
        operations: Vec<String>,
    },
    Other {
        name: String,
        arguments: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum ToolCardStatus {
    Running,
    Finished { summary: String, is_error: bool },
}

impl ToolCard {
    pub(super) fn from_call(call_id: String, name: &str, arguments: &Value) -> Self {
        let kind = match name {
            EXEC_COMMAND_TOOL => ToolCardKind::ExecCommand {
                command: arguments
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                working_dir: arguments
                    .get("working_dir")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            WRITE_STDIN_TOOL => ToolCardKind::WriteStdin {
                session_id: arguments
                    .get("session_id")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
                input: arguments
                    .get("input")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            APPLY_PATCH_TOOL => {
                let input = arguments
                    .get("input")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                ToolCardKind::ApplyPatch {
                    operations: preview_patch_operations(input),
                }
            }
            _ => ToolCardKind::Other {
                name: name.to_owned(),
                arguments: arguments.to_string(),
            },
        };
        Self {
            call_id,
            kind,
            output: String::new(),
            status: ToolCardStatus::Running,
        }
    }

    pub(super) fn is_running(&self) -> bool {
        matches!(self.status, ToolCardStatus::Running)
    }

    pub(super) fn is_error(&self) -> bool {
        matches!(self.status, ToolCardStatus::Finished { is_error: true, .. })
    }
}

impl Exchange {
    fn append_thinking(&mut self, delta: &str) {
        if let Some(ExchangeItem::Thinking(text)) = self.items.last_mut() {
            text.push_str(delta);
        } else {
            self.items.push(ExchangeItem::Thinking(delta.to_owned()));
        }
    }

    fn append_reply(&mut self, delta: &str) {
        if let Some(ExchangeItem::Reply(text)) = self.items.last_mut() {
            text.push_str(delta);
        } else {
            self.items.push(ExchangeItem::Reply(delta.to_owned()));
        }
    }

    fn tool_card_mut(&mut self, call_id: &str) -> Option<&mut ToolCard> {
        self.items.iter_mut().rev().find_map(|item| match item {
            ExchangeItem::ToolCall(card) if card.call_id == call_id => Some(card),
            _ => None,
        })
    }
}

pub(crate) struct Chat {
    turns: StateMachine<Turns>,
    pub(crate) view: ViewState,
}

pub(crate) struct ViewState {
    pub(super) input: TextArea<'static>,
    pub(super) exchanges: Vec<Exchange>,
    pub(super) sessions: Option<SessionPicker>,
    pub(super) skills: Option<SkillsPicker>,
    available_skills: Vec<SkillEntry>,
    slash_selected: usize,
    slash_dismissed: bool,
    status: Option<(Status, Instant)>,
    pub(super) submit_error: Option<String>,
    pub(super) transcript: TranscriptViewport,
    pub(super) motion: Motion,
}

impl Chat {
    pub(crate) fn new(model: String) -> Self {
        Self {
            turns: Turns { model }.state_machine(),
            view: ViewState {
                input: composer::new_editor(),
                exchanges: Vec::new(),
                sessions: None,
                skills: None,
                available_skills: Vec::new(),
                slash_selected: 0,
                slash_dismissed: false,
                status: None,
                submit_error: None,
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

    pub(crate) fn open_sessions(&mut self, entries: Vec<SessionSummary>, current_id: String) {
        let selected = entries
            .iter()
            .position(|entry| entry.id == current_id)
            .unwrap_or(0);
        self.view.transcript.clear_selection();
        self.view.submit_error = None;
        self.view.skills = None;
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
        self.view.skills = Some(SkillsPicker {
            entries,
            selected: 0,
            dirty: false,
        });
    }

    pub(crate) fn load_session(&mut self, model: String, history: &[Message]) {
        self.turns = Turns { model }.state_machine();
        self.view.sessions = None;
        self.view.skills = None;
        self.view.submit_error = None;
        self.view.exchanges = exchanges_from_history(history);
        self.view.transcript.clear_area();
        self.view.transcript.follow_latest();
    }

    pub(crate) fn show_error(&mut self, message: String) {
        self.view.sessions = None;
        self.view.skills = None;
        self.view.transcript.clear_selection();
        self.view.submit_error = Some(message);
    }

    fn is_running(&self) -> bool {
        matches!(self.turns.state(), TurnState::Running { .. })
    }

    pub(crate) fn pending_submit_prompt(&self, key: KeyEvent) -> Option<String> {
        if self.is_running() || self.view.sessions.is_some() || self.view.skills.is_some() {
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
        if !self.is_running() {
            return None;
        }
        let exchange = self.view.exchanges.last()?;
        match exchange.items.last() {
            Some(ExchangeItem::ToolCall(card)) if card.is_running() => Some(Activity::RunningTool),
            Some(ExchangeItem::ToolCall(_)) => Some(Activity::Waiting),
            Some(ExchangeItem::Reply(_)) => Some(Activity::Streaming),
            Some(ExchangeItem::Thinking(_)) => Some(Activity::Thinking),
            None => Some(Activity::Waiting),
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
        if let Some(completion) = view.completion(running) {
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
                if !running {
                    let prompt = view.input.lines().join("\n");
                    if let Some(action) = resolve_slash_command(&prompt) {
                        view.clear_input();
                        view.submit_error = None;
                        return action;
                    }
                    self.turns
                        .handle_with_context(&TurnInput::Submit(core, prompt), view);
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
        if running || self.sessions.is_some() || self.skills.is_some() || self.slash_dismissed {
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
        self.transcript.clear_selection();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.input.insert_str(normalized);
        self.reset_slash();
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
        if self.sessions.is_some() || self.skills.is_some() {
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

struct Turns {
    model: String,
}

enum TurnInput<'a> {
    Submit(&'a Core, String),
    Cancel(&'a Core),
    Event(TurnEvent),
    Lagged,
}

#[state_machine(initial = "TurnState::idle()", state(name = "TurnState"))]
impl Turns {
    #[state]
    fn idle(&self, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        let TurnInput::Submit(core, prompt) = event else {
            return Handled;
        };
        if prompt.trim().is_empty() {
            return Handled;
        }
        let request = TurnRequest {
            model: self.model.clone(),
            prompt: prompt.clone(),
        };
        let id = match core.take_turn(request) {
            Ok(id) => id,
            Err(error) => {
                context.transcript.clear_selection();
                context.submit_error = Some(error.to_string());
                return Handled;
            }
        };
        context.exchanges.push(Exchange {
            prompt: prompt.clone(),
            ..Exchange::default()
        });
        context.submit_error = None;
        context.transcript.follow_latest();
        context.clear_input();
        Transition(TurnState::running(id))
    }

    #[state(entry_action = "start_activity", exit_action = "stop_activity")]
    fn running(id: &TurnId, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        let exchange = context
            .exchanges
            .last_mut()
            .expect("running turn has a transcript entry");
        match event {
            TurnInput::Event(event) if event.turn_id == *id => match &event.kind {
                TurnEventKind::Started => {}
                TurnEventKind::ThinkingDelta(delta) => exchange.append_thinking(delta),
                TurnEventKind::TextDelta(delta) => exchange.append_reply(delta),
                TurnEventKind::ToolCallStarted {
                    call_id,
                    name,
                    arguments,
                } => {
                    exchange
                        .items
                        .push(ExchangeItem::ToolCall(ToolCard::from_call(
                            call_id.clone(),
                            name,
                            arguments,
                        )));
                }
                TurnEventKind::ToolCallOutput { call_id, delta } => {
                    if let Some(card) = exchange.tool_card_mut(call_id) {
                        card.output.push_str(delta);
                    }
                }
                TurnEventKind::ToolCallFinished {
                    call_id,
                    summary,
                    is_error,
                } => {
                    if let Some(card) = exchange.tool_card_mut(call_id) {
                        card.status = ToolCardStatus::Finished {
                            summary: summary.clone(),
                            is_error: *is_error,
                        };
                    }
                }
                TurnEventKind::Exited(reason) => {
                    exchange.exit = Some(reason.clone());
                    return Transition(TurnState::idle());
                }
            },
            TurnInput::Cancel(core) => {
                core.cancel_turn(*id);
            }
            TurnInput::Lagged => exchange.skipped_output = true,
            _ => {}
        }
        Handled
    }

    #[action]
    fn start_activity(context: &mut ViewState) {
        context.motion.start_activity();
    }

    #[action]
    fn stop_activity(context: &mut ViewState) {
        context.motion.stop_activity();
        if context.status() == Some(Status::Stop) {
            context.clear_status();
        }
    }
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

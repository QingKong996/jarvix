use std::time::Duration;

use jarvix_core::{Core, TurnEvent, TurnEventKind, TurnExitReason, TurnId, TurnRequest};
use ratatui::{layout::Position, widgets::ScrollDirection};
use ratatui_textarea::{Input, Key, TextArea};
use statig::{
    Outcome::{self, Handled, Transition},
    blocking::{IntoStateMachineExt as _, StateMachine},
    state_machine,
};
use termina::event::{
    KeyCode, KeyEvent, KeyEventKind, Modifiers, MouseButton, MouseEvent, MouseEventKind,
};
use tokio::time::Instant;

use super::{composer, motion::Motion, transcript::TranscriptViewport};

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
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Waiting,
    Thinking,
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
}

pub(crate) struct Chat {
    turns: StateMachine<Turns>,
    pub(crate) view: ViewState,
}

pub(crate) struct ViewState {
    pub(super) input: TextArea<'static>,
    pub(super) exchanges: Vec<Exchange>,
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
                status: None,
                submit_error: None,
                transcript: TranscriptViewport::default(),
                motion: Motion::default(),
            },
        }
    }

    fn is_running(&self) -> bool {
        matches!(self.turns.state(), TurnState::Running { .. })
    }

    pub(crate) fn activity(&self) -> Option<Activity> {
        if !self.is_running() {
            return None;
        }
        let exchange = self.view.exchanges.last()?;
        match exchange.items.last() {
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
        match shortcut {
            (KeyCode::Enter, Modifiers::NONE) | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL) => {
                self.turns
                    .handle_with_context(&TurnInput::Submit(core), view);
            }
            (KeyCode::Enter, Modifiers::SHIFT)
            | (KeyCode::Enter, Modifiers::ALT)
            | (KeyCode::Char('j' | 'J'), Modifiers::CONTROL) => {
                view.input.insert_newline();
            }
            (KeyCode::PageUp, Modifiers::NONE) => {
                view.transcript.scroll_page(ScrollDirection::Backward);
            }
            (KeyCode::PageDown, Modifiers::NONE) => {
                view.transcript.scroll_page(ScrollDirection::Forward);
            }
            _ => {
                view.transcript.clear_selection();
                view.input.input(editor_input(key));
            }
        }
        KeyAction::Continue
    }
}

impl ViewState {
    pub(super) fn is_landing(&self) -> bool {
        self.exchanges.is_empty() && self.submit_error.is_none()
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
    }

    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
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
    Submit(&'a Core),
    Cancel(&'a Core),
    Event(TurnEvent),
    Lagged,
}

#[state_machine(initial = "TurnState::idle()", state(name = "TurnState"))]
impl Turns {
    #[state]
    fn idle(&self, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        let TurnInput::Submit(core) = event else {
            return Handled;
        };
        let prompt = context.input.lines().join("\n");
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
            prompt,
            ..Exchange::default()
        });
        context.submit_error = None;
        context.transcript.follow_latest();
        context.input = composer::new_editor();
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
                TurnEventKind::Started
                | TurnEventKind::ToolCallStarted { .. }
                | TurnEventKind::ToolCallOutput { .. }
                | TurnEventKind::ToolCallFinished { .. } => {}
                TurnEventKind::ThinkingDelta(delta) => exchange.append_thinking(delta),
                TurnEventKind::TextDelta(delta) => exchange.append_reply(delta),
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

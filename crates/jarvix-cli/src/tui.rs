mod composer;
mod motion;
pub(crate) mod state;
mod theme;
mod transcript;
pub(crate) mod view;

#[cfg(test)]
mod tests;

use std::{
    future::pending,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::Duration,
};

use arboard::Clipboard;
use futures_util::StreamExt;
use jarvix_core::{Core, Message, TurnEventKind};
use ratatui::{Terminal, backend::TerminaBackend};
use termina::{
    Event, EventStream, PlatformTerminal, Terminal as _,
    escape::csi::{Csi, DecPrivateMode, DecPrivateModeCode, Keyboard, KittyKeyboardFlags, Mode},
    event::KeyEventKind,
};
use tokio::{
    sync::broadcast::error::RecvError,
    time::{self, Instant, MissedTickBehavior},
};
use tracing::warn;

use self::state::{Chat, KeyAction};
use crate::{
    agents::AgentsTracker,
    session::{Session, SessionStore},
    skills::{SkillEntry, SkillsTracker},
};

pub(crate) struct SessionRuntime {
    pub(crate) store: SessionStore,
    pub(crate) cwd: PathBuf,
    pub(crate) session: Session,
    pub(crate) agents: AgentsTracker,
    pub(crate) skills: SkillsTracker,
    pub(crate) initial_history: Vec<Message>,
}

impl SessionRuntime {
    pub(crate) fn prepare_turn(&mut self, core: &Core, prompt: &str) -> Result<(), String> {
        self.agents.sync_changes(core);
        self.skills.sync_changes(core);
        self.skills.inject_prompt_invocations(core, prompt)
    }

    pub(crate) fn observe_turn_event(&mut self, core: &Core, kind: &TurnEventKind) {
        match kind {
            TurnEventKind::ToolCallStarted {
                name, arguments, ..
            } => {
                self.agents.observe_tool_call(core, name, arguments);
                self.skills.observe_tool_call(core, name, arguments);
            }
            TurnEventKind::ToolCallFinished { .. } => {
                self.agents.sync_changes(core);
                self.skills.sync_changes(core);
            }
            TurnEventKind::Exited(_) => self.sync(core),
            _ => {}
        }
    }

    pub(crate) fn sync(&mut self, core: &Core) {
        if let Err(error) = self.session.sync(&core.history()) {
            warn!("failed to save session: {error}");
        }
    }

    pub(crate) fn open_sessions(&mut self, chat: &mut Chat, core: &Core) {
        self.sync(core);
        match self.store.list_for_workspace(&self.cwd) {
            Ok(entries) => chat.open_sessions(entries, self.session.id().to_owned()),
            Err(error) => chat.show_error(error.to_string()),
        }
    }

    pub(crate) fn sync_chat_skills(&self, chat: &mut Chat) {
        chat.set_skills(self.skills.list_entries());
    }

    pub(crate) fn open_skills(&self, chat: &mut Chat) {
        chat.open_skills(self.skills.list_entries());
    }

    pub(crate) fn apply_skills(&mut self, chat: &mut Chat, core: &Core, entries: &[SkillEntry]) {
        self.skills.apply_entries(core, entries);
        self.sync_chat_skills(chat);
        self.sync(core);
    }

    pub(crate) fn resume_session(&mut self, chat: &mut Chat, core: &Core, id: &str) {
        self.sync(core);
        if id == self.session.id() {
            chat.close_sessions();
            return;
        }
        match self.store.open(id) {
            Ok((session, history)) => match core.replace_history(history.clone()) {
                Ok(()) => {
                    let model = session.model().to_owned();
                    self.agents = AgentsTracker::from_history(
                        self.cwd.clone(),
                        self.agents.dirs().clone(),
                        &history,
                    );
                    self.skills = SkillsTracker::from_history(
                        self.cwd.clone(),
                        self.skills.dirs().clone(),
                        &history,
                    );
                    self.session = session;
                    chat.load_session(model, &history);
                    self.sync_chat_skills(chat);
                }
                Err(error) => chat.show_error(error.to_string()),
            },
            Err(error) => chat.show_error(error.to_string()),
        }
    }
}

type ChatTerminal = Terminal<TerminaBackend<PlatformTerminal>>;

const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const MAX_FRAME_DELTA: Duration = Duration::from_millis(50);
const TERMINAL_MODES: [DecPrivateModeCode; 4] = [
    DecPrivateModeCode::ClearAndEnableAlternateScreen,
    DecPrivateModeCode::BracketedPaste,
    DecPrivateModeCode::ButtonEventMouse,
    DecPrivateModeCode::SGRMouse,
];

pub(crate) async fn run(core: &Core, model: String, mut runtime: SessionRuntime) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other(
            "interactive chat requires a terminal. Pass a prompt to run once",
        ));
    }

    let mut output = PlatformTerminal::new()?;
    output.set_panic_hook(|output| {
        let _ = restore_terminal(output);
    });
    output.enter_raw_mode()?;
    let reader = output.event_reader();
    let mut terminal = Terminal::new(TerminaBackend::new(output))?;
    let mut chat = Chat::from_history(model, &runtime.initial_history);
    runtime.sync_chat_skills(&mut chat);

    let result = match enable_terminal(terminal.backend_mut()) {
        Ok(()) => {
            let events = EventStream::new(reader, |_| true);
            event_loop(&mut terminal, events, &mut chat, core, &mut runtime).await
        }
        Err(error) => Err(error),
    };
    runtime.sync(core);
    result.and(restore_terminal(terminal.backend_mut()))
}

fn enable_terminal(output: &mut impl Write) -> io::Result<()> {
    for mode in TERMINAL_MODES {
        let mode = Csi::Mode(Mode::SetDecPrivateMode(DecPrivateMode::Code(mode)));
        write!(output, "{mode}")?;
    }
    let keyboard = Csi::Keyboard(Keyboard::PushFlags(
        KittyKeyboardFlags::DISAMBIGUATE_ESCAPE_CODES | KittyKeyboardFlags::REPORT_EVENT_TYPES,
    ));
    write!(output, "{keyboard}")?;
    output.flush()
}

fn restore_terminal(output: &mut impl Write) -> io::Result<()> {
    let keyboard = Csi::Keyboard(Keyboard::PopFlags(1));
    write!(output, "{keyboard}")?;
    for mode in TERMINAL_MODES.into_iter().rev() {
        let mode = Csi::Mode(Mode::ResetDecPrivateMode(DecPrivateMode::Code(mode)));
        write!(output, "{mode}")?;
    }
    let cursor = Csi::Mode(Mode::SetDecPrivateMode(DecPrivateMode::Code(
        DecPrivateModeCode::ShowCursor,
    )));
    write!(output, "{cursor}")?;
    output.flush()
}

async fn event_loop(
    terminal: &mut ChatTerminal,
    mut terminal_events: EventStream,
    chat: &mut Chat,
    core: &Core,
    runtime: &mut SessionRuntime,
) -> io::Result<()> {
    let mut turn_events = core.subscribe();
    let mut clipboard = None;
    let mut frames = time::interval(FRAME_INTERVAL);
    frames.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut redraw = true;
    let mut was_animating = false;
    let mut last_frame = Instant::now();

    loop {
        let status_deadline = chat.view.status_deadline();
        let animating = chat.view.motion.is_running();
        tokio::select! {
            _ = frames.tick(), if redraw || animating => {
                let dt = if was_animating {
                    last_frame.elapsed().min(MAX_FRAME_DELTA)
                } else {
                    Duration::ZERO
                };
                last_frame = Instant::now();
                terminal.draw(|frame| view::render(frame, chat, dt))?;
                was_animating = chat.view.motion.is_running();
                redraw = false;
            }
            _ = async {
                match status_deadline {
                    Some(deadline) => time::sleep_until(deadline).await,
                    None => pending().await,
                }
            } => {
                chat.view.clear_status();
                redraw = true;
            }
            event = terminal_events.next() => {
                match event.transpose()? {
                    Some(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                        if let Some(prompt) = chat.pending_submit_prompt(key)
                            && let Err(error) = runtime.prepare_turn(core, &prompt)
                        {
                            chat.show_error(error);
                            redraw = true;
                            continue;
                        }
                        match chat.handle_key(key, core) {
                            KeyAction::Continue => {}
                            KeyAction::Quit => return Ok(()),
                            KeyAction::Copy(text) => {
                                chat.view.show_copy_result(copy_text(&mut clipboard, text).is_ok());
                            }
                            KeyAction::OpenSessions => {
                                runtime.open_sessions(chat, core);
                            }
                            KeyAction::ResumeSession(id) => {
                                runtime.resume_session(chat, core, &id);
                            }
                            KeyAction::OpenSkills => {
                                runtime.open_skills(chat);
                            }
                            KeyAction::ApplySkills(entries) => {
                                runtime.apply_skills(chat, core, &entries);
                            }
                        }
                    }
                    Some(Event::Paste(text)) => chat.view.paste(&text),
                    Some(Event::Mouse(mouse)) if chat.view.handle_mouse(mouse) => {
                        chat.view.clear_status();
                    }
                    Some(Event::WindowResized(_)) => {}
                    Some(_) => continue,
                    None => return Ok(()),
                }
                redraw = true;
            }
            event = turn_events.recv() => {
                match event {
                    Ok(event) => {
                        let kind = event.kind.clone();
                        chat.handle_turn_event(event);
                        runtime.observe_turn_event(core, &kind);
                        if matches!(
                            kind,
                            TurnEventKind::ToolCallStarted { .. }
                                | TurnEventKind::ToolCallFinished { .. }
                                | TurnEventKind::Exited(_)
                        ) {
                            runtime.sync_chat_skills(chat);
                        }
                    }
                    Err(RecvError::Lagged(_)) => chat.mark_lagged(),
                    Err(RecvError::Closed) => return Err(io::Error::other("core event stream closed")),
                }
                redraw = true;
            }
        }
    }
}

fn copy_text(clipboard: &mut Option<Clipboard>, text: String) -> Result<(), arboard::Error> {
    match clipboard {
        Some(clipboard) => clipboard.set_text(text),
        slot => slot.insert(Clipboard::new()?).set_text(text),
    }
}

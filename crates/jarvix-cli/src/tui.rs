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
    time::Duration,
};

use arboard::Clipboard;
use futures_util::StreamExt;
use jarvix_core::Core;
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

use self::state::{Chat, KeyAction};

type ChatTerminal = Terminal<TerminaBackend<PlatformTerminal>>;

const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const MAX_FRAME_DELTA: Duration = Duration::from_millis(50);
const TERMINAL_MODES: [DecPrivateModeCode; 4] = [
    DecPrivateModeCode::ClearAndEnableAlternateScreen,
    DecPrivateModeCode::BracketedPaste,
    DecPrivateModeCode::ButtonEventMouse,
    DecPrivateModeCode::SGRMouse,
];

pub(crate) async fn run(core: &Core, model: String) -> io::Result<()> {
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
    let mut chat = Chat::new(model);

    let result = match enable_terminal(terminal.backend_mut()) {
        Ok(()) => {
            let events = EventStream::new(reader, |_| true);
            event_loop(&mut terminal, events, &mut chat, core).await
        }
        Err(error) => Err(error),
    };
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
                        match chat.handle_key(key, core) {
                            KeyAction::Continue => {}
                            KeyAction::Quit => return Ok(()),
                            KeyAction::Copy(text) => {
                                chat.view.show_copy_result(copy_text(&mut clipboard, text).is_ok());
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
                    Ok(event) => chat.handle_turn_event(event),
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

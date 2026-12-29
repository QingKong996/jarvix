mod composer;
mod controller;
mod motion;
pub(crate) mod state;
mod theme;
mod transcript;
pub(crate) mod view;

#[cfg(test)]
mod btw_tests;
#[cfg(test)]
mod subagents_tests;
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
use jarvix_transport::{
    Client, CompactError, CompactionOutcome, Event as ClientEvent, TurnEventKind, TurnExitReason,
};
use ratatui::{Terminal, backend::TerminaBackend};
use termina::{
    Event, EventStream, PlatformTerminal, Terminal as _,
    escape::csi::{Csi, DecPrivateMode, DecPrivateModeCode, Keyboard, KittyKeyboardFlags, Mode},
    event::KeyEventKind,
};
use tokio::{
    sync::{broadcast::error::RecvError, mpsc, oneshot},
    time::{self, Instant, MissedTickBehavior},
};

pub(crate) use self::controller::Controller;
use self::state::{Chat, InputHistory, KeyAction, PromptHistoryStore};
use jarvix_transport::{config::ConfigPaths, view_image};

enum AsyncModelEvent {
    Synced {
        provider: Option<String>,
        result: Result<usize, String>,
    },
    Compacted(Result<CompactionOutcome, CompactError>),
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

pub(crate) async fn run(client: Client, initial_paths: Vec<PathBuf>) -> io::Result<()> {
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
    let mut controller = Controller { client };
    let model = controller.client.model();
    let mut chat = Chat::from_history(model.spec, &controller.client.history());
    controller.bind_project(&mut chat);
    controller.restore_children(&mut chat);
    controller.restore_btw(&mut chat);
    chat.set_model_label(model.label);
    chat.set_model_options(model.options);
    chat.set_compaction_config(model.compaction);
    chat.set_context_tokens(controller.client.context_tokens());
    if let Some(path) = ConfigPaths::default_locations().history_file() {
        chat.set_input_history(InputHistory::from_store(PromptHistoryStore::new(path)));
    }
    if !initial_paths.is_empty() {
        chat.view
            .paste_paths(&initial_paths, &controller.client.cwd());
    }
    controller.sync_chat_skills(&mut chat);

    let result = match enable_terminal(terminal.backend_mut()) {
        Ok(()) => {
            let events = EventStream::new(reader, |_| true);
            event_loop(&mut terminal, events, &mut chat, &mut controller).await
        }
        Err(error) => Err(error),
    };
    controller.client.interrupt_all();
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
    controller: &mut Controller,
) -> io::Result<()> {
    let mut turn_events = controller.client.subscribe();
    let mut btw_events = controller.client.subscribe_btw();

    let (async_tx, mut async_rx) = mpsc::unbounded_channel::<AsyncModelEvent>();
    let mut clipboard = None;
    let mut frames = time::interval(FRAME_INTERVAL);
    frames.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut redraw = true;
    let files_ready = chat.view.file_search.ready.clone();
    let mut was_animating = false;
    let mut last_frame = Instant::now();
    chat.request_prediction(&controller.client);

    loop {
        if chat.view.has_prediction() && !chat.can_predict() {
            chat.view.clear_prediction();
        }
        let status_deadline = chat.view.status_deadline();
        let animating = chat.view.animating();
        tokio::select! {
            result = async { chat.view.prediction.as_mut().unwrap().await }, if chat.view.prediction.is_some() => {
                chat.view.prediction = None;
                if let Some(text) = result.text && chat.can_predict() {
                    chat.view.input.set_placeholder_style(theme::muted());
                    chat.view.input.set_placeholder_text(text);
                    redraw = true;
                }
            }
            _ = files_ready.notified() => {
                if let Some(key) = chat.view.take_pending_completion() {
                    let action = chat.on_key(key, &controller.client);
                    if execute_key_action(action, chat, controller, &async_tx, &mut clipboard) {
                        return Ok(());
                    }
                }
                redraw = true;
            }
            _ = frames.tick(), if redraw || animating => {
                let dt = if was_animating {
                    last_frame.elapsed().min(MAX_FRAME_DELTA)
                } else {
                    Duration::ZERO
                };
                last_frame = Instant::now();
                terminal.draw(|frame| view::render(frame, chat, dt))?;
                was_animating = animating;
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
                        let action = chat.on_key(key, &controller.client);
                        if execute_key_action(action, chat, controller, &async_tx, &mut clipboard) {
                            return Ok(());
                        }
                        if drain_queued_commands(chat, controller, &async_tx, &mut clipboard) {
                            return Ok(());
                        }
                    }
                    Some(Event::Paste(text)) => chat.view.paste(&text),
                    Some(Event::Mouse(mouse)) if chat.view.handle_mouse(mouse) => {
                        chat.view.clear_status();
                        if let Some(action) = chat.view.take_mouse_action()
                            && execute_key_action(action, chat, controller, &async_tx, &mut clipboard)
                        {
                            return Ok(());
                        }
                    }
                    Some(Event::WindowResized(_)) => {}
                    Some(_) => continue,
                    None => return Ok(()),
                }
                redraw = true;
            }
            Some(model_event) = async_rx.recv() => {
                match model_event {
                    AsyncModelEvent::Synced { provider, result } => {
                        controller.sync_result(chat, provider.as_deref(), result);
                    }
                    AsyncModelEvent::Compacted(result) => {
                        controller.apply_compact_result(chat, result);
                        if drain_queued_commands(chat, controller, &async_tx, &mut clipboard) {
                            return Ok(());
                        }
                    }
                }
                redraw = true;
            }
            event = btw_events.recv() => {
                match event {
                    Ok(btw) => {
                        if chat.handle_btw_turn_event(btw.btw_id, btw.event) {
                            controller.reconcile_btw_after_lag(chat);
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        chat.mark_btw_lagged();
                        controller.reconcile_btw_after_lag(chat);
                    }
                    Err(RecvError::Closed) => return Err(io::Error::other("btw event stream closed")),
                }
                redraw = true;
            }
            event = turn_events.recv() => {
                match event {
                    Ok(ClientEvent::SessionTitle { session_id, title, generating }) => {
                        chat.update_session_title(&session_id, title, generating);
                    }
                    Ok(ClientEvent::GoalChanged(snapshot)) => {
                        if snapshot.session_id == controller.client.session_id() {
                            chat.update_goal(snapshot);
                        }
                    }
                    Ok(ClientEvent::GoalReviewed { session_id, verdict }) => {
                        if verdict.met && session_id == controller.client.session_id() {
                            chat.append_notice("· Goal met".into());
                        }
                    }
                    Ok(ClientEvent::SubagentsChanged) => controller.sync_subagents(chat),
                    Ok(ClientEvent::BtwTurn { .. }) => {}
                    Ok(ClientEvent::Wakeup { id, prompt }) => chat.show_wakeup(id, prompt),
                    Ok(ClientEvent::Idle(TurnExitReason::Completed)) => {
                        chat.request_prediction(&controller.client);
                    }
                    Ok(ClientEvent::Idle(_)) => chat.view.clear_prediction(),
                    Ok(ClientEvent::Turn(event)) => {
                        let exited = matches!(event.kind, TurnEventKind::Exited(_));
                        let tool_finished = matches!(event.kind, TurnEventKind::ToolCallFinished { .. });
                        let tool_started = matches!(event.kind, TurnEventKind::ToolCallStarted { .. });
                        chat.handle_client_turn(event, &controller.client);

                        if exited {
                            controller.sync_chat_skills(chat);
                        } else if (tool_started || tool_finished)
                            && let Some(entries) = controller.client.synced_skills()
                        {
                            chat.set_skills(entries);
                        }
                        if tool_finished || exited {
                            controller.sync_subagents(chat);
                        }
                        if exited && drain_queued_commands(chat, controller, &async_tx, &mut clipboard) {
                            return Ok(());
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        chat.mark_lagged();
                        chat.update_goal(controller.client.goal());
                        chat.view.set_ask_user(controller.client.pending_ask_user());
                    }
                    Err(RecvError::Closed) => return Err(io::Error::other("core event stream closed")),
                }
                redraw = true;
            }
        }
    }
}

fn drain_queued_commands(
    chat: &mut Chat,
    controller: &mut Controller,
    async_tx: &mpsc::UnboundedSender<AsyncModelEvent>,
    clipboard: &mut Option<Clipboard>,
) -> bool {
    while let Some(action) = chat.pop_queued_command() {
        if execute_key_action(action, chat, controller, async_tx, clipboard) {
            return true;
        }
    }
    false
}

fn execute_key_action(
    action: KeyAction,
    chat: &mut Chat,
    controller: &mut Controller,
    async_tx: &mpsc::UnboundedSender<AsyncModelEvent>,
    clipboard: &mut Option<Clipboard>,
) -> bool {
    match action {
        KeyAction::Continue => {}
        KeyAction::RespondAskUser {
            request_id,
            answers,
        } => {
            if let Err(error) = controller.client.respond_ask_user(request_id, answers) {
                chat.show_error(error);
            }
            chat.view.set_ask_user(controller.client.pending_ask_user());
        }
        KeyAction::Quit => {
            controller.client.interrupt_all();
            return true;
        }
        KeyAction::Goal(args) => controller.goal(chat, args),
        KeyAction::Permissions(args) => {
            if args.is_empty() {
                chat.append_notice(format!(
                    "· Shell permissions: {} · /permissions auto-review | full-access",
                    controller.client.permission_mode().as_str()
                ));
            } else {
                match args.parse::<jarvix_transport::config::PermissionMode>() {
                    Ok(mode) => {
                        controller.client.set_permission_mode(mode);
                        chat.append_notice(format!("· Shell permissions: {}", mode.as_str()));
                    }
                    Err(error) => chat.show_error(error),
                }
            }
        }
        KeyAction::InterruptGoal => {
            controller.client.interrupt_goal();
            controller.sync_subagents(chat);
        }
        KeyAction::InterruptSubagents => {
            controller.client.interrupt_subagents();
            controller.sync_subagents(chat);
        }
        KeyAction::SendToSubagent(id) => {
            if let Err(error) = chat.submit_to_subagent(&controller.client, &id) {
                chat.show_error(error);
            }
        }
        KeyAction::ToggleSubagentsSidebar => {
            chat.view.subagents.toggle();
        }
        KeyAction::OpenBtw(prompt) => {
            controller.open_btw(chat, prompt);
        }
        KeyAction::SendBtw => {
            controller.send_btw(chat);
        }
        KeyAction::InterruptBtw { btw_id, turn_id } => {
            controller.interrupt_btw(btw_id, turn_id);
        }
        KeyAction::CloseBtw => {
            controller.close_btw(chat);
        }
        KeyAction::Copy(text) => {
            chat.view
                .show_copy_result(copy_text(clipboard, text).is_ok());
        }
        KeyAction::PasteClipboard {
            allow_text_fallback,
        } => {
            let mut reader = SystemClipboard(clipboard);
            handle_clipboard_paste_with(
                &mut reader,
                chat,
                &controller.client.cwd(),
                allow_text_fallback,
            );
        }
        KeyAction::NewSession => {
            controller.new_session(chat);
        }
        KeyAction::Compact(focus) => {
            if let Some(rx) = controller.start_compact(chat, focus) {
                spawn_compact_forwarder(async_tx, rx);
            }
        }
        KeyAction::OpenSessions => {
            controller.open_sessions(chat);
        }
        KeyAction::ResumeSession(id) => {
            controller.resume_session(chat, &id);
        }
        KeyAction::ArchiveSession(id) => {
            controller.archive_session(chat, &id);
        }
        KeyAction::DeleteSession(id) => {
            controller.delete_session(chat, &id);
        }
        KeyAction::OpenArchive => {
            controller.open_archive(chat);
        }
        KeyAction::RestoreSession(id) => {
            controller.restore_session(chat, &id);
        }
        KeyAction::RestoreAndOpenSession(id) => {
            controller.restore_and_open_session(chat, &id);
        }
        KeyAction::DeleteArchivedSession(id) => {
            controller.delete_archived_session(chat, &id);
        }
        KeyAction::OpenFork => controller.open_fork(chat),
        KeyAction::ApplyFork { message_index } => controller.apply_fork(chat, message_index),
        KeyAction::OpenRewind => {
            controller.open_rewind(chat);
        }
        KeyAction::ApplyRewind {
            checkpoint_id,
            mode,
        } => {
            controller.apply_rewind(chat, &checkpoint_id, mode);
        }
        KeyAction::OpenSkills => {
            controller.open_skills(chat);
        }
        KeyAction::ApplySkills(entries) => {
            controller.apply_skills(chat, &entries);
        }
        KeyAction::OpenModels => {
            if controller.open_models(chat) {
                spawn_sync(async_tx, controller.client.clone(), None);
            }
        }
        KeyAction::OpenProvider => {
            if controller.open_provider(chat) {
                spawn_sync(async_tx, controller.client.clone(), None);
            }
        }
        KeyAction::ResetModel(role) => {
            controller.apply_provider_selection(chat, controller.client.reset_model_role(role));
        }
        KeyAction::SetSubagentModel {
            provider_id,
            model_id,
            allowed,
        } => {
            let result = controller
                .client
                .set_subagent_model(&provider_id, &model_id, allowed);
            controller.apply_provider_selection(chat, result);
        }
        KeyAction::SelectModel {
            role,
            spec,
            reasoning_effort,
        } => {
            controller.select_model(chat, role, &spec, reasoning_effort);
        }
        KeyAction::SaveProvider { draft, open_models } => {
            controller.save_provider(chat, draft, open_models);
        }
        KeyAction::SaveModelDetail {
            provider_id,
            original_model_id,
            model_id,
            detail,
        } => {
            controller.save_model_detail(
                chat,
                &provider_id,
                original_model_id.as_deref(),
                &model_id,
                *detail,
            );
        }
        KeyAction::SyncProviderModels(provider_id) => {
            chat.set_models_notice(format!("· Syncing {provider_id}…"));
            spawn_sync(async_tx, controller.client.clone(), Some(provider_id));
        }
        KeyAction::RefreshCatalog => {
            chat.set_models_notice("· Syncing models.dev…");
            spawn_sync(async_tx, controller.client.clone(), None);
        }
    }
    false
}

fn spawn_sync(
    tx: &mpsc::UnboundedSender<AsyncModelEvent>,
    client: Client,
    provider: Option<String>,
) {
    let tx = tx.clone();
    tokio::spawn(async move {
        let result = match &provider {
            Some(id) => client.sync_provider(id).await,
            None => client.refresh_catalog().await,
        };
        let _ = tx.send(AsyncModelEvent::Synced { provider, result });
    });
}

fn spawn_compact_forwarder(
    tx: &mpsc::UnboundedSender<AsyncModelEvent>,
    rx: oneshot::Receiver<Result<CompactionOutcome, CompactError>>,
) {
    let tx = tx.clone();
    tokio::spawn(async move {
        if let Ok(result) = rx.await {
            let _ = tx.send(AsyncModelEvent::Compacted(result));
        }
    });
}

fn copy_text(clipboard: &mut Option<Clipboard>, text: String) -> Result<(), arboard::Error> {
    match clipboard {
        Some(clipboard) => clipboard.set_text(text),
        slot => slot.insert(Clipboard::new()?).set_text(text),
    }
}

pub(super) trait ClipboardReader {
    fn file_list(&mut self) -> Result<Vec<PathBuf>, String>;
    fn image(&mut self) -> Result<(u32, u32, Vec<u8>), String>;
    fn text(&mut self) -> Result<String, String>;
}

struct SystemClipboard<'a>(&'a mut Option<Clipboard>);

impl SystemClipboard<'_> {
    fn get_or_init(&mut self) -> Result<&mut Clipboard, String> {
        match &mut *self.0 {
            Some(cb) => Ok(cb),
            slot => Clipboard::new()
                .map(|cb| slot.insert(cb))
                .map_err(|e| e.to_string()),
        }
    }
}

impl ClipboardReader for SystemClipboard<'_> {
    fn file_list(&mut self) -> Result<Vec<PathBuf>, String> {
        self.get_or_init()?
            .get()
            .file_list()
            .map_err(|e| e.to_string())
    }

    fn image(&mut self) -> Result<(u32, u32, Vec<u8>), String> {
        let img = self.get_or_init()?.get_image().map_err(|e| e.to_string())?;
        Ok((
            u32::try_from(img.width).unwrap_or(0),
            u32::try_from(img.height).unwrap_or(0),
            img.bytes.into_owned(),
        ))
    }

    fn text(&mut self) -> Result<String, String> {
        self.get_or_init()?.get_text().map_err(|e| e.to_string())
    }
}

pub(super) fn handle_clipboard_paste_with(
    reader: &mut impl ClipboardReader,
    chat: &mut Chat,
    cwd: &std::path::Path,
    allow_text_fallback: bool,
) {
    if let Some(form) = &mut chat.view.ask_user {
        if let Ok(text) = reader.text() {
            form.paste(&text);
        }
        return;
    }
    if let Ok(paths) = reader.file_list()
        && chat.view.paste_paths(&paths, cwd)
    {
        return;
    }
    if let Ok((width, height, rgba)) = reader.image() {
        match view_image::encode_rgba_image(width, height, rgba) {
            Ok(loaded) => {
                if let Err(error) = chat.view.attach_image_content(loaded.content) {
                    chat.show_error(error);
                }
            }
            Err(error) => chat.show_error(error),
        }
        return;
    }
    if allow_text_fallback
        && let Ok(text) = reader.text()
        && !text.is_empty()
    {
        chat.view.paste(&text);
        return;
    }
    chat.view.show_no_clipboard_image();
}

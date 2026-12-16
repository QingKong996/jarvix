mod composer;
mod motion;
mod runtime;
pub(crate) mod state;
mod theme;
mod transcript;
pub(crate) mod view;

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
use jarvix_core::{
    CompactError, CompactionOutcome, Core, DeliverWakeupError, ImageContent, ReasoningEffort,
    TurnEventKind, UserMessage,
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

pub(crate) use self::runtime::SessionRuntime;
use self::state::{Chat, InputHistory, KeyAction, PromptHistoryStore};
use crate::{
    config::{ConfigPaths, ModelConfig},
    models::{CatalogRefreshJob, ProviderSyncJob, catalog::ModelsCatalog},
    subagent::MainSubagentEvent,
    view_image,
};

enum AsyncModelEvent {
    CatalogRefreshed(Result<ModelsCatalog, String>),
    ProviderSynced {
        provider_id: String,
        result: Result<Vec<(String, ModelConfig)>, String>,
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

pub(crate) async fn run(
    core: &Core,
    model: String,
    reasoning_effort: Option<ReasoningEffort>,
    mut runtime: SessionRuntime,
    initial_images: Vec<ImageContent>,
) -> io::Result<()> {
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
    let options = runtime.session_model_options(&model, reasoning_effort);
    let compaction = runtime.models.compaction_config(&model);
    let label = runtime.models.model_display_name(&model);
    let mut chat = Chat::from_history(model, &runtime.initial_history);
    chat.set_cwd(runtime.cwd.clone());
    runtime.restore_children(&mut chat);
    chat.set_model_label(label);
    chat.set_model_options(options);
    chat.set_compaction_config(compaction);
    chat.set_context_tokens(
        core.estimated_context_tokens(chat.active_model(), &chat.active_model_options()),
    );
    if let Some(path) = ConfigPaths::default_locations().history_file() {
        chat.set_input_history(InputHistory::from_store(PromptHistoryStore::new(path)));
    }
    attach_initial_images(&mut chat, initial_images);
    runtime.sync_chat_skills(&mut chat);

    let result = match enable_terminal(terminal.backend_mut()) {
        Ok(()) => {
            let events = EventStream::new(reader, |_| true);
            event_loop(&mut terminal, events, &mut chat, core, &mut runtime).await
        }
        Err(error) => Err(error),
    };
    runtime.shutdown_subagents();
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
    let mut subagent_events = runtime.take_subagent_events();
    let (async_tx, mut async_rx) = mpsc::unbounded_channel::<AsyncModelEvent>();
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
                        if let Some((prompt, prefill)) = chat.pending_submit(key) {
                            if let Err(error) =
                                runtime.prepare_turn(core, &prompt, prefill.as_deref())
                            {
                                chat.show_error(error);
                                redraw = true;
                                continue;
                            }
                        } else if let Some(prompt) = chat.pending_steer(key)
                            && let Err(error) = runtime.prepare_steer(core, &prompt)
                        {
                            chat.show_error(error);
                            redraw = true;
                            continue;
                        }
                        let action = chat.handle_key(key, core);
                        if execute_key_action(action, chat, core, runtime, &async_tx, &mut clipboard) {
                            return Ok(());
                        }
                        if drain_queued_commands(chat, core, runtime, &async_tx, &mut clipboard) {
                            return Ok(());
                        }
                        if !chat.is_busy() && !chat.view.has_overlay() {
                            flush_subagent_inbox(chat, core, runtime);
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
            Some(model_event) = async_rx.recv() => {
                match model_event {
                    AsyncModelEvent::CatalogRefreshed(result) => {
                        runtime.apply_catalog_result(chat, result);
                    }
                    AsyncModelEvent::ProviderSynced {
                        provider_id,
                        result,
                    } => {
                        runtime.apply_provider_sync_result(chat, &provider_id, result);
                    }
                    AsyncModelEvent::Compacted(result) => {
                        runtime.apply_compact_result(chat, core, result);
                        if drain_queued_commands(chat, core, runtime, &async_tx, &mut clipboard) {
                            return Ok(());
                        }
                        if !chat.is_busy() && !chat.view.has_overlay() {
                            flush_subagent_inbox(chat, core, runtime);
                        }
                    }
                }
                redraw = true;
            }
            Some(sub_event) = async {
                match subagent_events.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => pending().await,
                }
            } => {
                let mut wakeup = matches!(sub_event, MainSubagentEvent::Wakeup);
                if let Some(rx) = subagent_events.as_mut() {
                    while let Ok(next) = rx.try_recv() {
                        wakeup |= matches!(next, MainSubagentEvent::Wakeup);
                    }
                }
                runtime.sync_subagents(chat);
                if wakeup {
                    flush_subagent_inbox(chat, core, runtime);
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
                                | TurnEventKind::StepCompleted { .. }
                                | TurnEventKind::Exited(_)
                        ) {
                            runtime.sync_chat_skills(chat);
                        }
                        if matches!(kind, TurnEventKind::ToolCallFinished { .. } | TurnEventKind::Exited(_)) {
                            runtime.sync_subagents(chat);
                        }
                        if matches!(kind, TurnEventKind::Exited(_)) {
                            if drain_queued_commands(chat, core, runtime, &async_tx, &mut clipboard) {
                                return Ok(());
                            }
                            if !chat.is_busy() && !chat.view.has_overlay() {
                                flush_subagent_inbox(chat, core, runtime);
                            }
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

fn drain_queued_commands(
    chat: &mut Chat,
    core: &Core,
    runtime: &mut SessionRuntime,
    async_tx: &mpsc::UnboundedSender<AsyncModelEvent>,
    clipboard: &mut Option<Clipboard>,
) -> bool {
    while let Some(action) = chat.pop_queued_command() {
        if execute_key_action(action, chat, core, runtime, async_tx, clipboard) {
            return true;
        }
    }
    false
}

fn execute_key_action(
    action: KeyAction,
    chat: &mut Chat,
    core: &Core,
    runtime: &mut SessionRuntime,
    async_tx: &mpsc::UnboundedSender<AsyncModelEvent>,
    clipboard: &mut Option<Clipboard>,
) -> bool {
    match action {
        KeyAction::Continue => {}
        KeyAction::Quit => {
            runtime.shutdown_subagents();
            return true;
        }
        KeyAction::InterruptSubagents => {
            runtime.interrupt_subagents();
            runtime.sync_subagents(chat);
        }
        KeyAction::SendToSubagent(id) => runtime.send_to_subagent(chat, &id),
        KeyAction::ToggleSubagentsSidebar => {
            chat.view.subagents.toggle();
        }
        KeyAction::Copy(text) => {
            chat.view
                .show_copy_result(copy_text(clipboard, text).is_ok());
        }
        KeyAction::PasteClipboard {
            allow_text_fallback,
        } => {
            let mut reader = SystemClipboard(clipboard);
            handle_clipboard_paste_with(&mut reader, chat, &runtime.cwd, allow_text_fallback);
        }
        KeyAction::NewSession => {
            runtime.new_session(chat, core);
        }
        KeyAction::Compact(focus) => {
            if let Some(rx) = runtime.start_compact(chat, core, focus) {
                spawn_compact_forwarder(async_tx, rx);
            }
        }
        KeyAction::OpenSessions => {
            runtime.open_sessions(chat);
        }
        KeyAction::ResumeSession(id) => {
            runtime.resume_session(chat, core, &id);
        }
        KeyAction::ArchiveSession(id) => {
            runtime.archive_session(chat, core, &id);
        }
        KeyAction::DeleteSession(id) => {
            runtime.delete_session(chat, core, &id);
        }
        KeyAction::OpenArchive => {
            runtime.open_archive(chat);
        }
        KeyAction::RestoreSession(id) => {
            runtime.restore_session(chat, &id);
        }
        KeyAction::RestoreAndOpenSession(id) => {
            runtime.restore_and_open_session(chat, core, &id);
        }
        KeyAction::DeleteArchivedSession(id) => {
            runtime.delete_archived_session(chat, &id);
        }
        KeyAction::OpenRewind => {
            runtime.open_rewind(chat);
        }
        KeyAction::ApplyRewind {
            checkpoint_id,
            mode,
        } => {
            runtime.apply_rewind(chat, core, &checkpoint_id, mode);
        }
        KeyAction::OpenSkills => {
            runtime.open_skills(chat);
        }
        KeyAction::ApplySkills(entries) => {
            runtime.apply_skills(chat, core, &entries);
        }
        KeyAction::OpenModels => {
            if let Some(job) = runtime.open_models(chat) {
                spawn_catalog_refresh(async_tx, job);
            }
        }
        KeyAction::OpenProvider => {
            if let Some(job) = runtime.open_provider(chat) {
                spawn_catalog_refresh(async_tx, job);
            }
        }
        KeyAction::SelectModel {
            spec,
            reasoning_effort,
        } => {
            runtime.select_model(chat, &spec, reasoning_effort);
        }
        KeyAction::SaveProvider { draft } => {
            runtime.save_provider(chat, draft);
        }
        KeyAction::OpenProviderModels { draft, save_first } => {
            runtime.open_provider_models(chat, draft, save_first);
        }
        KeyAction::SaveModelDetail {
            provider_id,
            original_model_id,
            model_id,
            detail,
        } => {
            runtime.save_model_detail(
                chat,
                &provider_id,
                original_model_id.as_deref(),
                &model_id,
                *detail,
            );
        }
        KeyAction::SyncProviderModels(provider_id) => {
            if let Some(job) = runtime.start_provider_sync(chat, &provider_id) {
                spawn_provider_sync(async_tx, job);
            }
        }
        KeyAction::RefreshCatalog => {
            let job = runtime.start_catalog_refresh(chat);
            spawn_catalog_refresh(async_tx, job);
        }
    }
    false
}

fn flush_subagent_inbox(chat: &mut Chat, core: &Core, runtime: &mut SessionRuntime) -> bool {
    let items = runtime.take_subagent_inbox();
    if items.is_empty() {
        return false;
    }
    let body = items
        .iter()
        .map(|item| item.body.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    if chat.is_running() {
        match core.deliver_wakeup(UserMessage::text(body)) {
            Ok(()) => true,
            Err(DeliverWakeupError::TurnClosing | DeliverWakeupError::NotRunning) => {
                runtime.requeue_subagent_inbox(items);
                false
            }
            Err(_) => false,
        }
    } else if !chat.is_busy() {
        runtime.prepare_wakeup(core);
        if chat.start_wakeup_turn(core, body) {
            true
        } else {
            runtime.requeue_subagent_inbox(items);
            false
        }
    } else {
        runtime.requeue_subagent_inbox(items);
        false
    }
}

fn spawn_catalog_refresh(tx: &mpsc::UnboundedSender<AsyncModelEvent>, job: CatalogRefreshJob) {
    let tx = tx.clone();
    tokio::spawn(async move {
        let _ = tx.send(AsyncModelEvent::CatalogRefreshed(job.run().await));
    });
}

fn spawn_provider_sync(tx: &mpsc::UnboundedSender<AsyncModelEvent>, job: ProviderSyncJob) {
    let tx = tx.clone();
    let provider_id = job.provider_id().to_owned();
    tokio::spawn(async move {
        let result = job.run().await.map(|(_, models)| models);
        let _ = tx.send(AsyncModelEvent::ProviderSynced {
            provider_id,
            result,
        });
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

pub(super) fn attach_initial_images(chat: &mut Chat, initial_images: Vec<ImageContent>) {
    for image in initial_images {
        if let Err(error) = chat.view.attach_image_content(image) {
            chat.show_error(error);
            break;
        }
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
    if let Ok(paths) = reader.file_list() {
        let image_paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| view_image::has_image_extension(path) && path.is_file())
            .collect();
        if !image_paths.is_empty() {
            chat.view.attach_image_paths(cwd, &image_paths);
            return;
        }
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

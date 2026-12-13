mod composer;
mod motion;
mod runtime;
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
    sync::{Arc, Mutex},
    time::Duration,
};

use arboard::Clipboard;
use futures_util::StreamExt;
use jarvix_core::{
    CompactError, CompactRequest, CompactionOutcome, Core, Message, ReasoningEffort, TurnEventKind,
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
use tracing::warn;

use self::state::{Chat, KeyAction, RewindMode};
use crate::{
    agents::AgentsTracker,
    checkpoint::CheckpointManager,
    config::ModelConfig,
    models::{
        CatalogRefreshJob, ModelManager, ProviderDraft, ProviderSyncJob, catalog::ModelsCatalog,
    },
    session::{Session, SessionStore},
    skills::{SkillEntry, SkillsTracker},
};

pub(crate) struct SessionRuntime {
    pub(crate) store: SessionStore,
    pub(crate) cwd: PathBuf,
    pub(crate) session: Session,
    pub(crate) agents: AgentsTracker,
    pub(crate) skills: SkillsTracker,
    pub(crate) models: ModelManager,
    pub(crate) checkpoints: Arc<Mutex<CheckpointManager>>,
    pub(crate) initial_history: Vec<Message>,
    active_turn_seq: Option<u64>,
}

enum AsyncModelEvent {
    CatalogRefreshed(Result<ModelsCatalog, String>),
    ProviderSynced {
        provider_id: String,
        result: Result<Vec<(String, ModelConfig)>, String>,
    },
    Compacted(Result<CompactionOutcome, CompactError>),
}

impl SessionRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        store: SessionStore,
        cwd: PathBuf,
        session: Session,
        agents: AgentsTracker,
        skills: SkillsTracker,
        models: ModelManager,
        checkpoints: Arc<Mutex<CheckpointManager>>,
        initial_history: Vec<Message>,
    ) -> Self {
        runtime::sync_last_tree_hash(&session, &checkpoints, false);
        Self {
            store,
            cwd,
            session,
            agents,
            skills,
            models,
            checkpoints,
            initial_history,
            active_turn_seq: None,
        }
    }

    pub(crate) fn prepare_turn(&mut self, core: &Core, prompt: &str) -> Result<(), String> {
        self.agents.sync_changes(core);
        self.skills.sync_changes(core);
        self.skills.inject_prompt_invocations(core, prompt)?;
        self.sync(core);
        let turn_seq = {
            let mut guard = self
                .checkpoints
                .lock()
                .expect("checkpoint manager lock poisoned");
            runtime::capture_turn_checkpoint(&mut self.session, &mut guard, core, prompt)
        };
        self.active_turn_seq = Some(turn_seq);
        Ok(())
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
            TurnEventKind::StepCompleted {
                summary,
                history_len,
                snapshot,
            } => {
                if let Some(turn_seq) = self.active_turn_seq {
                    runtime::record_step_checkpoint(
                        &mut self.session,
                        core,
                        turn_seq,
                        summary,
                        *history_len,
                        snapshot.as_deref(),
                    );
                }
            }
            TurnEventKind::Compacted(outcome) => self.session.mark_compacted(outcome.kind),
            TurnEventKind::Exited(reason) => {
                self.sync(core);
                if let Some(turn_seq) = self.active_turn_seq.take() {
                    runtime::finish_turn_checkpoint(
                        &self.session,
                        &self.checkpoints,
                        turn_seq,
                        reason,
                    );
                }
            }
            _ => {}
        }
    }

    pub(crate) fn open_rewind(&mut self, chat: &mut Chat, core: &Core) {
        self.sync(core);
        let entries = {
            let guard = self
                .checkpoints
                .lock()
                .expect("checkpoint manager lock poisoned");
            runtime::build_rewind_entries(&self.session, &guard)
        };
        chat.open_rewind(entries);
    }

    pub(crate) fn apply_rewind(
        &mut self,
        chat: &mut Chat,
        core: &Core,
        checkpoint_id: &str,
        mode: RewindMode,
    ) {
        self.sync(core);
        let mut guard = self
            .checkpoints
            .lock()
            .expect("checkpoint manager lock poisoned");
        runtime::execute_rewind(
            &self.cwd,
            &mut self.session,
            &mut guard,
            &mut self.agents,
            &mut self.skills,
            chat,
            core,
            checkpoint_id,
            mode,
        );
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

    pub(crate) fn open_models(&self, chat: &mut Chat) -> Option<CatalogRefreshJob> {
        let snapshot = self.models.snapshot(chat.active_model());
        let stale = snapshot.catalog_stale;
        chat.open_models(snapshot);
        if stale {
            chat.set_models_notice("· Syncing models.dev…");
            Some(self.models.prepare_catalog_refresh())
        } else {
            None
        }
    }

    pub(crate) fn open_provider(&self, chat: &mut Chat) -> Option<CatalogRefreshJob> {
        let snapshot = self.models.snapshot(chat.active_model());
        let stale = snapshot.catalog_stale;
        chat.open_provider(snapshot);
        if stale {
            chat.set_models_notice("· Syncing models.dev…");
            Some(self.models.prepare_catalog_refresh())
        } else {
            None
        }
    }

    pub(crate) fn select_model(
        &mut self,
        chat: &mut Chat,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) {
        if let Err(error) = self.models.select_model(spec, effort) {
            chat.show_error(error);
            return;
        }
        let options = self.models.model_options(spec, effort);
        chat.set_model_config(spec.to_owned(), options);
        chat.set_model_label(self.models.model_display_name(spec));
        chat.set_compaction_config(self.models.compaction_config(spec));
    }

    pub(crate) fn start_compact(
        &mut self,
        chat: &mut Chat,
        core: &Core,
        focus: Option<String>,
    ) -> Option<oneshot::Receiver<Result<CompactionOutcome, CompactError>>> {
        let mut preserved_systems = self.agents.snapshot_messages();
        preserved_systems.extend(self.skills.snapshot_messages());
        let request = CompactRequest {
            model: chat.active_model().to_owned(),
            options: chat.active_model_options(),
            config: chat.active_compaction_config(),
            focus,
            preserved_systems,
        };
        match core.spawn_compact(request) {
            Ok(rx) => {
                chat.begin_compaction();
                Some(rx)
            }
            Err(error) => {
                chat.show_error(error.to_string());
                None
            }
        }
    }

    pub(crate) fn apply_compact_result(
        &mut self,
        chat: &mut Chat,
        core: &Core,
        result: Result<CompactionOutcome, CompactError>,
    ) {
        match result {
            Ok(outcome) => {
                let history = core.history();
                if let Err(error) = self.session.record_compaction(outcome.kind, &history) {
                    warn!("failed to save compaction checkpoint: {error}");
                }
                chat.finish_compaction(outcome);
                chat.set_context_tokens(core.estimated_context_tokens());
            }
            Err(error) => chat.fail_compaction(error.to_string()),
        }
    }

    pub(crate) fn save_provider(&mut self, chat: &mut Chat, draft: ProviderDraft) {
        match self.models.save_provider(draft) {
            Ok(id) => {
                chat.update_models_snapshot(self.models.snapshot(chat.active_model()));
                chat.select_saved_provider(&id);
                chat.set_models_notice(format!("Saved {id}"));
            }
            Err(error) => chat.set_models_notice(error),
        }
    }

    pub(crate) fn open_provider_models(
        &mut self,
        chat: &mut Chat,
        draft: ProviderDraft,
        save_first: bool,
    ) {
        let id = if save_first {
            match self.models.save_provider(draft) {
                Ok(id) => {
                    chat.update_models_snapshot(self.models.snapshot(chat.active_model()));
                    id
                }
                Err(error) => {
                    chat.set_models_notice(error);
                    return;
                }
            }
        } else {
            let trimmed = draft.id.trim().to_ascii_lowercase();
            if trimmed.is_empty() {
                chat.set_models_notice("provider ID cannot be empty");
                return;
            }
            trimmed
        };
        let models = self.models.provider_models(&id);
        chat.open_provider_models(id, models);
    }

    pub(crate) fn save_model_detail(
        &mut self,
        chat: &mut Chat,
        provider_id: &str,
        original_model_id: Option<&str>,
        model_id: &str,
        detail: ModelConfig,
    ) {
        match self
            .models
            .save_model_detail(provider_id, original_model_id, model_id, detail)
        {
            Ok(()) => {
                let spec = format!("{provider_id}::{model_id}");
                let old_spec = original_model_id.map(|old| format!("{provider_id}::{old}"));
                if chat.active_model() == spec || old_spec.as_deref() == Some(chat.active_model()) {
                    let options = self.models.model_options(&spec, chat.active_effort());
                    let label = self.models.model_display_name(&spec);
                    let compaction = self.models.compaction_config(&spec);
                    chat.set_model_config(spec, options);
                    chat.set_model_label(label);
                    chat.set_compaction_config(compaction);
                }
                chat.update_models_snapshot(self.models.snapshot(chat.active_model()));
                let models = self.models.provider_models(provider_id);
                chat.finish_model_detail_save(provider_id, models);
                chat.set_models_notice(format!("Saved {model_id}"));
            }
            Err(error) => chat.set_models_notice(error),
        }
    }

    pub(crate) fn start_provider_sync(
        &self,
        chat: &mut Chat,
        provider_id: &str,
    ) -> Option<ProviderSyncJob> {
        match self.models.prepare_provider_sync(provider_id) {
            Ok(job) => {
                chat.set_models_notice(format!("· Syncing {provider_id}…"));
                Some(job)
            }
            Err(error) => {
                chat.set_models_notice(error);
                None
            }
        }
    }

    pub(crate) fn start_catalog_refresh(&self, chat: &mut Chat) -> CatalogRefreshJob {
        chat.set_models_notice("· Syncing models.dev…");
        self.models.prepare_catalog_refresh()
    }

    pub(crate) fn apply_catalog_result(
        &mut self,
        chat: &mut Chat,
        result: Result<ModelsCatalog, String>,
    ) {
        match result {
            Ok(catalog) => {
                let count = catalog.providers.len();
                self.models.apply_refreshed_catalog(catalog);
                chat.set_model_label(self.models.model_display_name(chat.active_model()));
                chat.set_compaction_config(self.models.compaction_config(chat.active_model()));
                chat.update_models_snapshot(self.models.snapshot(chat.active_model()));
                chat.set_models_notice(format!("Loaded {count} providers"));
            }
            Err(error) => chat.set_models_notice(error),
        }
    }

    pub(crate) fn apply_provider_sync_result(
        &mut self,
        chat: &mut Chat,
        provider_id: &str,
        result: Result<Vec<(String, ModelConfig)>, String>,
    ) {
        match result {
            Ok(fetched) => match self
                .models
                .apply_fetched_provider_models(provider_id, fetched)
            {
                Ok(count) => {
                    chat.set_model_label(self.models.model_display_name(chat.active_model()));
                    chat.set_compaction_config(self.models.compaction_config(chat.active_model()));
                    chat.update_models_snapshot(self.models.snapshot(chat.active_model()));
                    if chat.active_provider_models_id() == Some(provider_id) {
                        let models = self.models.provider_models(provider_id);
                        chat.update_provider_models(provider_id, models);
                    }
                    chat.set_models_notice(format!("Synced {count} models from {provider_id}"));
                }
                Err(error) => chat.set_models_notice(error),
            },
            Err(error) => chat.set_models_notice(error),
        }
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
                    let options = self.models.model_options(&model, chat.active_effort());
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
                    self.active_turn_seq = None;
                    runtime::sync_last_tree_hash(&self.session, &self.checkpoints, true);
                    let label = self.models.model_display_name(&model);
                    let compaction = self.models.compaction_config(&model);
                    chat.load_session(model, &history);
                    chat.set_model_label(label);
                    chat.set_model_options(options);
                    chat.set_compaction_config(compaction);
                    chat.set_context_tokens(core.estimated_context_tokens());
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

pub(crate) async fn run(
    core: &Core,
    model: String,
    reasoning_effort: Option<ReasoningEffort>,
    mut runtime: SessionRuntime,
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
    let options = runtime.models.model_options(&model, reasoning_effort);
    let compaction = runtime.models.compaction_config(&model);
    let label = runtime.models.model_display_name(&model);
    let mut chat = Chat::from_history(model, &runtime.initial_history);
    chat.set_model_label(label);
    chat.set_model_options(options);
    chat.set_compaction_config(compaction);
    chat.set_context_tokens(core.estimated_context_tokens());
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
                            KeyAction::Compact(focus) => {
                                if let Some(rx) = runtime.start_compact(chat, core, focus) {
                                    spawn_compact_forwarder(&async_tx, rx);
                                }
                            }
                            KeyAction::OpenSessions => {
                                runtime.open_sessions(chat, core);
                            }
                            KeyAction::ResumeSession(id) => {
                                runtime.resume_session(chat, core, &id);
                            }
                            KeyAction::OpenRewind => {
                                runtime.open_rewind(chat, core);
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
                                    spawn_catalog_refresh(&async_tx, job);
                                }
                            }
                            KeyAction::OpenProvider => {
                                if let Some(job) = runtime.open_provider(chat) {
                                    spawn_catalog_refresh(&async_tx, job);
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
                                    spawn_provider_sync(&async_tx, job);
                                }
                            }
                            KeyAction::RefreshCatalog => {
                                let job = runtime.start_catalog_refresh(chat);
                                spawn_catalog_refresh(&async_tx, job);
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
                    }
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
                    }
                    Err(RecvError::Lagged(_)) => chat.mark_lagged(),
                    Err(RecvError::Closed) => return Err(io::Error::other("core event stream closed")),
                }
                redraw = true;
            }
        }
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

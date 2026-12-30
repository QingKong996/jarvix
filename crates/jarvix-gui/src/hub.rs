mod action;
mod chat;
mod drafts;
mod input;
mod library;
mod notify;
mod prefs;
mod settings;

pub use action::*;

use crate::state::*;
use jarvix_transport::{
    Client, Directory, Event, IdentifiedEvent, TurnExitReason, TurnId, config::ConfigPaths,
    skills::SkillEntry,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
};

#[cfg(test)]
mod tests;

type Result<T = ()> = std::result::Result<T, String>;

#[derive(Clone)]
pub struct Store {
    actions: Arc<Mutex<ActionQueue>>,
    pub state: watch::Receiver<Arc<State>>,
    notifications: Arc<Mutex<Option<mpsc::UnboundedReceiver<NotificationEffect>>>>,
}

struct ActionQueue {
    tx: mpsc::UnboundedSender<Request>,
    sequence: u64,
}

struct Request {
    sequence: u64,
    action: Action,
    feedback: Feedback,
}

enum Feedback {
    None,
    Tracked,
    Reply(oneshot::Sender<bool>),
}

impl Store {
    pub fn dispatch(&self, action: Action) {
        self.enqueue(action, Feedback::None);
    }

    pub fn dispatch_tracked(&self, action: Action) -> u64 {
        self.enqueue(action, Feedback::Tracked)
    }

    pub fn dispatch_with_result(&self, action: Action) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        self.enqueue(action, Feedback::Reply(tx));
        rx
    }

    fn enqueue(&self, action: Action, feedback: Feedback) -> u64 {
        let mut queue = self.actions.lock().expect("action queue lock poisoned");
        queue.sequence += 1;
        let sequence = queue.sequence;
        if queue
            .tx
            .send(Request {
                sequence,
                action,
                feedback,
            })
            .is_err()
        {
            tracing::warn!("GUI hub has stopped");
            return 0;
        }
        sequence
    }

    pub fn take_notifications(&self) -> Option<mpsc::UnboundedReceiver<NotificationEffect>> {
        self.notifications
            .lock()
            .expect("notifications lock poisoned")
            .take()
    }
}

enum Update {
    Event(IdentifiedEvent),
    Opened(String, Result<Box<(Client, Session)>>),
    Skills {
        id: String,
        request: std::sync::Weak<()>,
        previous: Arc<Vec<SkillEntry>>,
        entries: Vec<SkillEntry>,
    },
    DraftDefaults {
        id: String,
        request: Arc<()>,
        defaults: Box<jarvix_transport::directory::ProjectDefaults>,
    },
    Prepared(drafts::FirstSend, Result<drafts::Prepared>),
    Sent(String, Result<TurnId>, Composer, std::ops::Range<usize>),
    Recover(String),
    Compacted(String, Result<String>),
    Synced(String, Result<usize>),
    Files {
        id: String,
        pane: Pane,
        query: String,
        items: Result<Vec<String>>,
    },
}

fn session_key(client: &Client) -> String {
    scoped_id(client.mode(), &client.session_id())
}

fn scope_event(mode: InteractionMode, mut item: IdentifiedEvent) -> IdentifiedEvent {
    if mode == InteractionMode::Delegation {
        item.session_id = scoped_id(mode, &item.session_id);
        item.project_id = scoped_id(mode, &item.project_id);
        if let Event::SessionTitle { session_id, .. } = &mut item.event {
            *session_id = scoped_id(mode, session_id);
        }
    }
    item
}

struct Live {
    client: Client,
    launches: mpsc::UnboundedSender<chat::Launch>,
    first_draft: Option<String>,
    skill_scan: Arc<()>,
    forward: JoinHandle<()>,
    agents_queued: Arc<AtomicBool>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.forward.abort();
        self.client.interrupt_all();
    }
}

pub struct Hub {
    directory: Directory,
    history: Option<PathBuf>,
    last_prompt: Option<String>,
    prefs: Option<PathBuf>,
    system_locale: Locale,
    clients: HashMap<String, Live>,
    settings_client: Option<Client>,
    loading_session: bool,
    outgoing: mpsc::UnboundedSender<Update>,
    incoming: mpsc::UnboundedReceiver<Update>,
    snapshots: Option<watch::Sender<Arc<State>>>,
    notify: notify::NotifyTracker,
    state: State,
    jobs: tokio::task::JoinSet<()>,
    prediction: Option<jarvix_transport::PendingPrediction>,
    searches: HashMap<(String, Pane), tokio::sync::oneshot::Receiver<()>>,
}

impl Hub {
    pub fn open() -> Result<Self> {
        let mut hub = Self::new(
            Directory::open().map_err(|e| e.to_string())?,
            ConfigPaths::default_locations().history_file(),
        )?;
        if let Err(error) = hub.open_ready() {
            tracing::warn!("Could not auto-open session on startup: {error}");
        }
        Ok(hub)
    }
    fn new(directory: Directory, history: Option<PathBuf>) -> Result<Self> {
        let (outgoing, incoming) = mpsc::unbounded_channel();
        let prefs_file = prefs::prefs_path(history.as_deref());
        let saved_prefs = prefs::read_prefs(prefs_file.as_deref());
        let system_locale = prefs::detect_system_locale();
        let locale = Locale::resolve(saved_prefs.locale, system_locale);
        let mut hub = Self {
            state: State {
                locale_preference: saved_prefs.locale,
                locale,
                theme_preference: saved_prefs.theme,
                desktop_notifications: saved_prefs.desktop_notifications,
                sidebar_widths: saved_prefs.sidebar_widths,
                ..Default::default()
            },
            directory,
            last_prompt: input::last_prompt(history.as_deref()),
            history,
            prefs: prefs_file,
            system_locale,
            clients: HashMap::new(),
            settings_client: None,
            loading_session: false,
            outgoing,
            incoming,
            snapshots: None,
            notify: notify::NotifyTracker::new(),
            jobs: Default::default(),
            prediction: None,
            searches: Default::default(),
        };
        hub.refresh(false)?;
        Ok(hub)
    }
    pub fn start(mut self) -> (Store, JoinHandle<()>) {
        let (actions, rx) = mpsc::unbounded_channel();
        let (tx, state) = watch::channel(Arc::new(self.state.clone()));
        let notifications = Arc::new(Mutex::new(self.notify.take_receiver()));
        let handle = tokio::runtime::Handle::current();
        let job = tokio::task::spawn_blocking(move || handle.block_on(self.run(rx, tx)));
        (
            Store {
                actions: Arc::new(Mutex::new(ActionQueue {
                    tx: actions,
                    sequence: 0,
                })),
                state,
                notifications,
            },
            job,
        )
    }
    fn publish(&self) {
        if let Some(snapshots) = &self.snapshots {
            snapshots.send_replace(Arc::new(self.state.clone()));
        }
    }
    async fn run(
        mut self,
        mut actions: mpsc::UnboundedReceiver<Request>,
        snapshots: watch::Sender<Arc<State>>,
    ) {
        self.snapshots = Some(snapshots);
        let mut focused = self.state.focused.clone();
        self.request_prediction();
        loop {
            let mut feedback = Feedback::None;
            let result = tokio::select! {
                action = actions.recv() => match action {
                    Some(request) => {
                        self.state.action_sequence = request.sequence;
                        feedback = request.feedback;
                        let focus_only = matches!(feedback, Feedback::None)
                            && matches!(request.action, Action::SetWindowFocused(_));
                        let result = self.dispatch(request.action);
                        if focus_only && result.is_ok() {
                            continue;
                        }
                        result
                    }
                    None => break,
                },
                update = self.incoming.recv() => match update {
                    Some(update) => self.update(update),
                    None => break,
                },
                result = async { self.prediction.as_mut().unwrap().await }, if self.prediction.is_some() => {
                    self.prediction = None;
                    if let Some(id) = focused.as_deref()
                        && let Some(session) = self.state.sessions.get_mut(id)
                        && session.can_predict()
                    {
                        session.main.composer.prediction = result.text;
                    }
                    Ok(())
                }
                Some(result) = self.jobs.join_next(), if !self.jobs.is_empty() => {
                    if let Err(e) = result && !e.is_cancelled() {
                        self.state.error = Some(e.to_string());
                        self.publish();
                    }
                    continue;
                }
            };
            let success = result.is_ok();
            if let Err(error) = result {
                self.state.error = Some(error);
            }
            for _ in 0..64 {
                let Ok(update) = self.incoming.try_recv() else {
                    break;
                };
                if let Err(error) = self.update(update) {
                    self.state.error = Some(error);
                }
            }
            if self.state.focused != focused {
                self.clear_prediction(focused.as_deref());
                focused.clone_from(&self.state.focused);
                self.request_prediction();
            } else if !self.state.settings.prompt_prediction
                || !self.state.active().is_some_and(Session::can_predict)
            {
                self.clear_prediction(focused.as_deref());
            }
            self.publish();
            if let Feedback::Reply(reply) = feedback {
                let _ = reply.send(success);
            }
            if self.state.quitting {
                break;
            }
        }
        self.prediction = None;
        self.searches.clear();
        self.jobs.abort_all();
        let shutdown = async {
            let mut starting = self
                .state
                .sessions
                .values()
                .filter(|session| session.starting)
                .count()
                + self
                    .clients
                    .values()
                    .filter(|live| live.first_draft.is_some())
                    .count();
            while starting > 0 {
                if let Some(Update::Sent(id, result, _, _)) = self.incoming.recv().await {
                    if let Ok(turn) = result {
                        self.clients[&id].client.interrupt(turn);
                    }
                    starting -= 1;
                }
            }
            for live in self.clients.values() {
                live.client.interrupt_all();
            }

            while self
                .clients
                .values()
                .any(|live| live.client.active_turn().is_some())
            {
                if self.incoming.recv().await.is_none() {
                    break;
                }
            }
        };
        if tokio::time::timeout(std::time::Duration::from_secs(3), shutdown)
            .await
            .is_err()
        {
            tracing::warn!("Timed out waiting for active sessions to shut down");
        }
    }

    fn subscribe(&mut self, client: Client) {
        let id = session_key(&client);
        let (launches, requests) = mpsc::unbounded_channel();
        let agents_queued = Arc::new(AtomicBool::new(false));
        let forward = tokio::spawn(Self::forward_session(
            id.clone(),
            client.subscribe_identified(),
            requests,
            self.outgoing.clone(),
            Arc::clone(&agents_queued),
        ));
        self.clients.insert(
            id,
            Live {
                client,
                forward,
                agents_queued,
                launches,
                first_draft: None,
                skill_scan: Arc::new(()),
            },
        );
    }
    async fn forward_session(
        source: String,
        mut rx: broadcast::Receiver<IdentifiedEvent>,
        mut requests: mpsc::UnboundedReceiver<chat::Launch>,
        tx: mpsc::UnboundedSender<Update>,
        agents_queued: Arc<AtomicBool>,
    ) {
        let mode = id_mode(&source);
        loop {
            let update = tokio::select! {
                Some(launch) = requests.recv() => {
                    let draft = launch.draft.clone();
                    let result = tokio::task::spawn_blocking(move || {
                        launch.client.send_prompt(launch.draft.text, launch.draft.attachments.as_ref().clone())
                    }).await.map_err(|error| error.to_string()).and_then(|result| result);
                    Update::Sent(source.clone(), result, draft, launch.optimistic)
                }
                event = rx.recv() => match event {
                    Ok(item) => {
                        if matches!(item.event, Event::SubagentsChanged)
                            && agents_queued.swap(true, Ordering::Relaxed)
                        {
                            continue;
                        }
                        Update::Event(scope_event(mode, item))
                    }
                    Err(broadcast::error::RecvError::Lagged(count)) => {
                        tracing::warn!(count, session = source, "Recovering missed session events");
                        rx = rx.resubscribe();
                        Update::Recover(source.clone())
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            };
            if tx.send(update).is_err() {
                break;
            }
        }
    }

    fn client(&self, id: &str) -> Result<Client> {
        self.clients
            .get(id)
            .map(|live| live.client.clone())
            .ok_or_else(|| "Session closed".into())
    }
    fn session(&mut self, id: &str) -> Result<&mut Session> {
        self.state
            .session_mut(id)
            .ok_or_else(|| "Session closed".into())
    }
    fn update(&mut self, update: Update) -> Result {
        match update {
            Update::Opened(id, result) => self.finish_open(&id, result)?,
            Update::Skills {
                id,
                request,
                previous,
                entries,
            } => {
                if request.upgrade().is_some()
                    && let Some(session) = self.state.sessions.get_mut(&id)
                    && Arc::ptr_eq(&session.skills, &previous)
                {
                    session.set_skills(Arc::new(entries));
                    if self.state.focused.as_deref() == Some(&id)
                        && matches!(
                            self.state.overlay,
                            Some(Overlay::Settings {
                                tab: SettingsTab::Skills
                            })
                        )
                    {
                        self.state.settings.skills = session.skills.clone();
                    }
                }
            }
            Update::DraftDefaults {
                id,
                request,
                defaults,
            } => {
                self.apply_draft_defaults(&id, &request, *defaults);
            }
            Update::Prepared(first, result) => self.finish_draft(first, result)?,
            Update::Sent(id, result, draft, optimistic) => {
                let live = self.clients.get_mut(&id).ok_or("Session closed")?;
                let first = live.first_draft.take();
                let turn = match result {
                    Ok(turn) => turn,
                    Err(error) => {
                        if first.is_some() {
                            self.clients.remove(&id);
                        }
                        self.session(first.as_deref().unwrap_or(&id))?
                            .rollback(draft, optimistic);
                        return Err(error);
                    }
                };
                if let Some(first) = first {
                    self.promote_draft(&first, &id)?;
                }
                let live = self.clients.get(&id).ok_or("Session closed")?;
                let session = self.state.sessions.get_mut(&id).ok_or("Session closed")?;
                session.starting = false;
                session.main.turn = Some(turn);
                if session.main.stopping {
                    if session.goal.is_some() {
                        live.client.interrupt_goal();
                    } else {
                        session.main.stopping = live.client.interrupt(turn);
                    }
                }
                self.remember(&draft.text);
            }
            Update::Event(item) => {
                let id = item.session_id.clone();
                let agents = matches!(item.event, Event::SubagentsChanged);
                if agents && let Some(live) = self.clients.get(&id) {
                    // Clear before sampling so a change during the refresh schedules another one.
                    live.agents_queued.store(false, Ordering::Relaxed);
                }
                if self
                    .state
                    .sessions
                    .get(&id)
                    .is_none_or(|session| session.project != item.project_id)
                {
                    return Ok(());
                }
                let idle = matches!(item.event, Event::Idle(_));
                let completed = matches!(item.event, Event::Idle(TurnExitReason::Completed));
                let drawer_finished = matches!(&item.event, Event::BtwTurn { event, btw_id }
                    if matches!(event.kind, jarvix_transport::TurnEventKind::Exited(_))
                        && self.state.sessions[&id].drawer.as_ref().is_some_and(|d| d.id == *btw_id));
                if matches!(
                    item.event,
                    Event::Idle(TurnExitReason::Cancelled | TurnExitReason::Failed(_))
                ) {
                    self.session(&id)?.queued.clear();
                }
                self.notify_event(&item);
                if let Event::Turn(turn) = &item.event
                    && matches!(
                        turn.kind,
                        jarvix_transport::TurnEventKind::ToolCallFinished {
                            is_error: false,
                            ..
                        }
                    )
                {
                    self.session(&id)?.whiteboard = self.client(&id)?.whiteboard_snapshot();
                }
                self.state.route(item);
                if agents || idle || drawer_finished {
                    let client = self.client(&id)?;
                    let session = self.session(&id)?;
                    if agents || idle {
                        library::update_agents(session, &client);
                    }
                    if idle {
                        session.set_fork_points(&client.list_fork_points());
                    }
                    if idle || drawer_finished {
                        session.main.tokens = client.context_tokens();
                        self.rebind(&id)?;
                    }
                    self.run_queue(&id)?;
                    if completed && self.state.focused.as_deref() == Some(&id) {
                        self.request_prediction();
                    }
                }
            }
            Update::Recover(id) => {
                if let Ok(client) = self.client(&id) {
                    let s = self.session(&id)?;
                    s.load_history(&client.history_snapshot());
                    s.main.ask = client.pending_ask_user();
                    s.main.turn = client.active_turn();
                    s.main.stopping = false;
                    if s.main.turn.is_none() {
                        s.main.restore_pending_steers();
                    }
                    s.apply_goal(client.goal());
                    s.waiting = false;
                    s.main.tokens = client.context_tokens();
                    s.main.retry = None;
                    if let (Some(drawer), Some(snapshot)) = (&mut s.drawer, client.btw_snapshot()) {
                        drawer.chat.transcript = Transcript::history(&snapshot.messages);
                        drawer.chat.turn = snapshot.active_turn;
                        drawer.chat.stopping = false;
                        drawer.chat.retry = None;
                    }
                    library::update_agents(s, &client);
                    self.run_queue(&id)?;
                }
            }
            Update::Compacted(id, result) => {
                let client = self.client(&id)?;
                let s = self.session(&id)?;
                s.compacting = false;
                match result {
                    Ok(notice) => {
                        s.load_history(&client.history_snapshot());
                        s.main.transcript.notice(notice);
                        s.main.tokens = client.context_tokens();
                        self.rebind(&id)?;
                    }
                    Err(e) => {
                        s.queued.clear();
                        return Err(e);
                    }
                }
                self.run_queue(&id)?;
            }
            Update::Synced(id, result) => {
                if let Some(s) = self.state.sessions.get_mut(&id) {
                    s.syncing = false;
                }
                self.state.settings.syncing = false;
                let count = result?;
                tracing::info!(count, "Updated model catalog");
                self.reload_others(&id)?;
            }
            Update::Files {
                id,
                pane,
                query,
                items,
            } => {
                if let Some(s) = self.state.session_mut(&id)
                    && let Ok(chat) = s.chat_mut(pane)
                    && let Some(menu) = &mut chat.composer.completion
                    && menu.prefix == '@'
                    && menu.query == query
                {
                    menu.searching = false;
                    menu.items = items?;
                }
            }
        }
        Ok(())
    }
    fn change_prefs(&mut self, edit: impl FnOnce(&mut prefs::GuiPrefs)) -> Result {
        let before = prefs::GuiPrefs {
            locale: self.state.locale_preference,
            theme: self.state.theme_preference,
            desktop_notifications: self.state.desktop_notifications,
            sidebar_widths: self.state.sidebar_widths,
        };
        let mut next = before;
        edit(&mut next);
        let apply = |state: &mut State, prefs: prefs::GuiPrefs| {
            state.locale_preference = prefs.locale;
            state.locale = Locale::resolve(prefs.locale, self.system_locale);
            state.theme_preference = prefs.theme;
            state.desktop_notifications = prefs.desktop_notifications;
            state.sidebar_widths = prefs.sidebar_widths;
        };
        apply(&mut self.state, next);
        self.publish();
        if let Some(path) = &self.prefs
            && let Err(error) = prefs::write_prefs(path, &next)
        {
            apply(&mut self.state, before);
            return Err(format!("Cannot save GUI preferences: {error}"));
        }
        Ok(())
    }

    fn resume_visible(&mut self) -> Result {
        self.close_visible_notification();
        if let Some(active) = self.state.focused.clone() {
            self.run_queue(&active)?;
        }
        Ok(())
    }

    fn open_notification(&mut self, id: &str) {
        if self.state.opening.as_deref() == Some(id) {
            return;
        }
        if let Err(error) = self.resume(id) {
            tracing::debug!(
                session = id,
                "Ignoring notification for unavailable session: {error}"
            );
            return;
        }
        self.notify.close(id);
        if let Some(active) = self.state.focused.clone() {
            let _ = self.run_queue(&active);
        }
    }

    fn dispatch(&mut self, action: Action) -> Result {
        match action {
            Action::More(project) => self.more(&project, false)?,
            Action::MoreArchived(project) => self.more(&project, true)?,
            Action::Project(action) => self.project(action)?,
            Action::Open(id) => self.open_session(&id)?,
            Action::New(project) => self.open_draft(&project)?,
            Action::Library {
                project,
                session,
                operation,
            } => self.library(&project, &session, operation)?,
            Action::Session(id, command) => self.command(&id, command)?,
            Action::OpenSettings(tab) => self.open_settings(tab)?,
            Action::GlobalSettings(action) => self.global_settings(action)?,
            Action::CopyText(text) => input::copy_text(text)?,
            Action::Overlay(overlay) => {
                self.state.cancel_open();
                self.state.overlay = overlay;
                if self.state.overlay.is_none() {
                    self.resume_visible()?;
                }
            }
            Action::SetLocale(pref) => self.change_prefs(|p| p.locale = pref)?,
            Action::SetLeftSidebarWidth(width) => {
                self.change_prefs(|p| p.sidebar_widths.left = width.max(SidebarWidths::MIN_LEFT))?;
            }
            Action::SetRightSidebarWidth(width) => {
                self.change_prefs(|p| {
                    p.sidebar_widths.right = width.max(SidebarWidths::MIN_RIGHT)
                })?;
            }
            Action::SetTheme(pref) => self.change_prefs(|p| p.theme = pref)?,
            Action::SetDesktopNotifications(enabled) => {
                self.change_prefs(|p| p.desktop_notifications = enabled)?;
            }
            Action::SetWindowFocused(focused) => {
                self.notify.set_window_focused(focused);
                if focused {
                    self.close_visible_notification();
                }
            }
            Action::OpenNotification(id) => self.open_notification(&id),
            Action::DismissError => self.state.error = None,
            Action::Quit => self.state.quitting = true,
        }
        Ok(())
    }
}

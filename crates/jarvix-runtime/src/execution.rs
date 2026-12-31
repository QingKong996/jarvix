mod goal;
mod title;
pub use goal::GoalSnapshot;

use crate::{
    subagent::{MAIN_AGENT_ID, MainAgentState, MainSubagentEvent, SubagentListItem},
    *,
};
use jarvix_core::{CompactRequest, ConversationSession, Core, TurnRequest};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::oneshot;

#[derive(Clone)]
pub enum Event {
    Turn(TurnEvent),
    BtwTurn {
        btw_id: u64,
        event: TurnEvent,
    },
    Wakeup {
        id: TurnId,
        prompt: String,
    },
    GoalChanged(GoalSnapshot),
    GoalReviewed {
        session_id: String,
        verdict: GoalVerdict,
    },
    SubagentsChanged,
    SessionTitle {
        session_id: String,
        title: Option<String>,
        generating: bool,
    },
    Idle(TurnExitReason),
}

#[derive(Clone)]
pub struct Conversation(Arc<dyn ConversationSession>);

impl From<Arc<Session>> for Conversation {
    fn from(session: Arc<Session>) -> Self {
        Self(session)
    }
}
impl Conversation {
    pub fn messages(&self) -> Vec<Message> {
        self.0.messages()
    }
    pub fn message_snapshot(&self) -> Arc<Vec<Message>> {
        self.0.message_snapshot()
    }
    pub fn child(&self) -> Option<(&str, Option<&str>)> {
        let child = self.0.subagent()?;
        Some((&child.agent_id, child.name.as_deref()))
    }
    pub fn parent_agent_id(&self) -> Option<&str> {
        self.0.subagent().map(|child| child.parent_agent_id())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SteerError {
    #[error("Turn is no longer running")]
    TurnEnded,
    #[error("{0}")]
    Rejected(String),
}

impl From<jarvix_core::SteerTurnError> for SteerError {
    fn from(error: jarvix_core::SteerTurnError) -> Self {
        match error {
            jarvix_core::SteerTurnError::NotRunning => Self::TurnEnded,
            other => Self::Rejected(other.to_string()),
        }
    }
}

#[derive(Clone)]
pub struct IdentifiedEvent {
    pub session_id: String,
    pub project_id: String,
    pub event: Event,
}
pub struct Runtime {
    pub(crate) identity: std::sync::RwLock<(String, String)>,
    pub(crate) core: std::sync::RwLock<Arc<Core>>,
    weak: std::sync::OnceLock<std::sync::Weak<Self>>,
    pub(crate) ask_user: Option<Arc<ask_user::AskUser>>,
    state: Mutex<RuntimeState>,
    output: Option<Box<dyn Fn(IdentifiedEvent) + Send + Sync>>,
}

impl Runtime {
    pub fn new(core: Arc<Core>, mut workspace: RuntimeState) -> Self {
        workspace.restore_btw(&core);
        Self {
            identity: std::sync::RwLock::new((
                workspace.session.id().to_owned(),
                workspace.session.meta().project_id.to_string(),
            )),
            core: std::sync::RwLock::new(core),
            weak: Default::default(),
            ask_user: None,
            state: Mutex::new(workspace),
            output: None,
        }
    }

    pub fn interactive(core: Core, workspace: RuntimeState) -> Self {
        let tool = Arc::new(ask_user::AskUser::default());
        let core = core.with_tools([tool.clone() as Arc<dyn jarvix_core::Tool>]);
        let mut runtime = Self::new(Arc::new(core), workspace);
        runtime.ask_user = Some(tool);
        runtime
    }

    pub(crate) fn core(&self) -> Arc<Core> {
        self.core.read().expect("core lock poisoned").clone()
    }
    pub fn pending_ask_user(&self) -> Option<ask_user::Prompt> {
        self.ask_user.as_ref()?.pending()
    }
    pub fn respond_ask_user(
        &self,
        request_id: u64,
        answers: Option<Vec<ask_user::Answer>>,
    ) -> Result<(), String> {
        self.ask_user
            .as_ref()
            .ok_or("User questions unavailable")?
            .respond(request_id, answers)
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, RuntimeState> {
        self.state.lock().expect("workspace lock poisoned")
    }

    pub fn connect(self, output: impl Fn(Event) + Send + Sync + 'static) -> Arc<Self> {
        self.connect_identified(move |item| output(item.event))
    }
    pub fn connect_identified(
        mut self,
        output: impl Fn(IdentifiedEvent) + Send + Sync + 'static,
    ) -> Arc<Self> {
        self.output = Some(Box::new(output));
        let runtime = Arc::new(self);
        let _ = runtime.weak.set(Arc::downgrade(&runtime));
        runtime.watch_subagents(&mut runtime.state());
        runtime
    }
    pub(crate) fn watch_subagents(&self, state: &mut RuntimeState) {
        let Some(weak) = self.weak.get().cloned() else {
            return;
        };
        let events = state.take_subagent_events();
        let id = state.session.id().to_owned();
        if let Some(mut rx) = events {
            tokio::spawn(async move {
                while let Some(event) = rx.recv().await {
                    let Some(runtime) = weak.upgrade() else { break };
                    let mut state = runtime.state();
                    if state.binding.is_some() && state.session.id() != id {
                        break;
                    }
                    runtime.emit(Event::SubagentsChanged);
                    if matches!(event, MainSubagentEvent::Wakeup) || state.active.is_none() {
                        runtime.flush_inbox(&mut state);
                    }
                }
            });
        }
    }

    fn emit(&self, event: Event) {
        if let Some(output) = &self.output {
            let (session_id, project_id) = self
                .identity
                .read()
                .expect("identity lock poisoned")
                .clone();
            output(IdentifiedEvent {
                session_id,
                project_id,
                event,
            })
        }
    }

    pub fn send_message(
        self: &Arc<Self>,
        prompt: String,
        content: Vec<UserContent>,
        prefill: Option<String>,
    ) -> Result<TurnId, String> {
        let mut state = self.state();
        state.ensure_idle()?;
        self.refresh_binding(&mut state)?;
        let request = state.request(prompt, content);
        request.validate().map_err(|error| error.to_string())?;
        state.prepare_turn(&self.core(), &request.prompt, prefill.as_deref())?;
        let result = self.resume_goal(&state).and_then(|()| {
            if state.needs_title {
                state.session.capture_title_turn();
            }
            self.start(&mut state, request, None)
        });
        if result.is_err() {
            state.session.take_title_turn();
            state.observe_turn_event(
                &self.core(),
                &TurnEventKind::Exited(TurnExitReason::Cancelled),
            );
        }
        result
    }

    pub fn send_prompt(
        self: &Arc<Self>,
        prompt: String,
        images: Vec<ImageContent>,
    ) -> Result<TurnId, String> {
        let content = TurnRequest::new("", &prompt).with_images(images).content;
        self.send_message(prompt.clone(), content, Some(prompt))
    }

    fn start(
        self: &Arc<Self>,
        state: &mut RuntimeState,
        request: TurnRequest,
        wakeup: Option<String>,
    ) -> Result<TurnId, String> {
        let weak = Arc::downgrade(self);
        let id = self
            .core()
            .take_turn_observed(request, move |event| {
                let Some(runtime) = weak.upgrade() else {
                    return;
                };
                if matches!(event.kind, TurnEventKind::Started)
                    && let Some(prompt) = &wakeup
                {
                    runtime.emit(Event::Wakeup {
                        id: event.turn_id,
                        prompt: prompt.clone(),
                    });
                }
                runtime.observe(event);
            })
            .map_err(|e| e.to_string())?;
        state.waiting_for_children = false;
        state.active = Some(id);
        Ok(id)
    }

    fn observe(self: &Arc<Self>, event: TurnEvent) {
        match &event.kind {
            TurnEventKind::ToolCallStarted { .. } | TurnEventKind::ToolCallFinished { .. } => {
                self.state().observe_turn_event(&self.core(), &event.kind);
            }
            TurnEventKind::Exited(reason) => {
                let mut state = self.state();
                if state.active != Some(event.turn_id) {
                    return;
                }
                state.active = None;
                state.observe_turn_event(&self.core(), &event.kind);
                let title_context = state.session.take_title_turn();
                let reason = reason.clone();
                self.emit(Event::Turn(event));
                if reason == TurnExitReason::Completed {
                    if let Some(context) = title_context {
                        state.needs_title = false;
                        let session = state.session.clone();
                        self.start_title(&mut state, &session, context, false);
                    }
                    state.waiting_for_children = true;
                    self.flush_inbox(&mut state);
                } else {
                    if reason == TurnExitReason::Cancelled {
                        self.pause_interrupted_goal(&mut state);
                    }
                    self.emit(Event::Idle(reason));
                }
                return;
            }
            _ => {}
        }
        self.emit(Event::Turn(event));
    }

    fn flush_inbox(self: &Arc<Self>, state: &mut RuntimeState) {
        if state.compacting || self.core().reviewing_turn().is_some() {
            return;
        }
        let result = match state.subagents.clone() {
            Some(manager) => self
                .core()
                .dispatch_inbox(&manager, state.active.is_some(), |body| {
                    let _lease = state.write_lock()?;
                    state.sync_instructions(&self.core());
                    let request = state.request(body.clone(), Vec::new());
                    self.start(state, request, Some(body))?;
                    Ok(())
                }),
            None => Ok(MainAgentState::Idle),
        };
        match result {
            Ok(MainAgentState::Idle) => {
                if state.waiting_for_children {
                    self.review_or_idle(state);
                }
            }
            Err(error) => self.emit(Event::Idle(TurnExitReason::Failed(error))),
            _ => {}
        }
    }

    pub fn steer(&self, id: TurnId, prompt: &str, message: UserMessage) -> Result<(), SteerError> {
        let mut state = self.state();
        if state.active != Some(id) {
            return Err(SteerError::TurnEnded);
        }
        state
            .prepare_steer(&self.core(), prompt)
            .map_err(SteerError::Rejected)?;
        self.core()
            .steer_turn(id, message)
            .map_err(SteerError::from)?;
        self.resume_goal(&state).map_err(SteerError::Rejected)
    }

    pub fn active_turn(&self) -> Option<TurnId> {
        self.state().active.or_else(|| self.core().reviewing_turn())
    }

    pub async fn predict_prompt(&self) -> PromptPrediction {
        let (core, model, options) = {
            let state = self.state();
            let model = state.session.model();
            let options = state.models.model_options(&model, state.effort);
            (self.core(), model, options)
        };
        core.predict_prompt(model, options).await
    }

    pub fn execution_snapshot(&self) -> (Option<TurnId>, bool, Vec<Message>, GoalSnapshot) {
        let state = self.state();
        let goal = self.goal_snapshot(&state);
        (
            state.active.or(goal.reviewing_turn),
            state.compacting,
            self.core().history(),
            goal,
        )
    }

    pub fn interrupt(&self, id: TurnId) -> bool {
        let mut state = self.state();
        if state.active != Some(id) && self.core().reviewing_turn() != Some(id) {
            return false;
        }
        self.interrupt_main(&mut state)
    }
    pub fn interrupt_all(&self) -> bool {
        let mut state = self.state();
        self.cancel_titles(&mut state);
        state.shutdown_subagents();
        state.detach_btw();
        self.interrupt_main(&mut state)
    }

    pub fn btw_snapshot(&self) -> Option<BtwSnapshot> {
        self.state().btw_snapshot()
    }

    pub fn open_btw(&self) -> Result<BtwSnapshot, String> {
        let mut state = self.state();
        state.writable()?;
        state.open_btw(&self.core())
    }

    pub fn send_btw_message(
        self: &Arc<Self>,
        prompt: String,
        content: Vec<UserContent>,
    ) -> Result<TurnId, String> {
        let mut state = self.state();
        state.writable()?;
        let (btw_id, btw_core, btw_session, request) = state.prepare_btw_turn(prompt, content)?;
        let weak = Arc::downgrade(self);
        let id = btw_core
            .take_turn_observed(request, move |mut event| {
                let Some(runtime) = weak.upgrade() else {
                    return;
                };
                let emit = match &event.kind {
                    TurnEventKind::Started => true,
                    TurnEventKind::Exited(_) => {
                        if matches!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed))
                            && let Some(error) = btw_session.persist_error()
                        {
                            event.kind = TurnEventKind::Exited(TurnExitReason::Failed(error));
                        }
                        runtime.state().clear_btw_active_turn(btw_id, event.turn_id)
                    }
                    _ => runtime.state().is_current_btw(btw_id),
                };
                if emit {
                    runtime.emit(Event::BtwTurn { btw_id, event });
                }
            })
            .map_err(|error| error.to_string())?;
        state.set_btw_active_turn(btw_id, id);
        Ok(id)
    }

    pub fn interrupt_btw(&self, btw_id: u64, id: TurnId) -> bool {
        self.state().interrupt_btw(btw_id, id)
    }

    pub fn close_btw(&self) -> Result<(), String> {
        let mut state = self.state();
        state.writable()?;
        state.close_btw()
    }

    pub fn interrupt_subagents(&self) {
        self.state().interrupt_subagents()
    }
    pub fn whiteboard_snapshot(&self) -> Arc<str> {
        let state = self.state();
        if let Some(manager) = &state.subagents {
            return manager.whiteboard().snapshot();
        }
        subagent::session_whiteboard(&state.store, state.session.id()).snapshot()
    }
    pub fn subagents(&self) -> Vec<(SubagentListItem, Conversation)> {
        self.state()
            .subagents
            .as_ref()
            .map(|m| {
                m.conversations(MAIN_AGENT_ID)
                    .into_iter()
                    .map(|(item, session)| (item, Conversation(session)))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub fn send_to_subagent(&self, id: &str, message: UserMessage) -> Result<(), String> {
        let state = self.state();
        let _lease = state.write_lock()?;
        let manager = state.subagents.as_ref().ok_or("Subagents unavailable")?;
        manager.send_user_message(id, message)
    }

    pub fn compact(
        self: &Arc<Self>,
        focus: Option<String>,
    ) -> Result<oneshot::Receiver<Result<CompactionOutcome, CompactError>>, String> {
        let mut state = self.state();
        state.ensure_idle()?;
        self.refresh_binding(&mut state)?;
        state.writable()?;
        if self.core().reviewing_turn().is_some() {
            return Err("Goal review is running".into());
        }
        let mut preserved_systems = state.agents.snapshot_messages();
        preserved_systems.extend(state.skills.snapshot_messages());
        let model = state.session.model();
        let request = CompactRequest {
            options: state.models.model_options(&model, state.effort),
            config: state.models.compaction_config(&model),
            model,
            focus,
            preserved_systems,
        };
        let rx = self
            .core()
            .spawn_compact(request)
            .map_err(|e| e.to_string())?;
        state.compacting = true;
        let runtime = self.clone();
        let (tx, result) = oneshot::channel();
        tokio::spawn(async move {
            let outcome = rx.await;
            let mut state = runtime.state();
            state.compacting = false;
            if let Ok(outcome) = outcome {
                let _ = tx.send(outcome);
            }
            runtime.flush_inbox(&mut state);
        });
        Ok(result)
    }
}

impl RuntimeState {
    pub(crate) fn ensure_idle(&self) -> Result<(), String> {
        if self.active.is_some() || self.compacting {
            return Err("A turn is running".into());
        }
        Ok(())
    }
    fn request(&self, prompt: String, content: Vec<UserContent>) -> TurnRequest {
        let model = self.session.model();
        TurnRequest::new(&model, prompt)
            .with_content(content)
            .with_options(self.models.model_options(&model, self.effort))
            .with_compaction(self.models.compaction_config(&model))
    }
}

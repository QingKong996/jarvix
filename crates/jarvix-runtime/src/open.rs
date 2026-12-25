use crate::{
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    execution::Runtime,
    models::{ModelManager, ModelRole},
    project::ProjectInfo,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
    subagent::{
        SubagentModelContext, WhiteboardLimits, main_agent_system_prompt, open_subagents,
        open_whiteboard, project_tools,
    },
    workspace::RuntimeState,
};
use chrono::Utc;
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, ModelAdapter, ReasoningEffort, ask_user::AskUser};
use jarvix_session::Session;
use std::{
    error::Error,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub enum SessionStart {
    New,
    OneShot,
    Resume(Option<String>),
    Project(String),
}

impl Runtime {
    pub fn open(
        cwd: PathBuf,
        start: SessionStart,
        model: Option<String>,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, Box<dyn Error>> {
        Self::open_store(SessionStore::default_location()?, cwd, start, model, effort)
    }

    pub(crate) fn open_store(
        store: SessionStore,
        cwd: PathBuf,
        start: SessionStart,
        model: Option<String>,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, Box<dyn Error>> {
        let registry = store.registry();
        let interactive = !matches!(start, SessionStart::OneShot);
        let (info, session) = match start {
            SessionStart::Resume(Some(id)) => {
                let session = store.open(&id)?;
                (
                    registry.get(session.meta().project_id.as_str())?,
                    Some(session),
                )
            }
            SessionStart::Resume(None) => {
                let info = registry.resolve(&cwd)?;
                let session = store.open_latest_for_workspace(info.primary())?;
                (info, Some(session))
            }
            SessionStart::Project(id) => (registry.get(&id)?, None),
            _ => (registry.resolve(&cwd)?, None),
        };
        let ask = interactive.then(|| Arc::new(AskUser::default()));
        let (core, state) = bind(store, info, session, model, effort, ask.clone())?;
        let mut runtime = Self::new(core, state);
        runtime.ask_user = ask;
        Ok(runtime)
    }

    pub(crate) fn refresh_binding(&self, state: &mut RuntimeState) -> Result<(), String> {
        let Some(info) = &state.binding else {
            return Ok(());
        };
        let current = state
            .store
            .registry()
            .get(info.project.id.as_str())
            .map_err(|e| e.to_string())?;
        if &current != info
            || state.agents.roots() != current.live_paths()
            || current.read_only_reason().is_some() == state.writer.is_some()
        {
            state.ensure_idle()?;
            let session = match state.store.open(state.session.id()) {
                Ok(s) => s,
                Err(crate::session_store::SessionStoreError::NotFound(_))
                    if state.session.message_count() == 0 =>
                {
                    let mut meta = state.session.meta();
                    meta.model = state.session.model();
                    Session::new(meta, None)
                }
                Err(e) => return Err(e.to_string()),
            };
            return self.activate(state, session);
        }
        Ok(())
    }
    pub(crate) fn activate(
        &self,
        state: &mut RuntimeState,
        session: Session,
    ) -> Result<(), String> {
        if state.binding.is_none() && session.meta().project_id == state.session.meta().project_id {
            state.activate(&self.core(), session)?;
            *self.identity.write().expect("identity lock poisoned") = (
                state.session.id().to_owned(),
                state.session.meta().project_id.to_string(),
            );
            return Ok(());
        }
        let info = state
            .store
            .registry()
            .get(session.meta().project_id.as_str())
            .map_err(|e| e.to_string())?;
        let (core, mut next) = bind(
            state.store.clone(),
            info,
            Some(session),
            None,
            None,
            self.ask_user.clone(),
        )
        .map_err(|e| e.to_string())?;
        next.next_btw_id = state.next_btw_id;
        next.restore_btw(&core);
        state.shutdown_subagents();
        state.detach_btw();
        next.title_runs = std::mem::take(&mut state.title_runs);
        *self.core.write().expect("core lock poisoned") = core;
        *self.identity.write().expect("identity lock poisoned") = (
            next.session.id().to_owned(),
            next.session.meta().project_id.to_string(),
        );
        *state = next;
        self.watch_subagents(state);
        Ok(())
    }
}

fn bind(
    mut store: SessionStore,
    info: ProjectInfo,
    session: Option<Session>,
    model: Option<String>,
    effort: Option<ReasoningEffort>,
    ask: Option<Arc<AskUser>>,
) -> Result<(Arc<Core>, RuntimeState), Box<dyn Error>> {
    let home = store.registry().home;
    let cwd = info.primary().to_owned();
    let readonly = info.read_only_reason().is_some();
    let roots = info.live_paths();
    let models = ModelManager::for_project(&roots, home.clone());
    let reasoning_effort = models.default_reasoning_effort(effort);
    let session = match session {
        Some(session) => session,
        None => {
            if let Some(reason) = info.read_only_reason() {
                return Err(reason.into());
            }
            store.create(&info.project.id, models.default_model(model.as_deref()))
        }
    };
    if let Some(child) = &session.meta().subagent {
        return Err(format!(
            "resume the parent session {} to work with subagent {}",
            child.parent_session_id, child.agent_id
        )
        .into());
    }
    let (session, writer) = if readonly {
        (session, None)
    } else {
        let (session, lease) = store.claim(session)?;
        if let Some(model) = model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            session.switch_model(model)?;
        }
        (session, Some(lease))
    };
    let session = Arc::new(session);
    let model = session.model();
    let history = session.messages();
    let mut agents = AgentsTracker::from_history(
        cwd.clone(),
        AgentsDirs {
            jarvix_home: Some(home.clone()),
            ..AgentsDirs::default_locations()
        },
        &history,
    );
    let mut skills = SkillsTracker::from_history(
        cwd.clone(),
        SkillsDirs {
            jarvix_home: Some(home.clone()),
            ..SkillsDirs::default_locations()
        },
        &history,
    );
    agents.set_roots(roots.clone());
    skills.set_roots(roots.clone());
    let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_project(&info, &home)));
    let adapter: Arc<dyn ModelAdapter> = Arc::new(GenaiAdapter::with_router(models.router())?);
    let mut core = Core::new(adapter.clone()).with_session(session.clone());
    let mut state = RuntimeState::new(
        store,
        cwd,
        session,
        agents,
        skills,
        models,
        checkpoints.clone(),
    );
    state.effort = reasoning_effort;
    state.writer = writer;
    if !readonly {
        let whiteboard = Arc::new(open_whiteboard(
            Some(home.join("whiteboards")),
            state.session.id(),
            WhiteboardLimits::default(),
        ));
        let child = state
            .models
            .resolve_role(ModelRole::Subagent, &model, reasoning_effort);
        let model_ctx = SubagentModelContext {
            options: state.models.model_options(&child.spec, child.effort),
            compaction: state.models.compaction_config(&child.spec),
            model: child.spec,
            agents_prompt: state.agents.current_instructions(),
        };
        let (subagents, rx) = open_subagents(
            adapter,
            &info,
            whiteboard,
            model_ctx,
            state.store.clone(),
            state.session.id(),
        );
        let environment = project_tools(&roots);
        core = core
            .with_system(main_agent_system_prompt(&environment.system_prompt))
            .with_tools(environment.tools)
            .with_tools(subagents.main_tools())
            .with_step_hook(move || {
                checkpoints
                    .lock()
                    .ok()?
                    .capture_active_step_if_changed(Utc::now().timestamp_millis())
            });
        if let Some(ask) = ask {
            core = core.with_tools([ask as Arc<dyn jarvix_core::Tool>]);
        }
        state = state.with_subagents(subagents, rx);
    }
    state.binding = Some(info);
    Ok((Arc::new(core), state))
}

use crate::{
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::PermissionMode,
    execution::Runtime,
    models::{ModelManager, ModelsSnapshot},
    project::ProjectInfo,
    session_store::SessionStore,
    shell::ShellPolicy,
    skills::{SkillEntry, SkillsDirs, SkillsTracker},
    subagent::{
        SubagentModelContext, main_agent_prompt_for_mode, open_subagents_with_policy,
        project_tools, session_whiteboard,
    },
    view_image::VIEW_IMAGE_TOOL,
    workspace::RuntimeState,
};
use chrono::Utc;
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{
    ConversationSession, Core, InteractionMode, Message, ModelAdapter, ReasoningEffort,
    ask_user::AskUser,
};
use jarvix_session::Session;
use std::{
    error::Error,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub enum SessionStart {
    New,
    OneShot,
    Resume(Option<String>),
    Project(String),
}

pub struct ProjectDefaults {
    pub models: ModelsSnapshot,
    pub skills: Vec<SkillEntry>,
    pub roots: Vec<PathBuf>,
    pub permission_mode: PermissionMode,
    pub prompt_prediction: bool,
}

impl ProjectDefaults {
    pub fn load(store: &SessionStore, info: &ProjectInfo) -> Self {
        let home = store.home().to_owned();
        let roots = info.live_paths();
        let models = ModelManager::for_project(&roots, home.clone());
        let skills = project_skills(info, &home, &roots, &[]);
        Self {
            models: models.snapshot(&models.default_model(None)),
            skills: skills.list_entries(),
            roots,
            permission_mode: models.permission_mode(),
            prompt_prediction: models.prompt_prediction_enabled(),
        }
    }
}

fn project_skills(
    info: &ProjectInfo,
    home: &Path,
    roots: &[PathBuf],
    history: &[Message],
) -> SkillsTracker {
    let mut skills = SkillsTracker::from_history(
        info.primary().to_owned(),
        SkillsDirs {
            jarvix_home: Some(home.to_owned()),
            ..SkillsDirs::default_locations()
        },
        history,
    );
    skills.set_roots(roots.to_vec());
    skills
}

enum SessionSource {
    New,
    Saved(String),
    Loaded(Box<Session>),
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

    pub fn open_store(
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
                let meta = store.resume_meta(&id)?;
                (
                    registry.get(meta.project_id.as_str())?,
                    SessionSource::Saved(meta.id),
                )
            }
            SessionStart::Resume(None) => {
                let info = registry.resolve(&cwd)?;
                let id = store.latest_id(info.primary())?;
                (info, SessionSource::Saved(id))
            }
            SessionStart::Project(id) => (registry.get(&id)?, SessionSource::New),
            _ => (registry.resolve(&cwd)?, SessionSource::New),
        };
        let ask = interactive.then(|| Arc::new(AskUser::default()));
        let (core, state) = bind(store, info, session, model, effort, ask.clone())?;
        let mut runtime = Self::new(core, state);
        runtime.ask_user = ask;
        Ok(runtime)
    }

    pub fn open_settings(store: SessionStore) -> Result<Self, Box<dyn Error>> {
        let home = store.home().to_owned();
        let models = ModelManager::for_project(&[], home.clone());
        let project_id = crate::project::ProjectId::try_from("settings".to_owned())?;
        let session = Arc::new(Session::new(
            store.create(&project_id, models.default_model(None)).meta(),
            None,
        ));
        let mut agents = AgentsTracker::from_history(
            home.clone(),
            AgentsDirs {
                jarvix_home: Some(home.clone()),
                ..AgentsDirs::default_locations()
            },
            &[],
        );
        agents.set_roots(Vec::new());
        let mut skills = SkillsTracker::from_history(
            home.clone(),
            SkillsDirs {
                jarvix_home: Some(home.clone()),
                ..SkillsDirs::default_locations()
            },
            &[],
        );
        skills.set_roots(Vec::new());
        let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_workspace(&home)));
        let adapter: Arc<dyn ModelAdapter> = Arc::new(GenaiAdapter::with_router(models.router())?);
        let core = Core::new(adapter).with_session(session.clone());
        let mut state =
            RuntimeState::new(store, home, session, agents, skills, models, checkpoints);
        state.effort = state.models.default_reasoning_effort(None);
        Ok(Self::new(Arc::new(core), state))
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
            self.before_switch(state)?;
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
            self.before_switch(state)?;
            state.activate(&self.core(), session)?;
            *self.identity.write().expect("identity lock poisoned") = (
                state.session.id().to_owned(),
                state.session.meta().project_id.to_string(),
            );
            self.session_goal_changed(state);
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
            SessionSource::Loaded(Box::new(session)),
            None,
            None,
            self.ask_user.clone(),
        )
        .map_err(|e| e.to_string())?;
        self.before_switch(state)?;
        if next.session.id() == state.session.id() {
            next.effort = state.effort;
        }
        next.permission_override = state.permission_override;
        next.sync_agent_models();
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
        self.session_goal_changed(state);
        Ok(())
    }
}

fn bind(
    mut store: SessionStore,
    info: ProjectInfo,
    source: SessionSource,
    model: Option<String>,
    effort: Option<ReasoningEffort>,
    ask: Option<Arc<AskUser>>,
) -> Result<(Arc<Core>, RuntimeState), Box<dyn Error>> {
    let home = store.home().to_owned();
    let cwd = info.primary().to_owned();
    let readonly = info.read_only_reason().is_some();
    let roots = info.live_paths();
    let models = ModelManager::for_project(&roots, home.clone());
    let reasoning_effort = models.default_reasoning_effort(effort);
    let mut writer = None;
    let session = match source {
        SessionSource::Saved(id) => {
            if !readonly {
                writer = Some(store.claim_writer(&id)?);
            }
            let session = store.open(&id)?;
            if session.id() != id || session.meta().project_id != info.project.id {
                return Err(crate::session_store::SessionStoreError::NotFound(id).into());
            }
            session
        }
        SessionSource::Loaded(session) => *session,
        SessionSource::New => {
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
    let session = if readonly || writer.is_some() {
        session
    } else {
        let (session, lease) = store.claim(session)?;
        writer = Some(lease);
        session
    };
    if !readonly && let Some(model) = model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        session.switch_model(model)?;
    }
    let session = Arc::new(session);
    let model = session.model();
    let history = session.message_snapshot();
    let mut agents = AgentsTracker::from_history(
        cwd.clone(),
        AgentsDirs {
            jarvix_home: Some(home.clone()),
            ..AgentsDirs::default_locations()
        },
        &history,
    );
    let skills = project_skills(&info, &home, &roots, &history);
    drop(history);
    agents.set_roots(roots.clone());
    let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_project_in(
        &info,
        &home,
        store.data_home(),
    )));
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
        let whiteboard = Arc::new(session_whiteboard(&state.store, state.session.id()));
        let model_ctx = SubagentModelContext {
            models: state.models.subagent_models(&model),
            agents_prompt: state.agents.current_instructions(),
        };
        let policy = ShellPolicy::new(adapter.clone(), state.shell_review_model());
        let (subagents, rx) = open_subagents_with_policy(
            adapter,
            &info,
            whiteboard,
            model_ctx,
            state.store.clone(),
            state.session.id(),
            Some(policy.clone()),
        );
        let mode = state.store.mode();
        let mut environment = project_tools(&roots, Some(policy.clone()));
        if mode == InteractionMode::Delegation {
            environment
                .tools
                .retain(|tool| tool.definition().name == VIEW_IMAGE_TOOL);
        }
        state.shell_policy = Some(policy);
        core = core
            .with_system(main_agent_prompt_for_mode(&environment.system_prompt, mode))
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

use crate::{
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    execution::Runtime,
    models::{ModelManager, ModelRole},
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
    subagent::{
        SubagentModelContext, WhiteboardLimits, default_whiteboards_dir, main_agent_system_prompt,
        open_subagents, open_whiteboard, workspace_tools,
    },
    workspace::Workspace,
};
use chrono::Utc;
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, ModelAdapter, ReasoningEffort};
use std::{
    error::Error,
    path::PathBuf,
    sync::{Arc, Mutex},
};

pub enum SessionStart {
    New,
    OneShot,
    Resume(Option<String>),
}

impl Runtime {
    pub fn open(
        cwd: PathBuf,
        start: SessionStart,
        model: Option<String>,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, Box<dyn Error>> {
        let store = SessionStore::default_location()?;
        let agents_dirs = AgentsDirs::default_locations();
        let skills_dirs = SkillsDirs::default_locations();
        let models = ModelManager::load(&cwd, ConfigPaths::default_locations());
        let reasoning_effort = models.default_reasoning_effort(effort);

        let interactive = !matches!(start, SessionStart::OneShot);
        let (session, model) = match start {
            SessionStart::New | SessionStart::OneShot => {
                let model = models.default_model(model.as_deref());
                (Arc::new(store.create(&cwd, &model)), model)
            }
            SessionStart::Resume(session_id) => {
                let session = Arc::new(match session_id {
                    Some(id) => store.open(&id)?,
                    None => store.open_latest_for_workspace(&cwd)?,
                });
                if let Some(child) = &session.meta().subagent {
                    return Err(format!(
                        "resume the parent session {} to work with subagent {}",
                        child.parent_session_id, child.agent_id
                    )
                    .into());
                }

                let selected = model
                    .as_deref()
                    .map(str::trim)
                    .filter(|spec| !spec.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| session.model());
                (session, selected)
            }
        };
        let history = session.messages();
        let agents = AgentsTracker::from_history(cwd.clone(), agents_dirs, &history);
        let skills = SkillsTracker::from_history(cwd.clone(), skills_dirs, &history);
        let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_workspace(&cwd)));
        let step_checkpoints = Arc::clone(&checkpoints);
        let adapter: Arc<dyn ModelAdapter> = Arc::new(GenaiAdapter::with_router(models.router())?);
        let whiteboard = Arc::new(open_whiteboard(
            default_whiteboards_dir(),
            session.id(),
            WhiteboardLimits::default(),
        ));
        let child = models.resolve_role(ModelRole::Subagent, &model, reasoning_effort);
        let model_ctx = SubagentModelContext {
            options: models.model_options(&child.spec, child.effort),
            compaction: models.compaction_config(&child.spec),
            model: child.spec,
            agents_prompt: agents.current_instructions(),
        };
        let (subagents, subagent_rx) = open_subagents(
            Arc::clone(&adapter),
            cwd.clone(),
            whiteboard,
            model_ctx,
            store.clone(),
            session.id(),
        );
        session.switch_model(&model)?;
        let environment = workspace_tools(&cwd);
        let core = Core::new(adapter)
            .with_system(main_agent_system_prompt(&environment.system_prompt))
            .with_tools(environment.tools)
            .with_tools(subagents.main_tools())
            .with_step_hook(move || {
                step_checkpoints
                    .lock()
                    .ok()?
                    .capture_active_step_if_changed(Utc::now().timestamp_millis())
            })
            .with_session(Arc::clone(&session));

        let mut workspace =
            Workspace::new(store, cwd, session, agents, skills, models, checkpoints)
                .with_subagents(subagents, subagent_rx);
        workspace.effort = reasoning_effort;
        Ok(if interactive {
            Self::interactive(core, workspace)
        } else {
            Self::new(Arc::new(core), workspace)
        })
    }
}

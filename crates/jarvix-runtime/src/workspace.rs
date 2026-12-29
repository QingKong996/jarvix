pub mod btw;
pub mod fork;
pub mod rewind;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use jarvix_core::{ConversationSession, Core, ReasoningEffort, TurnEventKind, TurnId};
use jarvix_session::Session;
use tokio::sync::mpsc;
use tracing::warn;

use crate::{
    agents::AgentsTracker,
    checkpoint::CheckpointManager,
    config::PermissionMode,
    models::{ModelManager, ModelRole},
    session_store::SessionStore,
    shell::ShellPolicy,
    skills::SkillsTracker,
    subagent::{MainSubagentEvent, SubagentManager},
};

pub struct RuntimeState {
    pub(crate) binding: Option<crate::project::ProjectInfo>,
    pub(crate) writer: Option<Arc<crate::project::FileLock>>,
    pub(crate) store: SessionStore,
    pub(crate) cwd: PathBuf,
    pub session: Arc<Session>,
    pub(crate) agents: AgentsTracker,
    pub(crate) skills: SkillsTracker,
    pub(crate) models: ModelManager,
    pub(crate) permission_override: Option<PermissionMode>,
    pub(crate) shell_policy: Option<ShellPolicy>,
    pub checkpoints: Arc<Mutex<CheckpointManager>>,
    pub(crate) effort: Option<ReasoningEffort>,
    pub(crate) active: Option<TurnId>,
    pub(crate) compacting: bool,
    pub(crate) waiting_for_children: bool,
    pub(crate) needs_title: bool,
    pub(crate) title_runs: std::collections::HashMap<String, (String, tokio::task::JoinHandle<()>)>,
    pub(crate) btw: Option<btw::ActiveBtw>,
    pub(crate) next_btw_id: u64,
    pub(crate) subagents: Option<SubagentManager>,
    subagent_events: Option<mpsc::UnboundedReceiver<MainSubagentEvent>>,
}

impl RuntimeState {
    pub fn new(
        store: SessionStore,
        cwd: PathBuf,
        session: Arc<Session>,
        agents: AgentsTracker,
        skills: SkillsTracker,
        models: ModelManager,
        checkpoints: Arc<Mutex<CheckpointManager>>,
    ) -> Self {
        rewind::sync_last_tree_hash(&session, &checkpoints, false);
        Self {
            binding: None,
            permission_override: None,
            shell_policy: None,
            writer: None,
            effort: None,
            active: None,
            compacting: false,
            waiting_for_children: false,
            needs_title: session.meta().title.is_none() && session.title_context().is_none(),
            title_runs: Default::default(),
            btw: None,
            next_btw_id: 1,
            store,
            cwd,
            session,
            agents,
            skills,
            models,
            checkpoints,
            subagents: None,
            subagent_events: None,
        }
    }

    pub(crate) fn writable(&self) -> Result<(), String> {
        if let Some(info) = &self.binding {
            if let Some(reason) = info.read_only_reason() {
                return Err(reason);
            }
            if self.writer.is_none() {
                return Err("Read-only session. Resume to reload the project".into());
            }
        }
        Ok(())
    }
    pub(crate) fn write_lock(&self) -> Result<Arc<crate::project::FileLock>, String> {
        self.writable()?;
        let registry = self.store.registry();
        let id = self.session.meta().project_id;
        let lock = registry
            .shared_project_lock(id.as_str())
            .map_err(|e| e.to_string())?;
        if let Some(info) = &self.binding
            && registry.get(id.as_str()).map_err(|e| e.to_string())? != *info
        {
            return Err("Project changed. Resume to reload workspaces".into());
        }
        Ok(Arc::new(lock))
    }
    pub fn with_subagents(
        mut self,
        subagents: SubagentManager,
        events: mpsc::UnboundedReceiver<MainSubagentEvent>,
    ) -> Self {
        self.subagents = Some(subagents);
        self.subagent_events = Some(events);
        self
    }

    pub(crate) fn take_subagent_events(
        &mut self,
    ) -> Option<mpsc::UnboundedReceiver<MainSubagentEvent>> {
        self.subagent_events.take()
    }

    pub(crate) fn interrupt_subagents(&self) {
        if let Some(subagents) = &self.subagents {
            subagents.interrupt_running();
        }
    }

    pub(crate) fn shutdown_subagents(&self) {
        if let Some(subagents) = &self.subagents {
            subagents.kill_all();
        }
    }

    fn sync_agents(&mut self, core: &Core) {
        self.agents.sync_changes(core);
        self.sync_subagent_agents_prompt();
    }

    pub(crate) fn sync_instructions(&mut self, core: &Core) {
        self.sync_agents(core);
        self.skills.sync_changes(core);
    }

    pub(crate) fn sync_subagent_agents_prompt(&self) {
        if let Some(subagents) = &self.subagents {
            subagents.update_agents_prompt(self.agents.current_instructions());
        }
    }

    pub(crate) fn utility_model(&self, session: &Session) -> (String, jarvix_core::ModelOptions) {
        let selection = self
            .models
            .resolve_role(ModelRole::Utility, &session.model(), self.effort);
        let mut options = self.models.model_options(&selection.spec, selection.effort);
        options.max_output_tokens = self
            .models
            .compaction_config(&selection.spec)
            .max_output_tokens;
        (selection.spec, options)
    }

    pub(crate) fn permission_mode(&self) -> PermissionMode {
        self.permission_override
            .unwrap_or_else(|| self.models.permission_mode())
    }

    pub(crate) fn shell_review_model(&self) -> Option<(String, jarvix_core::ModelOptions)> {
        (self.permission_mode() == PermissionMode::AutoReview)
            .then(|| self.utility_model(&self.session))
    }

    pub(crate) fn sync_agent_models(&self) {
        if let Some(policy) = &self.shell_policy {
            policy.update(self.shell_review_model());
        }
        if let Some(subagents) = &self.subagents {
            subagents.update_models(self.models.subagent_models(&self.session.model()));
        }
    }

    pub fn prepare_turn(
        &mut self,
        core: &Core,
        prompt: &str,
        prefill: Option<&str>,
    ) -> Result<(), String> {
        let _lease = self.write_lock()?;
        self.prepare_steer(core, prompt)?;
        self.capture_checkpoint(prompt, prefill);
        Ok(())
    }

    pub(crate) fn capture_checkpoint(&self, prompt: &str, prefill: Option<&str>) {
        let mut guard = self
            .checkpoints
            .lock()
            .expect("checkpoint manager lock poisoned");
        rewind::capture_turn_checkpoint(&self.session, &mut guard, prompt, prefill);
    }

    pub fn prepare_steer(&mut self, core: &Core, prompt: &str) -> Result<(), String> {
        self.sync_agents(core);
        self.skills.prepare_prompt(core, prompt)
    }

    pub fn observe_turn_event(&mut self, core: &Core, kind: &TurnEventKind) {
        match kind {
            TurnEventKind::ToolCallStarted {
                name, arguments, ..
            } => {
                self.agents.observe_tool_call(core, name, arguments);
                self.sync_subagent_agents_prompt();
                self.skills.observe_tool_call(core, name, arguments);
            }
            TurnEventKind::ToolCallFinished { .. } => {
                self.sync_instructions(core);
            }
            TurnEventKind::Exited(reason) => {
                if let Some(turn_seq) = self.session.take_active_turn_seq() {
                    rewind::finish_turn_checkpoint(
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

    pub(crate) fn cleanup_deleted_session(&self, session_id: &str) {
        if let Some(subagents) = &self.subagents
            && let Err(error) = subagents.whiteboard().delete_session(session_id)
        {
            warn!("failed to delete whiteboard for {session_id}: {error}");
        }
        if let Ok(guard) = self.checkpoints.lock()
            && let Err(error) = guard.delete_session_refs(session_id)
        {
            warn!("failed to delete checkpoint refs for {session_id}: {error}");
        }
    }

    pub(crate) fn activate(&mut self, core: &Core, session: Session) -> Result<(), String> {
        let session = Arc::new(session);
        core.set_session(session.clone())
            .map_err(|e| e.to_string())?;
        let history = session.message_snapshot();
        self.agents =
            AgentsTracker::from_history(self.cwd.clone(), self.agents.source().clone(), &history);
        self.skills =
            SkillsTracker::from_history(self.cwd.clone(), self.skills.dirs().clone(), &history);
        drop(history);
        self.needs_title = session.meta().title.is_none() && session.title_context().is_none();
        self.session = session;
        self.waiting_for_children = false;
        rewind::sync_last_tree_hash(&self.session, &self.checkpoints, true);
        if let Some(manager) = &self.subagents {
            manager.switch_session(self.session.id());
        }
        self.sync_agent_models();
        self.sync_subagent_agents_prompt();
        self.restore_btw(core);
        Ok(())
    }
}

use crate::{
    config::{ModelConfig, PermissionMode},
    models::{ModelChoice, ModelRole, ModelRoles, ModelsSnapshot, ProviderDraft},
    session_store::{ArchivedSessionSummary, SessionSummary},
    skills::SkillEntry,
    workspace::{fork, rewind},
    *,
};
use std::{path::PathBuf, sync::Arc};

pub struct ModelSettings {
    pub roles: ModelRoles,
    pub spec: String,
    pub label: String,
    pub options: ModelOptions,
    pub compaction: CompactionConfig,
}

impl Runtime {
    pub fn prompt_prediction_enabled(&self) -> bool {
        self.state().models.prompt_prediction_enabled()
    }

    pub fn save_prompt_prediction(&self, enabled: bool) -> Result<(), String> {
        self.state().models.save_prompt_prediction(enabled)
    }

    pub fn permission_mode(&self) -> PermissionMode {
        self.state().permission_mode()
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) {
        let mut state = self.state();
        state.permission_override = Some(mode);
        state.sync_agent_models();
    }

    pub fn save_permission_mode(&self, mode: PermissionMode) -> Result<(), String> {
        let mut state = self.state();
        state.models.save_permission_mode(mode)?;
        state.permission_override = None;
        state.sync_agent_models();
        Ok(())
    }

    pub fn mode(&self) -> InteractionMode {
        self.state().store.mode()
    }
    pub fn project_id(&self) -> String {
        self.state().session.meta().project_id.to_string()
    }
    pub fn read_only_reason(&self) -> Option<String> {
        self.state().writable().err()
    }
    pub fn roots(&self) -> Vec<PathBuf> {
        let state = self.state();
        state
            .binding
            .as_ref()
            .map(|info| info.live_paths())
            .unwrap_or_else(|| state.agents.roots().to_vec())
    }
    pub fn store(&self) -> session_store::SessionStore {
        self.state().store.clone()
    }
    pub fn cwd(&self) -> PathBuf {
        self.state().cwd.clone()
    }
    pub fn session_id(&self) -> String {
        self.state().session.id().to_owned()
    }
    pub fn history(&self) -> Vec<Message> {
        self.core().history()
    }
    pub fn history_snapshot(&self) -> Arc<Vec<Message>> {
        self.core().history_snapshot()
    }
    pub fn children(&self) -> Result<Vec<Conversation>, String> {
        let state = self.state();
        state
            .store
            .children(state.session.id())
            .map(|sessions| {
                sessions
                    .into_iter()
                    .map(|session| Conversation::from(std::sync::Arc::new(session)))
                    .collect()
            })
            .map_err(|e| e.to_string())
    }
    pub fn context_tokens(&self) -> u64 {
        let state = self.state();
        let model = state.session.model_snapshot();
        let options = state.models.model_options(&model, state.effort);
        self.core().estimated_context_tokens(&model, &options)
    }
    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, String> {
        let state = self.state();
        let mut sessions = state
            .store
            .list_project(&state.session.meta().project_id)
            .map_err(|e| e.to_string())?;
        for session in &mut sessions {
            session.title_generating = state.title_runs.contains_key(&session.id);
        }
        Ok(sessions)
    }
    pub fn list_archived_sessions(&self) -> Result<Vec<ArchivedSessionSummary>, String> {
        let state = self.state();
        let mut sessions = state
            .store
            .list_archived_project(&state.session.meta().project_id)
            .map_err(|e| e.to_string())?;
        for session in &mut sessions {
            session.title_generating = state.title_runs.contains_key(&session.id);
        }
        Ok(sessions)
    }
    pub fn list_fork_points(&self) -> Vec<ForkPoint> {
        fork::list_fork_points(&self.history_snapshot())
    }
    pub fn fork_session(&self, message_index: Option<usize>) -> Result<ForkResult, String> {
        let mut state = self.state();
        state.ensure_idle()?;
        state.writable()?;
        fork::execute_fork(&mut state, self, message_index, None)
    }
    pub fn fork_to_project(
        &self,
        project: &str,
        message_index: Option<usize>,
    ) -> Result<ForkResult, String> {
        let mut state = self.state();
        state.ensure_idle()?;
        let target = project.to_owned().try_into()?;
        fork::execute_fork(&mut state, self, message_index, Some(target))
    }
    pub fn new_session(&self) -> Result<(), String> {
        let mut state = self.state();
        state.ensure_idle()?;
        state.writable()?;
        let fresh = state
            .store
            .create(&state.session.meta().project_id, state.session.model());
        self.activate(&mut state, fresh)
    }
    pub fn resume_session(&self, id: &str) -> Result<(), String> {
        self.resume_session_with_reload(id).map(|_| ())
    }
    pub fn resume_session_with_reload(&self, id: &str) -> Result<bool, String> {
        let id = id.trim();
        let mut state = self.state();
        if id == state.session.id() {
            let previous = state.session.clone();
            self.refresh_binding(&mut state)?;
            return Ok(!std::sync::Arc::ptr_eq(&previous, &state.session));
        }
        state.ensure_idle()?;
        let loaded = state.store.open(id).map_err(|e| e.to_string())?;
        if loaded.id() == state.session.id() {
            return Ok(false);
        }
        if loaded.meta().subagent.is_some() {
            return Err("Resume the parent session".into());
        }
        self.activate(&mut state, loaded)?;
        Ok(true)
    }
    pub fn archive_session(&self, id: &str) -> Result<bool, String> {
        self.remove_active(id, true)
    }
    pub fn delete_session(&self, id: &str) -> Result<bool, String> {
        self.remove_active(id, false)
    }
    fn remove_active(&self, id: &str, archive: bool) -> Result<bool, String> {
        let id = id.trim();
        let mut state = self.state();
        state.writable()?;
        let active = id == state.session.id();
        if active {
            state.ensure_idle()?;
            self.before_switch(&mut state)?;
        }
        state.check_target(id)?;
        let (store, _writer) = state.store.writer_for(id).map_err(|e| e.to_string())?;
        let _lease = if !archive {
            Some(state.write_lock()?)
        } else {
            None
        };
        if !archive {
            state
                .store
                .ensure_active_exists(id)
                .map_err(|e| e.to_string())?;
            state.remove_btw_for_session(id)?;
        }
        if archive {
            store.archive(id).map(|_| ())
        } else {
            store.delete_active(id)
        }
        .map_err(|e| e.to_string())?;
        if active {
            let fresh = state
                .store
                .create(&state.session.meta().project_id, state.session.model());
            self.activate(&mut state, fresh)?;
        }
        if !archive {
            self.cancel_title(&mut state, id);
            state.cleanup_deleted_session(id)
        }
        Ok(active)
    }
    pub fn restore_session(&self, id: &str) -> Result<(), String> {
        let state = self.state();
        state.writable()?;
        state.check_target(id.trim())?;
        state.store.restore(id.trim()).map_err(|e| e.to_string())
    }
    pub fn delete_archived_session(&self, id: &str) -> Result<(), String> {
        let id = id.trim();
        let mut state = self.state();
        state.writable()?;
        let _lease = state.write_lock()?;
        state.check_target(id)?;
        let (store, _writer) = state.store.writer_for(id).map_err(|e| e.to_string())?;
        store
            .ensure_archived_exists(id)
            .map_err(|e| e.to_string())?;
        state.remove_btw_for_session(id)?;
        store.delete_archived(id).map_err(|e| e.to_string())?;
        self.cancel_title(&mut state, id);
        state.cleanup_deleted_session(id);
        Ok(())
    }
    pub fn list_checkpoints(&self) -> Vec<RewindEntry> {
        let mut state = self.state();
        let refresh = self.refresh_binding(&mut state);
        let guard = state
            .checkpoints
            .lock()
            .expect("checkpoint manager lock poisoned");
        let lease = refresh
            .and_then(|()| state.ensure_idle())
            .and_then(|()| state.write_lock());
        rewind::build_rewind_entries(&state.session, &guard, lease.is_ok())
    }
    pub fn rewind(&self, id: &str, mode: RewindMode) -> Result<RewindResult, String> {
        let mut state = self.state();
        state.ensure_idle()?;
        self.refresh_binding(&mut state)?;
        let _lease = state.write_lock()?;
        let result = rewind::execute_rewind(&mut state, &self.core(), id, mode);
        state.sync_subagent_agents_prompt();
        if result.is_ok() {
            self.pause_for_rewind(&mut state)?;
        }
        result
    }
    pub fn list_skills(&self) -> Vec<SkillEntry> {
        self.prepare_skill_scan()()
    }
    pub fn prepare_skill_scan(&self) -> impl FnOnce() -> Vec<SkillEntry> + use<> {
        let mut skills = self.state().skills.clone();
        move || {
            skills.reload_preferences();
            skills.list_entries()
        }
    }
    pub fn refresh_skills(&self) -> std::sync::Arc<[SkillEntry]> {
        self.state().skills.refresh_entries()
    }
    pub fn synced_skills(&self) -> Option<std::sync::Arc<[SkillEntry]>> {
        self.state().skills.synced_entries()
    }
    pub fn apply_skills(&self, entries: &[SkillEntry]) -> Result<(), String> {
        let mut state = self.state();
        state.writable()?;
        state.skills.try_apply_entries(&self.core(), entries)
    }
    pub fn model(&self) -> ModelSettings {
        let state = self.state();
        let spec = state.session.model();
        ModelSettings {
            roles: state.models.roles(&spec, state.effort),
            label: state.models.model_display_name(&spec),
            options: state.models.model_options(&spec, state.effort),
            compaction: state.models.compaction_config(&spec),
            spec,
        }
    }
    pub fn list_models(&self) -> ModelsSnapshot {
        let state = self.state();
        state
            .models
            .snapshot_with_effort(&state.session.model(), state.effort)
    }
    pub fn reload_models(&self) -> Result<(), String> {
        let mut state = self.state();
        let roots = if let Some(info) = &state.binding {
            state
                .store
                .registry()
                .get(info.project.id.as_str())
                .map_err(|e| e.to_string())?
                .live_paths()
        } else {
            state.agents.roots().to_vec()
        };
        state.models.reload(&roots);
        state.sync_agent_models();
        Ok(())
    }
    pub fn switch_session_model(
        &self,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        let mut state = self.state();
        state.writable()?;
        let spec = spec.trim();
        if spec.is_empty() {
            return Err("model cannot be empty".into());
        }
        state
            .session
            .switch_model(spec)
            .map_err(|error| error.to_string())?;
        state.effort = effort;
        state.sync_agent_models();
        Ok(())
    }
    pub fn switch_model(&self, spec: &str, effort: Option<ReasoningEffort>) -> Result<(), String> {
        self.switch_model_role(ModelRole::Main, spec, effort)
    }
    pub fn switch_model_role(
        &self,
        role: ModelRole,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        self.state().select_role(role, Some(spec.trim()), effort)
    }
    pub fn reset_model_role(&self, role: ModelRole) -> Result<(), String> {
        self.state().select_role(role, None, None)
    }
    pub fn set_role_effort(
        &self,
        role: ModelRole,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        let mut state = self.state();
        let selection = state
            .models
            .resolve_role(role, &state.session.model(), state.effort);
        state.select_role(role, Some(&selection.spec), effort)
    }
    pub fn save_provider(&self, draft: ProviderDraft) -> Result<String, String> {
        let mut state = self.state();
        state.writable()?;
        let id = state.models.save_provider(draft)?;
        state.sync_agent_models();
        Ok(id)
    }
    pub fn set_subagent_model(
        &self,
        provider: &str,
        model: &str,
        allowed: bool,
    ) -> Result<(), String> {
        let mut state = self.state();
        state.writable()?;
        state.models.set_subagent_model(provider, model, allowed)?;
        state.sync_agent_models();
        Ok(())
    }
    pub fn provider_models(&self, id: &str) -> Vec<ModelChoice> {
        self.state().models.provider_models(id)
    }
    pub fn save_model_detail(
        &self,
        provider: &str,
        original: Option<&str>,
        id: &str,
        detail: ModelConfig,
    ) -> Result<bool, String> {
        let mut state = self.state();
        state.writable()?;
        let provider = provider.trim();
        let spec = format!("{provider}::{}", id.trim());
        let RuntimeState {
            session, models, ..
        } = &mut *state;
        let current = session.model();
        let active = current == spec
            || original.is_some_and(|old| current == format!("{provider}::{}", old.trim()));
        models.save_model_detail_with(provider, original, id, detail, || {
            if active {
                session.switch_model(&spec).map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
        state.sync_agent_models();
        Ok(active)
    }

    pub async fn refresh_catalog(&self) -> Result<usize, String> {
        self.state().writable()?;
        let job = self.state().models.prepare_catalog_refresh();
        let catalog = job.run().await?;
        let count = catalog.providers.len();
        let mut state = self.state();
        state.models.apply_refreshed_catalog(catalog);
        state.sync_agent_models();
        Ok(count)
    }

    pub async fn sync_provider(&self, id: &str) -> Result<usize, String> {
        let (project, job) = {
            let state = self.state();
            state.writable()?;
            (
                state.session.meta().project_id,
                state.models.prepare_provider_sync(id)?,
            )
        };
        let fetched = job.run().await?;
        let mut state = self.state();
        state.writable()?;
        if project != state.session.meta().project_id {
            return Err("Project changed during provider sync".into());
        }
        let count = state.models.apply_fetched_provider_models(fetched)?;
        state.sync_agent_models();
        Ok(count)
    }
}

impl RuntimeState {
    pub(crate) fn check_target(&self, id: &str) -> Result<(), String> {
        if self.binding.is_some() && self.session.id() != id {
            self.store
                .check_project(id, &self.session.meta().project_id)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn select_role(
        &mut self,
        role: ModelRole,
        spec: Option<&str>,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        self.writable()?;
        self.models.select_role_with(role, spec, effort, || {
            if role == ModelRole::Main
                && let Some(spec) = spec
            {
                self.session.switch_model(spec).map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
        if role == ModelRole::Main {
            self.effort = effort;
        }
        self.sync_agent_models();
        Ok(())
    }
}

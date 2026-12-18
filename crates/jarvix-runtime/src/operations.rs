use crate::{
    config::ModelConfig,
    models::{ModelChoice, ModelsSnapshot, ProviderDraft},
    session_store::{ArchivedSessionSummary, SessionSummary},
    skills::SkillEntry,
    workspace::rewind,
    *,
};
use std::path::PathBuf;

pub struct ModelSettings {
    pub spec: String,
    pub label: String,
    pub options: ModelOptions,
    pub compaction: CompactionConfig,
}

impl Runtime {
    pub fn cwd(&self) -> PathBuf {
        self.state().cwd.clone()
    }
    pub fn session_id(&self) -> String {
        self.state().session.id().to_owned()
    }
    pub fn history(&self) -> Vec<Message> {
        self.core.history()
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
        self.core
            .estimated_context_tokens(&state.model, &state.options())
    }
    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, String> {
        let state = self.state();
        state
            .store
            .list_for_workspace(&state.cwd)
            .map_err(|e| e.to_string())
    }
    pub fn list_archived_sessions(&self) -> Result<Vec<ArchivedSessionSummary>, String> {
        let state = self.state();
        state
            .store
            .list_archived_for_workspace(&state.cwd)
            .map_err(|e| e.to_string())
    }
    pub fn new_session(&self) -> Result<(), String> {
        let mut state = self.state();
        state.ensure_idle()?;
        let fresh = state.store.create(&state.cwd, &state.model);
        state.activate(&self.core, fresh)
    }
    pub fn resume_session(&self, id: &str) -> Result<(), String> {
        let mut state = self.state();
        if id == state.session.id() {
            return Ok(());
        }
        state.ensure_idle()?;
        let loaded = state.store.open(id).map_err(|e| e.to_string())?;
        if loaded.meta().subagent.is_some() {
            return Err("Resume the parent session".into());
        }
        state.activate(&self.core, loaded)
    }
    pub fn archive_session(&self, id: &str) -> Result<bool, String> {
        self.remove_active(id, true)
    }
    pub fn delete_session(&self, id: &str) -> Result<bool, String> {
        self.remove_active(id, false)
    }
    fn remove_active(&self, id: &str, archive: bool) -> Result<bool, String> {
        let mut state = self.state();
        let active = id == state.session.id();
        if active {
            state.ensure_idle()?;
        }
        if archive {
            state.store.archive(id).map(|_| ())
        } else {
            state.store.delete_active(id)
        }
        .map_err(|e| e.to_string())?;
        if active {
            let fresh = state.store.create(&state.cwd, &state.model);
            state.activate(&self.core, fresh)?;
        }
        if !archive {
            state.cleanup_deleted_session(id)
        }
        Ok(active)
    }
    pub fn restore_session(&self, id: &str) -> Result<(), String> {
        self.state().store.restore(id).map_err(|e| e.to_string())
    }
    pub fn delete_archived_session(&self, id: &str) -> Result<(), String> {
        let state = self.state();
        state.store.delete_archived(id).map_err(|e| e.to_string())?;
        state.cleanup_deleted_session(id);
        Ok(())
    }
    pub fn list_checkpoints(&self) -> Vec<RewindEntry> {
        let state = self.state();
        let guard = state
            .checkpoints
            .lock()
            .expect("checkpoint manager lock poisoned");
        rewind::build_rewind_entries(&state.session, &guard)
    }
    pub fn rewind(&self, id: &str, mode: RewindMode) -> Result<RewindResult, String> {
        let mut state = self.state();
        state.ensure_idle()?;
        state.shutdown_subagents();
        let Workspace {
            cwd,
            session,
            checkpoints,
            agents,
            skills,
            ..
        } = &mut *state;
        let result = rewind::execute_rewind(
            cwd,
            session,
            &mut checkpoints
                .lock()
                .expect("checkpoint manager lock poisoned"),
            agents,
            skills,
            &self.core,
            id,
            mode,
        );
        state.sync_subagent_agents_prompt();
        result
    }
    pub fn list_skills(&self) -> Vec<SkillEntry> {
        self.state().skills.list_entries()
    }
    pub fn apply_skills(&self, entries: &[SkillEntry]) {
        self.state().skills.apply_entries(&self.core, entries)
    }
    pub fn model(&self) -> ModelSettings {
        let state = self.state();
        ModelSettings {
            spec: state.model.clone(),
            label: state.models.model_display_name(&state.model),
            options: state.options(),
            compaction: state.models.compaction_config(&state.model),
        }
    }
    pub fn list_models(&self) -> ModelsSnapshot {
        let state = self.state();
        state.models.snapshot(&state.model)
    }
    pub fn switch_model(&self, spec: &str, effort: Option<ReasoningEffort>) -> Result<(), String> {
        let mut state = self.state();
        state.models.select_model(spec, effort)?;
        state.model = spec.to_owned();
        state.effort = effort;
        state.sync_subagent_model();
        Ok(())
    }
    pub fn save_provider(&self, draft: ProviderDraft) -> Result<String, String> {
        self.state().models.save_provider(draft)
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
        state
            .models
            .save_model_detail(provider, original, id, detail)?;
        let spec = format!("{provider}::{id}");
        let active = state.model == spec
            || original.is_some_and(|old| state.model == format!("{provider}::{old}"));
        if active {
            state.model = spec;
            state.sync_subagent_model();
        }
        Ok(active)
    }

    pub async fn refresh_catalog(&self) -> Result<usize, String> {
        let job = self.state().models.prepare_catalog_refresh();
        let catalog = job.run().await?;
        let count = catalog.providers.len();
        let mut state = self.state();
        state.models.apply_refreshed_catalog(catalog);
        state.sync_subagent_model();
        Ok(count)
    }

    pub async fn sync_provider(&self, id: &str) -> Result<usize, String> {
        let job = self.state().models.prepare_provider_sync(id)?;
        let (provider, models) = job.run().await?;
        let mut state = self.state();
        let count = state
            .models
            .apply_fetched_provider_models(&provider, models)?;
        state.sync_subagent_model();
        Ok(count)
    }
}

mod rewind;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use jarvix_core::{
    CompactError, CompactRequest, CompactionOutcome, Core, Message, ModelOptions, ReasoningEffort,
    TurnEventKind,
};
use jarvix_session::Session;
use tokio::sync::{mpsc, oneshot};
use tracing::warn;

use super::state::{Chat, RewindMode, short_id};
use crate::{
    agents::AgentsTracker,
    checkpoint::CheckpointManager,
    config::ModelConfig,
    models::{
        CatalogRefreshJob, ModelManager, ProviderDraft, ProviderSyncJob, catalog::ModelsCatalog,
    },
    session_store::SessionStore,
    skills::{SkillEntry, SkillsTracker},
    subagent::{MAIN_AGENT_ID, MainInboxItem, MainSubagentEvent, SubagentManager},
};

pub(crate) struct SessionRuntime {
    pub(crate) store: SessionStore,
    pub(crate) cwd: PathBuf,
    pub(crate) session: Arc<Session>,
    pub(crate) agents: AgentsTracker,
    pub(crate) skills: SkillsTracker,
    pub(crate) models: ModelManager,
    pub(crate) checkpoints: Arc<Mutex<CheckpointManager>>,
    pub(crate) initial_history: Vec<Message>,
    subagents: Option<SubagentManager>,
    subagent_events: Option<mpsc::UnboundedReceiver<MainSubagentEvent>>,
}

impl SessionRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        store: SessionStore,
        cwd: PathBuf,
        session: Arc<Session>,
        agents: AgentsTracker,
        skills: SkillsTracker,
        models: ModelManager,
        checkpoints: Arc<Mutex<CheckpointManager>>,
        initial_history: Vec<Message>,
    ) -> Self {
        rewind::sync_last_tree_hash(&session, &checkpoints, false);
        Self {
            store,
            cwd,
            session,
            agents,
            skills,
            models,
            checkpoints,
            initial_history,
            subagents: None,
            subagent_events: None,
        }
    }

    pub(crate) fn with_subagents(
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

    pub(crate) fn send_to_subagent(&self, chat: &mut Chat, id: &str) {
        let result = self
            .subagents
            .as_ref()
            .ok_or_else(|| "Subagents unavailable".to_owned())
            .and_then(|manager| chat.send_to_subagent(manager, id));
        if let Err(error) = result {
            chat.show_error(error);
        }
    }

    pub(crate) fn sync_subagents(&self, chat: &mut Chat) {
        if let Some(manager) = &self.subagents {
            chat.sync_subagents(manager.conversations(MAIN_AGENT_ID));
        }
    }

    pub(crate) fn restore_children(&self, chat: &mut Chat) {
        match self.store.children(self.session.id()) {
            Ok(children) => chat.view.subagents.restore(children),
            Err(error) => warn!("failed to list child sessions: {error}"),
        }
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

    pub(crate) fn take_subagent_inbox(&self) -> Vec<MainInboxItem> {
        self.subagents
            .as_ref()
            .map_or_else(Vec::new, SubagentManager::take_main_inbox)
    }

    pub(crate) fn requeue_subagent_inbox(&self, items: Vec<MainInboxItem>) {
        if let Some(subagents) = &self.subagents {
            subagents.requeue_main_inbox_front(items);
        }
    }

    pub(crate) fn prepare_wakeup(&mut self, core: &Core) {
        self.agents.sync_changes(core);
        self.sync_subagent_agents_prompt();
        self.skills.sync_changes(core);
    }

    fn sync_subagent_agents_prompt(&self) {
        if let Some(subagents) = &self.subagents {
            subagents.update_agents_prompt(self.agents.current_instructions());
        }
    }

    fn sync_subagent_model(&self, chat: &Chat) {
        if let Some(subagents) = &self.subagents {
            subagents.update_model_context(
                chat.active_model().to_owned(),
                chat.active_model_options(),
                chat.active_compaction_config(),
            );
        }
    }

    pub(crate) fn prepare_turn(
        &mut self,
        core: &Core,
        prompt: &str,
        prefill: Option<&str>,
    ) -> Result<(), String> {
        self.agents.sync_changes(core);
        self.sync_subagent_agents_prompt();
        self.skills.sync_changes(core);
        self.skills.inject_prompt_invocations(core, prompt)?;
        let mut guard = self
            .checkpoints
            .lock()
            .expect("checkpoint manager lock poisoned");
        rewind::capture_turn_checkpoint(&self.session, &mut guard, core, prompt, prefill);
        Ok(())
    }

    pub(crate) fn prepare_steer(&mut self, core: &Core, prompt: &str) -> Result<(), String> {
        self.agents.sync_changes(core);
        self.sync_subagent_agents_prompt();
        self.skills.sync_changes(core);
        self.skills.inject_prompt_invocations(core, prompt)?;
        Ok(())
    }

    pub(crate) fn observe_turn_event(&mut self, core: &Core, kind: &TurnEventKind) {
        match kind {
            TurnEventKind::ToolCallStarted {
                name, arguments, ..
            } => {
                self.agents.observe_tool_call(core, name, arguments);
                self.sync_subagent_agents_prompt();
                self.skills.observe_tool_call(core, name, arguments);
            }
            TurnEventKind::ToolCallFinished { .. } => {
                self.agents.sync_changes(core);
                self.sync_subagent_agents_prompt();
                self.skills.sync_changes(core);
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

    pub(crate) fn open_rewind(&mut self, chat: &mut Chat) {
        let entries = {
            let guard = self
                .checkpoints
                .lock()
                .expect("checkpoint manager lock poisoned");
            rewind::build_rewind_entries(&self.session, &guard)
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
        self.shutdown_subagents();
        self.sync_subagents(chat);
        let mut guard = self
            .checkpoints
            .lock()
            .expect("checkpoint manager lock poisoned");
        rewind::execute_rewind(
            &self.cwd,
            &self.session,
            &mut guard,
            &mut self.agents,
            &mut self.skills,
            chat,
            core,
            checkpoint_id,
            mode,
        );
        self.sync_subagent_agents_prompt();
    }

    pub(crate) fn session_model_options(
        &self,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> ModelOptions {
        self.models.model_options(spec, effort)
    }

    pub(crate) fn new_session(&mut self, chat: &mut Chat, core: &Core) {
        self.reset_active_session(chat, core);
    }

    pub(crate) fn open_sessions(&mut self, chat: &mut Chat) {
        match self.store.list_for_workspace(&self.cwd) {
            Ok(entries) => chat.open_sessions(entries, self.session.id().to_owned()),
            Err(error) => chat.show_error(error.to_string()),
        }
    }

    pub(crate) fn open_archive(&mut self, chat: &mut Chat) {
        match self.store.list_archived_for_workspace(&self.cwd) {
            Ok(entries) => chat.open_archive(entries),
            Err(error) => chat.show_error(error.to_string()),
        }
    }

    pub(crate) fn archive_session(&mut self, chat: &mut Chat, core: &Core, id: &str) {
        let is_active = id == self.session.id();
        if is_active && chat.is_busy() {
            chat.set_sessions_notice("cannot archive active session while a turn is running");
            return;
        }
        if let Err(error) = self.store.archive(id) {
            chat.set_sessions_notice(error.to_string());
            return;
        }
        if is_active {
            self.reset_active_session(chat, core);
        }
        let notice = format!("Archived {}", short_id(id));
        match self.store.list_for_workspace(&self.cwd) {
            Ok(entries) => {
                chat.refresh_sessions(entries, self.session.id().to_owned(), Some(notice))
            }
            Err(error) => chat.set_sessions_notice(error.to_string()),
        }
    }

    pub(crate) fn delete_session(&mut self, chat: &mut Chat, core: &Core, id: &str) {
        let is_active = id == self.session.id();
        if is_active && chat.is_busy() {
            chat.set_sessions_notice("cannot delete active session while a turn is running");
            return;
        }
        if let Err(error) = self.store.delete_active(id) {
            chat.set_sessions_notice(error.to_string());
            return;
        }
        if is_active {
            self.reset_active_session(chat, core);
        }
        self.cleanup_deleted_session(id);
        let notice = format!("Deleted {}", short_id(id));
        match self.store.list_for_workspace(&self.cwd) {
            Ok(entries) => {
                chat.refresh_sessions(entries, self.session.id().to_owned(), Some(notice))
            }
            Err(error) => chat.set_sessions_notice(error.to_string()),
        }
    }

    pub(crate) fn restore_session(&mut self, chat: &mut Chat, id: &str) {
        if let Err(error) = self.store.restore(id) {
            chat.set_archive_notice(error.to_string());
            return;
        }
        let notice = format!("Restored {}", short_id(id));
        match self.store.list_archived_for_workspace(&self.cwd) {
            Ok(entries) => chat.refresh_archive(entries, Some(notice)),
            Err(error) => chat.set_archive_notice(error.to_string()),
        }
    }

    pub(crate) fn restore_and_open_session(&mut self, chat: &mut Chat, core: &Core, id: &str) {
        if chat.is_busy() {
            chat.set_archive_notice("cannot switch sessions while a turn is running");
            return;
        }
        if let Err(error) = self.store.restore(id) {
            chat.set_archive_notice(error.to_string());
            return;
        }
        self.resume_session(chat, core, id);
    }

    pub(crate) fn delete_archived_session(&mut self, chat: &mut Chat, id: &str) {
        if let Err(error) = self.store.delete_archived(id) {
            chat.set_archive_notice(error.to_string());
            return;
        }
        self.cleanup_deleted_session(id);
        let notice = format!("Deleted {}", short_id(id));
        match self.store.list_archived_for_workspace(&self.cwd) {
            Ok(entries) => chat.refresh_archive(entries, Some(notice)),
            Err(error) => chat.set_archive_notice(error.to_string()),
        }
    }

    pub(crate) fn resume_session(&mut self, chat: &mut Chat, core: &Core, id: &str) {
        if id == self.session.id() {
            chat.close_sessions();
            return;
        }
        match self.store.open(id) {
            Ok(loaded) => {
                let loaded = Arc::new(loaded);
                match core.set_session(Arc::clone(&loaded)) {
                    Ok(()) => {
                        let history = loaded.messages();
                        let model = loaded.model().to_owned();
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
                        self.session = loaded;
                        let options = self.session_model_options(&model, chat.active_effort());
                        rewind::sync_last_tree_hash(&self.session, &self.checkpoints, true);
                        let label = self.models.model_display_name(&model);
                        let compaction = self.models.compaction_config(&model);
                        chat.load_session(model, &history);
                        chat.set_model_label(label);
                        chat.set_model_options(options);
                        chat.set_compaction_config(compaction);
                        chat.set_context_tokens(core.estimated_context_tokens(
                            chat.active_model(),
                            &chat.active_model_options(),
                        ));
                        if let Some(subagents) = &self.subagents {
                            subagents.switch_session(self.session.id());
                        }
                        self.sync_subagent_model(chat);
                        self.sync_subagent_agents_prompt();
                        chat.reset_subagents();
                        self.restore_children(chat);
                        self.sync_chat_skills(chat);
                    }
                    Err(error) => chat.show_error(error.to_string()),
                }
            }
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
        let options = self.session_model_options(spec, effort);
        chat.set_model_config(spec.to_owned(), options);
        chat.set_model_label(self.models.model_display_name(spec));
        chat.set_compaction_config(self.models.compaction_config(spec));
        self.sync_subagent_model(chat);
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
                chat.finish_compaction(outcome);
                chat.set_context_tokens(
                    core.estimated_context_tokens(
                        chat.active_model(),
                        &chat.active_model_options(),
                    ),
                );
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
                    let options = self.session_model_options(&spec, chat.active_effort());
                    let label = self.models.model_display_name(&spec);
                    let compaction = self.models.compaction_config(&spec);
                    chat.set_model_config(spec, options);
                    chat.set_model_label(label);
                    chat.set_compaction_config(compaction);
                    self.sync_subagent_model(chat);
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
                self.sync_subagent_model(chat);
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
                    self.sync_subagent_model(chat);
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

    fn cleanup_deleted_session(&self, session_id: &str) {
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

    fn reset_active_session(&mut self, chat: &mut Chat, core: &Core) {
        let fresh = Arc::new(self.store.create(&self.cwd, chat.active_model()));
        if let Err(error) = core.set_session(Arc::clone(&fresh)) {
            warn!("failed to clear history after session reset: {error}");
        }
        self.session = fresh;
        rewind::sync_last_tree_hash(&self.session, &self.checkpoints, true);
        self.agents = AgentsTracker::new(self.cwd.clone(), self.agents.dirs().clone());
        self.skills = SkillsTracker::new(self.cwd.clone(), self.skills.dirs().clone());
        chat.reset_to_empty_session();
        chat.set_model_options(
            self.session_model_options(chat.active_model(), chat.active_effort()),
        );
        if let Some(subagents) = &self.subagents {
            subagents.switch_session(self.session.id());
        }
        self.sync_subagent_model(chat);
        self.sync_subagent_agents_prompt();
        chat.reset_subagents();
        self.sync_chat_skills(chat);
    }
}

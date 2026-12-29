use super::state::{Chat, RewindMode, attachments::PreparedSubmission, short_id};
use jarvix_transport::{Client, CompactError, CompactionOutcome, ReasoningEffort, TurnId};
use jarvix_transport::{
    config::ModelConfig,
    models::{ModelRole, ProviderDraft},
    skills::SkillEntry,
};
use tokio::sync::oneshot;
use tracing::warn;

pub(crate) struct Controller {
    pub(crate) client: Client,
}
impl Controller {
    pub(crate) fn bind_project(&self, chat: &mut Chat) {
        chat.set_cwd(self.client.cwd());
        chat.update_goal(self.client.goal());
        chat.view.file_search.roots = Some(self.client.roots());
        if let Some(reason) = self.client.read_only_reason() {
            chat.show_error(format!("Read-only · {reason}"));
        }
    }
    pub(crate) fn sync_subagents(&self, chat: &mut Chat) {
        chat.sync_subagents(self.client.subagents())
    }
    pub(crate) fn restore_children(&self, chat: &mut Chat) {
        match self.client.children() {
            Ok(children) => chat.view.subagents.restore(children),
            Err(error) => warn!("failed to list child sessions: {error}"),
        }
    }
    pub(crate) fn restore_btw(&self, chat: &mut Chat) {
        chat.restore_btw(self.client.btw_snapshot());
    }
    pub(crate) fn reconcile_btw_after_lag(&self, chat: &mut Chat) {
        chat.reconcile_btw(self.client.btw_snapshot());
    }
    pub(crate) fn open_btw(&self, chat: &mut Chat, initial: Option<PreparedSubmission>) {
        match self.client.open_btw() {
            Ok(snapshot) => {
                chat.open_btw(snapshot);
                if let Some(prepared) = initial {
                    self.submit_btw_prepared(chat, prepared, false);
                }
            }
            Err(error) => {
                if let Some(prepared) = initial {
                    chat.restore_main_btw_draft(&prepared);
                }
                chat.show_error(error);
            }
        }
    }
    pub(crate) fn send_btw(&self, chat: &mut Chat) {
        let Some(btw) = chat.view.btw.as_ref() else {
            return;
        };
        if btw.is_running() {
            return;
        }
        let prepared = btw.build_submission();
        self.submit_btw_prepared(chat, prepared, true);
    }
    fn submit_btw_prepared(
        &self,
        chat: &mut Chat,
        prepared: PreparedSubmission,
        clear_input: bool,
    ) {
        let restore_to_main = {
            let Some(btw) = chat.view.btw.as_mut() else {
                return;
            };
            if btw.is_running() {
                btw.submit_error = Some("A btw turn is already running".into());
                !clear_input && !btw.restore_submission(&prepared)
            } else if prepared.display_prompt.trim().is_empty() && prepared.image_count == 0 {
                return;
            } else if prepared.image_count > 0 && !btw.model_options.supports_images {
                btw.submit_error = Some(format!("{} does not support image input", btw.model));
                !clear_input && !btw.restore_submission(&prepared)
            } else {
                match self
                    .client
                    .send_btw_message(prepared.display_prompt.clone(), prepared.content.clone())
                {
                    Ok(turn_id) => {
                        btw.begin_turn(turn_id, prepared.display_prompt, prepared.image_count);
                        if clear_input {
                            btw.clear_input();
                        }
                        return;
                    }
                    Err(error) => {
                        btw.transcript.clear_selection();
                        btw.submit_error = Some(error);
                        !clear_input && !btw.restore_submission(&prepared)
                    }
                }
            }
        };
        if restore_to_main {
            chat.restore_main_btw_draft(&prepared);
        }
    }
    pub(crate) fn interrupt_btw(&self, btw_id: u64, id: TurnId) {
        self.client.interrupt_btw(btw_id, id);
    }
    pub(crate) fn close_btw(&self, chat: &mut Chat) {
        match self.client.close_btw() {
            Ok(()) => chat.close_btw(),
            Err(error) => {
                if let Some(btw) = chat.view.btw.as_mut() {
                    btw.confirm_close = None;
                    btw.submit_error = Some(error);
                } else {
                    chat.show_error(error);
                }
            }
        }
    }
    pub(crate) fn open_fork(&self, chat: &mut Chat) {
        chat.open_fork(self.client.list_fork_points());
    }

    pub(crate) fn apply_fork(&self, chat: &mut Chat, message_index: Option<usize>) {
        match self.client.fork_session(message_index) {
            Ok(result) => {
                self.load_session(chat, &result.history);
                chat.apply_fork_view(result.notice);
            }
            Err(error) => chat.show_error(error),
        }
    }
    pub(crate) fn open_rewind(&self, chat: &mut Chat) {
        chat.open_rewind(self.client.list_checkpoints())
    }
    pub(crate) fn apply_rewind(&self, chat: &mut Chat, id: &str, mode: RewindMode) {
        match self.client.rewind(id, mode) {
            Ok(result) => {
                chat.set_context_tokens(self.client.context_tokens());
                self.sync_chat_skills(chat);
                chat.apply_rewind_view(
                    result.history.as_deref(),
                    result.prefill.as_deref(),
                    result.notice,
                );
            }
            Err(error) => chat.show_error(error),
        }
        self.sync_subagents(chat);
    }
    fn refresh_model(&self, chat: &mut Chat) {
        let model = self.client.model();
        chat.set_model_config(model.spec, model.options);
        chat.set_model_label(model.label);
        chat.set_compaction_config(model.compaction);
    }
    fn reset_view(&self, chat: &mut Chat) {
        chat.reset_to_empty_session();
        self.bind_project(chat);
        self.refresh_model(chat);
        chat.reset_subagents();
        self.restore_btw(chat);
        self.sync_chat_skills(chat);
    }
    pub(crate) fn goal(&self, chat: &mut Chat, args: String) {
        let result = match args.as_str() {
            "" => Ok(self.client.goal()),
            "pause" => self.client.pause_goal(),
            "clear" => self.client.clear_goal(),
            _ => self.client.set_goal(args),
        };
        match result {
            Ok(snapshot) => {
                chat.update_goal(snapshot);
                chat.show_goal();
            }
            Err(error) => chat.show_error(error),
        }
    }
    pub(crate) fn new_session(&self, chat: &mut Chat) {
        match self.client.new_session() {
            Ok(()) => self.reset_view(chat),
            Err(error) => chat.show_error(error),
        }
    }
    pub(crate) fn open_sessions(&mut self, chat: &mut Chat) {
        match self.client.list_sessions() {
            Ok(entries) => chat.open_sessions(entries, self.client.session_id()),
            Err(error) => chat.show_error(error.to_string()),
        }
    }

    pub(crate) fn open_archive(&mut self, chat: &mut Chat) {
        match self.client.list_archived_sessions() {
            Ok(entries) => chat.open_archive(entries),
            Err(error) => chat.show_error(error.to_string()),
        }
    }

    pub(crate) fn archive_session(&mut self, chat: &mut Chat, id: &str) {
        let is_active = id == self.client.session_id();
        if is_active && chat.is_busy() {
            chat.set_sessions_notice("cannot archive active session while a turn is running");
            return;
        }
        match self.client.archive_session(id) {
            Ok(true) => self.reset_view(chat),
            Ok(false) => {}
            Err(error) => {
                chat.set_sessions_notice(error);
                return;
            }
        }
        let notice = format!("Archived {}", short_id(id));
        match self.client.list_sessions() {
            Ok(entries) => chat.refresh_sessions(entries, self.client.session_id(), Some(notice)),
            Err(error) => chat.set_sessions_notice(error.to_string()),
        }
    }

    pub(crate) fn delete_session(&mut self, chat: &mut Chat, id: &str) {
        let is_active = id == self.client.session_id();
        if is_active && chat.is_busy() {
            chat.set_sessions_notice("cannot delete active session while a turn is running");
            return;
        }
        match self.client.delete_session(id) {
            Ok(true) => self.reset_view(chat),
            Ok(false) => {}
            Err(error) => {
                chat.set_sessions_notice(error);
                return;
            }
        }

        let notice = format!("Deleted {}", short_id(id));
        match self.client.list_sessions() {
            Ok(entries) => chat.refresh_sessions(entries, self.client.session_id(), Some(notice)),
            Err(error) => chat.set_sessions_notice(error.to_string()),
        }
    }

    pub(crate) fn restore_session(&mut self, chat: &mut Chat, id: &str) {
        if let Err(error) = self.client.restore_session(id) {
            chat.set_archive_notice(error.to_string());
            return;
        }
        let notice = format!("Restored {}", short_id(id));
        match self.client.list_archived_sessions() {
            Ok(entries) => chat.refresh_archive(entries, Some(notice)),
            Err(error) => chat.set_archive_notice(error.to_string()),
        }
    }

    pub(crate) fn restore_and_open_session(&mut self, chat: &mut Chat, id: &str) {
        if chat.is_busy() {
            chat.set_archive_notice("cannot switch sessions while a turn is running");
            return;
        }
        if let Err(error) = self.client.restore_session(id) {
            chat.set_archive_notice(error.to_string());
            return;
        }
        self.resume_session(chat, id);
    }

    pub(crate) fn delete_archived_session(&mut self, chat: &mut Chat, id: &str) {
        if let Err(error) = self.client.delete_archived_session(id) {
            chat.set_archive_notice(error.to_string());
            return;
        }

        let notice = format!("Deleted {}", short_id(id));
        match self.client.list_archived_sessions() {
            Ok(entries) => chat.refresh_archive(entries, Some(notice)),
            Err(error) => chat.set_archive_notice(error.to_string()),
        }
    }

    pub(crate) fn resume_session(&mut self, chat: &mut Chat, id: &str) {
        if id == self.client.session_id() {
            chat.close_sessions();
            return;
        }

        if let Err(error) = self.client.resume_session(id) {
            chat.show_error(error);
            return;
        }
        self.load_session(chat, &self.client.history());
        self.restore_children(chat);
        chat.request_prediction(&self.client);
    }

    fn load_session(&self, chat: &mut Chat, history: &[jarvix_transport::Message]) {
        chat.load_session(self.client.model().spec, history);
        self.bind_project(chat);
        self.refresh_model(chat);
        chat.set_context_tokens(self.client.context_tokens());
        chat.reset_subagents();
        self.sync_subagents(chat);
        self.restore_btw(chat);
        self.sync_chat_skills(chat);
    }
    pub(crate) fn sync_chat_skills(&self, chat: &mut Chat) {
        chat.set_skills(self.client.refresh_skills());
    }

    pub(crate) fn open_skills(&self, chat: &mut Chat) {
        chat.open_skills(self.client.refresh_skills());
    }

    pub(crate) fn apply_skills(&mut self, chat: &mut Chat, entries: &[SkillEntry]) {
        if let Err(error) = self.client.apply_skills(entries) {
            chat.show_error(error);
            return;
        }
        self.sync_chat_skills(chat);
    }

    pub(crate) fn open_models(&self, chat: &mut Chat) -> bool {
        let snapshot = self.client.list_models();
        let stale = snapshot.catalog_stale;
        chat.open_models(snapshot);
        if stale {
            chat.set_models_notice("· Syncing models.dev…");
        }
        stale
    }

    pub(crate) fn open_provider(&self, chat: &mut Chat) -> bool {
        let snapshot = self.client.list_models();
        let stale = snapshot.catalog_stale;
        let client = self.client.clone();
        chat.open_provider(snapshot, move |id| client.provider_models(id));
        if stale {
            chat.set_models_notice("· Syncing models.dev…");
        }
        stale
    }

    pub(crate) fn select_model(
        &mut self,
        chat: &mut Chat,
        role: ModelRole,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) {
        if role == ModelRole::Utility {
            let result = self.client.switch_model_role(role, spec, effort);
            self.apply_provider_selection(chat, result);
            return;
        }
        match self.client.switch_session_model(spec, effort) {
            Ok(()) => self.refresh_model(chat),
            Err(error) => chat.show_error(error),
        }
    }

    pub(crate) fn apply_provider_selection(&self, chat: &mut Chat, result: Result<(), String>) {
        match result {
            Ok(()) => chat.update_models_snapshot(self.client.list_models()),
            Err(error) => chat.set_models_notice(error),
        }
    }
    pub(crate) fn start_compact(
        &self,
        chat: &mut Chat,
        focus: Option<String>,
    ) -> Option<oneshot::Receiver<Result<CompactionOutcome, CompactError>>> {
        match self.client.compact(focus) {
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
        result: Result<CompactionOutcome, CompactError>,
    ) {
        match result {
            Ok(outcome) => {
                chat.finish_compaction(outcome);
                chat.set_context_tokens(self.client.context_tokens());
            }
            Err(error) => chat.fail_compaction(error.to_string()),
        }
    }

    pub(crate) fn save_provider(
        &mut self,
        chat: &mut Chat,
        draft: ProviderDraft,
        open_models: bool,
    ) {
        match self.client.save_provider(draft) {
            Ok(id) => {
                chat.update_models_snapshot(self.client.list_models());
                chat.select_saved_provider(&id, open_models);
                chat.set_models_notice(format!("Saved {id}"));
            }
            Err(error) => chat.set_models_notice(error),
        }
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
            .client
            .save_model_detail(provider_id, original_model_id, model_id, detail)
        {
            Ok(active) => {
                if active {
                    self.refresh_model(chat);
                }
                chat.update_models_snapshot(self.client.list_models());
                chat.finish_model_detail_save(provider_id, model_id);
                chat.set_models_notice(format!("Saved {model_id}"));
            }
            Err(error) => chat.set_models_notice(error),
        }
    }

    pub(crate) fn sync_result(
        &self,
        chat: &mut Chat,
        provider: Option<&str>,
        result: Result<usize, String>,
    ) {
        match result {
            Ok(count) => {
                self.refresh_model(chat);
                chat.update_models_snapshot(self.client.list_models());
                if let Some(id) = provider {
                    chat.set_models_notice(format!("Synced {count} models from {id}"));
                } else {
                    chat.set_models_notice(format!("Loaded {count} providers"));
                }
            }
            Err(error) => chat.set_models_notice(error),
        }
    }
}

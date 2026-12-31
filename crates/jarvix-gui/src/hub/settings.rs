use super::*;
use jarvix_transport::{
    ReasoningEffort,
    config::{DUPLICATE_MODEL_ID, DUPLICATE_PROVIDER_ID},
    models::{ModelRole, ModelsSnapshot},
};

impl Hub {
    fn settings_client(&mut self) -> Result<Client> {
        if let Some(id) = self
            .state
            .focused
            .as_ref()
            .or_else(|| self.state.sessions.keys().next())
            && let Some(live) = self.clients.get(id)
        {
            return Ok(live.client.clone());
        }
        if let Some(client) = &self.settings_client {
            return Ok(client.clone());
        }
        let client = self.directory.settings_client()?;
        self.settings_client = Some(client.clone());
        Ok(client)
    }

    fn refresh_settings(&mut self, client: &Client, ensure_provider: bool) {
        let models = Arc::new(client.list_models());
        if let Some(session) = self.state.sessions.get_mut(&session_key(client)) {
            library::apply_model_settings(session, &client.model());
            session.models = Some(models.clone());
        }
        let settings = &mut self.state.settings;
        settings.prompt_prediction = client.prompt_prediction_enabled();
        settings.permission_mode = client.permission_mode();
        if ensure_provider
            && !models
                .providers
                .iter()
                .any(|item| Some(&item.id) == settings.provider.as_ref())
        {
            settings.provider = models
                .providers
                .iter()
                .find(|p| p.configured || p.has_credentials)
                .or_else(|| models.providers.first())
                .map(|p| p.id.clone());
        }
        settings.models = Some(models);
        if let Some(provider) = &settings.provider {
            settings.choices = Arc::new(client.provider_models(provider));
        } else {
            settings.choices = Default::default();
        }
    }

    pub(super) fn show_draft_settings(&mut self) -> bool {
        if matches!(
            self.state.overlay,
            Some(Overlay::Settings {
                tab: SettingsTab::Models | SettingsTab::Skills
            })
        ) && let Some(id) = &self.state.focused
            && let Some(draft) = self.state.drafts.get(id)
        {
            self.state.settings.models = draft.session.models.clone();
            self.state.settings.skills = draft.session.skills.clone();
            self.state.settings.loading = draft.session.models.is_none();
            return true;
        }
        false
    }

    pub(super) fn reload_others(&mut self, source: &str) -> Result {
        let current = self.settings_client()?;
        let current_id = session_key(&current);
        let mut errors = Vec::new();
        for (id, live) in &self.clients {
            let client = &live.client;
            if source != id
                && let Err(error) = client.reload_models()
            {
                errors.push(format!("{id}: {error}"));
            }
            if *id != current_id
                && let Some(session) = self.state.sessions.get_mut(id)
            {
                library::apply_model_settings(session, &client.model());
                session.models = Some(Arc::new(client.list_models()));
            }
        }
        if let Some(client) = &self.settings_client
            && source != session_key(client)
            && let Err(error) = client.reload_models()
        {
            errors.push(error);
        }
        self.refresh_settings(&current, false);
        self.refresh_drafts();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    pub(super) fn open_settings(&mut self, tab: SettingsTab) -> Result {
        self.state.cancel_open();
        self.state.overlay = Some(Overlay::Settings { tab });
        if self.show_draft_settings() {
            return Ok(());
        }
        if matches!(tab, SettingsTab::Models | SettingsTab::Skills)
            && let Some(session) = self
                .state
                .focused
                .as_ref()
                .and_then(|id| self.state.sessions.get(id))
        {
            self.state.settings.models = session.models.clone();
            self.state.settings.skills = session.skills.clone();
        }
        self.state.settings.loading = match tab {
            SettingsTab::Archived => self.state.archived_projects.is_empty(),
            SettingsTab::Providers => {
                self.state.settings.provider.is_none() || self.state.settings.models.is_none()
            }
            SettingsTab::Models | SettingsTab::Skills => self.state.settings.models.is_none(),
            SettingsTab::General => false,
        };
        self.publish();
        let result = self.load_settings(tab);
        self.state.settings.loading = false;
        result
    }

    fn load_settings(&mut self, tab: SettingsTab) -> Result {
        if tab == SettingsTab::Archived {
            return self.refresh_archived();
        }
        let client = self.settings_client()?;
        self.state.settings.prompt_prediction = client.prompt_prediction_enabled();
        self.state.settings.permission_mode = client.permission_mode();
        match tab {
            SettingsTab::Skills => {
                let id = session_key(&client);
                if self.state.focused.as_deref() == Some(&id) {
                    return self.scan_skills(&id);
                }
                self.state.settings.skills = Arc::new(client.list_skills());
            }
            SettingsTab::Models | SettingsTab::Providers => {
                self.refresh_settings(&client, tab == SettingsTab::Providers);
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn switch_model(
        &mut self,
        id: &str,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result {
        if spec.trim().is_empty() {
            return Err("model cannot be empty".into());
        }
        preview_model(self.session(id)?, spec, effort);
        if let Some(draft) = self.state.drafts.get_mut(id) {
            Arc::make_mut(draft).model_selected = true;
            return Ok(());
        }
        self.publish();
        let client = self.client(id)?;
        let result = client.switch_session_model(spec, effort);
        let session = self.session(id)?;
        library::apply_model_settings(session, &client.model());
        session.models = Some(Arc::new(client.list_models()));
        if self.state.focused.as_deref() == Some(id) {
            self.state.settings.models = self.state.sessions[id].models.clone();
        }
        result
    }

    fn preview_settings(&mut self, action: &SettingsAction) {
        use SettingsAction::*;
        let settings = &mut self.state.settings;
        match action {
            SetPromptPrediction(enabled) => settings.prompt_prediction = *enabled,
            SetPermissionMode(mode) => settings.permission_mode = *mode,
            ApplySkills(entries) => {
                settings.skills = toggled_skills(&settings.skills, entries);
            }
            AllowSubagent {
                provider,
                model,
                allowed,
            } => {
                let update = |items: &mut [jarvix_transport::models::ModelChoice]| {
                    for item in items {
                        if item.provider_id == *provider && item.model_id == *model {
                            item.subagent = *allowed;
                        }
                    }
                };
                if let Some(models) = &mut settings.models {
                    update(&mut Arc::make_mut(models).models);
                }
                update(Arc::make_mut(&mut settings.choices).as_mut_slice());
            }
            SwitchRole(..) | ResetRole(_) | Effort(..) => {
                if let Some(models) = &mut settings.models {
                    preview_role(Arc::make_mut(models), action);
                }
            }
            _ => return,
        }
        self.publish();
    }

    pub(super) fn global_settings(&mut self, action: SettingsAction) -> Result {
        use SettingsAction::*;
        let strings = self.state.strings();
        if matches!(action, SaveProvider(_) | SaveModel { .. })
            && self.state.error.as_deref().is_some_and(|error| {
                error == strings.duplicate_provider_id || error == strings.duplicate_model_id
            })
        {
            self.state.error = None;
        }
        let previous = self.state.settings.clone();
        self.preview_settings(&action);
        let client = self.settings_client().inspect_err(|_| {
            self.state.settings = previous.clone();
        })?;
        let id = session_key(&client);
        let result = match action {
            SetPromptPrediction(enabled) => client.save_prompt_prediction(enabled),
            SetPermissionMode(mode) => client.save_permission_mode(mode),
            SwitchRole(role, spec, effort) => client.switch_model_role(role, &spec, effort),
            ResetRole(role) => client.reset_model_role(role),
            Effort(role, effort) => client.set_role_effort(role, effort),
            SaveProvider(draft) => client.save_provider(draft).map(|provider| {
                self.state.settings.provider = Some(provider);
            }),
            ProviderModels(provider) => {
                self.state.settings.choices = Arc::new(client.provider_models(&provider));
                self.state.settings.provider = Some(provider);
                return Ok(());
            }
            SaveModel {
                provider,
                original,
                id: model,
                detail,
            } => client
                .save_model_detail(&provider, original.as_deref(), &model, *detail)
                .map(|_| ()),
            AllowSubagent {
                provider,
                model,
                allowed,
            } => client.set_subagent_model(&provider, &model, allowed),
            RefreshCatalog | SyncProvider(_) => {
                if self.state.settings.syncing {
                    return Err("Already syncing".into());
                }
                if let Some(session) = self.state.sessions.get_mut(&id) {
                    session.syncing = true;
                }
                self.state.settings.syncing = true;
                let tx = self.outgoing.clone();
                self.jobs.spawn(async move {
                    let result = if let SyncProvider(provider) = action {
                        client.sync_provider(&provider).await
                    } else {
                        client.refresh_catalog().await
                    };
                    let _ = tx.send(Update::Synced(id, result));
                });
                return Ok(());
            }
            ApplySkills(entries) => {
                if let Err(error) = client.apply_skills(&entries) {
                    self.state.settings = previous;
                    return Err(error);
                }
                for session in self.state.sessions.values_mut() {
                    let skills = toggled_skills(&session.skills, &entries);
                    if !Arc::ptr_eq(&session.skills, &skills) {
                        session.set_skills(skills);
                    }
                }
                self.refresh_drafts();
                return Ok(());
            }
        };
        if let Err(error) = result {
            self.state.settings = previous;
            return Err(match error.as_str() {
                DUPLICATE_PROVIDER_ID => strings.duplicate_provider_id.into(),
                DUPLICATE_MODEL_ID => strings.duplicate_model_id.into(),
                _ => error,
            });
        }
        self.reload_others(&id)
    }
}

fn toggled_skills(current: &Arc<Vec<SkillEntry>>, edits: &[SkillEntry]) -> Arc<Vec<SkillEntry>> {
    let mut skills = current.clone();
    for edit in edits {
        if let Some(index) = skills.iter().position(|item| item.name == edit.name)
            && skills[index].enabled != edit.enabled
        {
            Arc::make_mut(&mut skills)[index].enabled = edit.enabled;
        }
    }
    skills
}

pub(super) fn preview_model(session: &mut Session, spec: &str, effort: Option<ReasoningEffort>) {
    session.model_spec = spec.to_owned();
    session.effort = effort;
    let choice = session
        .models
        .as_ref()
        .and_then(|snap| snap.models.iter().find(|m| m.spec == spec));
    session.model = choice.map_or_else(|| spec.to_owned(), |m| m.display_name.clone());
    session.context_window = choice.and_then(|m| m.context_window);
    if let Some(drawer) = &mut session.drawer
        && drawer.id == Drawer::DRAFT_ID
    {
        drawer.model.clone_from(&session.model);
    }
}

#[cfg(test)]
mod tests;

fn preview_role(models: &mut ModelsSnapshot, action: &SettingsAction) {
    use SettingsAction::*;
    let (role, spec, effort) = match action {
        SwitchRole(role, spec, effort) => (*role, Some(spec), *effort),
        Effort(role, effort) => (*role, None, *effort),
        ResetRole(ModelRole::Utility) => {
            models.roles.utility = models.roles.main.clone();
            models.roles.utility.inherited = true;
            return;
        }
        _ => return,
    };
    let target = match role {
        ModelRole::Main => &mut models.roles.main,
        ModelRole::Utility => &mut models.roles.utility,
    };
    if let Some(spec) = spec {
        target.spec.clone_from(spec);
    }
    target.effort = effort;
    target.inherited = false;
    if role == ModelRole::Main && models.roles.utility.inherited {
        models
            .roles
            .utility
            .spec
            .clone_from(&models.roles.main.spec);
        models.roles.utility.effort = effort;
    }
}

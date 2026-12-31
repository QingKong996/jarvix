use super::*;
use jarvix_transport::{
    SessionStart,
    directory::{ProjectDefaults, ProjectInfo},
    models::ModelsSnapshot,
};

pub(super) struct FirstSend {
    id: String,
    pane: Pane,
    composer: Composer,
    optimistic: Option<std::ops::Range<usize>>,
}

pub(super) struct Prepared {
    client: Client,
    models: Option<Arc<ModelsSnapshot>>,
}

impl Prepared {
    fn open(directory: Directory, draft: &Draft) -> Result<Self> {
        let session = &draft.session;
        let client = directory.client(
            PathBuf::new(),
            SessionStart::Project(local_id(&session.project).to_owned()),
        )?;
        if draft.model_selected {
            client.switch_session_model(&session.model_spec, session.effort)?;
        }
        let models = (session.models.is_none() || draft.model_selected)
            .then(|| Arc::new(client.list_models()));
        Ok(Self { client, models })
    }
}

fn draft_id(project: &str) -> String {
    scoped_id(id_mode(project), &format!("draft:{}", local_id(project)))
}

impl Hub {
    pub(super) fn open_draft(&mut self, project: &str) -> Result {
        let row = self
            .state
            .projects
            .iter()
            .find(|row| row.id == project)
            .ok_or("Unknown project")?;
        if let Some(reason) = &row.read_only_reason {
            return Err(reason.clone());
        }
        let id = draft_id(project);
        if !self.state.is_draft(&id) {
            let info = row.info.clone();
            let session = Session {
                id: id.clone(),
                project: project.to_owned(),
                ..Default::default()
            };
            self.state.drafts.insert(
                id.clone(),
                Arc::new(Draft {
                    session,
                    ..Default::default()
                }),
            );
            self.load_draft_defaults(&id, info);
        }
        self.state.focus(&id);
        if self.state.archived {
            self.publish();
            self.refresh(false)?;
        }
        Ok(())
    }

    pub(super) fn refresh_drafts(&mut self) {
        let projects = self
            .state
            .projects
            .iter()
            .filter_map(|row| {
                let id = draft_id(&row.id);
                let draft = self.state.drafts.get_mut(&id)?;
                Arc::make_mut(draft)
                    .session
                    .read_only_reason
                    .clone_from(&row.read_only_reason);
                Some((id, row.info.clone()))
            })
            .collect::<Vec<_>>();
        for (id, info) in projects {
            self.load_draft_defaults(&id, info);
        }
    }

    fn load_draft_defaults(&mut self, id: &str, info: ProjectInfo) {
        let Some(draft) = self.state.drafts.get_mut(id) else {
            return;
        };
        let draft = Arc::make_mut(draft);
        draft.session.roots = vec![info.primary().to_owned()];
        let request = Arc::new(());
        draft.settings_request = request.clone();
        let directory = self.directory.for_mode(id_mode(id));
        let id = id.to_owned();
        let tx = self.outgoing.clone();
        self.jobs.spawn_blocking(move || {
            let defaults = Box::new(directory.project_defaults(&info));
            let _ = tx.send(Update::DraftDefaults {
                id,
                request,
                defaults,
            });
        });
    }

    pub(super) fn apply_draft_defaults(
        &mut self,
        id: &str,
        request: &Arc<()>,
        defaults: ProjectDefaults,
    ) {
        let Some(draft) = self.state.drafts.get_mut(id) else {
            return;
        };
        if !Arc::ptr_eq(request, &draft.settings_request) {
            return;
        }
        let draft = Arc::make_mut(draft);
        let session = &mut draft.session;
        session.roots = defaults.roots;
        session.set_skills(Arc::new(defaults.skills));
        let main = &defaults.models.roles.main;
        let (spec, effort) = if draft.model_selected {
            (session.model_spec.clone(), session.effort)
        } else {
            (main.spec.clone(), main.effort)
        };
        session.models = Some(Arc::new(defaults.models));
        settings::preview_model(session, &spec, effort);
        if self.state.focused.as_deref() == Some(id) {
            self.state.settings.permission_mode = defaults.permission_mode;
            self.state.settings.prompt_prediction = defaults.prompt_prediction;
            self.show_draft_settings();
        }
    }

    pub(super) fn prepare_draft(&mut self, id: &str, pane: Pane, main_prompt: bool) -> Result {
        let draft = Arc::make_mut(self.state.drafts.get_mut(id).ok_or("Session closed")?);
        let session = &mut draft.session;
        if let Some(reason) = &session.read_only_reason {
            return Err(reason.clone());
        }
        let chat = session.chat_mut(pane)?;
        let composer = std::mem::take(&mut chat.composer);
        let optimistic = (main_prompt || pane == Pane::Btw).then(|| {
            let start = chat.transcript.0.len();
            chat.transcript.message(&composer.message());
            start..chat.transcript.0.len()
        });
        session.starting = true;
        let first = FirstSend {
            id: id.into(),
            pane,
            composer,
            optimistic,
        };
        let draft = self.state.drafts[id].clone();
        self.publish();
        let tx = self.outgoing.clone();
        let directory = self.directory.for_mode(id_mode(id));
        self.jobs.spawn(async move {
            let result = tokio::task::spawn_blocking(move || Prepared::open(directory, &draft))
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result);
            let _ = tx.send(Update::Prepared(first, result));
        });
        Ok(())
    }

    pub(super) fn finish_draft(&mut self, first: FirstSend, result: Result<Prepared>) -> Result {
        let FirstSend {
            id,
            pane,
            composer,
            mut optimistic,
        } = first;
        let draft = Arc::make_mut(self.state.drafts.get_mut(&id).ok_or("Session closed")?);
        let session = &mut draft.session;
        if pane == Pane::Btw
            && let Some(range) = optimistic.take()
        {
            let chat = session.chat_mut(pane)?;
            Arc::make_mut(&mut chat.transcript.0).drain(range);
        }
        if std::mem::take(&mut session.main.stopping) || result.is_err() {
            if let Some(range) = optimistic {
                session.rollback(composer, range);
            } else {
                session.starting = false;
                session.chat_mut(pane)?.composer = composer;
            }
            return result.map(|_| ());
        }
        let Prepared { client, models } = result?;
        let real = session_key(&client);
        if self.state.focused.as_ref() == Some(&id) {
            self.state.settings.permission_mode = client.permission_mode();
            self.state.settings.prompt_prediction = client.prompt_prediction_enabled();
        }
        session.roots = client.roots();
        library::apply_model_settings(session, &client.model());
        if let Some(models) = models {
            session.models = Some(models);
        }
        if let Some(range) = optimistic {
            self.subscribe(client);
            let live = self.clients.get_mut(&real).expect("just subscribed");
            live.first_draft = Some(id.clone());
            let session = self.state.session_mut(&id).expect("draft is starting");
            let result = live.send_prompt(session, composer, range);
            if result.is_err() {
                self.clients.remove(&real);
            }
            return result;
        }
        session.starting = false;
        session.chat_mut(pane)?.composer = composer;
        let mut ready = session.clone();
        ready.id.clone_from(&real);
        self.subscribe(client);
        self.state.sessions.insert(real.clone(), ready);
        let focused = self.state.focused.as_ref() == Some(&id);
        if focused {
            self.state.focused = Some(real.clone());
        }
        if let Err(error) = self.submit(&real, pane) {
            if focused {
                self.state.focused = Some(id);
            }
            self.forget(&real);
            return Err(error);
        }
        self.complete_draft(&id, &real);
        Ok(())
    }

    pub(super) fn promote_draft(&mut self, id: &str, real: &str) -> Result {
        let draft = self.state.drafts.get(id).ok_or("Session closed")?;
        let live = self.clients.get(real).ok_or("Session closed")?;
        let mut session = draft.session.clone();
        session.id = real.into();
        if let Some(skills) = live.client.synced_skills() {
            session.set_skills(Arc::new(skills.to_vec()));
        }
        self.state.sessions.insert(real.into(), session);
        self.complete_draft(id, real);
        Ok(())
    }

    fn complete_draft(&mut self, id: &str, real: &str) {
        self.state.drafts.remove(id);
        self.searches.retain(|(sid, _), _| sid != id);
        if self.state.focused.as_deref() == Some(id) {
            self.state.focused = Some(real.into());
        }
    }
}

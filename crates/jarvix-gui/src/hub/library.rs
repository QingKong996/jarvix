use super::*;
use jarvix_transport::SessionStart;
use std::collections::BTreeMap;

const PAGE: u32 = 40;

impl Hub {
    pub(super) fn open_ready(&mut self) -> Result {
        if self.state.focused.is_some() {
            return Ok(());
        }
        let latest_writable = self
            .state
            .projects
            .iter()
            .filter(|p| p.read_only_reason.is_none())
            .flat_map(|p| p.rows.iter())
            .max_by_key(|r| r.summary.updated_at)
            .map(|r| r.summary.id.clone());
        if let Some(id) = latest_writable {
            return self.open_session(&id);
        }
        let first_writable = self
            .state
            .projects
            .iter()
            .find(|p| p.read_only_reason.is_none())
            .map(|p| p.info.project.id.to_string());
        if let Some(pid) = first_writable {
            return self.open_draft(&pid);
        }
        let latest_any = self
            .state
            .projects
            .iter()
            .flat_map(|p| p.rows.iter())
            .max_by_key(|r| r.summary.updated_at)
            .map(|r| r.summary.id.clone());
        if let Some(id) = latest_any {
            return self.open_session(&id);
        }
        Ok(())
    }

    fn project_rows(&self, previous: &[ProjectRow], archived: bool) -> Result<Vec<ProjectRow>> {
        let mut projects = Vec::new();
        for info in self
            .directory
            .registry()
            .list()
            .map_err(|e| e.to_string())?
        {
            let limit = previous
                .iter()
                .find(|p| p.info.project.id == info.project.id)
                .map_or(PAGE, |p| PAGE.max(p.rows.len() as u32));
            let mut row = ProjectRow {
                read_only_reason: info.read_only_reason(),
                info,
                rows: Default::default(),
                has_more: false,
            };
            load_rows(&self.directory, &mut row, archived, limit)?;
            projects.push(row);
        }
        Ok(projects)
    }

    pub(super) fn refresh(&mut self, archived: bool) -> Result {
        let previous = if archived == self.state.archived {
            self.state.projects.as_slice()
        } else {
            &[]
        };
        self.state.projects = Arc::new(self.project_rows(previous, archived)?);
        self.state.archived = archived;
        self.refresh_drafts();
        let mut errors = vec![];
        for id in self.state.sessions.keys().cloned().collect::<Vec<_>>() {
            if let Err(error) = self.rebind(&id) {
                errors.push(error);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    pub(super) fn refresh_archived(&mut self) -> Result {
        self.state.archived_projects =
            Arc::new(self.project_rows(&self.state.archived_projects, true)?);
        Ok(())
    }

    pub(super) fn more(&mut self, project: &str, archive_tab: bool) -> Result {
        let archived = archive_tab || self.state.archived;
        let projects = if archive_tab {
            &mut self.state.archived_projects
        } else {
            &mut self.state.projects
        };
        let row = Arc::make_mut(projects)
            .iter_mut()
            .find(|p| p.info.project.id.as_str() == project)
            .ok_or("Unknown project")?;
        let mut next = self
            .directory
            .sessions(project, archived, PAGE + 1, row.rows.len() as u32)
            .map_err(|e| e.to_string())?;
        row.has_more = next.len() > PAGE as usize;
        next.truncate(PAGE as usize);
        for item in next {
            if !row.rows.iter().any(|r| r.summary.id == item.summary.id) {
                Arc::make_mut(&mut row.rows).push(item);
            }
        }
        Ok(())
    }

    pub(super) fn project(&mut self, action: ProjectAction) -> Result {
        use ProjectAction::*;
        let registry = self.directory.registry();
        let mut open_created = None;
        match action {
            Create { path, name } => {
                let created = registry
                    .create(&path, name.as_deref())
                    .map_err(|e| e.to_string())?;
                self.state.overlay = None;
                open_created = Some(created.project.id.to_string());
            }
            Rename {
                project,
                workspace,
                name,
            } => {
                let prev_projects = self.state.projects.clone();
                if workspace.is_none() {
                    if let Some(row) = Arc::make_mut(&mut self.state.projects)
                        .iter_mut()
                        .find(|p| p.info.project.id.as_str() == project)
                    {
                        row.info.project.name.clone_from(&name);
                    }
                    self.publish();
                }
                if let Err(error) = registry.rename(&project, workspace.as_deref(), &name) {
                    self.state.projects = prev_projects;
                    return Err(error.to_string());
                }
            }
            Add { project, path } => {
                registry.add(&project, &path).map_err(|e| e.to_string())?;
            }
            Remove { project, workspace } => {
                registry
                    .remove(&project, &workspace)
                    .map_err(|e| e.to_string())?;
            }
            Repoint { project, path } => {
                registry
                    .repoint(&project, &path)
                    .map_err(|e| e.to_string())?;
            }
            Delete(id) => {
                let sessions = self
                    .state
                    .pages()
                    .filter(|s| s.project == id)
                    .collect::<Vec<_>>();
                if sessions.iter().any(|s| s.busy() || s.syncing) {
                    return Err("Project has active work".into());
                }
                registry.delete(&id).map_err(|e| e.to_string())?;
                for session in sessions
                    .into_iter()
                    .map(|s| s.id.clone())
                    .collect::<Vec<_>>()
                {
                    self.forget(&session);
                }
                self.state.overlay = None;
                self.refresh(self.state.archived)?;
                if !self.state.archived_projects.is_empty() {
                    self.refresh_archived()?;
                }
                return Ok(());
            }
        }
        self.refresh(self.state.archived)?;
        if let Some(pid) = open_created {
            self.open_draft(&pid)?;
        }
        Ok(())
    }
    fn temporary(&self, project: &str) -> Result<Client> {
        let info = self
            .directory
            .registry()
            .get(project)
            .map_err(|e| e.to_string())?;
        self.directory.client(
            info.primary().into(),
            SessionStart::Project(project.to_owned()),
        )
    }
    pub(super) fn open_session(&mut self, id: &str) -> Result {
        if self.state.sessions.contains_key(id) {
            self.resume(id)?;
            return self.resume_visible();
        }
        self.state.opening = Some(id.to_owned());
        self.state.overlay = None;
        self.load_requested_session();
        Ok(())
    }

    fn load_requested_session(&mut self) {
        let Some(id) = self.state.opening.clone() else {
            return;
        };
        if self.loading_session {
            return;
        }
        self.loading_session = true;
        let directory = self.directory.clone();
        let tx = self.outgoing.clone();
        self.jobs.spawn(async move {
            let result = Self::load_session(directory, id.clone()).await;
            let _ = tx.send(Update::Opened(id, result));
        });
    }

    async fn load_session(directory: Directory, id: String) -> Result<Box<(Client, Session)>> {
        let start = SessionStart::Resume(Some(id));
        let client = tokio::task::spawn_blocking(move || directory.client(PathBuf::new(), start))
            .await
            .map_err(|error| error.to_string())??;
        let skills = tokio::task::spawn_blocking(client.prepare_skill_scan());
        let history = tokio::task::spawn_blocking(move || {
            let session = Self::read_session(&client)?;
            Ok::<_, String>((client, session))
        });
        let (history, skills) =
            tokio::try_join!(history, skills).map_err(|error| error.to_string())?;
        let (client, mut session) = history?;
        session.skills = Arc::new(skills);
        Ok(Box::new((client, session)))
    }

    pub(super) fn finish_open(
        &mut self,
        id: &str,
        result: Result<Box<(Client, Session)>>,
    ) -> Result {
        self.loading_session = false;
        if self.state.opening.as_deref() != Some(id) {
            drop(result);
            self.load_requested_session();
            return Ok(());
        }
        let (client, session) = match result {
            Ok(opened) => *opened,
            Err(error) => {
                self.state.cancel_open();
                self.resume_visible()?;
                return Err(error);
            }
        };
        if self
            .state
            .projects
            .iter()
            .any(|p| p.info.project.id.as_str() == session.project)
        {
            self.install_session(client, session);
        } else {
            self.state.cancel_open();
        }
        self.resume_visible()
    }

    pub(super) fn resume(&mut self, id: &str) -> Result {
        if self.state.sessions.contains_key(id) {
            self.state.focus(id);
            self.publish();
            self.rebind(id)?;
        } else {
            let client = self
                .directory
                .client(PathBuf::new(), SessionStart::Resume(Some(id.to_owned())))?;
            self.track(client)?;
        }
        Ok(())
    }
    pub(super) fn track(&mut self, client: Client) -> Result {
        let mut session = Self::read_session(&client)?;
        session.skills = Arc::new(client.list_skills());
        self.install_session(client, session);
        Ok(())
    }
    fn read_session(client: &Client) -> Result<Session> {
        let model_settings = client.model();
        let models_snap = Arc::new(client.list_models());
        let goal = client.goal();
        let mut session = Session {
            id: client.session_id(),
            project: client.project_id(),
            roots: client.roots(),
            read_only_reason: client.read_only_reason(),
            main: Chat {
                tokens: client.context_tokens(),
                ask: client.pending_ask_user(),
                ..Default::default()
            },
            goal: goal.goal,
            reviewing_turn: goal.reviewing_turn,
            drawer: client.btw_snapshot().map(Drawer::from),
            models: Some(models_snap),
            ..Default::default()
        };
        session.load_history(&client.history_snapshot());
        apply_model_settings(&mut session, &model_settings);
        let mut agents = BTreeMap::new();
        for saved in client.children()? {
            if let Some((id, name)) = saved.child() {
                agents.insert(
                    id.into(),
                    Agent {
                        name: name.unwrap_or(id).to_owned(),
                        live: None,
                        transcript: Transcript::history(&saved.message_snapshot()),
                    },
                );
            }
        }
        session.agents = Arc::new(agents);
        update_agents(&mut session, client);
        Ok(session)
    }
    pub(super) fn rebind(&mut self, id: &str) -> Result {
        let client = self.client(id)?;
        let session = self.session(id)?;
        if session.busy() || session.syncing {
            return Ok(());
        }
        refresh_binding(session, &client)?;
        self.scan_skills(id)
    }

    pub(super) fn scan_skills(&mut self, id: &str) -> Result {
        let live = self.clients.get_mut(id).ok_or("Session closed")?;
        let session = self.state.sessions.get(id).ok_or("Session closed")?;
        live.skill_scan = Arc::new(());
        let request = Arc::downgrade(&live.skill_scan);
        let previous = session.skills.clone();
        let scan = live.client.prepare_skill_scan();
        let tx = self.outgoing.clone();
        let id = id.to_owned();
        self.jobs.spawn_blocking(move || {
            if request.upgrade().is_none() {
                return;
            }
            let entries = scan();
            if entries != *previous {
                let _ = tx.send(Update::Skills {
                    id,
                    request,
                    previous,
                    entries,
                });
            }
        });
        Ok(())
    }

    fn install_session(&mut self, client: Client, mut session: Session) {
        let id = session.id.clone();
        if let Some(indexed) = self
            .state
            .projects
            .iter()
            .flat_map(|p| p.rows.iter())
            .find(|r| r.summary.id == id)
        {
            session.title.clone_from(&indexed.summary.title);
            session.generating = indexed.summary.title_generating;
        }
        self.state.settings.prompt_prediction = client.prompt_prediction_enabled();
        self.state.settings.permission_mode = client.permission_mode();
        self.subscribe(client);
        self.state.sessions.insert(id.clone(), session);
        self.state.focus(&id);
    }
    pub(super) fn forget(&mut self, id: &str) {
        if self.state.opening.as_deref() == Some(id) {
            self.state.cancel_open();
        }
        self.clients.remove(id);
        self.state.drafts.remove(id);
        if self.state.sessions.remove(id).is_some() {
            self.notify.forget(id);
        }
        if self.state.focused.as_deref() == Some(id) {
            self.state.focused = None;
            if !matches!(self.state.overlay, Some(Overlay::Settings { .. })) {
                self.state.overlay = None;
            }
        }
        self.searches.retain(|(session, _), _| session != id);
    }
    pub(super) fn library(&mut self, project: &str, id: &str, operation: LibraryAction) -> Result {
        if let Some(s) = self.state.sessions.get(id)
            && (s.busy() || s.syncing)
        {
            return Err("Session has active work".into());
        }
        let was_focused = self.state.active().is_some_and(|s| s.id == id);
        let previous = self.state.clone();
        match operation {
            LibraryAction::Archive | LibraryAction::Delete => {
                self.state.removing = Some(id.into());
                if let Some(row) = Arc::make_mut(&mut self.state.projects)
                    .iter_mut()
                    .find(|p| p.info.project.id.as_str() == project)
                {
                    Arc::make_mut(&mut row.rows).retain(|r| r.summary.id != id);
                }
                if was_focused {
                    let next_open = self
                        .state
                        .sessions
                        .values()
                        .find(|s| s.id != id && s.project == project)
                        .or_else(|| {
                            self.state
                                .sessions
                                .values()
                                .find(|s| s.id != id && s.read_only_reason.is_none())
                        })
                        .map(|s| s.id.clone());
                    if let Some(next) = next_open {
                        self.state.focus(&next);
                    } else {
                        self.state.focused = None;
                    }
                }
            }
            LibraryAction::Restore | LibraryAction::DeleteArchived => {
                if let Some(row) = Arc::make_mut(&mut self.state.archived_projects)
                    .iter_mut()
                    .find(|p| p.info.project.id.as_str() == project)
                {
                    Arc::make_mut(&mut row.rows).retain(|r| r.summary.id != id);
                }
            }
        }
        self.publish();

        if let Err(error) = self.apply_library(project, id, operation) {
            self.state = previous;
            return Err(error);
        }
        self.state.removing = None;
        self.forget(id);
        for (projects, archived) in [
            (&mut self.state.projects, self.state.archived),
            (&mut self.state.archived_projects, true),
        ] {
            if let Some(row) = Arc::make_mut(projects)
                .iter_mut()
                .find(|row| row.info.project.id.as_str() == project)
            {
                let limit = PAGE.max(row.rows.len() as u32);
                load_rows(&self.directory, row, archived, limit)?;
            }
        }
        if was_focused && matches!(operation, LibraryAction::Archive | LibraryAction::Delete) {
            let next_id = self
                .next_session_id(project)
                .or_else(|| self.any_session_id());
            if let Some(next) = next_id {
                self.open_session(&next)?;
            }
        }
        Ok(())
    }

    fn apply_library(&self, project: &str, id: &str, operation: LibraryAction) -> Result {
        let client = match self.clients.get(id) {
            Some(live) => live.client.clone(),
            None => self.temporary(project)?,
        };
        if client.project_id() != project {
            return Err("Session belongs to another project".into());
        }
        match operation {
            LibraryAction::Archive => client.archive_session(id).map(|_| ()),
            LibraryAction::Restore => client.restore_session(id),
            LibraryAction::Delete => {
                match client.delete_session(id) {
                    Ok(_) => Ok(()),
                    Err(_)
                        if self.state.sessions.get(id).is_some_and(|s| {
                            s.main.transcript.0.is_empty() && s.drawer.is_none()
                        }) && client
                            .list_sessions()
                            .is_ok_and(|rows| rows.iter().all(|r| r.id != id)) =>
                    {
                        Ok(())
                    }
                    Err(err) => Err(err),
                }
            }
            LibraryAction::DeleteArchived => client.delete_archived_session(id),
        }
    }

    fn next_session_id(&self, project: &str) -> Option<String> {
        if let Some(open) = self
            .state
            .sessions
            .values()
            .find(|s| s.project == project)
            .map(|s| s.id.clone())
        {
            return Some(open);
        }
        self.state
            .projects
            .iter()
            .find(|p| p.info.project.id.as_str() == project)
            .and_then(|p| p.rows.first())
            .map(|r| r.summary.id.clone())
    }

    fn any_session_id(&self) -> Option<String> {
        if let Some(open) = self
            .state
            .sessions
            .values()
            .find(|s| s.read_only_reason.is_none())
            .map(|s| s.id.clone())
        {
            return Some(open);
        }
        if let Some(writable) = self
            .state
            .projects
            .iter()
            .filter(|p| p.read_only_reason.is_none())
            .flat_map(|p| p.rows.iter())
            .max_by_key(|r| r.summary.updated_at)
            .map(|r| r.summary.id.clone())
        {
            return Some(writable);
        }
        if let Some(open) = self.state.sessions.keys().next() {
            return Some(open.clone());
        }
        self.state
            .projects
            .iter()
            .flat_map(|p| p.rows.iter())
            .max_by_key(|r| r.summary.updated_at)
            .map(|r| r.summary.id.clone())
    }

    pub(super) fn fork(
        &mut self,
        id: &str,
        target: Option<String>,
        index: Option<usize>,
    ) -> Result {
        let client = self.client(id)?;
        if self.session(id)?.busy() || self.session(id)?.syncing {
            return Err("Session has active work".into());
        }
        let result = match target {
            Some(project) => client.fork_to_project(&project, index)?,
            None => client.fork_session(index)?,
        };
        self.forget(id);
        self.track(client)?;
        self.session(&result.session_id)?
            .main
            .transcript
            .notice(result.notice);
        self.refresh(false)
    }
}

fn load_rows(directory: &Directory, row: &mut ProjectRow, archived: bool, limit: u32) -> Result {
    let mut rows = directory
        .sessions(row.info.project.id.as_str(), archived, limit + 1, 0)
        .map_err(|e| e.to_string())?;
    row.has_more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    row.rows = Arc::new(rows);
    Ok(())
}

pub(super) fn apply_model_settings(
    session: &mut Session,
    settings: &jarvix_transport::ModelSettings,
) {
    session.model.clone_from(&settings.label);
    session.model_spec.clone_from(&settings.spec);
    session.effort = settings.options.reasoning_effort;
    session.context_window = settings.compaction.context_window;
}

fn refresh_binding(session: &mut Session, client: &Client) -> Result {
    let reloaded = client
        .resume_session_with_reload(&session.id)
        .inspect_err(|error| {
            session.read_only_reason = Some(error.clone());
        })?;
    session.read_only_reason = client.read_only_reason();
    let model = client.model();
    if reloaded
        || session
            .models
            .as_ref()
            .is_none_or(|m| m.roles != model.roles)
    {
        session.models = Some(Arc::new(client.list_models()));
    }
    if reloaded {
        session.roots = client.roots();
        session.set_fork_points(&client.list_fork_points());
    }
    session.apply_goal(client.goal());
    apply_model_settings(session, &model);
    match (&mut session.drawer, client.btw_snapshot()) {
        (Some(drawer), Some(snapshot)) => {
            drawer.id = snapshot.id;
            drawer.model = snapshot.model_label;
        }
        (None, Some(snapshot)) => session.drawer = Some(snapshot.into()),
        (Some(drawer), None) if drawer.id == Drawer::DRAFT_ID => {
            drawer.model.clone_from(&session.model);
        }
        (_, None) if session.read_only_reason.is_none() => session.drawer = None,
        _ => {}
    }
    Ok(())
}

pub(super) fn update_agents(s: &mut Session, client: &Client) {
    let agents = Arc::make_mut(&mut s.agents);
    for agent in agents.values_mut() {
        agent.live = None;
    }
    for (live, conversation) in client.subagents() {
        let history = conversation.message_snapshot();
        let transcript = Transcript::live(
            &history,
            live.pending.uncommitted(&history),
            &live.live_step,
        );
        agents.insert(
            live.id.clone(),
            Agent {
                name: live.name.clone().unwrap_or_else(|| live.id.clone()),
                live: Some(live),
                transcript,
            },
        );
    }
}

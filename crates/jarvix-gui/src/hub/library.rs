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
            return self.resume(&id);
        }
        let first_writable = self
            .state
            .projects
            .iter()
            .find(|p| p.read_only_reason.is_none())
            .map(|p| p.info.project.id.to_string());
        if let Some(pid) = first_writable {
            return self.create(&pid);
        }
        let latest_any = self
            .state
            .projects
            .iter()
            .flat_map(|p| p.rows.iter())
            .max_by_key(|r| r.summary.updated_at)
            .map(|r| r.summary.id.clone());
        if let Some(id) = latest_any {
            return self.resume(&id);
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
            let id = info.project.id.as_str();
            let limit = previous
                .iter()
                .find(|p| p.info.project.id == info.project.id)
                .map_or(PAGE, |p| PAGE.max(p.rows.len() as u32));
            let mut rows = self
                .directory
                .sessions(id, archived, limit + 1, 0)
                .map_err(|e| e.to_string())?;
            let has_more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            projects.push(ProjectRow {
                read_only_reason: info.read_only_reason(),
                info,
                rows: Arc::new(rows),
                has_more,
            });
        }
        Ok(projects)
    }

    pub(super) fn refresh(&mut self, archived: bool) -> Result {
        let previous = if archived == self.state.archived {
            self.state.projects.as_slice()
        } else {
            &[]
        };
        self.state.projects = self.project_rows(previous, archived)?;
        self.state.archived = archived;
        let mut errors = vec![];
        for (id, session) in &mut self.state.sessions {
            let client = &self.clients[id].client;
            if let Err(error) = rebind(session, client) {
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
        self.state.archived_projects = self.project_rows(&self.state.archived_projects, true)?;
        Ok(())
    }

    pub(super) fn more(&mut self, project: &str, archive_tab: bool) -> Result {
        let archived = archive_tab || self.state.archived;
        let projects = if archive_tab {
            &mut self.state.archived_projects
        } else {
            &mut self.state.projects
        };
        let row = projects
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
                    if let Some(row) = self
                        .state
                        .projects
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
                    .sessions
                    .values()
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
            self.create(&pid)?;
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
    pub(super) fn create(&mut self, project: &str) -> Result {
        let client = self.temporary(project)?;
        self.track(client)?;
        if self.state.archived {
            self.refresh(false)?;
        }
        Ok(())
    }
    pub(super) fn resume(&mut self, id: &str) -> Result {
        if self.state.sessions.contains_key(id) {
            self.state.focus(id);
            self.publish();
            let client = self.clients[id].client.clone();
            if let Some(session) = self.state.sessions.get_mut(id) {
                rebind(session, &client)?;
            }
        } else {
            let client = self
                .directory
                .client(PathBuf::new(), SessionStart::Resume(Some(id.to_owned())))?;
            self.track(client)?;
        }
        Ok(())
    }
    fn track(&mut self, client: Client) -> Result {
        let id = client.session_id();
        let project = client.project_id();
        let indexed = self
            .state
            .projects
            .iter()
            .flat_map(|p| p.rows.iter())
            .find(|r| r.summary.id == id);
        let title = indexed.and_then(|r| r.summary.title.clone());
        let generating = indexed.is_some_and(|r| r.summary.title_generating);
        let model_settings = client.model();
        let models_snap = Arc::new(client.list_models());
        let skills = Arc::new(client.list_skills());
        let goal = client.goal();
        let mut session = Session {
            id: id.clone(),
            project,
            title,
            generating,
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
            skills,
            ..Default::default()
        };
        session.load_history(&client.history());
        apply_model_settings(&mut session, &model_settings);
        let mut agents = BTreeMap::new();
        for saved in client.children()? {
            if let Some((id, name)) = saved.child() {
                agents.insert(
                    id.into(),
                    Agent {
                        name: name.unwrap_or(id).to_owned(),
                        live: None,
                        transcript: Transcript::history(&saved.messages()),
                    },
                );
            }
        }
        session.agents = Arc::new(agents);
        update_agents(&mut session, &client);
        self.state.settings.prompt_prediction = client.prompt_prediction_enabled();
        self.state.settings.permission_mode = client.permission_mode();
        self.subscribe(client);
        self.state.sessions.insert(id.clone(), session);
        self.state.focus(&id);
        Ok(())
    }
    pub(super) fn forget(&mut self, id: &str) {
        self.clients.remove(id);
        self.state.sessions.remove(id);
        self.notify.forget(id);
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
        let was_focused = self.state.focused.as_deref() == Some(id);
        let client = if let Some(live) = self.clients.get(id) {
            live.client.clone()
        } else {
            self.temporary(project)?
        };
        if client.project_id() != project {
            return Err("Session belongs to another project".into());
        }
        let is_empty_live = self
            .state
            .sessions
            .get(id)
            .is_some_and(|s| s.main.transcript.0.is_empty() && s.drawer.is_none());
        let previous = self.state.clone();
        match operation {
            LibraryAction::Archive | LibraryAction::Delete => {
                if let Some(row) = self
                    .state
                    .projects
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
                    }
                }
            }
            LibraryAction::Restore | LibraryAction::DeleteArchived => {
                if let Some(row) = self
                    .state
                    .archived_projects
                    .iter_mut()
                    .find(|p| p.info.project.id.as_str() == project)
                {
                    Arc::make_mut(&mut row.rows).retain(|r| r.summary.id != id);
                }
            }
        }
        self.publish();

        let op_result = match operation {
            LibraryAction::Archive => client.archive_session(id).map(|_| ()),
            LibraryAction::Restore => client.restore_session(id),
            LibraryAction::Delete => match client.delete_session(id) {
                Ok(_) => Ok(()),
                Err(_)
                    if is_empty_live
                        && client
                            .list_sessions()
                            .is_ok_and(|rows| rows.iter().all(|r| r.id != id)) =>
                {
                    Ok(())
                }
                Err(err) => Err(err),
            },
            LibraryAction::DeleteArchived => client.delete_archived_session(id),
        };
        if let Err(error) = op_result {
            self.state = previous;
            return Err(error);
        }
        self.forget(id);
        self.refresh(self.state.archived)?;
        if matches!(
            self.state.overlay,
            Some(Overlay::Settings {
                tab: SettingsTab::Archived
            })
        ) || !self.state.archived_projects.is_empty()
        {
            self.refresh_archived()?;
        }
        if was_focused && matches!(operation, LibraryAction::Archive | LibraryAction::Delete) {
            let next_id = self
                .next_session_id(project)
                .or_else(|| self.any_session_id());
            if let Some(next) = next_id {
                self.resume(&next)?;
            }
        }
        Ok(())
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

pub(super) fn apply_model_settings(
    session: &mut Session,
    settings: &jarvix_transport::ModelSettings,
) {
    session.model.clone_from(&settings.label);
    session.model_spec.clone_from(&settings.spec);
    session.effort = settings.options.reasoning_effort;
    session.context_window = settings.compaction.context_window;
}

pub(super) fn rebind(session: &mut Session, client: &Client) -> Result {
    if session.busy() || session.syncing {
        return Ok(());
    }
    let reloaded = client
        .resume_session_with_reload(&session.id)
        .inspect_err(|error| {
            session.read_only_reason = Some(error.clone());
        })?;
    session.roots = client.roots();
    session.read_only_reason = client.read_only_reason();
    session.skills = Arc::new(client.list_skills());
    session.models = Some(Arc::new(client.list_models()));
    if reloaded {
        session.set_fork_points(&client.list_fork_points());
    }
    session.apply_goal(client.goal());
    apply_model_settings(session, &client.model());
    match (&mut session.drawer, client.btw_snapshot()) {
        (Some(drawer), Some(snapshot)) => {
            drawer.id = snapshot.id;
            drawer.model = snapshot.model_label;
        }
        (None, Some(snapshot)) => session.drawer = Some(snapshot.into()),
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
        let mut history = conversation.messages();
        let committed = history.len();
        live.pending.append_uncommitted(&mut history);
        let transcript = Transcript::live(&history, committed, &live.live_step);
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

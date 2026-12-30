use super::*;
use jarvix_transport::{GoalState, UserMessage, view_image::load_image_from_path};

pub(super) struct Launch {
    pub(super) client: Client,
    pub(super) draft: Composer,
    pub(super) optimistic: std::ops::Range<usize>,
}

impl Live {
    pub(super) fn send_prompt(
        &self,
        session: &mut Session,
        draft: Composer,
        optimistic: std::ops::Range<usize>,
    ) -> Result {
        if let Err(error) = self.launches.send(Launch {
            client: self.client.clone(),
            draft,
            optimistic,
        }) {
            let launch = error.0;
            session.rollback(launch.draft, launch.optimistic);
            return Err("Session closed".into());
        }
        Ok(())
    }
}

impl Hub {
    fn launch(&mut self, id: &str, draft: Composer) -> Result {
        let session = self.state.sessions.get_mut(id).ok_or("Session closed")?;
        if session.starting || session.main.turn.is_some() || session.compacting {
            return Err("A turn is running".into());
        }
        let log = &mut session.main.transcript;
        let start = log.0.len();
        log.message(&draft.message());
        let optimistic = start..log.0.len();
        session.main.composer = Composer::default();
        session.starting = true;
        self.clients[id].send_prompt(session, draft, optimistic)?;
        self.publish();
        Ok(())
    }

    pub(super) fn command(&mut self, id: &str, command: Command) -> Result {
        use Command::*;
        if let Some(draft) = self.state.drafts.get_mut(id)
            && draft.session.starting
        {
            if matches!(command, Interrupt | InterruptBtw) {
                Arc::make_mut(draft).session.main.stopping = true;
            }
            return Ok(());
        }
        if self.state.focused.as_deref() == Some(id)
            && matches!(
                command,
                DismissCompletion(Pane::Main) | SwitchModel(..) | Rewind(..)
            )
        {
            self.clear_prediction(Some(id));
        }
        let client = self.clients.get(id).map(|live| live.client.clone());
        let session = self.session(id)?;
        let client = client.as_ref().ok_or("Send a message first");
        match command {
            Edit { pane, text, cursor } => self.edit(id, pane, text, cursor)?,
            Accept(pane, index) => {
                session.chat_mut(pane)?.composer.accept(index);
                self.searches.remove(&(id.to_owned(), pane));
            }
            DismissCompletion(pane) => {
                session.chat_mut(pane)?.composer.dismiss_completion();
                self.searches.remove(&(id.to_owned(), pane));
            }
            Paste(pane) => self.paste(id, pane, &mut input::DesktopClipboard)?,
            Attach(pane, path) => {
                let root = session.roots.first().ok_or("No available workspace")?;
                let image = load_image_from_path(root, &path)?;
                Arc::make_mut(&mut session.chat_mut(pane)?.composer.attachments)
                    .push(image.content);
            }
            RemoveImage(pane, index) => {
                let images = Arc::make_mut(&mut session.chat_mut(pane)?.composer.attachments);
                if index < images.len() {
                    images.remove(index);
                }
            }
            Submit(pane) => self.submit(id, pane)?,
            Steer(user) => {
                let client = client?;
                let turn = session.main.turn.ok_or("Turn ended")?;
                let prompt = user.text_body();
                let label = if prompt.trim().is_empty() {
                    self.state.locale.image_chip(1)
                } else {
                    prompt.trim().chars().take(64).collect()
                };
                self.session(id)?
                    .main
                    .pending_steers
                    .push_back(label.into());
                self.publish();
                if let Err(error) = client.steer(turn, &prompt, user) {
                    self.session(id)?.main.pending_steers.pop_back();
                    return Err(error.to_string());
                }
            }
            Interrupt => {
                let client = client?;
                session.queued.clear();
                let turn = session.main.turn;
                let goal = session.goal.is_some();
                session.main.stopping =
                    session.starting || turn.is_some() || session.reviewing_turn.is_some();
                if session.starting {
                    return Ok(());
                }
                self.publish();
                if goal {
                    client.interrupt_goal();
                } else if let Some(turn) = turn {
                    self.session(id)?.main.stopping = client.interrupt(turn);
                } else {
                    client.interrupt_subagents();
                }
            }
            Respond { request, answers } => {
                let client = client?;
                client.respond_ask_user(request, answers)?;
                session.main.ask = client.pending_ask_user();
            }
            Filter(filter) => session.filter = filter,
            EditAgentDraft(agent, text) => {
                let drafts = Arc::make_mut(&mut session.agent_drafts);
                if text.is_empty() {
                    drafts.remove(&agent);
                } else {
                    drafts.insert(agent, text);
                }
            }
            SubmitAgentDraft(agent) => {
                let Some(text) = session
                    .agent_drafts
                    .get(&agent)
                    .filter(|text| !text.trim().is_empty())
                else {
                    return Ok(());
                };
                let message = UserMessage::text(text);
                let previous = session.agent_drafts.clone();
                Arc::make_mut(&mut session.agent_drafts).remove(&agent);
                if let Err(error) = self.command(id, SendToSubagent(agent, message)) {
                    self.session(id)?.agent_drafts = previous;
                    return Err(error);
                }
            }
            SendToSubagent(agent, message) => {
                let client = client?;
                let previous = session.agents.clone();
                if let Some(target) = Arc::make_mut(&mut session.agents).get_mut(&agent) {
                    target.transcript.message(&message);
                }
                self.publish();
                if let Err(error) = client.send_to_subagent(&agent, message) {
                    self.session(id)?.agents = previous;
                    return Err(error);
                }
            }
            InterruptSubagents => client?.interrupt_subagents(),
            Slash(action) => {
                let session = self.session(id)?;
                if session.running() && action.needs_idle() {
                    session.queued.push_back(action);
                } else {
                    self.slash(id, action)?;
                }
            }
            SetGoal(text) => self.apply_goal_op(id, client?, GoalOp::Set(text), false)?,
            PauseGoal => self.apply_goal_op(id, client?, GoalOp::Pause, false)?,
            ClearGoal => self.apply_goal_op(id, client?, GoalOp::Clear, false)?,
            Fork { index, project } => self.fork(id, project, index)?,
            Rewind(checkpoint, mode) => {
                let client = client?;
                let result = client.rewind(&checkpoint, mode)?;
                if let Some(messages) = result.history {
                    session.load_history(&messages);
                } else {
                    session.set_fork_points(&client.list_fork_points());
                }
                if let Some(prefill) = result.prefill {
                    session.main.composer = Composer {
                        text: prefill,
                        ..Default::default()
                    };
                }
                session.main.tokens = client.context_tokens();
                session.main.transcript.notice(result.notice);
                session.apply_goal(client.goal());
                session.filter = Default::default();
                library::update_agents(session, client);
                self.state.overlay = None;
            }
            Title => {
                let client = client?;
                if !session.generating {
                    session.generating = true;
                    self.publish();
                    let result = client.generate_session_title(id, true);
                    self.session(id)?.generating = matches!(result, Ok(true));
                    result?;
                }
            }
            OpenBtw => {
                if session.drawer.is_none() {
                    session.drawer = Some(match client {
                        Ok(client) => client.open_btw()?.into(),
                        Err(_) => Drawer {
                            id: Drawer::DRAFT_ID,
                            model: session.model.clone(),
                            chat: Chat::default(),
                            confirm_close: false,
                        },
                    });
                }
                if let Some(drawer) = &mut session.drawer {
                    session.btw_open_seq = session.btw_open_seq.wrapping_add(1);
                    drawer.confirm_close = false;
                }
                self.publish();
            }
            SendBtw(user) => {
                let client = client?;
                if let Some(drawer) = &mut session.drawer
                    && drawer.id == Drawer::DRAFT_ID
                {
                    let snapshot = client.open_btw()?;
                    drawer.id = snapshot.id;
                    drawer.model = snapshot.model_label;
                }
                let optimistic_len = {
                    let chat = session.chat_mut(Pane::Btw)?;
                    let len = chat.transcript.0.len();
                    chat.transcript.message(&user);
                    len
                };
                self.publish();
                let result = client.send_btw_message(user.text_body(), user.content);
                let chat = self.session(id)?.chat_mut(Pane::Btw)?;
                match result {
                    Ok(turn) => chat.turn = Some(turn),
                    Err(error) => {
                        let end = chat.transcript.0.len();
                        Arc::make_mut(&mut chat.transcript.0).drain(optimistic_len..end);
                        return Err(error);
                    }
                }
            }
            InterruptBtw => {
                if let Some(drawer) = &mut session.drawer
                    && let Some(turn) = drawer.chat.turn
                {
                    let client = client?;
                    drawer.chat.stopping = true;
                    let drawer_id = drawer.id;
                    self.publish();
                    if !client.interrupt_btw(drawer_id, turn) {
                        self.session(id)?.chat_mut(Pane::Btw)?.stopping = false;
                    }
                }
            }
            ConfirmCloseBtw(false) => {
                if let Some(drawer) = &mut session.drawer {
                    drawer.confirm_close = false;
                }
            }
            CloseBtw | ConfirmCloseBtw(true) => {
                let Some(drawer) = &mut session.drawer else {
                    return Ok(());
                };
                let chat = &drawer.chat;
                if matches!(command, CloseBtw)
                    && (!chat.transcript.0.is_empty()
                        || chat.turn.is_some()
                        || !chat.composer.text.is_empty()
                        || !chat.composer.attachments.is_empty())
                {
                    drawer.confirm_close = true;
                    return Ok(());
                }
                if drawer.id != Drawer::DRAFT_ID {
                    client?.close_btw()?;
                }
                session.drawer = None;
                self.searches.remove(&(id.to_owned(), Pane::Btw));
            }
            SwitchModel(spec, effort) => self.switch_model(id, &spec, effort)?,
        }
        Ok(())
    }
    pub(super) fn submit(&mut self, id: &str, pane: Pane) -> Result {
        let is_draft = self.state.is_draft(id);
        if self.searches.remove(&(id.to_owned(), pane)).is_some() {
            self.session(id)?
                .chat_mut(pane)?
                .composer
                .dismiss_completion();
        }
        let session = self.session(id)?;
        let draft = session.chat_mut(pane)?.composer.clone();
        if draft.text.trim().is_empty() && draft.attachments.is_empty() {
            return Ok(());
        }
        let slash = (pane == Pane::Main)
            .then(|| Slash::parse(&draft.text))
            .flatten();
        if !draft.attachments.is_empty()
            && matches!(slash, Some(ref action) if !matches!(action, Slash::Btw(_)))
        {
            return Err("This command does not accept images".into());
        }
        if is_draft
            && match &slash {
                None => true,
                Some(Slash::Btw(question)) => question.is_some() || !draft.attachments.is_empty(),
                Some(Slash::Goal(text)) => !matches!(text.as_str(), "" | "pause" | "clear"),
                _ => false,
            }
        {
            return self.prepare_draft(id, pane, pane == Pane::Main && slash.is_none());
        }
        let mut record = true;
        let action = if pane == Pane::Btw {
            Command::SendBtw(draft.message())
        } else if let Some(Slash::Btw(question)) = slash {
            if question.is_some() || !draft.attachments.is_empty() {
                Command::SendBtw(UserMessage::with_images(
                    question.unwrap_or_default(),
                    draft.attachments.as_ref().clone(),
                ))
            } else {
                record = false;
                Command::OpenBtw
            }
        } else if let Some(slash) = slash {
            record = matches!(
                slash,
                Slash::Compact(Some(_)) | Slash::Sessions(Some(_)) | Slash::Goal(_)
            );
            Command::Slash(slash)
        } else if let Some(target) = session.recipient() {
            Command::SendToSubagent(target.into(), draft.message())
        } else if session.main.turn.is_some() {
            Command::Steer(draft.message())
        } else {
            return self.launch(id, draft);
        };
        let prev_composer = std::mem::take(&mut self.session(id)?.chat_mut(pane)?.composer);
        let open = if pane == Pane::Main && matches!(action, Command::SendBtw(_)) {
            self.command(id, Command::OpenBtw)
        } else {
            Ok(())
        };
        if let Err(error) = open.and_then(|()| self.command(id, action)) {
            if let Ok(s) = self.session(id)
                && let Ok(chat) = s.chat_mut(pane)
                && chat.composer.text.is_empty()
                && chat.composer.attachments.is_empty()
            {
                chat.composer = prev_composer;
            }
            return Err(error);
        }
        if record {
            self.remember(&draft.text);
        }
        Ok(())
    }
    pub(super) fn run_queue(&mut self, id: &str) -> Result {
        while let Some(session) = self.state.sessions.get_mut(id) {
            if session.running()
                || self.state.focused.as_deref() != Some(id)
                || self.state.opening.is_some()
                || self.state.overlay.is_some()
            {
                break;
            }
            let Some(command) = session.queued.pop_front() else {
                break;
            };
            self.slash(id, command)?;
        }
        Ok(())
    }
    fn slash(&mut self, id: &str, action: Slash) -> Result {
        match action {
            Slash::Archive => self.open_settings(SettingsTab::Archived)?,
            Slash::Sessions(None) => self.refresh(false)?,
            Slash::Sessions(Some(target)) => self.resume(&target)?,
            Slash::New => {
                let project = self.session(id)?.project.clone();
                self.open_draft(&project)?;
            }
            Slash::Exit => self.state.quitting = true,
            Slash::Subagents => {
                let s = self.session(id)?;
                s.cluster_toggle = !s.cluster_toggle;
            }
            Slash::Settings(tab) => self.open_settings(tab)?,
            Slash::Fork => {
                self.state.overlay = Some(Overlay::Fork {
                    session: id.into(),
                    points: Arc::new(self.client(id)?.list_fork_points()),
                })
            }
            Slash::Goal(_) if self.state.is_draft(id) => {
                let notice = self.state.locale.goal_status_notice(None);
                self.session(id)?.main.transcript.notice(notice);
            }
            Slash::Goal(args) => self.goal(id, &self.client(id)?, args)?,
            Slash::Rewind => {
                self.state.overlay = Some(Overlay::Rewind {
                    session: id.into(),
                    entries: Arc::new(self.client(id)?.list_checkpoints()),
                })
            }
            Slash::Compact(focus) => {
                let client = self.client(id)?;
                self.session(id)?.compacting = true;
                self.publish();
                let rx = match client.compact(focus) {
                    Ok(rx) => rx,
                    Err(error) => {
                        self.session(id)?.compacting = false;
                        return Err(error);
                    }
                };
                let tx = self.outgoing.clone();
                let id = id.to_owned();
                self.jobs.spawn(async move {
                    let result = match rx.await {
                        Ok(Ok(outcome)) => Ok(format!(
                            "Compacted · {} → {} tokens",
                            outcome.before_tokens, outcome.after_tokens
                        )),
                        Ok(Err(error)) => Err(error.to_string()),
                        Err(error) => Err(error.to_string()),
                    };
                    let _ = tx.send(Update::Compacted(id, result));
                });
            }
            Slash::Btw(question) => {
                self.command(id, Command::OpenBtw)?;
                if let Some(question) = question {
                    self.command(id, Command::SendBtw(UserMessage::text(question)))?;
                }
            }
        }
        Ok(())
    }
    fn goal(&mut self, id: &str, client: &Client, args: String) -> Result {
        let op = match args.trim() {
            "" => GoalOp::Show,
            "pause" => GoalOp::Pause,
            "clear" => GoalOp::Clear,
            text => GoalOp::Set(text.to_owned()),
        };
        self.apply_goal_op(id, client, op, true)
    }

    fn apply_goal_op(
        &mut self,
        id: &str,
        client: &Client,
        op: GoalOp,
        show_notice: bool,
    ) -> Result {
        let was_reviewing = self.session(id)?.reviewing_turn.is_some();
        let mutated = !matches!(op, GoalOp::Show);
        let stopped_review = was_reviewing && matches!(op, GoalOp::Pause | GoalOp::Clear);
        let session = self.session(id)?;
        match &op {
            GoalOp::Pause => {
                session.goal = session
                    .goal
                    .take()
                    .map(|goal| goal.paused("Paused by user".into()))
            }
            GoalOp::Clear => session.goal = None,
            GoalOp::Set(text) => session.goal = Some(GoalState::active(text.trim().to_owned())),
            GoalOp::Show => {}
        }
        if mutated {
            session.reviewing_turn = None;
            self.publish();
        }
        let result = match op {
            GoalOp::Show => Ok(client.goal()),
            GoalOp::Pause => client.pause_goal(),
            GoalOp::Clear => client.clear_goal(),
            GoalOp::Set(text) => client.set_goal(text),
        };
        let snapshot = match result {
            Ok(snapshot) => snapshot,
            Err(error) => {
                if let Ok(session) = self.session(id) {
                    session.apply_goal(client.goal());
                }
                return Err(error);
            }
        };
        if mutated {
            self.notify.mark_manual_goal_change(id, stopped_review);
        }
        let locale = self.state.locale;
        let session = self.session(id)?;
        session.apply_goal(snapshot);
        if show_notice {
            let notice = locale.goal_status_notice(session.goal.as_ref());
            session.main.transcript.notice(notice);
        }
        Ok(())
    }
}

enum GoalOp {
    Show,
    Set(String),
    Pause,
    Clear,
}

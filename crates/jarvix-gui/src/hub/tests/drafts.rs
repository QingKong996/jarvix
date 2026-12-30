use super::*;

pub(super) async fn wait_for_defaults(hub: &mut Hub) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while hub.state.active().unwrap().models.is_none() {
            let update = hub.incoming.recv().await.unwrap();
            hub.update(update).unwrap();
        }
    })
    .await
    .unwrap();
}

fn new_page(hub: &mut Hub, project: &str) -> String {
    hub.dispatch(Action::New(project.into())).unwrap();
    let page = hub.state.active().unwrap();
    assert_eq!(page.project, project);
    assert!(hub.state.is_draft(&page.id));
    page.id.clone()
}

fn type_prompt(hub: &mut Hub, id: &str, text: &str) {
    hub.dispatch(Action::Session(
        id.into(),
        Command::Edit {
            pane: Pane::Main,
            text: text.into(),
            cursor: text.len(),
        },
    ))
    .unwrap();
}

pub(super) async fn process_until(hub: &mut Hub, done: impl Fn(&Update) -> bool) -> Result {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let update = hub.incoming.recv().await.unwrap();
            let finished = done(&update);
            hub.update(update)?;
            if finished {
                return Ok(());
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn new_pages_keep_each_project_prompt_in_memory_without_opening_clients() {
    let mut f = Fixture::new();
    let root = tempdir().unwrap();
    let other = add_project(&mut f.hub, &root, "Other");
    let hub = &mut f.hub;
    let first = new_page(hub, &f.project);
    assert!(hub.state.active().unwrap().main.transcript.0.is_empty());
    for blank in ["", " \n\t"] {
        type_prompt(hub, &first, blank);
        hub.command(&first, Command::Submit(Pane::Main)).unwrap();
        assert!(!hub.state.active().unwrap().starting);
    }
    let text = "  项目 A\n第二行 🎨  ";
    type_prompt(hub, &first, text);
    assert_eq!(new_page(hub, &f.project), first);
    let second = new_page(hub, &other);
    assert!(hub.state.active().unwrap().main.composer.text.is_empty());
    type_prompt(hub, &second, "project B");
    assert_eq!(new_page(hub, &f.project), first);
    wait_for_defaults(hub).await;
    assert_eq!(hub.state.active().unwrap().main.composer.text, text);
    assert_eq!(new_page(hub, &other), second);
    wait_for_defaults(hub).await;
    assert_eq!(hub.state.active().unwrap().main.composer.text, "project B");
    assert_eq!(hub.state.drafts.len(), 2);
    assert!(hub.state.sessions.is_empty() && hub.clients.is_empty());
    assert!(hub.state.projects.iter().all(|row| row.rows.is_empty()));
    assert!(
        hub.directory
            .sessions(&f.project, false, 1, 0)
            .unwrap()
            .is_empty()
    );
    assert!(!f.home.path().join("history.jsonl").exists());
    assert!(
        fs::read_dir(f.home.path().join("locks"))
            .into_iter()
            .flatten()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("session-"))
    );

    let mut fresh = Hub::new(Directory::at(f.home.path()), None).unwrap();
    new_page(&mut fresh, &f.project);
    assert!(fresh.state.active().unwrap().main.composer.text.is_empty());
    hub.project(ProjectAction::Delete(other)).unwrap();
    assert!(hub.state.focused.is_none());
    assert!(hub.state.session(&second).is_none());
    assert_eq!(hub.state.session(&first).unwrap().main.composer.text, text);
}

#[tokio::test]
async fn first_submit_creates_once_and_preserves_other_project_focus_and_draft() {
    let mut f = Fixture::new();
    let root = tempdir().unwrap();
    let other = add_project(&mut f.hub, &root, "Other");
    let hub = &mut f.hub;
    let first = new_page(hub, &f.project);
    let effort = Some(jarvix_transport::ReasoningEffort::High);
    hub.command(&first, Command::SwitchModel("local::chosen".into(), effort))
        .unwrap();
    type_prompt(hub, &first, "first prompt");
    assert!(hub.clients.is_empty());
    hub.command(&first, Command::Submit(Pane::Main)).unwrap();
    hub.command(&first, Command::Submit(Pane::Main)).unwrap();
    let pending = hub.state.active().unwrap();
    assert!(pending.starting);
    assert!(pending.main.composer.text.is_empty());
    assert_eq!(pending.main.transcript.0.len(), 1);
    assert!(hub.clients.is_empty());
    assert!(
        hub.project(ProjectAction::Delete(f.project.clone()))
            .is_err()
    );
    let second = new_page(hub, &other);
    type_prompt(hub, &second, "pending");
    process_until(hub, |u| matches!(u, Update::Prepared(..)))
        .await
        .unwrap();
    assert!(hub.state.sessions.is_empty());
    hub.command(&first, Command::Submit(Pane::Main)).unwrap();
    hub.command(&first, Command::Interrupt).unwrap();
    process_until(hub, |u| matches!(u, Update::Sent(..)))
        .await
        .unwrap();
    assert_eq!(hub.clients.len(), 1);
    assert_eq!(hub.state.sessions.len(), 1);
    let id = hub.state.sessions.keys().next().unwrap().clone();
    let client = hub.client(&id).unwrap();
    assert_eq!(client.project_id(), f.project);
    assert_eq!(client.model().spec, "local::chosen");
    assert_eq!(client.model().options.reasoning_effort, effort);
    assert_eq!(hub.state.sessions[&id].main.transcript.0.len(), 1);
    assert_eq!(hub.last_prompt.as_deref(), Some("first prompt"));
    assert_eq!(hub.state.active().unwrap().id, second);
    assert_eq!(hub.state.active().unwrap().main.composer.text, "pending");
    assert!(hub.state.session(&first).is_none());
    new_page(hub, &f.project);
    assert!(hub.state.active().unwrap().main.composer.text.is_empty());
    assert_eq!(hub.clients.len(), 1);
}

#[tokio::test]
async fn draft_model_skills_files_and_navigation_work_before_first_send() {
    let mut f = Fixture::new();
    let live = f.session();
    let local = f.root.path().join(".jarvix");
    let skill = local.join("skills/project-tool");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: project-tool\ndescription: Project tool\n---\nhello",
    )
    .unwrap();
    fs::write(local.join("config.toml"), "model = 'local::project'").unwrap();
    fs::write(f.root.path().join("draft.txt"), "local").unwrap();
    let hub = &mut f.hub;
    hub.command(&live, Command::Slash(Slash::New)).unwrap();
    let id = hub.state.focused.clone().unwrap();
    type_prompt(hub, &id, "$project-t");
    wait_for_defaults(hub).await;
    let page = hub.state.active().unwrap();
    assert_eq!(page.model_spec, "local::project");
    assert_eq!(
        page.main.composer.completion.as_ref().unwrap().items,
        ["$project-tool"]
    );
    hub.command(&id, Command::Accept(Pane::Main, 0)).unwrap();
    type_prompt(hub, &id, "$project-tool @draft.txt");
    process_until(hub, |u| matches!(u, Update::Files { .. }))
        .await
        .unwrap();
    hub.command(&id, Command::Accept(Pane::Main, 0)).unwrap();
    let text = "$project-tool @draft.txt ";
    assert_eq!(hub.state.active().unwrap().main.composer.text, text);
    hub.dispatch(Action::Open(live.clone())).unwrap();
    assert!(hub.state.active().unwrap().main.composer.text.is_empty());
    hub.command(&live, Command::Slash(Slash::New)).unwrap();
    assert_eq!(hub.state.active().unwrap().main.composer.text, text);
    hub.dispatch(Action::OpenSettings(SettingsTab::Skills))
        .unwrap();
    assert!(
        hub.state
            .settings
            .skills
            .iter()
            .any(|skill| skill.name == "project-tool")
    );
    hub.dispatch(Action::Overlay(None)).unwrap();
    for command in ["/models", "/new", "/btw"] {
        type_prompt(hub, &id, command);
        hub.command(&id, Command::Submit(Pane::Main)).unwrap();
        hub.dispatch(Action::Overlay(None)).unwrap();
        assert!(!hub.state.active().unwrap().starting);
    }
    assert!(hub.state.active().unwrap().drawer.is_some());
    assert!(hub.settings_client.is_none());
    assert_eq!(hub.clients.len(), 1);
    assert!(hub.state.is_draft(&id));
}

#[tokio::test]
async fn first_side_message_opens_one_session_and_keeps_the_main_input() {
    let mut f = Fixture::new();
    let hub = &mut f.hub;
    let id = new_page(hub, &f.project);
    hub.command(&id, Command::SwitchModel("local::chosen".into(), None))
        .unwrap();
    type_prompt(hub, &id, "unfinished main message");
    hub.command(&id, Command::OpenBtw).unwrap();
    hub.edit(&id, Pane::Btw, "ask".into(), 3).unwrap();
    assert!(hub.clients.is_empty());
    assert!(
        hub.directory
            .sessions(&f.project, false, 1, 0)
            .unwrap()
            .is_empty()
    );
    hub.command(&id, Command::Submit(Pane::Btw)).unwrap();
    let pending = hub.state.active().unwrap().drawer.as_ref().unwrap();
    assert_eq!(
        pending.chat.transcript.0[0].as_ref(),
        &Block::User("ask".into())
    );
    assert!(pending.chat.composer.text.is_empty());
    process_until(hub, |u| matches!(u, Update::Prepared(..)))
        .await
        .unwrap();
    let real = hub.state.focused.clone().unwrap();
    hub.command(&real, Command::InterruptBtw).unwrap();
    assert_eq!(hub.clients.len(), 1);
    assert!(!hub.state.is_draft(&id));
    let session = hub.state.active().unwrap();
    assert_eq!(session.main.composer.text, "unfinished main message");
    let drawer = session.drawer.as_ref().unwrap();
    assert_ne!(drawer.id, Drawer::DRAFT_ID);
    assert!(drawer.chat.composer.text.is_empty());
    assert_eq!(drawer.chat.transcript.0.len(), 1);
    assert_eq!(hub.last_prompt.as_deref(), Some("ask"));
}

#[tokio::test]
async fn setting_a_goal_starts_a_session_after_local_status_commands() {
    let mut f = Fixture::new();
    let hub = &mut f.hub;
    let id = new_page(hub, &f.project);
    hub.command(&id, Command::SwitchModel("local::chosen".into(), None))
        .unwrap();
    for command in ["/goal", "/goal pause", "/goal clear"] {
        type_prompt(hub, &id, command);
        hub.command(&id, Command::Submit(Pane::Main)).unwrap();
        assert!(hub.clients.is_empty() && !hub.state.active().unwrap().starting);
    }
    type_prompt(hub, &id, "/goal check the draft");
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    process_until(hub, |u| matches!(u, Update::Prepared(..)))
        .await
        .unwrap();
    let real = hub.state.focused.clone().unwrap();
    hub.command(&real, Command::Interrupt).unwrap();
    assert_eq!(hub.clients.len(), 1);
    assert!(hub.state.active().unwrap().goal.is_some());
    assert_eq!(hub.last_prompt.as_deref(), Some("/goal check the draft"));
}

#[tokio::test]
async fn cancellation_and_open_failure_restore_draft_for_retry() {
    let mut f = Fixture::new();
    let hub = &mut f.hub;
    let id = new_page(hub, &f.project);
    wait_for_defaults(hub).await;
    type_prompt(hub, &id, "try again");
    hub.command(&id, Command::OpenBtw).unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    hub.command(&id, Command::Interrupt).unwrap();
    process_until(hub, |u| matches!(u, Update::Prepared(..)))
        .await
        .unwrap();
    assert!(hub.clients.is_empty());
    assert_eq!(hub.state.active().unwrap().main.composer.text, "try again");
    assert!(
        hub.directory
            .sessions(&f.project, false, 1, 0)
            .unwrap()
            .is_empty()
    );
    f.root.close().unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    assert!(
        process_until(hub, |u| matches!(u, Update::Prepared(..)))
            .await
            .is_err()
    );
    let page = hub.state.active().unwrap();
    assert!(!page.starting);
    assert!(page.main.transcript.0.is_empty());
    assert_eq!(page.main.composer.text, "try again");
    assert!(hub.last_prompt.is_none());
    let replacement = tempdir().unwrap();
    hub.project(ProjectAction::Repoint {
        project: f.project.clone(),
        path: replacement.path().into(),
    })
    .unwrap();
    assert_eq!(new_page(hub, &f.project), id);
    assert_eq!(hub.state.active().unwrap().main.composer.text, "try again");
}

#[tokio::test]
async fn rejected_first_message_restores_attachments_and_can_be_resent() {
    let mut f = Fixture::new();
    let hub = &mut f.hub;
    let draft = new_page(hub, &f.project);
    hub.command(
        &draft,
        Command::SwitchModel("local::text-only".into(), None),
    )
    .unwrap();
    type_prompt(hub, &draft, "try with image");
    let image = encode_rgba_image(1, 1, vec![0, 0, 0, 255]).unwrap().content;
    let composer = &mut hub.session(&draft).unwrap().main.composer;
    Arc::make_mut(&mut composer.attachments).push(image);
    let expected = composer.clone();
    hub.command(&draft, Command::Submit(Pane::Main)).unwrap();
    process_until(hub, |u| matches!(u, Update::Prepared(..)))
        .await
        .unwrap();
    assert_eq!(new_page(hub, &f.project), draft);
    assert!(hub.state.active().unwrap().starting);
    hub.command(&draft, Command::Interrupt).unwrap();
    let error = process_until(hub, |u| matches!(u, Update::Sent(..)))
        .await
        .unwrap_err();
    assert!(error.contains("image"));
    assert!(hub.clients.is_empty() && hub.state.sessions.is_empty());
    assert_eq!(hub.state.active().unwrap().main.composer, expected);
    assert!(hub.last_prompt.is_none());
    hub.command(&draft, Command::RemoveImage(Pane::Main, 0))
        .unwrap();
    hub.command(&draft, Command::Submit(Pane::Main)).unwrap();
    process_until(hub, |u| matches!(u, Update::Prepared(..)))
        .await
        .unwrap();
    hub.command(&draft, Command::Interrupt).unwrap();
    process_until(hub, |u| matches!(u, Update::Sent(..)))
        .await
        .unwrap();
    assert_ne!(hub.state.active().unwrap().id, draft);
    assert_eq!(hub.last_prompt.as_deref(), Some("try with image"));
    assert_eq!(hub.state.sessions.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "manual release timing"]
async fn measure_new_session_page() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    let mut samples = Vec::new();
    for _ in 0..11 {
        let f = Fixture::new();
        let (mut store, worker) = f.hub.start();
        store.dispatch_tracked(Action::SetWindowFocused(true));
        store.state.changed().await.unwrap();
        let start = std::time::Instant::now();
        store.dispatch(Action::New(f.project.clone()));
        store.state.changed().await.unwrap();
        samples.push(start.elapsed().as_micros());
        assert_eq!(store.state.borrow().active().unwrap().project, f.project);
        store.dispatch(Action::Quit);
        worker.await.unwrap();
    }
    samples.sort_unstable();
    tracing::info!(page_ready_us = ?samples, median_us = samples[samples.len() / 2]);
}

#[tokio::test]
async fn btw_with_a_question_submits_from_both_a_draft_and_a_live_chat() {
    for is_draft in [true, false] {
        let mut f = Fixture::new();
        let id = if is_draft {
            new_page(&mut f.hub, &f.project)
        } else {
            f.session()
        };
        let hub = &mut f.hub;
        type_prompt(hub, &id, "/btw question");
        hub.command(&id, Command::Submit(Pane::Main)).unwrap();
        if is_draft {
            process_until(hub, |u| matches!(u, Update::Prepared(..)))
                .await
                .unwrap();
        }
        let active = hub.state.focused.clone().unwrap();
        hub.command(&active, Command::InterruptBtw).unwrap();
        let session = hub.state.active().unwrap();
        assert!(session.main.transcript.0.is_empty());
        let side = &session.drawer.as_ref().unwrap().chat;
        assert_eq!(
            side.transcript.0[0].as_ref(),
            &Block::User("question".into())
        );
    }
}

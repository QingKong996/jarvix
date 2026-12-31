use super::*;
use InteractionMode::{Delegation, Normal};

#[tokio::test]
async fn projects_in_the_same_folder_have_independent_sessions_and_shared_preferences() {
    let mut f = Fixture::new();
    let normal = f.session();
    let hub = &mut f.hub;
    hub.command(&normal, Command::OpenBtw).unwrap();
    hub.dispatch(Action::Project(ProjectAction::Create {
        mode: Delegation,
        path: f.root.path().to_owned(),
        name: Some("Team".into()),
    }))
    .unwrap();
    let draft = hub.state.focused.clone().unwrap();
    assert!(hub.state.is_draft(&draft));
    let project = hub.state.active().unwrap().project.clone();
    assert_eq!(id_mode(&draft), Delegation);
    assert_eq!(hub.clients.len(), 1);
    hub.command(&draft, Command::SwitchModel("local::chosen".into(), None))
        .unwrap();
    hub.edit(&draft, Pane::Main, "plan".into(), 4).unwrap();
    hub.command(&draft, Command::Submit(Pane::Main)).unwrap();
    drafts::process_until(hub, |u| matches!(u, Update::Prepared(..)))
        .await
        .unwrap();
    hub.command(&draft, Command::Interrupt).unwrap();
    drafts::process_until(hub, |u| matches!(u, Update::Sent(..)))
        .await
        .unwrap();
    let delegated = hub.state.focused.clone().unwrap();
    assert_eq!(id_mode(&delegated), Delegation);
    assert_eq!(hub.state.sessions[&delegated].project, project);
    drafts::process_until(hub, |u| matches!(u, Update::Event(e) if e.session_id == delegated && matches!(e.event, Event::Idle(_)))).await.unwrap();
    assert_eq!(hub.state.projects.len(), 2);
    assert_eq!(hub.state.projects[0].id, project);
    assert_eq!(hub.state.projects[1].id, f.project);
    assert_eq!(hub.client(&normal).unwrap().mode(), Normal);
    assert_eq!(hub.client(&delegated).unwrap().mode(), Delegation);
    assert_eq!(
        hub.state.sessions[&normal].roots,
        hub.state.sessions[&delegated].roots
    );

    let extra = tempdir().unwrap();
    hub.project(ProjectAction::Add {
        project: project.clone(),
        path: extra.path().into(),
    })
    .unwrap();
    assert_eq!(hub.state.sessions[&delegated].roots.len(), 2);
    assert_eq!(hub.state.sessions[&normal].roots.len(), 1);
    let permission = jarvix_transport::config::PermissionMode::FullAccess;
    hub.global_settings(SettingsAction::SetPermissionMode(permission))
        .unwrap();
    assert_eq!(hub.client(&normal).unwrap().permission_mode(), permission);

    hub.command(&delegated, Command::OpenBtw).unwrap();
    hub.command(&delegated, Command::Slash(Slash::New)).unwrap();
    let fresh = hub.state.focused.clone().unwrap();
    assert_eq!(hub.state.session(&fresh).unwrap().project, project);
    let resume = |prefix: &str| Command::Slash(Slash::Sessions(Some(prefix.to_owned())));
    assert!(hub.command(&fresh, resume(&normal)).is_err());
    assert!(hub.command(&normal, resume(&delegated)).is_err());
    hub.command(&fresh, resume(&local_id(&delegated)[..12]))
        .unwrap();
    assert_eq!(hub.state.focused.as_deref(), Some(delegated.as_str()));
    assert!(hub.fork(&delegated, Some(f.project.clone()), None).is_err());
    assert!(
        hub.library(&f.project, &delegated, LibraryAction::Archive)
            .is_err()
    );
    hub.library(&project, &delegated, LibraryAction::Archive)
        .unwrap();
    hub.refresh_archived().unwrap();
    assert_eq!(hub.state.archived_projects[0].rows[0].summary.id, delegated);
    assert!(hub.state.archived_projects[1].rows.is_empty());
    assert_eq!(hub.state.projects[1].rows[0].summary.id, normal);
    hub.library(&project, &delegated, LibraryAction::Restore)
        .unwrap();
    hub.dispatch(Action::OpenNotification(delegated.clone()))
        .unwrap();
    assert_eq!(hub.state.active().unwrap().id, delegated);
    assert!(hub.state.active().unwrap().drawer.is_some());
    assert!(hub.state.sessions[&normal].drawer.is_some());
}

#[tokio::test]
async fn identical_stored_ids_route_events_and_deletes_to_their_own_mode() {
    let mut f = Fixture::new();
    let normal = f.session();
    let hub = &mut f.hub;
    hub.command(&normal, Command::OpenBtw).unwrap();
    hub.forget(&normal);
    let home = f.home.path();
    let data = home.join("delegation");
    fs::create_dir_all(data.join("sessions")).unwrap();
    let file = format!("sessions/{normal}.jsonl");
    for path in ["state.sqlite", &file] {
        fs::copy(home.join(path), data.join(path)).unwrap();
    }
    for (dir, note) in [(home, "personal"), (data.as_path(), "shared")] {
        let boards = dir.join("whiteboards");
        fs::create_dir_all(&boards).unwrap();
        fs::write(boards.join(format!("{normal}.md")), note).unwrap();
    }
    hub.refresh(false).unwrap();
    let delegated = scoped_id(Delegation, &normal);
    let project = scoped_id(Delegation, &f.project);
    hub.resume(&delegated).unwrap();
    assert!(hub.state.active().unwrap().drawer.is_none());
    hub.resume(&normal).unwrap();
    assert!(hub.state.active().unwrap().drawer.is_some());
    assert_eq!(&*hub.state.sessions[&normal].whiteboard, "personal");
    assert_eq!(&*hub.state.sessions[&delegated].whiteboard, "shared");
    assert_eq!(hub.clients.len(), 2);
    hub.update(Update::Event(scope_event(
        Delegation,
        IdentifiedEvent {
            project_id: f.project.clone(),
            session_id: normal.clone(),
            event: Event::SessionTitle {
                session_id: normal.clone(),
                title: Some("Team".into()),
                generating: false,
            },
        },
    )))
    .unwrap();
    assert_eq!(
        hub.state.sessions[&delegated].title.as_deref(),
        Some("Team")
    );
    assert_eq!(
        hub.state.projects[0].rows[0].summary.title.as_deref(),
        Some("Team")
    );
    assert!(hub.state.projects[1].rows[0].summary.title.is_none());
    assert_eq!(hub.state.active().unwrap().id, normal);
    assert!(hub.state.active().unwrap().title.is_none());
    hub.library(&project, &delegated, LibraryAction::Delete)
        .unwrap();
    assert_eq!(hub.state.active().unwrap().id, normal);
    assert!(hub.state.projects[0].rows.is_empty());
    assert!(home.join(&file).is_file());
    assert!(!data.join(&file).exists());
}

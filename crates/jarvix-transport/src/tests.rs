use super::*;

#[tokio::test]
async fn two_clients_share_configuration_and_run_independent_turns() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let directory = Directory::at(home.path());
    let open = || {
        directory
            .client(root.path().to_owned(), SessionStart::New)
            .unwrap()
    };
    let first = open();
    let second = open();
    let project = directory.registry().resolve(root.path()).unwrap();
    assert_eq!(first.project_id(), project.project.id.as_str());
    assert_eq!(first.roots(), project.live_paths());
    assert_eq!(first.read_only_reason(), None);
    let spec = second.model().spec;
    first
        .save_provider(ProviderDraft {
            original_id: None,
            id: "custom".into(),
            name: "Local".into(),
            protocol: ProviderProtocol::Auto,
            base_url: "http://localhost:9999".into(),
            api_key: String::new(),
            api_key_env: String::new(),
        })
        .unwrap();
    first
        .save_model_detail("custom", None, "example", ModelConfig::default())
        .unwrap();
    first.set_subagent_model("custom", "example", true).unwrap();
    assert!(second.provider_models("custom").is_empty());
    second.reload_models().unwrap();
    assert!(second.provider_models("custom")[0].subagent);
    assert_eq!(second.model().spec, spec);
    second
        .switch_session_model("custom::example", None)
        .unwrap();
    assert_eq!(second.model().spec, "custom::example");
    assert_eq!(first.model().spec, spec);
    let mut streams = [first.subscribe_identified(), second.subscribe_identified()];
    for client in [&first, &second] {
        assert_eq!(client.active_turn(), None);
        let turn = client.send_prompt("hello".into(), vec![]).unwrap();
        assert_eq!(client.active_turn(), Some(turn));
        assert!(client.synced_skills().is_some());
    }
    assert_ne!(first.session_id(), second.session_id());
    assert_eq!(first.project_id(), second.project_id());
    for (client, events) in [first, second].into_iter().zip(&mut streams) {
        client.interrupt_all();
        let item = tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(item.project_id, client.project_id());
        assert_eq!(item.session_id, client.session_id());
    }
}

#[tokio::test]
async fn client_reports_unavailable_roots_for_a_reopened_project() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let directory = Directory::at(home.path());
    let project = directory.registry().resolve(root.path()).unwrap().project;
    let session = directory.0.create(&project.id, "mock");
    session
        .push(Message::User(UserMessage::text("saved")))
        .unwrap();
    let id = project.id.to_string();
    root.close().unwrap();
    let client = directory
        .client(
            home.path().to_owned(),
            SessionStart::Resume(Some(session.id().into())),
        )
        .unwrap();
    assert_eq!(client.project_id(), id);
    assert!(client.roots().is_empty());
    let reason = directory
        .registry()
        .get(&id)
        .unwrap()
        .read_only_reason()
        .unwrap();
    assert_eq!(client.read_only_reason(), Some(reason));
}

#[tokio::test]
async fn preferences_reload_between_clients_and_session_overrides_are_local() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let directory = Directory::at(home.path());
    let open = || {
        directory
            .client(root.path().to_owned(), SessionStart::New)
            .unwrap()
    };
    let first = open();
    let second = open();
    let original = first.prompt_prediction_enabled();
    first.save_prompt_prediction(!original).unwrap();
    assert_eq!(first.prompt_prediction_enabled(), !original);
    assert_eq!(second.prompt_prediction_enabled(), original);
    first.set_permission_mode(PermissionMode::FullAccess);
    assert_eq!(first.permission_mode(), PermissionMode::FullAccess);
    assert_eq!(second.permission_mode(), PermissionMode::AutoReview);
    first
        .save_permission_mode(PermissionMode::AutoReview)
        .unwrap();
    assert_eq!(first.permission_mode(), PermissionMode::AutoReview);
    first
        .save_permission_mode(PermissionMode::FullAccess)
        .unwrap();
    second.reload_models().unwrap();
    assert_eq!(second.prompt_prediction_enabled(), !original);
    assert_eq!(second.permission_mode(), PermissionMode::FullAccess);
    let saved = directory.0.create(
        &directory
            .registry()
            .resolve(root.path())
            .unwrap()
            .project
            .id,
        "mock",
    );
    saved
        .push(Message::User(UserMessage::text("earlier")))
        .unwrap();
    assert!(second.resume_session_with_reload(saved.id()).unwrap());
    assert_eq!(second.session_id(), saved.id());
    assert!(!second.resume_session_with_reload(saved.id()).unwrap());
}

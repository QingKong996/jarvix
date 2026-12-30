use super::*;
use jarvix_transport::ReasoningEffort;

#[tokio::test]
async fn skill_switch_rolls_back_and_preserves_other_projects_preferences_on_retry() {
    let mut f = Fixture::new();
    let skill = f.root.path().join(".jarvix/skills/project-tool");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: project-tool\ndescription: Project tool\n---\nhello",
    )
    .unwrap();
    let first = f.session();
    let second = f.session();
    let path = f.home.path().join("skills.json");
    let hub = &mut f.hub;
    hub.open_settings(SettingsTab::Skills).unwrap();
    let original = hub.state.settings.skills.clone();
    let mut entry = original
        .iter()
        .find(|s| s.name == "project-tool")
        .unwrap()
        .clone();
    assert!(entry.enabled);
    entry.enabled = false;
    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);
    fs::write(&path, "invalid").unwrap();
    assert!(
        hub.global_settings(SettingsAction::ApplySkills(vec![entry.clone()]))
            .is_err()
    );
    assert!(rx.borrow().settings.skills.contains(&entry));
    assert_eq!(hub.state.settings.skills, original);
    assert_eq!(hub.state.sessions[&second].skills, original);
    assert_eq!(fs::read_to_string(&path).unwrap(), "invalid");

    fs::write(&path, r#"{"disabled":["other-project"]}"#).unwrap();
    hub.global_settings(SettingsAction::ApplySkills(vec![entry.clone()]))
        .unwrap();
    for id in [&first, &second] {
        assert!(hub.state.sessions[id].skills.contains(&entry));
        assert!(hub.client(id).unwrap().list_skills().contains(&entry));
    }
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        saved["disabled"],
        serde_json::json!(["other-project", "project-tool"])
    );
}

#[tokio::test]
async fn a_failed_preferences_write_rolls_back_before_the_action_reply() {
    let mut f = Fixture::new();
    let file = f.home.path().join("blocked");
    fs::write(&file, "occupied").unwrap();
    f.hub.prefs = Some(file.join("gui.json"));
    let (store, worker) = f.hub.start();
    let reply = store.dispatch_with_result(Action::SetTheme(ThemePreference::Dark));
    assert!(!reply.await.unwrap());
    {
        let state = store.state.borrow();
        assert!(
            state
                .error
                .as_deref()
                .unwrap()
                .contains("Cannot save GUI preferences")
        );
        assert_eq!(state.theme_preference, ThemePreference::System);
    }
    assert!(
        store
            .dispatch_with_result(Action::DismissError)
            .await
            .unwrap()
    );
    assert!(store.state.borrow().error.is_none());
    shutdown(store, worker).await;
}

#[tokio::test]
async fn pending_steers_are_acknowledged_in_order_without_splitting_streamed_text() {
    let mut f = Fixture::new();
    let id = f.session();
    let turn_id = start(&f.hub.client(&id).unwrap());
    let event = |kind| TurnEvent { turn_id, kind };
    let chat = &mut f.hub.session(&id).unwrap().main;
    chat.apply(event(TurnEventKind::Started));
    chat.apply(event(TurnEventKind::TextDelta("first ".into())));
    chat.queue_steer(UserMessage::text("one"));
    chat.queue_steer(UserMessage::text("two"));
    chat.apply(event(TurnEventKind::TextDelta("reply".into())));
    assert_eq!(
        chat.transcript.0[0].as_ref(),
        &Block::Markdown("first reply".into())
    );
    chat.apply(event(TurnEventKind::WakeupDelivered(UserMessage::text(
        "update",
    ))));
    assert_eq!(chat.pending_steers.len(), 2);
    chat.apply(event(TurnEventKind::UserSteered(UserMessage::text("one"))));
    assert_eq!(chat.pending_steers.front().unwrap().label.as_ref(), "two");
    assert_eq!(
        chat.transcript.0.last().unwrap().as_ref(),
        &Block::User("one".into())
    );
    chat.stopping = true;
    chat.apply(event(TurnEventKind::Exited(TurnExitReason::Cancelled)));
    assert!(chat.pending_steers.is_empty() && !chat.stopping);
}

#[tokio::test]
async fn prompt_predictions_stay_out_of_submissions_until_accepted() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let session = hub.session(&id).unwrap();
    assert!(!session.can_predict());
    session.main.transcript.user("earlier prompt".into());
    assert!(session.can_predict());
    hub.request_prediction();
    assert!(hub.prediction.is_some());
    hub.clear_prediction(Some(&id));
    hub.session(&id).unwrap().main.composer.prediction = Some("运行测试".into());
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    let session = &hub.state.sessions[&id];
    assert!(!session.starting);
    assert_eq!(session.main.transcript.0.len(), 1);
    assert!(session.main.composer.text.is_empty());
    hub.command(&id, Command::Accept(Pane::Main, 0)).unwrap();
    let session = &hub.state.sessions[&id];
    assert_eq!(session.main.composer.text, "运行测试");
    assert!(session.main.composer.prediction.is_none());
    assert!(!session.can_predict());
    assert!(!session.starting);

    hub.edit(&id, Pane::Main, String::new(), 0).unwrap();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    hub.prediction = Some(Box::pin(async move { receiver.await.unwrap() }));
    hub.command(&id, Command::DismissCompletion(Pane::Main))
        .unwrap();
    assert!(sender.is_closed());
    assert!(hub.state.settings.prompt_prediction);
    hub.global_settings(SettingsAction::SetPromptPrediction(false))
        .unwrap();
    hub.client(&id).unwrap().reload_models().unwrap();
    assert!(!hub.client(&id).unwrap().prompt_prediction_enabled());
    hub.request_prediction();
    assert!(hub.prediction.is_none());
}

#[tokio::test]
async fn optimistic_submit_clears_draft_immediately_and_does_not_duplicate_on_sent() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;

    hub.edit(&id, Pane::Main, "hello world".into(), 11).unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();

    let session = &hub.state.sessions[&id];
    assert!(session.starting);
    assert!(session.main.composer.text.is_empty());
    assert_eq!(session.main.transcript.0.len(), 1);
    assert_eq!(
        session.main.transcript.0[0].as_ref(),
        &Block::User("hello world".into())
    );
    assert_eq!(session.display_title_for(Locale::En), "hello world");

    hub.command(&id, Command::Interrupt).unwrap();
    assert!(hub.state.sessions[&id].main.stopping);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let update = hub.incoming.recv().await.unwrap();
            let is_sent = matches!(&update, Update::Sent(sid, _, _, _) if sid == &id);
            hub.update(update).unwrap();
            if is_sent {
                break;
            }
        }
    })
    .await
    .unwrap();

    let session = &hub.state.sessions[&id];
    assert!(!session.starting);
    assert_eq!(
        session
            .main
            .transcript
            .0
            .iter()
            .filter(|b| matches!(b.as_ref(), Block::User(t) if t == "hello world"))
            .count(),
        1
    );
}

#[tokio::test]
async fn steers_appear_as_soon_as_accepted_and_commit_in_order_after_streamed_output() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let client = hub.client(&id).unwrap();
    let turn_id = client.send_prompt("start".into(), vec![]).unwrap();
    let event = |kind| TurnEvent { turn_id, kind };
    let chat = &mut hub.session(&id).unwrap().main;
    chat.apply(event(TurnEventKind::Started));
    chat.apply(event(TurnEventKind::TextDelta("in ".into())));
    for _ in 0..2 {
        hub.edit(&id, Pane::Main, "check".into(), 5).unwrap();
        hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    }
    let chat = &mut hub.session(&id).unwrap().main;
    assert!(chat.composer.text.is_empty());
    assert_eq!(chat.pending_steers.len(), 2);
    let first = chat.pending_steers[0].block.clone();
    assert_eq!(*first, Block::User("check".into()));
    chat.apply(event(TurnEventKind::TextDelta("progress".into())));
    assert_eq!(*chat.transcript.0[0], Block::Markdown("in progress".into()));
    for remaining in [1, 0] {
        chat.apply(event(TurnEventKind::UserSteered(UserMessage::text(
            "check",
        ))));
        assert_eq!(chat.pending_steers.len(), remaining);
    }
    assert!(Arc::ptr_eq(&first, &chat.transcript.0[1]));
    assert_eq!(chat.transcript.0.len(), 3);
    client.interrupt(turn_id);
}

#[tokio::test]
async fn interrupted_steers_restore_only_unconsumed_text_and_images_alongside_a_new_draft() {
    let mut f = Fixture::new();
    let id = f.session();
    let turn_id = start(&f.hub.client(&id).unwrap());
    let session = f.hub.session(&id).unwrap();
    let chat = &mut session.main;
    chat.turn = Some(turn_id);
    let image = encode_rgba_image(1, 1, vec![0, 0, 0, 255]).unwrap().content;
    let first = UserMessage::text("first");
    chat.queue_steer(first.clone());
    chat.queue_steer(UserMessage::with_images("second", vec![image.clone()]));
    chat.composer.text = "draft".into();
    session.load_history(&[jarvix_transport::Message::User(first)]);
    let chat = &mut session.main;
    assert_eq!(chat.pending_steers.len(), 1);
    assert_eq!(
        *chat.pending_steers[0].block,
        Block::User("second [Image 1]".into())
    );
    chat.apply(TurnEvent {
        turn_id,
        kind: TurnEventKind::Exited(TurnExitReason::Cancelled),
    });
    assert!(chat.pending_steers.is_empty());
    assert_eq!(chat.composer.text, "second\ndraft");
    assert_eq!(*chat.composer.attachments, vec![image]);
    assert_eq!(*chat.transcript.0[0], Block::User("first".into()));
    assert_eq!(*chat.transcript.0[1], Block::Notice("Interrupted".into()));
}

#[tokio::test]
async fn optimistic_submit_error_rolls_back_transcript_and_restores_draft() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;

    let session = hub.state.sessions.get_mut(&id).unwrap();
    session.main.transcript.user("existing".into());
    let before_len = session.main.transcript.0.len();
    session.main.transcript.user("failed prompt".into());
    session.main.transcript.notice("later event");
    session.starting = true;

    let err = hub.update(Update::Sent(
        id.clone(),
        Err("simulated failure".into()),
        Composer {
            text: "failed prompt".into(),
            ..Default::default()
        },
        before_len..before_len + 1,
    ));
    assert!(err.is_err());

    let session = &hub.state.sessions[&id];
    assert!(!session.starting);
    assert_eq!(session.main.transcript.0.len(), before_len + 1);
    assert_eq!(
        session.main.transcript.0[before_len].as_ref(),
        &Block::Notice("later event".into())
    );
    assert_eq!(
        session.main.transcript.0[0].as_ref(),
        &Block::User("existing".into())
    );
    assert_eq!(session.main.composer.text, "failed prompt");
}

#[tokio::test]
async fn optimistic_model_switch_and_subagent_toggle_publish_before_sync() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;

    hub.global_settings(SettingsAction::SaveProvider(ProviderDraft {
        original_id: None,
        id: "opt".into(),
        name: "Opt".into(),
        protocol: ProviderProtocol::Auto,
        base_url: "http://localhost:8123".into(),
        api_key: String::new(),
        api_key_env: String::new(),
    }))
    .unwrap();
    for model in ["fast", "slow"] {
        hub.global_settings(SettingsAction::SaveModel {
            provider: "opt".into(),
            original: None,
            id: model.into(),
            detail: Box::new(ModelConfig::default()),
        })
        .unwrap();
    }

    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);

    hub.command(
        &id,
        Command::SwitchModel("opt::fast".into(), Some(ReasoningEffort::High)),
    )
    .unwrap();
    assert!(Arc::ptr_eq(
        hub.state.settings.models.as_ref().unwrap(),
        hub.state.sessions[&id].models.as_ref().unwrap(),
    ));
    assert_eq!(rx.borrow().sessions[&id].model_spec, "opt::fast");
    assert_eq!(
        rx.borrow().sessions[&id].effort,
        Some(ReasoningEffort::High)
    );

    hub.global_settings(SettingsAction::AllowSubagent {
        provider: "opt".into(),
        model: "fast".into(),
        allowed: true,
    })
    .unwrap();
    let snapshot = rx.borrow();
    let models = &snapshot.settings.models.as_ref().unwrap().models;
    for (id, allowed) in [("fast", true), ("slow", false)] {
        let choice = models
            .iter()
            .find(|m| m.provider_id == "opt" && m.model_id == id)
            .unwrap();
        assert_eq!(choice.subagent, allowed);
    }
}

#[tokio::test]
async fn gui_preferences_persist_with_legacy_defaults() {
    let home = tempdir().unwrap();
    let prefs_path = home.path().join("gui.json");
    std::fs::write(&prefs_path, r#"{"locale":"en"}"#).unwrap();

    let mut hub = Hub::new(
        Directory::at(home.path()),
        Some(home.path().join("history.jsonl")),
    )
    .unwrap();
    assert_eq!(hub.state.locale_preference, LocalePreference::En);
    assert_eq!(hub.state.theme_preference, ThemePreference::System);
    assert_eq!(hub.state.sidebar_widths, SidebarWidths::default());

    hub.dispatch(Action::SetLeftSidebarWidth(326)).unwrap();
    hub.dispatch(Action::SetRightSidebarWidth(512)).unwrap();

    hub.dispatch(Action::SetTheme(ThemePreference::Dark))
        .unwrap();
    assert_eq!(hub.state.theme_preference, ThemePreference::Dark);

    hub.dispatch(Action::SetLocale(LocalePreference::ZhCn))
        .unwrap();
    assert_eq!(hub.state.locale_preference, LocalePreference::ZhCn);
    assert_eq!(hub.state.theme_preference, ThemePreference::Dark);

    let reloaded = Hub::new(
        Directory::at(home.path()),
        Some(home.path().join("history.jsonl")),
    )
    .unwrap();
    assert_eq!(reloaded.state.locale_preference, LocalePreference::ZhCn);
    assert_eq!(reloaded.state.theme_preference, ThemePreference::Dark);
    assert_eq!(
        reloaded.state.sidebar_widths,
        SidebarWidths {
            left: 326,
            right: 512
        }
    );
}

#[tokio::test]
async fn repeated_open_btw_increments_open_seq() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;

    hub.command(&id, Command::OpenBtw).unwrap();
    let seq1 = hub.state.sessions[&id].btw_open_seq;
    assert_eq!(seq1, 1);

    hub.command(&id, Command::OpenBtw).unwrap();
    let seq2 = hub.state.sessions[&id].btw_open_seq;
    assert_eq!(seq2, 2);

    hub.command(&id, Command::Slash(Slash::Btw(None))).unwrap();
    let seq3 = hub.state.sessions[&id].btw_open_seq;
    assert_eq!(seq3, 3);
}

#[tokio::test]
async fn failed_role_change_restores_the_focused_snapshot_and_preserves_background_models() {
    let mut f = Fixture::new();
    let background = f.session();
    let focused = f.session();
    let hub = &mut f.hub;
    hub.command(
        &background,
        Command::SwitchModel("local::background".into(), None),
    )
    .unwrap();
    hub.command(
        &focused,
        Command::SwitchModel("local::focused".into(), Some(ReasoningEffort::High)),
    )
    .unwrap();
    hub.open_settings(SettingsTab::Models).unwrap();
    hub.update(Update::Synced(background.clone(), Ok(1)))
        .unwrap();
    let before = hub.state.settings.models.clone().unwrap();
    assert_eq!(before.roles.main.spec, "local::focused");
    assert_eq!(before.roles.main.effort, Some(ReasoningEffort::High));
    let background_before = hub.state.sessions[&background].models.clone().unwrap();
    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);
    let error = hub.global_settings(SettingsAction::SwitchRole(
        ModelRole::Utility,
        String::new(),
        None,
    ));
    assert!(error.is_err());
    assert!(
        rx.borrow()
            .settings
            .models
            .as_ref()
            .unwrap()
            .roles
            .utility
            .spec
            .is_empty()
    );
    assert_eq!(
        hub.state.settings.models.as_ref().unwrap().roles,
        before.roles
    );
    assert_eq!(
        hub.state.sessions[&background]
            .models
            .as_ref()
            .unwrap()
            .roles,
        background_before.roles
    );
}

#[tokio::test]
async fn failed_archive_restores_focus_unread_and_overlay() {
    let mut f = Fixture::new();
    let other = f.session();
    let id = f.session();
    let hub = &mut f.hub;
    hub.session(&other).unwrap().unread = true;
    hub.state.overlay = Some(Overlay::Compact(id.clone()));
    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);
    assert!(
        hub.library(&f.project, &id, LibraryAction::Archive)
            .is_err()
    );
    assert_eq!(hub.state.focused.as_deref(), Some(id.as_str()));
    assert_eq!(rx.borrow().removing.as_ref(), Some(&id));
    assert_eq!(rx.borrow().focused.as_ref(), Some(&other));
    assert!(hub.state.removing.is_none());
    assert!(hub.state.sessions[&other].unread);
    assert!(matches!(&hub.state.overlay, Some(Overlay::Compact(target)) if *target == id));
}

#[tokio::test]
async fn failed_agent_submit_preserves_the_session_draft() {
    let mut f = Fixture::new();
    let first = f.session();
    let second = f.session();
    let hub = &mut f.hub;
    Arc::make_mut(&mut hub.session(&first).unwrap().agents).insert(
        "gone".into(),
        Agent {
            parent_agent_id: "main".into(),
            name: "Agent".into(),
            live: None,
            transcript: Transcript::default(),
        },
    );
    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);
    hub.command(
        &first,
        Command::EditAgentDraft("gone".into(), "pending".into()),
    )
    .unwrap();
    assert!(
        hub.command(&first, Command::SubmitAgentDraft("gone".into()))
            .is_err()
    );
    assert_eq!(hub.state.sessions[&first].agent_drafts["gone"], "pending");
    assert!(
        hub.state.sessions[&first].agents["gone"]
            .transcript
            .0
            .is_empty()
    );
    let preview = rx.borrow();
    assert!(preview.sessions[&first].agent_drafts.is_empty());
    assert_eq!(
        preview.sessions[&first].agents["gone"].transcript.0[0].as_ref(),
        &Block::User("pending".into())
    );
    assert!(hub.state.sessions[&second].agent_drafts.is_empty());
}

#[tokio::test]
async fn provider_selection_survives_refresh_and_is_initialized_only_in_the_provider_tab() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    hub.open_settings(SettingsTab::Models).unwrap();
    assert!(hub.state.settings.provider.is_none());
    for provider in ["first", "second"] {
        hub.global_settings(SettingsAction::SaveProvider(ProviderDraft {
            original_id: None,
            id: provider.into(),
            name: provider.into(),
            protocol: ProviderProtocol::Auto,
            base_url: format!("https://{provider}.example"),
            api_key: String::new(),
            api_key_env: String::new(),
        }))
        .unwrap();
    }
    hub.state.settings.provider = None;
    hub.open_settings(SettingsTab::Providers).unwrap();
    let selected = hub.state.settings.provider.as_deref().unwrap();
    assert!(matches!(selected, "first" | "second"));
    let other = if selected == "first" {
        "second"
    } else {
        "first"
    };
    hub.global_settings(SettingsAction::ProviderModels(other.into()))
        .unwrap();
    hub.open_settings(SettingsTab::Providers).unwrap();
    assert_eq!(hub.state.settings.provider.as_deref(), Some(other));
    let models = &hub.state.sessions[&id].models;
    assert!(Arc::ptr_eq(
        models.as_ref().unwrap(),
        hub.state.settings.models.as_ref().unwrap()
    ));
}

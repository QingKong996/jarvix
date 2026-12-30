use super::*;

#[test]
fn slash_commands_accept_only_their_supported_arguments() {
    for (text, action) in [
        ("/archive", Slash::Archive),
        ("/exit", Slash::Exit),
        ("/quit", Slash::Exit),
        ("/fork", Slash::Fork),
        ("/models", Slash::Settings(SettingsTab::Models)),
        ("/new", Slash::New),
        ("/provider", Slash::Settings(SettingsTab::Providers)),
        ("/skills", Slash::Settings(SettingsTab::Skills)),
        ("/subagents", Slash::Subagents),
    ] {
        assert_eq!(Slash::parse(text), Some(action));
        assert_eq!(Slash::parse(&format!("{text} extra")), None);
    }
    assert_eq!(
        Slash::parse(" /btw  what now? "),
        Some(Slash::Btw(Some("what now?".into())))
    );
}

#[tokio::test]
async fn prompt_history_uses_a_byte_limit_and_skips_blank_and_repeat_entries() {
    let mut f = Fixture::new();
    let exact = "é".repeat(4096);
    f.hub.remember(&exact);
    f.hub.remember(&exact);
    f.hub.remember("   ");
    f.hub.remember(&format!("{exact}x"));
    let path = f.home.path().join("history.jsonl");
    assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 1);
    assert_eq!(input::last_prompt(Some(&path)), Some(exact.clone()));
    assert_eq!(f.hub.last_prompt, Some(exact));
}

#[tokio::test]
async fn file_results_must_still_match_the_query_and_menu_kind() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let files = |query: &str| Update::Files {
        id: id.clone(),
        pane: Pane::Main,
        query: query.into(),
        items: Ok(vec!["@file.rs".into()]),
    };
    hub.edit(&id, Pane::Main, "@fi".into(), 3).unwrap();
    let menu = || &hub.state.sessions[&id].main.composer.completion;
    assert!(menu().as_ref().unwrap().searching);
    hub.update(files("f")).unwrap();
    assert!(
        hub.state.sessions[&id]
            .main
            .composer
            .completion
            .as_ref()
            .unwrap()
            .searching
    );
    hub.update(files("fi")).unwrap();
    let menu = hub.state.sessions[&id]
        .main
        .composer
        .completion
        .as_ref()
        .unwrap();
    assert!(!menu.searching);
    assert_eq!(menu.items, ["@file.rs"]);
    hub.edit(&id, Pane::Main, "/re".into(), 3).unwrap();
    hub.update(files("re")).unwrap();
    assert_eq!(
        hub.state.sessions[&id]
            .main
            .composer
            .completion
            .as_ref()
            .unwrap()
            .items,
        ["/rewind", "/resume"]
    );
}

#[tokio::test]
async fn rollback_respects_new_input_and_attachments_and_remove_checks_the_index() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let mut old = Composer::default();
    old.edit("original".into(), 8, Pane::Main, &[]);
    hub.edit(&id, Pane::Main, "new".into(), 3).unwrap();
    hub.session(&id).unwrap().rollback(old.clone(), 0..0);
    assert_eq!(hub.state.sessions[&id].main.composer.text, "new");
    let image = encode_rgba_image(1, 1, vec![0, 0, 0, 255]).unwrap().content;
    hub.edit(&id, Pane::Main, String::new(), 0).unwrap();
    let session = hub.session(&id).unwrap();
    session.main.composer.attachments = Arc::new(vec![image]);
    session.rollback(old, 0..0);
    assert!(session.main.composer.message().has_images());
    assert!(session.main.composer.text.is_empty());
    hub.command(&id, Command::RemoveImage(Pane::Main, 1))
        .unwrap();
    assert_eq!(hub.state.sessions[&id].main.composer.attachments.len(), 1);
    hub.command(&id, Command::RemoveImage(Pane::Main, 0))
        .unwrap();
    assert!(hub.state.sessions[&id].main.composer.attachments.is_empty());
}

#[tokio::test]
async fn closing_a_side_chat_with_only_an_attachment_requires_confirmation() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    hub.command(&id, Command::OpenBtw).unwrap();
    let chat = hub.session(&id).unwrap().chat_mut(Pane::Btw).unwrap();
    let image = encode_rgba_image(1, 1, vec![0, 0, 0, 255]).unwrap().content;
    chat.composer.attachments = Arc::new(vec![image]);
    hub.command(&id, Command::CloseBtw).unwrap();
    let drawer = hub.state.active().unwrap().drawer.as_ref().unwrap();
    assert!(drawer.confirm_close);
    assert_eq!(drawer.chat.composer.attachments.len(), 1);
}

#[tokio::test]
async fn queued_commands_wait_for_their_own_visible_session() {
    let mut f = Fixture::new();
    let id = f.session();
    let other = f.session();
    let hub = &mut f.hub;
    hub.session(&id).unwrap().queued.push_back(Slash::Subagents);
    hub.run_queue(&id).unwrap();
    assert_eq!(hub.state.sessions[&id].queued.len(), 1);
    hub.state.focus(&id);
    hub.state.overlay = Some(Overlay::Compact(id.clone()));
    hub.run_queue(&id).unwrap();
    assert_eq!(hub.state.sessions[&id].queued.len(), 1);
    hub.state.overlay = None;
    hub.state.opening = Some(other);
    hub.run_queue(&id).unwrap();
    assert_eq!(hub.state.sessions[&id].queued.len(), 1);
    hub.state.cancel_open();
    hub.run_queue(&id).unwrap();
    assert!(hub.state.sessions[&id].cluster_toggle);
    assert!(hub.state.sessions[&id].queued.is_empty());
}

#[tokio::test]
async fn busy_session_rejects_duplicate_launch_and_preserves_new_draft() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    hub.edit(&id, Pane::Main, "pending".into(), 7).unwrap();
    for starting in [true, false] {
        let session = hub.session(&id).unwrap();
        session.starting = starting;
        session.compacting = !starting;
        assert_eq!(hub.submit(&id, Pane::Main), Err("A turn is running".into()));
        let s = &hub.state.sessions[&id];
        assert_eq!(s.main.composer.text, "pending");
        assert!(s.main.transcript.0.is_empty());
    }
}

#[tokio::test]
async fn drawer_restores_the_active_turn_and_only_visible_history() {
    use jarvix_transport::{BtwSnapshot, Message};
    let mut f = Fixture::new();
    let id = f.session();
    let turn = start(&f.hub.client(&id).unwrap());
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"role":"system","text":"hidden"},
        {"role":"system","text":"<compaction_summary>\nsummary\n</compaction_summary>"},
        {"role":"user","content":[{"type":"text","text":"visible"}]},
    ]))
    .unwrap();
    let drawer = Drawer::from(BtwSnapshot {
        id: 7,
        model: "model".into(),
        model_label: "Utility".into(),
        options: Default::default(),
        messages,
        active_turn: Some(turn),
    });
    assert_eq!(drawer.id, 7);
    assert_eq!(drawer.model, "Utility");
    assert_eq!(drawer.chat.turn, Some(turn));
    assert_eq!(
        drawer.chat.transcript,
        Transcript::from(vec![
            Arc::new(Block::Notice("Conversation compacted".into())),
            Arc::new(Block::User("visible".into())),
        ])
    );
}

#[tokio::test]
async fn quit_waits_for_each_launch_result_even_with_other_pending_updates() {
    use std::task::{Context, Waker};

    let mut f = Fixture::new();
    let ids = [f.session(), f.session()];
    for id in &ids {
        f.hub.session(id).unwrap().starting = true;
    }
    let updates = f.hub.outgoing.clone();
    let (actions, requests) = mpsc::unbounded_channel();
    let (snapshots, state) = watch::channel(Arc::new(f.hub.state.clone()));
    actions
        .send(Request {
            sequence: 1,
            action: Action::Quit,
            feedback: Feedback::None,
        })
        .unwrap();
    let mut run = std::pin::pin!(f.hub.run(requests, snapshots));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(run.as_mut().poll(&mut cx).is_pending());
    assert!(state.borrow().quitting);
    updates.send(Update::Recover(ids[0].clone())).unwrap();
    for id in ids {
        assert!(run.as_mut().poll(&mut cx).is_pending());
        updates
            .send(Update::Sent(
                id,
                Err("cancelled".into()),
                Composer::default(),
                0..0,
            ))
            .unwrap();
    }
    assert!(run.as_mut().poll(&mut cx).is_ready());
}

#[tokio::test]
async fn idle_refreshes_usage_and_requests_predictions_only_for_the_focused_chat() {
    let mut f = Fixture::new();
    let background = f.session();
    let active = f.session();
    let hub = &mut f.hub;
    for id in [&background, &active] {
        let session = hub.session(id).unwrap();
        session.main.transcript.user("previous".into());
        session.main.tokens = u64::MAX;
    }
    for id in [&background, &active] {
        hub.update(Update::Event(IdentifiedEvent {
            project_id: f.project.clone(),
            session_id: id.clone(),
            event: Event::Idle(jarvix_transport::TurnExitReason::Completed),
        }))
        .unwrap();
        assert_eq!(
            hub.state.sessions[id].main.tokens,
            hub.client(id).unwrap().context_tokens()
        );
        assert_eq!(hub.prediction.is_some(), id == &active);
    }
}

#[tokio::test]
async fn hub_retains_a_suggestion_only_while_the_active_session_remains_eligible() {
    for (enabled, has_draft, keep) in [
        (true, false, true),
        (false, false, false),
        (true, true, false),
    ] {
        let mut f = Fixture::new();
        let mut session = Session {
            id: "chat".into(),
            ..Default::default()
        };
        session.main.transcript.user("last".into());
        session.main.composer.prediction = Some("suggestion".into());
        if has_draft {
            session.main.composer.text = "draft".into();
        }
        f.hub.state.settings.prompt_prediction = enabled;
        f.hub.state.focused = Some(session.id.clone());
        f.hub.state.sessions.insert(session.id.clone(), session);
        let (store, worker) = f.hub.start();
        let state = store.state.clone();
        shutdown(store, worker).await;
        assert_eq!(
            state.borrow().sessions["chat"]
                .main
                .composer
                .prediction
                .is_some(),
            keep
        );
    }
}

#[test]
fn blank_titles_fall_back_to_the_first_nonempty_user_prompt() {
    let mut s = Session {
        title: Some("  ".into()),
        ..Default::default()
    };
    s.main.transcript.user(" ".into());
    s.main.transcript.user("  First task  ".into());
    assert_eq!(s.display_title_for(Locale::En), "First task");
    s.title = Some("Saved".into());
    assert_eq!(s.display_title_for(Locale::En), "Saved");
}

#[test]
fn file_completion_excludes_the_workspace_root_itself() {
    let root = tempdir().unwrap();
    let roots = [root.path().to_owned()];
    assert!(input::files(&roots, "", || false).is_empty());
    fs::write(root.path().join("match.txt"), "").unwrap();
    assert_eq!(input::files(&roots, "", || false), ["@match.txt"]);
}

#[tokio::test]
async fn a_new_turn_supersedes_the_previous_one_and_rejects_its_late_output() {
    let mut f = Fixture::new();
    let id = f.session();
    let client = f.hub.client(&id).unwrap();
    let mut events = client.subscribe();
    let first = start(&client);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !matches!(events.recv().await.unwrap(), Event::Idle(_)) {}
    })
    .await
    .unwrap();
    let second = start(&client);
    assert_ne!(first, second);
    let chat = &mut f.hub.session(&id).unwrap().main;
    for turn_id in [first, second] {
        assert!(chat.apply(TurnEvent {
            turn_id,
            kind: TurnEventKind::Started
        }));
        assert_eq!(chat.turn, Some(turn_id));
    }
    assert!(!chat.apply(TurnEvent {
        turn_id: first,
        kind: TurnEventKind::TextDelta("obsolete".into()),
    }));
    assert!(chat.transcript.0.is_empty());
    assert!(chat.apply(TurnEvent {
        turn_id: second,
        kind: TurnEventKind::TextDelta("current".into()),
    }));
    assert_eq!(
        chat.transcript.0[0].as_ref(),
        &Block::Markdown("current".into())
    );

    f.hub.state.focused = None;
    let route = |hub: &mut Hub, event| {
        hub.state.route(IdentifiedEvent {
            project_id: f.project.clone(),
            session_id: id.clone(),
            event,
        });
    };
    let late = TurnEvent {
        turn_id: first,
        kind: TurnEventKind::Exited(TurnExitReason::Completed),
    };
    route(&mut f.hub, Event::Turn(late.clone()));
    let session = f.hub.session(&id).unwrap();
    assert!(!session.waiting);
    assert!(!session.unread);
    session.drawer = Some(Drawer {
        id: 7,
        model: "Utility".into(),
        confirm_close: false,
        chat: Chat {
            turn: Some(second),
            ..Default::default()
        },
    });
    route(
        &mut f.hub,
        Event::BtwTurn {
            btw_id: 7,
            event: late,
        },
    );
    assert!(!f.hub.state.sessions[&id].unread);
    route(
        &mut f.hub,
        Event::BtwTurn {
            btw_id: 7,
            event: TurnEvent {
                turn_id: second,
                kind: TurnEventKind::TextDelta("reply".into()),
            },
        },
    );
    assert!(f.hub.state.sessions[&id].unread);
}

#[tokio::test]
async fn agent_refresh_drops_stale_live_status_and_preserves_history() {
    use jarvix_transport::subagent::{SubagentListItem, SubagentStatus};

    let mut f = Fixture::new();
    let id = f.session();
    let session = f.hub.session(&id).unwrap();
    let mut transcript = Transcript::default();
    transcript.user("work".into());
    let agent = Agent {
        parent_agent_id: "main".into(),
        name: "Worker".into(),
        transcript: transcript.clone(),
        live: Some(SubagentListItem {
            parent_agent_id: "main".into(),
            depth: 2,
            id: "child".into(),
            name: Some("Worker".into()),
            status: SubagentStatus::Waiting,
            is_self: false,
            task_preview: "work".into(),
            pending: Default::default(),
            live_step: Default::default(),
            current_activity: None,
            turns_completed: 0,
            last_worked: None,
            last_reply_preview: None,
            last_error: None,
        }),
    };
    Arc::make_mut(&mut session.agents).insert("child".into(), agent);
    assert!(!session.has_running_subagents());
    assert!(!session.busy());
    let child = Arc::make_mut(&mut session.agents).get_mut("child").unwrap();
    child.live.as_mut().unwrap().status = SubagentStatus::Running;
    assert!(session.has_running_subagents());
    assert!(session.busy());
    f.hub
        .update(Update::Event(IdentifiedEvent {
            project_id: f.project.clone(),
            session_id: id.clone(),
            event: Event::SubagentsChanged,
        }))
        .unwrap();
    let session = &f.hub.state.sessions[&id];
    assert!(!session.running());
    assert!(session.agents["child"].live.is_none());
    assert_eq!(session.agents["child"].transcript, transcript);
}

#[tokio::test]
async fn forking_is_blocked_independently_by_active_work_and_catalog_sync() {
    let mut f = Fixture::new();
    let id = f.session();
    for syncing in [true, false] {
        let session = f.hub.session(&id).unwrap();
        session.syncing = syncing;
        session.waiting = !syncing;
        assert_eq!(
            f.hub.fork(&id, None, None),
            Err("Session has active work".into())
        );
        assert_eq!(f.hub.state.active().unwrap().id, id);
    }
}

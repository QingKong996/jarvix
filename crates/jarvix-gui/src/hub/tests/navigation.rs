use super::*;

async fn saved_session(f: &mut Fixture) -> String {
    let id = f.session();
    f.hub.command(&id, Command::OpenBtw).unwrap();
    f.hub.command(&id, Command::CloseBtw).unwrap();
    f.hub.forget(&id);
    tokio::task::yield_now().await;
    id
}

async fn finish_loading(hub: &mut Hub) -> Result {
    tokio::time::timeout(Duration::from_secs(10), async {
        while hub.loading_session {
            let update = hub.incoming.recv().await.unwrap();
            hub.update(update)?;
        }
        Ok(())
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_late_skill_scan_cannot_overwrite_a_new_scan_or_a_manual_change() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let previous = hub.state.sessions[&id].skills.clone();
    let old = Arc::downgrade(&hub.clients[&id].skill_scan);
    hub.rebind(&id).unwrap();
    let update = |request| Update::Skills {
        id: id.clone(),
        request,
        previous: previous.clone(),
        entries: vec![],
    };
    hub.update(update(old)).unwrap();
    assert!(Arc::ptr_eq(&previous, &hub.state.sessions[&id].skills));

    let active = Arc::downgrade(&hub.clients[&id].skill_scan);
    let edited = Arc::new(vec![]);
    hub.session(&id).unwrap().set_skills(edited.clone());
    hub.update(update(active)).unwrap();
    assert!(Arc::ptr_eq(&edited, &hub.state.sessions[&id].skills));
}

#[tokio::test]
async fn rapid_navigation_skips_stale_results_and_only_opens_the_last_target() {
    let mut f = Fixture::new();
    let first = saved_session(&mut f).await;
    let last = saved_session(&mut f).await;
    let hub = &mut f.hub;
    hub.open_session(&first).unwrap();
    hub.open_session("never-open-this-session").unwrap();
    hub.open_session(&last).unwrap();
    assert_eq!(hub.state.opening.as_ref(), Some(&last));
    assert!(hub.state.active().is_none());
    assert!(hub.clients.is_empty());
    finish_loading(hub).await.unwrap();
    assert_eq!(hub.state.active().unwrap().id, last);
    assert!(hub.state.opening.is_none());
    assert_eq!(hub.clients.len(), 1);
    assert!(!hub.clients.contains_key(&first));
    hub.resume(&first).unwrap();
    assert!(hub.state.sessions[&first].read_only_reason.is_none());
}

#[tokio::test]
async fn a_turn_that_finishes_during_navigation_marks_the_hidden_chat_and_resumes_on_failure() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    hub.session(&id).unwrap().waiting = true;
    hub.command(&id, Command::Slash(Slash::Fork)).unwrap();
    hub.open_session("unavailable-session").unwrap();
    hub.update(Update::Event(IdentifiedEvent {
        session_id: id.clone(),
        project_id: f.project,
        event: Event::Idle(TurnExitReason::Completed),
    }))
    .unwrap();
    assert!(hub.state.sessions[&id].unread);
    assert!(hub.state.overlay.is_none());
    assert!(finish_loading(hub).await.is_err());
    assert!(!hub.state.sessions[&id].unread);
    assert!(hub.state.sessions[&id].queued.is_empty());
    assert!(matches!(hub.state.overlay, Some(Overlay::Fork { .. })));
}

#[tokio::test]
async fn navigation_failure_restores_the_previous_draft_and_settings_cancel_a_pending_open() {
    let mut f = Fixture::new();
    let target = saved_session(&mut f).await;
    let hub = &mut f.hub;
    hub.open_draft(&f.project).unwrap();
    let draft = hub.state.focused.clone().unwrap();
    hub.edit(&draft, Pane::Main, "unfinished".into(), 10)
        .unwrap();
    hub.open_session("unavailable-session").unwrap();
    assert!(finish_loading(hub).await.is_err());
    assert_eq!(hub.state.active().unwrap().main.composer.text, "unfinished");
    hub.open_session(&target).unwrap();
    hub.open_settings(SettingsTab::General).unwrap();
    finish_loading(hub).await.unwrap();
    assert!(matches!(
        hub.state.overlay,
        Some(Overlay::Settings {
            tab: SettingsTab::General
        })
    ));
    assert_eq!(hub.state.active().unwrap().id, draft);
    assert!(hub.clients.is_empty());
}

#[tokio::test]
#[ignore = "manual release timing"]
async fn measure_session_resume() {
    use std::time::Instant;
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    let mut f = Fixture::new();
    let id = f.session();
    f.hub.forget(&id);
    let sessions = f.home.path().join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let mut data = serde_json::json!({
        "version": 2, "id": id, "project_id": f.project,
        "model": "local::model", "created_at": "2026-01-01T00:00:00Z"
    })
    .to_string();
    for n in 0..12_000 {
        for (role, text) in [
            ("user", format!("请检查第 {n} 组构建结果。")),
            (
                "assistant",
                format!(
                    "### 检查结果 {n}\n\n**构建完成**，运行 `cargo test` 查看详细结果。\n\n\
                 - 检查 _工作区_ 和所有依赖\n- 读取 `src/lib.rs` 中的配置\n\n\
                 ```rust\nfn count() -> usize {{ {n} }}\n```\n"
                ),
            ),
        ] {
            data.push('\n');
            data.push_str(
                &serde_json::json!({
                    "role": role, "content": [{"type": "text", "text": text}]
                })
                .to_string(),
            );
        }
    }
    data.push('\n');
    fs::write(sessions.join(format!("{id}.jsonl")), &data).unwrap();
    let mut load = Vec::new();
    let mut resume = Vec::new();
    let mut feedback = Vec::new();
    let mut ready = Vec::new();
    for _ in 0..7 {
        let start = Instant::now();
        f.hub.resume(&id).unwrap();
        load.push(start.elapsed().as_micros());
        assert_eq!(f.hub.state.sessions[&id].main.transcript.0.len(), 24_000);
        let start = Instant::now();
        f.hub.resume(&id).unwrap();
        resume.push(start.elapsed().as_micros());
        f.hub.forget(&id);
        tokio::task::yield_now().await;

        let (mut store, worker) = Hub::new(f.hub.directory.clone(), None).unwrap().start();
        let start = Instant::now();
        store.dispatch(Action::Open(id.clone()));
        store.state.changed().await.unwrap();
        feedback.push(start.elapsed().as_micros());
        store
            .state
            .wait_for(|s| s.active().is_some() || s.error.is_some())
            .await
            .unwrap();
        ready.push(start.elapsed().as_micros());
        assert_eq!(
            store.state.borrow().sessions[&id].main.transcript.0.len(),
            24_000
        );
        store.dispatch(Action::Quit);
        worker.await.unwrap();
    }
    load.sort_unstable();
    resume.sort_unstable();
    feedback.sort_unstable();
    ready.sort_unstable();
    tracing::info!(bytes = data.len(), load_us = ?load, resume_us = ?resume, feedback_us = ?feedback, ready_us = ?ready);
}

#[tokio::test]
async fn title_updates_target_the_named_session_and_only_its_index_row() {
    let mut f = Fixture::new();
    let first = saved_session(&mut f).await;
    let second = saved_session(&mut f).await;
    let hub = &mut f.hub;
    hub.refresh(false).unwrap();
    hub.resume(&first).unwrap();
    hub.resume(&second).unwrap();
    let previous = hub.state.projects.clone();
    hub.state.route(IdentifiedEvent {
        project_id: f.project.clone(),
        session_id: second.clone(),
        event: Event::SessionTitle {
            session_id: first.clone(),
            title: Some("Updated".into()),
            generating: true,
        },
    });
    assert_eq!(hub.state.sessions[&first].title.as_deref(), Some("Updated"));
    assert!(hub.state.sessions[&first].generating);
    assert!(hub.state.sessions[&second].title.is_none());
    for row in hub.state.projects[0].rows.iter() {
        assert_eq!(
            row.summary.title.as_deref(),
            (row.summary.id == first).then_some("Updated")
        );
        assert_eq!(row.summary.title_generating, row.summary.id == first);
    }
    assert!(previous[0].rows.iter().all(|r| r.summary.title.is_none()));
}

#[tokio::test]
async fn project_and_session_deletion_reject_active_work_and_release_only_the_target() {
    let mut f = Fixture::new();
    let first = f.session();
    let extra = tempdir().unwrap();
    let other = add_project(&mut f.hub, &extra, "Other");
    let second = live_session(&mut f.hub, &other);
    let hub = &mut f.hub;
    let _client = hub.client(&first).unwrap();
    let forward = hub.clients[&first].forward.abort_handle();
    for syncing in [false, true] {
        let s = hub.session(&first).unwrap();
        s.starting = !syncing;
        s.syncing = syncing;
        assert!(
            hub.project(ProjectAction::Delete(f.project.clone()))
                .is_err()
        );
        assert!(
            hub.library(&f.project, &first, LibraryAction::Delete)
                .is_err()
        );
        assert_eq!(
            hub.fork(&first, None, None),
            Err("Session has active work".into())
        );
    }
    hub.session(&first).unwrap().syncing = false;
    hub.refresh_archived().unwrap();
    hub.project(ProjectAction::Delete(f.project.clone()))
        .unwrap();
    assert_eq!(hub.state.focused.as_ref(), Some(&second));
    assert!(hub.clients.contains_key(&second));
    assert!(!hub.clients.contains_key(&first));
    assert_eq!(hub.state.archived_projects.len(), 1);
    assert_eq!(
        hub.state.archived_projects[0].info.project.id.as_str(),
        other
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while !forward.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn paging_retains_loaded_sessions_on_refresh_and_keeps_archive_separate() {
    let mut f = Fixture::new();
    let client = f
        .hub
        .directory
        .client(PathBuf::new(), SessionStart::Project(f.project.clone()))
        .unwrap();
    for i in 0..81 {
        if i != 0 {
            client.new_session().unwrap();
        }
        client.open_btw().unwrap();
        client.close_btw().unwrap();
    }
    drop(client);
    let hub = &mut f.hub;
    hub.refresh(false).unwrap();
    let project = &hub.state.projects[0];
    assert!(project.has_more);
    assert_eq!(project.rows.len(), 40);
    hub.more(&f.project, false).unwrap();
    let project = &hub.state.projects[0];
    assert!(project.has_more);
    assert_eq!(project.rows.len(), 80);
    hub.more(&f.project, false).unwrap();
    let project = &hub.state.projects[0];
    assert!(!project.has_more);
    let ids: std::collections::BTreeSet<_> =
        project.rows.iter().map(|r| r.summary.id.clone()).collect();
    assert_eq!(ids.len(), 81);
    hub.refresh(false).unwrap();
    assert_eq!(hub.state.projects[0].rows.len(), 81);
    hub.refresh_archived().unwrap();
    hub.more(&f.project, true).unwrap();
    assert!(hub.state.archived_projects[0].rows.is_empty());
    assert_eq!(hub.state.projects[0].rows.len(), 81);
    assert!(hub.more("missing", false).is_err());
}

#[tokio::test]
async fn deleting_the_last_live_chat_opens_a_saved_chat_from_the_same_project() {
    let mut f = Fixture::new();
    let saved = saved_session(&mut f).await;
    let root = tempdir().unwrap();
    let other = add_project(&mut f.hub, &root, "Other");
    let _background = live_session(&mut f.hub, &other);
    let current = f.session();
    f.hub.refresh(false).unwrap();
    f.hub
        .library(&f.project, &current, LibraryAction::Delete)
        .unwrap();
    finish_loading(&mut f.hub).await.unwrap();
    assert_eq!(f.hub.state.focused, Some(saved.clone()));
    assert!(f.hub.clients.contains_key(&saved));
    assert!(!f.hub.clients.contains_key(&current));
}

#[tokio::test]
async fn archiving_checks_project_identity_and_falls_back_to_another_writable_project() {
    let mut f = Fixture::new();
    let root = tempdir().unwrap();
    let other = add_project(&mut f.hub, &root, "Other");
    let fallback = live_session(&mut f.hub, &other);
    f.hub.command(&fallback, Command::OpenBtw).unwrap();
    f.hub.command(&fallback, Command::CloseBtw).unwrap();
    f.hub.forget(&fallback);
    tokio::task::yield_now().await;
    let id = saved_session(&mut f).await;
    let hub = &mut f.hub;
    hub.refresh(false).unwrap();
    hub.resume(&id).unwrap();
    hub.refresh_archived().unwrap();
    assert!(hub.library(&other, &id, LibraryAction::Archive).is_err());
    assert_eq!(hub.state.focused.as_ref(), Some(&id));
    assert!(hub.state.removing.is_none());
    assert!(hub.clients.contains_key(&id));

    hub.library(&f.project, &id, LibraryAction::Archive)
        .unwrap();
    finish_loading(hub).await.unwrap();
    assert_eq!(hub.state.focused.as_ref(), Some(&fallback));
    assert!(!hub.clients.contains_key(&id));
    let archived = |state: &State| {
        state
            .archived_projects
            .iter()
            .find(|p| p.info.project.id.as_str() == f.project)
            .unwrap()
            .rows
            .iter()
            .any(|r| r.summary.id == id)
    };
    assert!(archived(&hub.state));
    hub.library(&f.project, &id, LibraryAction::Restore)
        .unwrap();
    assert!(!archived(&hub.state));
    assert_eq!(hub.state.focused, Some(fallback));
    assert!(
        hub.state
            .projects
            .iter()
            .flat_map(|p| p.rows.iter())
            .any(|r| r.summary.id == id)
    );
}

#[tokio::test]
async fn rebinding_a_session_preserves_edits_and_reconciles_the_live_side_chat() {
    let mut f = Fixture::new();
    let id = f.session();
    let hub = &mut f.hub;
    let client = hub.client(&id).unwrap();
    client.open_btw().unwrap();
    let snapshot = client.btw_snapshot().unwrap();
    hub.rebind(&id).unwrap();
    assert_eq!(
        hub.state.sessions[&id].drawer.as_ref().unwrap().id,
        snapshot.id
    );
    let drawer = hub.session(&id).unwrap().drawer.as_mut().unwrap();
    drawer.id = snapshot.id + 1;
    drawer.model = "stale".into();
    drawer.chat.composer.text = "unsent".into();

    hub.rebind(&id).unwrap();
    let drawer = hub.state.sessions[&id].drawer.as_ref().unwrap();
    assert_eq!(drawer.id, snapshot.id);
    assert_eq!(drawer.model, snapshot.model_label);
    assert_eq!(drawer.chat.composer.text, "unsent");
    client.close_btw().unwrap();
    for syncing in [false, true] {
        let s = hub.session(&id).unwrap();
        s.starting = !syncing;
        s.syncing = syncing;
        hub.rebind(&id).unwrap();
        assert!(hub.state.sessions[&id].drawer.is_some());
    }
    hub.session(&id).unwrap().syncing = false;
    hub.rebind(&id).unwrap();
    assert!(hub.state.sessions[&id].drawer.is_none());
}

#[tokio::test]
async fn skill_scans_update_the_settings_list_only_for_the_focused_session() {
    let mut f = Fixture::new();
    let background = f.session();
    let focused = f.session();
    let hub = &mut f.hub;
    hub.state.overlay = Some(Overlay::Settings {
        tab: SettingsTab::Skills,
    });
    for id in [&background, &focused] {
        hub.update(Update::Skills {
            id: id.clone(),
            request: Arc::downgrade(&hub.clients[id].skill_scan),
            previous: hub.state.sessions[id].skills.clone(),
            entries: vec![SkillEntry {
                name: id.clone(),
                enabled: true,
                invocation: SkillInvocation::AutoAndManual,
                description: "test".into(),
                argument_hint: None,
            }],
        })
        .unwrap();
        assert_eq!(hub.state.sessions[id].skills[0].name, *id);
        assert_eq!(
            Arc::ptr_eq(&hub.state.sessions[id].skills, &hub.state.settings.skills),
            id == &focused
        );
    }
}

#[tokio::test]
async fn library_previews_remove_only_the_target_row_and_keep_the_active_project() {
    let mut f = Fixture::new();
    let first = saved_session(&mut f).await;
    let second = saved_session(&mut f).await;
    let root = tempdir().unwrap();
    let other = add_project(&mut f.hub, &root, "Other");
    let active = live_session(&mut f.hub, &other);
    let hub = &mut f.hub;
    hub.refresh(false).unwrap();
    hub.refresh_archived().unwrap();
    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);
    let rows = |projects: &[ProjectRow]| {
        let p = projects
            .iter()
            .find(|p| p.info.project.id.as_str() == f.project)
            .unwrap();
        p.rows
            .iter()
            .map(|r| r.summary.id.clone())
            .collect::<Vec<_>>()
    };
    hub.library(&f.project, &first, LibraryAction::Archive)
        .unwrap();
    assert_eq!(rows(&rx.borrow().projects), [second.as_str()]);
    assert_eq!(rows(&hub.state.archived_projects), [first.as_str()]);
    assert_eq!(hub.state.focused.as_ref(), Some(&active));
    assert!(hub.state.opening.is_none());
    hub.library(&f.project, &second, LibraryAction::Archive)
        .unwrap();
    hub.library(&f.project, &first, LibraryAction::Restore)
        .unwrap();
    assert_eq!(rows(&rx.borrow().archived_projects), [second]);
    assert_eq!(rows(&hub.state.projects), [first]);
    assert_eq!(hub.state.focused, Some(active));
}

#[tokio::test]
async fn forgetting_a_session_preserves_settings_and_only_cancels_its_own_search() {
    let mut f = Fixture::new();
    let first = f.session();
    let second = f.session();
    let hub = &mut f.hub;
    for id in [&first, &second] {
        hub.edit(id, Pane::Main, "@file".into(), 5).unwrap();
    }
    let settings = Overlay::Settings {
        tab: SettingsTab::Models,
    };
    hub.state.overlay = Some(settings.clone());
    hub.forget(&second);
    assert!(hub.state.overlay == Some(settings));
    assert_eq!(hub.searches.len(), 1);
    assert!(hub.searches.contains_key(&(first.clone(), Pane::Main)));
    hub.state.focus(&first);
    hub.state.overlay = Some(Overlay::Compact(first.clone()));
    hub.forget(&first);
    assert!(hub.searches.is_empty());
    assert!(hub.state.overlay.is_none());
}

#[tokio::test]
async fn archive_preview_prefers_the_same_project_over_a_writable_background_session() {
    let mut f = Fixture::new();
    let extra = tempdir().unwrap();
    let other = add_project(&mut f.hub, &extra, "Other");
    let background = live_session(&mut f.hub, &other);
    let active = f.session();
    let hub = &mut f.hub;
    let (tx, rx) = watch::channel(Arc::new(hub.state.clone()));
    hub.snapshots = Some(tx);

    hub.session(&background).unwrap().read_only_reason = Some("offline".into());
    assert!(
        hub.library(&f.project, &active, LibraryAction::Archive)
            .is_err()
    );
    assert!(rx.borrow().focused.is_none());
    hub.session(&background).unwrap().read_only_reason = None;
    assert!(
        hub.library(&f.project, &active, LibraryAction::Archive)
            .is_err()
    );
    assert_eq!(rx.borrow().focused.as_ref(), Some(&background));
    let adjacent = live_session(hub, &f.project);
    hub.state.focus(&active);
    assert!(
        hub.library(&f.project, &active, LibraryAction::Archive)
            .is_err()
    );
    assert_eq!(rx.borrow().focused.as_ref(), Some(&adjacent));
    assert_eq!(hub.state.focused.as_ref(), Some(&active));
}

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

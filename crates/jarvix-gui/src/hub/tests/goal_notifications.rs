use super::*;
use jarvix_transport::{
    GoalSnapshot, GoalState, GoalStatus, GoalVerdict, TurnEvent, TurnEventKind,
    ask_user::{Prompt, Question},
};
use std::time::Duration;

fn drain(rx: &mut mpsc::UnboundedReceiver<NotificationEffect>) -> Vec<NotificationEffect> {
    let mut out = Vec::new();
    while let Ok(item) = rx.try_recv() {
        out.push(item);
    }
    out
}

fn emit(hub: &mut Hub, project: &str, session: &str, event: Event) {
    hub.update(Update::Event(IdentifiedEvent {
        project_id: project.into(),
        session_id: session.into(),
        event,
    }))
    .unwrap();
}

#[tokio::test]
async fn goal_slash_completes_runs_while_busy_and_persists_across_reopen() {
    let mut composer = Composer::default();
    composer.edit("/go".into(), 3, Pane::Main, &[]);
    assert_eq!(composer.completion.as_ref().unwrap().items, ["/goal"]);
    assert_eq!(Slash::parse("/goal"), Some(Slash::Goal(String::new())));
    assert_eq!(
        Slash::parse("/goal pause"),
        Some(Slash::Goal("pause".into()))
    );
    assert_eq!(
        Slash::parse("/goal clear"),
        Some(Slash::Goal("clear".into()))
    );
    assert_eq!(
        Slash::parse("/goal verify build"),
        Some(Slash::Goal("verify build".into()))
    );
    assert!(!Slash::Goal("verify".into()).needs_idle());

    let mut f = Fixture::new();
    f.hub
        .dispatch(Action::SetLocale(LocalePreference::En))
        .unwrap();
    let id = f.session();
    let hub = &mut f.hub;
    hub.edit(&id, Pane::Main, "/goal".into(), 5).unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    assert_eq!(
        hub.state.sessions[&id]
            .main
            .transcript
            .0
            .last()
            .unwrap()
            .as_ref(),
        &Block::Notice("No goal".into())
    );

    hub.edit(&id, Pane::Main, "/goal run tests".into(), 15)
        .unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    let goal = hub.state.sessions[&id].goal.as_ref().unwrap();
    assert_eq!(goal.text, "run tests");
    assert_eq!(goal.status, GoalStatus::Active);

    hub.command(&id, Command::Interrupt).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let update = hub.incoming.recv().await.unwrap();
            let done =
                matches!(&update, Update::Event(item) if matches!(item.event, Event::Idle(_)));
            hub.update(update).unwrap();
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    let paused = hub.state.sessions[&id].goal.as_ref().unwrap();
    assert_eq!(paused.status, GoalStatus::Paused);
    assert_eq!(paused.reason.as_deref(), Some("Interrupted"));

    hub.session(&id).unwrap().waiting = true;
    hub.edit(&id, Pane::Main, "/goal pause".into(), 11).unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    assert!(hub.state.sessions[&id].queued.is_empty());
    assert_eq!(
        hub.state.sessions[&id]
            .goal
            .as_ref()
            .unwrap()
            .reason
            .as_deref(),
        Some("Paused by user")
    );
    hub.session(&id).unwrap().waiting = false;

    hub.forget(&id);
    hub.resume(&id).unwrap();
    let restored = hub.state.sessions[&id].goal.as_ref().unwrap();
    assert_eq!(restored.text, "run tests");
    assert_eq!(restored.status, GoalStatus::Paused);

    hub.edit(&id, Pane::Main, "/goal clear".into(), 11).unwrap();
    hub.command(&id, Command::Submit(Pane::Main)).unwrap();
    assert!(hub.state.sessions[&id].goal.is_none());

    hub.command(&id, Command::SetGoal("pause".into())).unwrap();
    let direct = hub.state.sessions[&id].goal.as_ref().unwrap();
    assert_eq!(direct.text, "pause");
    assert_eq!(direct.status, GoalStatus::Active);

    hub.command(&id, Command::PauseGoal).unwrap();
    assert_eq!(
        hub.state.sessions[&id].goal.as_ref().unwrap().status,
        GoalStatus::Paused
    );

    hub.command(&id, Command::ClearGoal).unwrap();
    assert!(hub.state.sessions[&id].goal.is_none());
}

#[tokio::test]
async fn window_focus_closes_notifications_and_only_publishes_when_tracked() {
    let mut f = Fixture::new();
    let id = f.session();
    let (mut store, worker) = f.hub.start();
    let mut effects = store.take_notifications().unwrap();
    store.dispatch(Action::SetWindowFocused(false));
    store.dispatch(Action::SetWindowFocused(true));
    let closed = tokio::time::timeout(Duration::from_secs(5), effects.recv())
        .await
        .unwrap();
    assert_eq!(closed, Some(NotificationEffect::Close(id)));
    assert!(!store.state.has_changed().unwrap());

    let sequence = store.dispatch_tracked(Action::SetWindowFocused(false));
    tokio::time::timeout(Duration::from_secs(5), store.state.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(store.state.borrow().action_sequence, sequence);
    shutdown(store, worker).await;
}

#[tokio::test]
async fn notifications_fire_for_background_unfocused_and_settings_only() {
    let mut f = Fixture::new();
    f.hub
        .dispatch(Action::SetLocale(LocalePreference::En))
        .unwrap();
    let mut rx = f.hub.notify.take_receiver().unwrap();
    let first = f.session();
    let second = f.session();
    drain(&mut rx);

    emit(
        &mut f.hub,
        &f.project,
        &second,
        Event::Idle(TurnExitReason::Completed),
    );
    assert!(drain(&mut rx).is_empty());

    emit(
        &mut f.hub,
        &f.project,
        &first,
        Event::Idle(TurnExitReason::Completed),
    );
    let events = drain(&mut rx);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        NotificationEffect::Show(n)
            if n.id == first && n.session_id == first && n.body == "Response completed"
    ));

    f.hub.dispatch(Action::SetWindowFocused(false)).unwrap();
    emit(
        &mut f.hub,
        &f.project,
        &second,
        Event::Idle(TurnExitReason::Completed),
    );
    let events = drain(&mut rx);
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], NotificationEffect::Show(n) if n.session_id == second));

    f.hub.dispatch(Action::SetWindowFocused(true)).unwrap();
    assert_eq!(
        drain(&mut rx),
        vec![NotificationEffect::Close(second.clone())]
    );

    f.hub
        .dispatch(Action::OpenSettings(SettingsTab::General))
        .unwrap();
    emit(
        &mut f.hub,
        &f.project,
        &second,
        Event::Idle(TurnExitReason::Completed),
    );
    let events = drain(&mut rx);
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], NotificationEffect::Show(n) if n.session_id == second));
}

#[tokio::test]
async fn notifications_respect_goal_review_failures_ask_user_cancel_and_btw() {
    let mut f = Fixture::new();
    f.hub
        .dispatch(Action::SetLocale(LocalePreference::En))
        .unwrap();
    let mut rx = f.hub.notify.take_receiver().unwrap();
    let bg = f.session();
    let _fg = f.session();
    let turn_id = start(&f.hub.client(&bg).unwrap());
    drain(&mut rx);

    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalChanged(GoalSnapshot {
            session_id: bg.clone(),
            goal: Some(GoalState::active("ship feature".into())),
            reviewing_turn: Some(turn_id),
        }),
    );
    assert!(f.hub.state.sessions[&bg].running());
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalReviewed {
            session_id: bg.clone(),
            verdict: GoalVerdict {
                met: false,
                reason: "tests missing".into(),
            },
        },
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalChanged(GoalSnapshot {
            session_id: bg.clone(),
            goal: Some(GoalState::active("ship feature".into())),
            reviewing_turn: None,
        }),
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Wakeup {
            id: turn_id,
            prompt: "<goal_continuation>\nContinue working toward the active goal.\n</goal_continuation>".into(),
        },
    );
    assert!(drain(&mut rx).is_empty());

    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalChanged(GoalSnapshot {
            session_id: bg.clone(),
            goal: Some(GoalState::active("ship feature".into())),
            reviewing_turn: Some(turn_id),
        }),
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalReviewed {
            session_id: bg.clone(),
            verdict: GoalVerdict {
                met: true,
                reason: "all checks green".into(),
            },
        },
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalChanged(GoalSnapshot {
            session_id: bg.clone(),
            goal: None,
            reviewing_turn: None,
        }),
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Idle(TurnExitReason::Completed),
    );
    let met = drain(&mut rx);
    assert_eq!(met.len(), 1);
    assert!(matches!(&met[0], NotificationEffect::Show(n) if n.body == "Goal met"));
    assert_eq!(
        f.hub.state.sessions[&bg]
            .main
            .transcript
            .0
            .last()
            .unwrap()
            .as_ref(),
        &Block::Notice("Goal met".into())
    );

    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalChanged(GoalSnapshot {
            session_id: bg.clone(),
            goal: Some(GoalState::active("ship feature".into())),
            reviewing_turn: Some(turn_id),
        }),
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::GoalChanged(GoalSnapshot {
            session_id: bg.clone(),
            goal: Some(GoalState::active("ship feature".into()).paused("review limit".into())),
            reviewing_turn: None,
        }),
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Idle(TurnExitReason::Completed),
    );
    let paused = drain(&mut rx);
    assert_eq!(paused.len(), 1);
    assert!(matches!(
        &paused[0],
        NotificationEffect::Show(n) if n.body == "Goal paused · review limit"
    ));

    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Idle(TurnExitReason::Failed("network down".into())),
    );
    let failed = drain(&mut rx);
    assert_eq!(failed.len(), 1);
    assert!(matches!(
        &failed[0],
        NotificationEffect::Show(n) if n.body == "failed · network down"
    ));
    assert_eq!(
        f.hub.state.sessions[&bg]
            .main
            .transcript
            .0
            .last()
            .unwrap()
            .as_ref(),
        &Block::Error("network down".into())
    );

    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Idle(TurnExitReason::Cancelled),
    );
    assert!(drain(&mut rx).is_empty());

    let prompt = Prompt {
        turn_id,
        request_id: 42,
        call_id: "ask-1".into(),
        questions: vec![Question {
            question: "Pick a target?".into(),
            header: None,
            multi_select: false,
            options: vec![],
        }],
    };
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Turn(TurnEvent {
            turn_id,
            kind: TurnEventKind::Started,
        }),
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Turn(TurnEvent {
            turn_id,
            kind: TurnEventKind::AskUserChanged(Some(prompt.clone())),
        }),
    );
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Turn(TurnEvent {
            turn_id,
            kind: TurnEventKind::AskUserChanged(Some(prompt)),
        }),
    );
    let ask_events = drain(&mut rx);
    assert_eq!(ask_events.len(), 1);
    assert!(matches!(
        &ask_events[0],
        NotificationEffect::Show(n) if n.body == "Waiting for your answer · Pick a target?"
    ));

    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Turn(TurnEvent {
            turn_id,
            kind: TurnEventKind::AskUserChanged(None),
        }),
    );
    assert_eq!(drain(&mut rx), vec![NotificationEffect::Close(bg.clone())]);

    f.hub.command(&bg, Command::OpenBtw).unwrap();
    let btw_id = f.hub.state.sessions[&bg].drawer.as_ref().unwrap().id;
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::BtwTurn {
            btw_id,
            event: TurnEvent {
                turn_id,
                kind: TurnEventKind::Exited(TurnExitReason::Completed),
            },
        },
    );
    assert!(drain(&mut rx).is_empty());

    f.hub.session(&bg).unwrap().reviewing_turn = Some(turn_id);
    f.hub
        .edit(&bg, Pane::Main, "/goal pause".into(), 11)
        .unwrap();
    f.hub.command(&bg, Command::Submit(Pane::Main)).unwrap();
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Idle(TurnExitReason::Completed),
    );
    assert!(drain(&mut rx).is_empty());

    f.hub
        .dispatch(Action::SetLocale(LocalePreference::ZhCn))
        .unwrap();
    emit(
        &mut f.hub,
        &f.project,
        &bg,
        Event::Idle(TurnExitReason::Completed),
    );
    let zh = drain(&mut rx);
    assert_eq!(zh.len(), 1);
    assert!(matches!(&zh[0], NotificationEffect::Show(n) if n.body == "回复已完成"));
}

#[tokio::test]
async fn notification_preference_persists_and_open_notification_switches_safely() {
    let mut f = Fixture::new();
    std::fs::write(f.home.path().join("gui.json"), r#"{"locale":"en"}"#).unwrap();
    let legacy = Hub::new(
        Directory::at(f.home.path()),
        Some(f.home.path().join("history.jsonl")),
    )
    .unwrap();
    assert!(legacy.state.desktop_notifications);

    let mut rx = f.hub.notify.take_receiver().unwrap();
    let first = f.session();
    let second = f.session();
    drain(&mut rx);

    assert!(f.hub.state.desktop_notifications);
    f.hub
        .dispatch(Action::SetDesktopNotifications(false))
        .unwrap();
    assert!(!f.hub.state.desktop_notifications);

    let reloaded = Hub::new(
        Directory::at(f.home.path()),
        Some(f.home.path().join("history.jsonl")),
    )
    .unwrap();
    assert!(!reloaded.state.desktop_notifications);

    emit(
        &mut f.hub,
        &f.project,
        &first,
        Event::Idle(TurnExitReason::Completed),
    );
    assert!(drain(&mut rx).is_empty());

    f.hub
        .dispatch(Action::OpenSettings(SettingsTab::General))
        .unwrap();
    f.hub
        .dispatch(Action::OpenNotification(first.clone()))
        .unwrap();
    assert_eq!(f.hub.state.focused.as_deref(), Some(first.as_str()));
    assert!(f.hub.state.overlay.is_none());
    assert!(drain(&mut rx).contains(&NotificationEffect::Close(first.clone())));

    f.hub
        .dispatch(Action::OpenNotification("nonexistent-session".into()))
        .unwrap();
    assert_eq!(f.hub.state.focused.as_deref(), Some(first.as_str()));
    assert!(f.hub.state.error.is_none());

    f.hub.dispatch(Action::Open(second.clone())).unwrap();
    f.hub.forget(&first);
    assert!(drain(&mut rx).contains(&NotificationEffect::Close(first)));
}

#[tokio::test]
async fn notifications_prefer_a_title_then_the_first_user_message_then_the_project() {
    let mut f = Fixture::new();
    let id = f.session();
    let mut rx = f.hub.notify.take_receiver().unwrap();
    f.hub.notify.set_window_focused(false);
    drain(&mut rx);
    let show = |hub: &mut Hub, rx: &mut mpsc::UnboundedReceiver<_>| {
        hub.notify_event(&IdentifiedEvent {
            project_id: f.project.clone(),
            session_id: id.clone(),
            event: Event::Idle(TurnExitReason::Completed),
        });
        let events = drain(rx);
        let [NotificationEffect::Show(notification)] = events.as_slice() else {
            panic!("{events:?}")
        };
        notification.title.clone()
    };
    assert_eq!(show(&mut f.hub, &mut rx), "First");
    let session = f.hub.session(&id).unwrap();
    session.title = Some("  ".into());
    session.main.transcript.user("  first question  ".into());
    session.main.transcript.user("later".into());
    assert_eq!(show(&mut f.hub, &mut rx), "first question");
    f.hub.session(&id).unwrap().title = Some("Explicit title".into());
    assert_eq!(show(&mut f.hub, &mut rx), "Explicit title");
    f.hub.close_visible_notification();
    assert!(drain(&mut rx).is_empty());
    f.hub.notify.set_window_focused(true);
    f.hub.state.overlay = Some(Overlay::Settings {
        tab: SettingsTab::General,
    });
    f.hub.close_visible_notification();
    assert!(drain(&mut rx).is_empty());
    f.hub.state.overlay = None;
    f.hub.close_visible_notification();
    assert_eq!(drain(&mut rx), [NotificationEffect::Close(id)]);
}

#[tokio::test]
async fn stale_reviews_do_not_complete_a_different_goal_or_a_later_turn() {
    let mut f = Fixture::new();
    let id = f.session();
    let turn = start(&f.hub.client(&id).unwrap());
    let hub = &mut f.hub;
    hub.notify.set_window_focused(false);
    let mut rx = hub.notify.take_receiver().unwrap();
    drain(&mut rx);
    let review = |target: &str, met| Event::GoalReviewed {
        session_id: target.into(),
        verdict: GoalVerdict {
            met,
            reason: "status".into(),
        },
    };
    for event in [review("wrong", true), review(&id, false)] {
        emit(hub, &f.project, &id, event);
    }
    assert!(hub.state.sessions[&id].main.transcript.0.is_empty());
    let idle = || Event::Idle(TurnExitReason::Completed);
    emit(hub, &f.project, &id, idle());
    let expected = hub.state.strings().notify_completed;
    assert!(
        matches!(drain(&mut rx).as_slice(), [NotificationEffect::Show(n)] if n.body == expected)
    );
    for event in [
        Event::Wakeup {
            id: turn,
            prompt: "next".into(),
        },
        Event::Turn(TurnEvent {
            turn_id: turn,
            kind: TurnEventKind::Started,
        }),
    ] {
        emit(hub, &f.project, &id, review(&id, true));
        emit(hub, &f.project, &id, event);
        emit(hub, &f.project, &id, idle());
        assert!(
            matches!(drain(&mut rx).as_slice(), [NotificationEffect::Show(n)] if n.body == expected)
        );
    }
}

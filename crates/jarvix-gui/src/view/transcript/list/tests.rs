use super::*;
use crate::view::tests::{
    mount, press, render, state_with_session, test_agent, test_drawer, text_id,
};
use jarvix_transport::subagent::SubagentStatus;
use nsh_core::{EventKind, EventPayload, MountItem, PayloadValue};
use serde_json::json;

#[test]
fn transcript_sources_track_live_children_and_reject_stale_drawers() {
    let mut session = Session::default();
    session.drawer = Some(test_drawer());
    assert_eq!(
        Source::Drawer(7).log(&session),
        Some(&session.drawer.as_ref().unwrap().chat.transcript)
    );
    assert_eq!(Source::Drawer(8).log(&session), None);
    assert!(!Source::Drawer(7).streaming(&session));
    assert!(!Source::Main.streaming(&session));
    assert_eq!(Source::Main.log(&session), Some(&session.main.transcript));
    for source in [Source::Child("worker".into()), Source::Tab("worker".into())] {
        session.agents = Default::default();
        assert!(source.log(&session).is_none());
        for (status, streaming) in [
            (SubagentStatus::Waiting, true),
            (SubagentStatus::Running, true),
            (SubagentStatus::Failed, false),
        ] {
            let agent = test_agent(status);
            let log = agent.transcript.clone();
            session.agents = Arc::new(BTreeMap::from([("worker".into(), agent)]));
            assert_eq!(source.log(&session), Some(&log));
            assert_eq!(source.streaming(&session), streaming);
            assert_eq!(session.has_running_subagents(), streaming);
            assert_eq!(session.running(), streaming);
        }
    }
}

#[test]
fn copy_actions_are_available_only_for_user_text_and_finished_nonempty_markdown() {
    let mut row = Row {
        index: 0,
        block: Arc::new(Block::Markdown("response".into())),
        compact: false,
        locale: Locale::En,
        streaming_tail: true,
    };
    assert_eq!(row.copy_text(), None);
    row.streaming_tail = false;
    assert_eq!(row.copy_text(), Some("response"));
    row.block = Arc::new(Block::Markdown("   ".into()));
    assert_eq!(row.copy_text(), None);
    row.block = Arc::new(Block::User("prompt".into()));
    assert_eq!(row.copy_text(), Some("prompt"));
    assert!(!is_activity_block(&row.block));
    row.block = Arc::new(Block::Thinking("working".into()));
    assert!(is_activity_block(&row.block));
    assert_eq!(row.copy_text(), None);
}

#[test]
fn fork_actions_belong_only_to_the_main_transcript_and_follow_write_access() {
    for (read_only, syncing, child) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let (_, batch) = mount(move || {
            let mut s = Session::default();
            s.id = "chat".into();
            s.main.transcript = Transcript(Arc::new(vec![Arc::new(Block::Markdown(
                "Main answer".into(),
            ))]));
            s.fork_indices = Arc::new(BTreeMap::from([(0, 1)]));
            s.read_only_reason = read_only.then(|| "missing".into());
            s.syncing = syncing;
            s.agents = Arc::new(BTreeMap::from([(
                "worker".into(),
                test_agent(SubagentStatus::Failed),
            )]));
            let source = if child {
                Source::Child("worker".into())
            } else {
                Source::Main
            };
            messages(
                state_with_session(s),
                "chat".into(),
                source,
                signal(BTreeSet::new()),
                signal(BTreeSet::new()),
                signal(None),
                None,
            )
        });
        let label = Locale::En.strings().fork;
        let disabled = batch.items.iter().find_map(|item| match item {
            MountItem::ViewProps { props, .. }
                if props.accessibility.label.as_deref() == Some(label) =>
            {
                Some(props.accessibility.state.disabled)
            }
            _ => None,
        });
        assert_eq!(disabled, (!child).then_some(syncing || read_only));
    }
}

fn tool() -> ToolCard {
    ToolCard {
        id: "run".into(),
        name: "exec_command".into(),
        arguments: json!({"cmd": "cargo test"}),
        diff: None,
        output: "full output".into(),
        result: Some("finished".into()),
        error: false,
    }
}

#[test]
fn tool_and_thinking_headers_toggle_their_own_details() {
    let (mut core, batch) = mount(|| {
        view()
            .flex_col()
            .child(thinking_block(
                "plan",
                "chat",
                0,
                Locale::En,
                signal(BTreeSet::new()),
            ))
            .child(tool_row(
                &tool(),
                "chat",
                Locale::En,
                signal(BTreeSet::new()),
            ))
            .into_element()
    });
    assert!(text_id(&batch, "plan").is_none());
    assert!(text_id(&batch, "full output").is_none());
    assert!(text_id(&batch, "finished").is_some());
    let thinking = Locale::En.strings().thinking;
    let expanded = press(&mut core, &batch, thinking);
    let plan = text_id(&expanded, "plan").unwrap();
    assert!(text_id(&expanded, "full output").is_none());

    core.set_environment(nsh_core::element::Environment {
        reduce_motion: true,
        ..Default::default()
    });
    core.commit().unwrap();
    let expanded = press(&mut core, &batch, "shell");
    let output = text_id(&expanded, "full output").unwrap();
    press(&mut core, &batch, thinking);
    assert!(core.measure(plan).is_none());
    assert!(core.measure(output).is_some());
    press(&mut core, &batch, "shell");
    assert!(core.measure(output).is_none());
}

#[test]
fn tool_cards_distinguish_pending_answers_failures_and_patch_output() {
    let display = |card: ToolCard| {
        render(move || {
            let expanded = signal(BTreeSet::from([("chat".into(), card.id.clone())]));
            tool_row(&card, "chat", Locale::En, expanded)
        })
    };
    let s = Locale::En.strings();
    let mut question = ToolCard {
        name: jarvix_transport::ask_user::ASK_USER_TOOL.into(),
        result: None,
        output: String::new(),
        ..tool()
    };
    let pending = display(question.clone());
    assert!(pending.iter().any(|t| t == s.status_waiting));
    question.result = Some(r#"{"cancelled":false,"answers":[{"selected":["Blue"]}]}"#.into());
    let answered = display(question.clone());
    assert_eq!(answered.iter().filter(|t| *t == "Blue").count(), 2);
    assert!(!answered.iter().any(|t| t.contains("selected")));
    question.error = true;
    question.result = Some(String::new());
    assert!(display(question).iter().any(|t| t == s.status_error));

    let patch = ToolCard {
        name: "apply_patch".into(),
        diff: Some("-old\n+new".into()),
        ..tool()
    };
    let texts = display(patch);
    for label in ["finished", "full output", "-old", "+new"] {
        assert!(texts.iter().any(|t| t == label), "{label}: {texts:?}");
    }
}

#[test]
fn copy_feedback_follows_the_source_and_index_and_skips_the_streaming_tail() {
    let s = Locale::En.strings();
    for (scope, index, expected) in [
        ("chat:agent:child", 0, vec![s.copied, s.copy]),
        ("chat:main", 0, vec![s.copy, s.copy]),
        ("chat:agent:child", 1, vec![s.copy, s.copied]),
    ] {
        let (core, batch) = mount(move || {
            let mut agent = test_agent(SubagentStatus::Running);
            agent.transcript = Transcript(Arc::new(vec![
                Arc::new(Block::Markdown("first".into())),
                Arc::new(Block::User("continue".into())),
                Arc::new(Block::Markdown("in progress".into())),
            ]));
            let mut session = Session::default();
            session.id = "chat".into();
            session.agents = Arc::new(BTreeMap::from([("child".into(), agent)]));
            messages(
                state_with_session(session),
                "chat".into(),
                Source::Child("child".into()),
                signal(BTreeSet::new()),
                signal(BTreeSet::new()),
                signal(Some((scope.into(), index, 1))),
                None,
            )
        });
        let mut actions = batch
            .items
            .iter()
            .filter_map(|item| {
                let MountItem::ViewProps { id, props } = item else {
                    return None;
                };
                let label = props.accessibility.label.as_deref()?;
                if label != s.copy && label != s.copied {
                    return None;
                }
                Some((core.measure(*id)?.page.y.0, label))
            })
            .collect::<Vec<_>>();
        actions.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(
            actions
                .into_iter()
                .map(|(_, label)| label)
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn scroll_to_bottom_appears_only_when_more_than_forty_points_away() {
    let (mut core, batch) = mount(|| {
        let mut session = Session::default();
        session.id = "chat".into();
        session.main.transcript = Transcript(Arc::new(
            (0..24)
                .map(|i| Arc::new(Block::User(format!("message {i}"))))
                .collect(),
        ));
        messages(
            state_with_session(session),
            "chat".into(),
            Source::Main,
            signal(BTreeSet::new()),
            signal(BTreeSet::new()),
            signal(None),
            None,
        )
    });
    let list = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ScrollConfig { id, .. } if core.listens(*id, EventKind::Scroll) => Some(*id),
            _ => None,
        })
        .unwrap();
    let label = Locale::En.strings().scroll_to_bottom;
    for (offset, visible) in [(560., false), (559., true)] {
        let event = EventPayload::Map(vec![
            ("offset", PayloadValue::Point(point(px(0.), px(offset)))),
            ("size", PayloadValue::Size(size(px(800.), px(400.)))),
            ("contentSize", PayloadValue::Size(size(px(800.), px(1000.)))),
        ]);
        assert!(core.component_event(list, EventKind::Scroll, &event));
        let next = core.commit().unwrap();
        let button = next.items.iter().find_map(|item| match item {
            MountItem::ViewProps { id, props }
                if props.accessibility.label.as_deref() == Some(label) =>
            {
                Some(*id)
            }
            _ => None,
        });
        assert_eq!(button.is_some(), visible);
        if let Some(id) = button {
            press(&mut core, &next, label);
            assert!(core.measure(id).is_none());
        }
    }
}

#[test]
fn only_consecutive_activity_rows_use_compact_spacing() {
    let (core, batch) = mount(|| {
        let mut session = Session::default();
        session.id = "chat".into();
        session.main.transcript = Transcript(Arc::new(vec![
            Arc::new(Block::Markdown("answer".into())),
            Arc::new(Block::Thinking("why".into())),
            Arc::new(Block::Tool(tool())),
            Arc::new(Block::Markdown("done".into())),
        ]));
        messages(
            state_with_session(session),
            "chat".into(),
            Source::Main,
            signal(BTreeSet::new()),
            signal(BTreeSet::new()),
            signal(None),
            None,
        )
    });
    let header = |label| {
        let mut path = Vec::new();
        core.key_path(text_id(&batch, label).unwrap(), &mut path);
        let id = path
            .into_iter()
            .find(|id| core.listens(*id, EventKind::Press))
            .unwrap();
        core.measure(id).unwrap()
    };
    let thought = header(Locale::En.strings().thinking);
    let shell = header("shell");
    let answer = core.measure(text_id(&batch, "done").unwrap()).unwrap();
    assert_eq!(
        shell.page.y.0 - thought.page.y.0 - thought.frame.size.height.0,
        4.
    );
    assert_eq!(
        answer.page.y.0 - shell.page.y.0 - shell.frame.size.height.0,
        14.
    );
}

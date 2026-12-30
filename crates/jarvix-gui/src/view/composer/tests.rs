use super::*;

#[test]
fn context_arc_starts_at_noon_and_clamps_tiny_and_overflowing_usage() {
    for (ratio, delta) in [
        (-1., 0.),
        (0., 0.),
        (0.001, 0.14),
        (0.5, TAU / 2.),
        (1., TAU),
        (2., TAU),
    ] {
        assert!((context_arc_end(ratio) + FRAC_PI_2 - delta).abs() < 0.00001);
    }
}

#[test]
fn side_chat_takes_focus_when_its_editor_opens() {
    use crate::view::tests::{mount, state_with_session, test_drawer};
    use nsh_core::MountItem;
    let (_, batch) = mount(|| {
        let mut session = Session::default();
        session.id = "chat".into();
        session.drawer = Some(test_drawer());
        pane(state_with_session(session), "chat".into(), Pane::Btw)
    });
    assert!(batch.items.iter().any(|item| matches!(
        item, MountItem::Input { config, .. } if config.multiline && config.auto_focus
    )));
}

#[test]
fn long_model_names_fit_between_permissions_and_send_in_a_narrow_composer() {
    use crate::view::tests::{catalog, mount, state_with_session, text_id};
    use nsh_core::MountItem;
    const NAME: &str = "Relay-Long-Context-256K-Preview-Instruct-Experimental-2026-12-30";
    for width in [332., 435.] {
        let (core, batch) = mount(move || {
            let mut models = catalog();
            Arc::make_mut(&mut models).models[0].display_name = NAME.into();
            let mut session = Session::default();
            session.id = "chat".into();
            session.model_spec = "local::m0".into();
            session.models = Some(models);
            session.effort = Some(jarvix_transport::ReasoningEffort::High);
            let state = state_with_session(session);
            state.update(|st| Arc::make_mut(st).locale = Locale::ZhCn);
            view()
                .w(px(width))
                .child(pane(state, "chat".into(), Pane::Main))
                .into_element()
        });
        let labels = Locale::ZhCn.strings();
        let send = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props, .. }
                    if props.accessibility.label.as_deref() == Some(labels.send) =>
                {
                    core.measure(*id)
                }
                _ => None,
            })
            .unwrap();
        let permission = core
            .measure(text_id(&batch, labels.auto_review).unwrap())
            .unwrap();
        let name = core.measure(text_id(&batch, NAME).unwrap()).unwrap();
        assert!(name.frame.size.width.0 > 0.);
        assert!(permission.page.x.0 + permission.frame.size.width.0 <= name.page.x.0);
        assert!(name.page.x.0 + name.frame.size.width.0 <= send.page.x.0);
        assert!(send.page.x.0 + send.frame.size.width.0 <= width);
    }
}

#[test]
fn composer_actions_reflect_turn_state_and_input_availability() {
    use crate::view::tests::{mount, state_with_session};
    use nsh_core::MountItem;

    let s = Locale::En.strings();
    for (running, compacting, input, expected, disabled) in [
        (false, false, "", s.send, true),
        (false, false, "draft", s.send, false),
        (true, false, "", s.stop, false),
        (true, false, "more", s.steer, false),
        (false, true, "text", s.compacting, true),
        (false, true, "/fork", s.send, false),
    ] {
        let (_, batch) = mount(move || {
            let mut session = Session::default();
            session.id = "chat".into();
            session.compacting = compacting;
            session.main.composer.text = input.into();
            if running {
                session.agents = Arc::new(BTreeMap::from([(
                    "worker".into(),
                    crate::view::tests::test_agent(
                        jarvix_transport::subagent::SubagentStatus::Running,
                    ),
                )]));
            }
            pane(state_with_session(session), "chat".into(), Pane::Main)
        });
        let labels: Vec<_> = batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::ViewProps { props, .. } => {
                    let a = &props.accessibility;
                    Some((a.label.as_deref()?, a.state.disabled || a.state.busy))
                }
                _ => None,
            })
            .collect();
        assert!(
            labels.contains(&(expected, disabled)),
            "expected {expected} for {input}: {labels:?}"
        );
    }
}

#[test]
fn main_composer_renders_the_current_goal_permissions_and_agent_recipient() {
    use crate::view::tests::{render, state_with_session, test_agent};
    use jarvix_transport::{GoalState, subagent::SubagentStatus};
    let texts = render(|| {
        let mut session = Session::default();
        session.id = "chat".into();
        session.goal = Some(GoalState::active("Verify changes".into()));
        session.filter = Filter::Child("child".into());
        session.agents = Arc::new(BTreeMap::from([(
            "child".into(),
            test_agent(SubagentStatus::Waiting),
        )]));
        let state = state_with_session(session);
        state.update(|s| Arc::make_mut(s).settings.permission_mode = PermissionMode::FullAccess);
        pane(state, "chat".into(), Pane::Main)
    });
    let s = Locale::En.strings();
    for label in [s.goal_active, "Verify changes", s.full_access, "→ Helper"] {
        assert!(texts.iter().any(|t| t == label), "{label}: {texts:?}");
    }
}

#[test]
fn enter_accepts_partial_completions_and_submits_an_exact_command() {
    for (text, index, expected) in [
        ("hello", 0, None),
        ("@file", 0, None),
        ("/fork", 0, None),
        ("/for", 1, Some(0)),
        ("/re", 0, Some(0)),
        ("/re", 9, Some(1)),
    ] {
        let mut draft = Composer::default();
        draft.edit(text.into(), text.len(), Pane::Main, &[]);
        assert_eq!(
            completion::accept_on_enter(&draft, index),
            expected,
            "{text}"
        );
    }
}

#[test]
fn entering_a_message_respects_compaction_launch_and_side_chat_availability() {
    let mut s = Session::default();
    assert!(can_submit(&s, Pane::Main, "draft"));
    assert!(!can_submit(&s, Pane::Btw, "draft"));
    s.drawer = Some(crate::view::tests::test_drawer());
    s.compacting = true;
    assert!(can_submit(&s, Pane::Btw, "draft"));
    assert!(!can_submit(&s, Pane::Main, "draft"));
    assert!(can_submit(&s, Pane::Main, "/fork"));
    s.starting = true;
    assert!(!can_submit(&s, Pane::Main, "/fork"));
    s.starting = false;
    s.read_only_reason = Some("offline".into());
    for pane in [Pane::Main, Pane::Btw] {
        assert!(!can_submit(&s, pane, "/fork"));
    }
}

#[test]
fn attachments_are_numbered_and_make_an_empty_composer_sendable() {
    use crate::view::tests::{mount, state_with_session};
    use jarvix_transport::view_image::encode_rgba_image;
    use nsh_core::MountItem;

    for read_only in [false, true] {
        let (_, batch) = mount(move || {
            let mut s = Session::default();
            s.id = "chat".into();
            s.read_only_reason = read_only.then(|| "offline".into());
            let image = encode_rgba_image(1, 1, vec![1, 2, 3, 255]).unwrap().content;
            s.main.composer.attachments = Arc::new(vec![image.clone(), image]);
            pane(state_with_session(s), "chat".into(), Pane::Main)
        });
        for i in 1..=2 {
            let label = Locale::En.image_chip(i);
            assert!(
                batch
                    .items
                    .iter()
                    .any(|item| matches!(item, MountItem::Text { text, .. } if text.text == label))
            );
        }
        assert!(
            batch
                .items
                .iter()
                .any(|item| matches!(item, MountItem::ViewProps { props, .. }
            if props.accessibility.label.as_deref() == Some(Locale::En.strings().send)
                && props.accessibility.state.disabled == read_only))
        );
        assert!(
            batch
                .items
                .iter()
                .any(|item| matches!(item, MountItem::Input { config, .. }
            if config.multiline && config.editable != read_only))
        );
    }
}

#[test]
fn usage_ring_draws_a_single_track_at_zero_and_changes_color_at_each_limit() {
    use crate::view::tests::mount;
    use nsh_core::{
        MountItem,
        canvas::{CanvasOp, Num, Paint, PathOp},
    };

    for (tokens, color) in [
        (0, None),
        (1, Some(PRIMARY)),
        (74, Some(PRIMARY)),
        (75, Some(WARNING)),
        (89, Some(WARNING)),
        (90, Some(DESTRUCTIVE)),
    ] {
        let (_, batch) = mount(move || {
            let end = animated_value(context_arc_end(tokens as f32 / 100.));
            context_ring(tokens, Some(100), end, "Usage".into())
        });
        let drawing = batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::Canvas { drawing, .. } => Some(drawing),
                _ => None,
            })
            .unwrap();
        let starts = drawing
            .ops
            .iter()
            .filter_map(|op| match op {
                CanvasOp::Path(PathOp::Arc { start, .. }) => Some(*start),
                _ => None,
            })
            .collect::<Vec<_>>();
        if let Some(color) = color {
            assert_eq!(starts, [Num::Const(0.), Num::Const(-FRAC_PI_2)]);
            let expected = nsh_ui::theme::resolve_color_in(
                &Tokens::default(),
                &[(
                    GITHUB_THEME.clone(),
                    Some(nsh_ui::theme::ThemeAppearance::Light),
                )],
                false,
                color,
            );
            let fill = drawing.ops.iter().rev().find_map(|op| match op {
                CanvasOp::StrokeStyle(Paint::Color(c)) => Some(*c),
                _ => None,
            });
            assert_eq!(fill, Some(expected.light.into()));
        } else {
            assert_eq!(starts, [Num::Const(0.)]);
        }
    }
}

#[test]
fn goal_editing_starts_with_the_active_text_and_is_hidden_in_read_only_sessions() {
    use crate::view::tests::{mount, press, state_with_session};
    use jarvix_transport::GoalState;
    use nsh_core::MountItem;
    let s = Locale::En.strings();
    for read_only in [false, true] {
        let (mut core, batch) = mount(move || {
            let mut session = Session::default();
            session.id = "chat".into();
            session.goal = Some(GoalState::active("Verify changes".into()));
            session.read_only_reason = read_only.then(|| "offline".into());
            goal_bar::render(state_with_session(session), "chat".into())
        });
        for label in [s.goal_pause, s.edit, s.delete] {
            assert_eq!(
                batch
                    .items
                    .iter()
                    .any(|item| matches!(item, MountItem::ViewProps { props, .. }
                if props.accessibility.label.as_deref() == Some(label))),
                !read_only
            );
        }
        if !read_only {
            let form = press(&mut core, &batch, s.edit);
            assert!(
                form.items
                    .iter()
                    .any(|item| matches!(item, MountItem::Input { config, .. }
                if config.placeholder == s.goal_placeholder && config.editable))
            );
            assert!(form.items.iter().any(|item| matches!(item, MountItem::ViewProps { props, .. }
                if props.accessibility.label.as_deref() == Some(s.save) && !props.accessibility.state.disabled)));
            assert!(
                form.items
                    .iter()
                    .any(|item| matches!(item, MountItem::InputValue { text, .. }
                if text == "Verify changes"))
            );
            let closed = press(&mut core, &form, s.cancel);
            assert!(crate::view::tests::text_id(&closed, "Verify changes").is_some());
        }
    }
}

#[test]
fn a_starting_main_chat_blocks_sending_only_in_the_main_pane() {
    use crate::view::tests::{mount, state_with_session, test_drawer};
    use nsh_core::MountItem;
    let s = Locale::En.strings();
    for (target, expected) in [(Pane::Main, s.stop), (Pane::Btw, s.send)] {
        let (_, batch) = mount(move || {
            let mut session = Session::default();
            session.id = "chat".into();
            session.starting = true;
            session.main.composer.text = "main".into();
            let mut drawer = test_drawer();
            drawer.chat.composer.text = "side".into();
            session.drawer = Some(drawer);
            pane(state_with_session(session), "chat".into(), target)
        });
        assert!(batch.items.iter().any(|item| matches!(item, MountItem::ViewProps { props, .. }
            if props.accessibility.label.as_deref() == Some(expected) && !props.accessibility.state.disabled)));
        assert_eq!(
            batch
                .items
                .iter()
                .any(|item| matches!(item, MountItem::Text { text, .. }
            if text.text == s.auto_review)),
            target == Pane::Main
        );
    }
}

#[test]
fn editing_a_mention_preserves_images_and_uses_the_byte_offset_before_the_suffix() {
    use jarvix_transport::view_image::encode_rgba_image;
    let image = encode_rgba_image(1, 1, vec![1, 2, 3, 255]).unwrap().content;
    let previous = Composer {
        text: "😀 @f end".into(),
        attachments: Arc::new(vec![image]),
        ..Default::default()
    };
    let (local, cursor) = preview_edit(&previous, "😀 @fi end", Some(5), Pane::Main, &[]);
    assert_eq!(local.text, "😀 @fi end");
    assert_eq!(cursor, "😀 @fi".len());
    assert_eq!(local.attachments, previous.attachments);
    assert!(!selection_invalidates_completion(&local, 6, 6));
    assert!(selection_invalidates_completion(&local, 0, 0));
    assert!(selection_invalidates_completion(&local, 5, 6));
    assert!(selection_invalidates_completion(&local, 7, 7));
    let menu = local.completion.unwrap();
    assert_eq!(menu.query, "fi");
    assert_eq!(&local.text[menu.range], "@fi");
}

#[test]
fn completion_arrows_wrap_and_release_shortcuts_while_composing() {
    use crate::view::tests::{mount, text_id};
    use nsh_core::{EventKind, EventPayload, MountItem, PayloadValue, ROOT_ID, keymap::Keystroke};

    let (mut core, batch) = mount(|| {
        let mut session = Session::default();
        session.id = "chat".into();
        session.main.composer.edit("/s".into(), 2, Pane::Main, &[]);
        pane(
            crate::view::tests::state_with_session(session),
            "chat".into(),
            Pane::Main,
        )
    });
    let input = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Input { id, config } if config.multiline => Some(*id),
            _ => None,
        })
        .unwrap();
    assert!(core.component_event(input, EventKind::Focus, &EventPayload::None));
    let focused = core.commit().unwrap();
    let map = focused
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Keymap(map) => Some(map),
            _ => None,
        })
        .unwrap();
    let key = |key| Keystroke::parse_with(key, false).unwrap();
    for name in ["tab", "escape", "up", "down"] {
        let binding = map
            .bindings()
            .iter()
            .find(|b| b.keystroke == key(name))
            .unwrap();
        assert!(binding.in_text && binding.for_focus);
        assert_eq!(binding.repeat, matches!(name, "up" | "down"));
    }
    for (name, expected) in [
        ("up", "/subagents"),
        ("down", "/sessions"),
        ("down", "/skills"),
        ("up", "/sessions"),
    ] {
        let id = map.find(key(name), true, true).fired().unwrap();
        assert!(core.component_event(
            ROOT_ID,
            EventKind::KeyCommand,
            &EventPayload::Value(PayloadValue::Number(id.into()))
        ));
        let changes = core.commit().unwrap();
        let mut path = Vec::new();
        core.key_path(text_id(&batch, expected).unwrap(), &mut path);
        let row = path
            .into_iter()
            .find(|id| core.listens(*id, EventKind::Press))
            .unwrap();
        assert!(
            changes
                .items
                .iter()
                .any(|item| matches!(item, MountItem::ViewStyle { id, style }
            if *id == row && style.background_color != nsh_core::Color::default())),
            "{name} should select {expected}"
        );
    }
    assert!(core.component_event(
        input,
        EventKind::CompositionChange,
        &EventPayload::Map(vec![("composing", PayloadValue::Bool(true))])
    ));
    let composing = core.commit().unwrap();
    assert!(
        composing
            .items
            .iter()
            .any(|item| matches!(item, MountItem::Keymap(map)
        if map.find(key("down"), true, false).fired().is_none()))
    );
}

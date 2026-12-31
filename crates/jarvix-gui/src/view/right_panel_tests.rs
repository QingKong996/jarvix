use super::right_panel::{RightTab, SessionTabs};
use crate::state::{Agent, Transcript};
use std::collections::BTreeMap;

#[test]
fn right_tab_key_round_trips_all_variants() {
    for tab in [
        RightTab::Cluster,
        RightTab::Whiteboard,
        RightTab::Btw,
        RightTab::Subagent("worker-1".into()),
    ] {
        assert_eq!(RightTab::from_key(&tab.key()), Some(tab));
    }
    assert_eq!(RightTab::from_key(""), None);
    assert_eq!(RightTab::from_key("agent:"), None);
    assert_eq!(RightTab::from_key("unknown"), None);
}

#[test]
fn session_tabs_support_parallel_open_switch_close_and_collapse() {
    let mut tabs = SessionTabs::default();
    assert!(!tabs.open);

    tabs.toggle_sidebar();
    assert!(tabs.open);
    assert_eq!(tabs.tabs, vec![RightTab::Cluster]);
    assert_eq!(tabs.active, Some(RightTab::Cluster));

    tabs.open_tab(RightTab::Btw);
    tabs.open_tab(RightTab::Subagent("a1".into()));
    assert_eq!(
        tabs.tabs,
        vec![
            RightTab::Cluster,
            RightTab::Btw,
            RightTab::Subagent("a1".into())
        ]
    );
    assert_eq!(tabs.active, Some(RightTab::Subagent("a1".into())));

    tabs.open_tab(RightTab::Btw);
    assert_eq!(tabs.tabs.len(), 3);
    assert_eq!(tabs.active, Some(RightTab::Btw));

    tabs.toggle_sidebar();
    assert!(!tabs.open);
    assert_eq!(tabs.tabs.len(), 3);

    tabs.toggle_sidebar();
    assert!(tabs.open);
    assert_eq!(tabs.active, Some(RightTab::Btw));

    tabs.close_tab(&RightTab::Btw);
    assert!(tabs.open);
    assert_eq!(
        tabs.tabs,
        vec![RightTab::Cluster, RightTab::Subagent("a1".into())]
    );
    assert_eq!(tabs.active, Some(RightTab::Subagent("a1".into())));

    tabs.close_tab(&RightTab::Subagent("a1".into()));
    assert!(tabs.open);
    assert_eq!(tabs.active, Some(RightTab::Cluster));

    tabs.close_tab(&RightTab::Cluster);
    assert!(!tabs.open);
    assert!(tabs.tabs.is_empty());
    assert_eq!(tabs.active, None);
}

#[test]
fn session_tabs_prune_missing_subagents_without_closing_other_tabs() {
    let mut tabs = SessionTabs::default();
    tabs.open_tab(RightTab::Cluster);
    tabs.open_tab(RightTab::Subagent("alive".into()));
    tabs.open_tab(RightTab::Subagent("gone".into()));

    let mut agents = BTreeMap::new();
    agents.insert(
        "alive".into(),
        Agent {
            parent_agent_id: "main".into(),
            name: "Alive".into(),
            live: None,
            transcript: Transcript::default(),
        },
    );

    tabs.prune_missing_subagents(&agents);
    assert!(tabs.open);
    assert_eq!(
        tabs.tabs,
        vec![RightTab::Cluster, RightTab::Subagent("alive".into())]
    );
    assert_eq!(tabs.active, Some(RightTab::Subagent("alive".into())));
}

#[test]
fn drawer_sync_tracks_background_reopens_and_releases_removed_sessions() {
    use super::right_panel::sync_sessions;
    use crate::state::{Chat, Drawer, State};
    let mut tabs = BTreeMap::new();
    let mut state = State::default();
    let session = state.sessions.entry("background".into()).or_default();
    session.id = "background".into();
    session.drawer = Some(Drawer {
        id: 1,
        model: String::new(),
        chat: Chat::default(),
        confirm_close: false,
    });
    sync_sessions(&mut tabs, &State::default(), &state);
    assert!(tabs.is_empty());
    let mut opened = state.clone();
    opened.sessions.get_mut("background").unwrap().btw_open_seq = 1;
    sync_sessions(&mut tabs, &state, &opened);
    let entry = tabs.get_mut("background").unwrap();
    assert_eq!(entry.active, Some(RightTab::Btw));
    entry.toggle_sidebar();
    sync_sessions(&mut tabs, &opened, &opened);
    assert!(!tabs["background"].open);
    let mut reopened = opened.clone();
    reopened
        .sessions
        .get_mut("background")
        .unwrap()
        .btw_open_seq = 2;
    sync_sessions(&mut tabs, &opened, &reopened);
    assert!(tabs["background"].open);
    let mut closed = reopened.clone();
    closed.sessions.get_mut("background").unwrap().drawer = None;
    sync_sessions(&mut tabs, &reopened, &closed);
    assert!(tabs["background"].tabs.is_empty());
    sync_sessions(&mut tabs, &closed, &State::default());
    assert!(tabs.is_empty());
}

#[test]
fn switching_to_the_cluster_prunes_missing_agents_and_toggles_visibility() {
    use super::right_panel::sync_sessions;
    use crate::state::State;

    let mut state = State::default();
    let session = state.sessions.entry("chat".into()).or_default();
    session.id = "chat".into();
    session.agents = std::sync::Arc::new(BTreeMap::from([(
        "child".into(),
        Agent {
            parent_agent_id: "main".into(),
            name: "Child".into(),
            live: None,
            transcript: Transcript::default(),
        },
    )]));
    let mut tabs = SessionTabs::default();
    tabs.open_tab(RightTab::Cluster);
    let child = RightTab::Subagent("child".into());
    tabs.open_tab(child.clone());
    tabs.select_tab(&RightTab::Cluster);
    assert_eq!(tabs.active, Some(RightTab::Cluster));
    tabs.select_tab(&child);
    assert_eq!(tabs.active, Some(child));

    let mut workbench = BTreeMap::from([("chat".into(), tabs)]);
    for open in [true, false, true] {
        let before = state.clone();
        let session = state.sessions.get_mut("chat").unwrap();
        session.cluster_toggle = !session.cluster_toggle;
        sync_sessions(&mut workbench, &before, &state);
        assert_eq!(workbench["chat"].open, open);
        assert_eq!(workbench["chat"].active, Some(RightTab::Cluster));
    }
    let before = state.clone();
    state.sessions.get_mut("chat").unwrap().agents = Default::default();
    sync_sessions(&mut workbench, &before, &state);
    assert_eq!(workbench["chat"].tabs, [RightTab::Cluster]);
}

pub(super) mod interaction {
    use super::super::*;
    use jarvix_transport::subagent::{SubagentListItem, SubagentStatus};
    use nsh_core::animation::Animator;
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountBatch, MountItem, ROOT_ID,
        TouchEvent, TouchPhase, TouchPoint, element::JsEvent,
    };

    struct Panel;

    impl Component for Panel {
        type Props = ();
        type Event = NoEvent;

        fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
            let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
                theme_appearance(ThemePreference::default())
            });
            let mut initial = State::default();
            let sid = String::from("test");
            initial.focused = Some(sid.clone());
            let session = initial.sessions.entry(sid.clone()).or_default();
            session.id = sid.clone();
            let agents = Arc::make_mut(&mut session.agents);
            for name in ["builder", "editor", "reviewer", "tester"] {
                agents.insert(
                    name.into(),
                    Agent {
                        parent_agent_id: "main".into(),
                        name: name.into(),
                        live: None,
                        transcript: Transcript::default(),
                    },
                );
            }
            let state = signal_with(Arc::new(initial), SignalEquals::Never);
            let workbench = signal(BTreeMap::new());
            let thinking = signal(BTreeSet::new());
            let tools = signal(BTreeSet::new());
            let filter = signal(None);
            let sidebar_open = signal(true);
            right_panel::toggle_sidebar(workbench, &sid);
            let layout = chat_layout(
                state,
                sidebar_open,
                workbench,
                view().size_full().label("projects").child(sidebar::pane(
                    state,
                    signal(None),
                    sidebar_open,
                    signal(BTreeSet::new()),
                    signal(BTreeSet::new()),
                    signal(None),
                )),
                view().size_full().label("chat").child(conversation::pane(
                    state,
                    thinking,
                    tools,
                    filter,
                    sidebar_open,
                    workbench,
                )),
                view()
                    .size_full()
                    .label("workbench")
                    .child(right_panel::pane(state, thinking, tools, filter, workbench)),
                move |action| {
                    state.update(|st| {
                        let widths = &mut Arc::make_mut(st).sidebar_widths;
                        match action {
                            Action::SetLeftSidebarWidth(w) => widths.left = w,
                            Action::SetRightSidebarWidth(w) => widths.right = w,
                            _ => unreachable!(),
                        }
                    });
                },
            );
            let board_sid = sid.clone();
            let worker_sid = sid.clone();
            view()
                .size_full()
                .flex_col()
                .child(text("toggle worker").on_press(move || {
                    state.update(|st| {
                        let session = Arc::make_mut(st).sessions.get_mut(&worker_sid).unwrap();
                        session.starting = !session.starting;
                        let worker = Arc::make_mut(&mut session.agents)
                            .get_mut("builder")
                            .unwrap();
                        worker.live = Some(SubagentListItem {
                            id: "builder".into(),
                            parent_agent_id: "main".into(),
                            depth: 2,
                            name: Some(worker.name.clone()),
                            status: if session.starting {
                                SubagentStatus::Running
                            } else {
                                SubagentStatus::Idle
                            },
                            is_self: false,
                            task_preview: String::new(),
                            pending: Default::default(),
                            live_step: Default::default(),
                            current_activity: None,
                            turns_completed: 0,
                            last_worked: None,
                            last_reply_preview: None,
                            last_error: None,
                        });
                    });
                    workbench.update(|tabs| {
                        let entry = tabs.get_mut(&worker_sid).unwrap();
                        entry.open_tab(right_panel::RightTab::Subagent("builder".into()));
                        entry.open_tab(right_panel::RightTab::Cluster);
                    });
                }))
                .child(text("write board").on_press(move || {
                    state.update(|st| {
                        let session = Arc::make_mut(st).sessions.get_mut(&board_sid).unwrap();
                        session.whiteboard = "# Team plan\n\nReview finished".into();
                    });
                }))
                .child(text("stream").on_press(move || {
                    let previous = state.get_untracked();
                    let mut next = previous.as_ref().clone();
                    let session = next.sessions.get_mut(&sid).unwrap();
                    Arc::make_mut(&mut session.main.transcript.0)
                        .push(Arc::new(Block::Markdown("more output".into())));
                    let worker = Arc::make_mut(&mut session.agents)
                        .get_mut("builder")
                        .unwrap();
                    if let Some(live) = &mut worker.live {
                        live.current_activity = Some("thinking".into());
                        Arc::make_mut(&mut worker.transcript.0)
                            .push(Arc::new(Block::Thinking("more thought".into())));
                    }
                    workbench.update(|tabs| right_panel::sync_sessions(tabs, &previous, &next));
                    state.set(Arc::new(next));
                }))
                .child(text(move || {
                    let widths = state.with(|s| s.sidebar_widths);
                    format!("saved {} {}", widths.left, widths.right)
                }))
                .child(view().flex_1().min_h(px(0.)).child(layout))
        }
    }

    fn find(batch: &MountBatch, label: &str) -> u32 {
        batch
            .items
            .iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some(label) =>
                {
                    Some(*id)
                }
                MountItem::Text { id, text, .. } if text.text == label => Some(*id),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    }

    fn press(core: &mut Core<ApproxTextEngine>, id: u32) -> MountBatch {
        assert!(core.component_event(id, EventKind::Press, &EventPayload::None));
        layout(core)
    }

    pub(in crate::view) fn layout(core: &mut Core<ApproxTextEngine>) -> MountBatch {
        let mut batch = MountBatch::default();
        for _ in 0..64 {
            let update = core.commit();
            let complete = update.is_none();
            if let Some(update) = update {
                batch.items.extend(update.items);
            }
            let mut events = Vec::new();
            core.take_events(&mut events);
            if complete && events.is_empty() {
                return batch;
            }
            for event in events {
                match event {
                    JsEvent::Event(id, EventKind::Layout, payload) => {
                        core.component_event(id, EventKind::Layout, &payload);
                    }
                    JsEvent::LayoutListener {
                        host,
                        id,
                        listener,
                        frame,
                    } => {
                        core.component_layout(host, id, &listener, frame);
                    }
                    _ => {}
                }
            }
        }
        panic!("panel layout did not settle");
    }

    fn drag(core: &mut Core<ApproxTextEngine>, handle: u32, dx: f32) -> MountBatch {
        let start = core.measure(handle).unwrap().page;
        let mut batch = MountBatch::default();
        for (phase, offset, timestamp) in [
            (TouchPhase::Start, 0., 0.),
            (TouchPhase::Move, dx, 16.),
            (TouchPhase::End, dx, 32.),
        ] {
            let location = point(px(4. + offset), px(100.));
            let event = TouchEvent {
                phase,
                timestamp,
                modifiers: Default::default(),
                activated: None,
                points: vec![TouchPoint {
                    id: 1,
                    target: handle,
                    path: vec![handle],
                    page: start + location,
                    location,
                    changed: true,
                    pointer_type: PointerType::Mouse,
                    pressure: TouchPoint::default_pressure(phase, true),
                    tilt_x: 0.,
                    tilt_y: 0.,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                }],
            };
            core.component_event(
                ROOT_ID,
                EventKind::Touch,
                &EventPayload::Touch(Box::new(event)),
            );
            batch.items.extend(layout(core).items);
        }
        batch
    }

    fn resize_handles(core: &Core<ApproxTextEngine>, batch: &MountBatch) -> [u32; 2] {
        let mut handles: Vec<_> = batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("Sidebar width") =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect();
        handles.sort_by_key(|id| core.measure(*id).unwrap().page.x.0 as i32);
        handles.dedup();
        handles.try_into().unwrap()
    }

    #[test]
    fn cluster_spinners_keep_turning_through_stream_updates_without_hover() {
        let mut core = Core::new(ApproxTextEngine, size(px(1440.), px(800.)));
        core.mount_root(&Root::of::<Panel>());
        let initial = layout(&mut core);
        let toggle = find(&initial, "toggle worker");
        let stream = find(&initial, "stream");
        let panel_x = core.measure(find(&initial, "workbench")).unwrap().page.x;
        let started = press(&mut core, toggle);
        let mut animator = Animator::default();
        for item in initial.items.iter().chain(&started.items) {
            animator.apply(item);
        }
        let spinners: BTreeSet<_> = started
            .items
            .iter()
            .filter_map(|item| {
                let MountItem::ViewProps { id, props } = item else {
                    return None;
                };
                (props.accessibility.label.as_deref() == Some("Loading")
                    && core.measure(*id).is_some_and(|m| m.page.x >= panel_x))
                .then_some(*id)
            })
            .collect();
        assert_eq!(spinners.len(), 3, "main card, worker card and worker tab");
        animator.tick_frame(0.);
        let mut transforms = BTreeMap::new();
        for frame in 0..120 {
            if (1..60).contains(&frame) {
                let update = press(&mut core, stream);
                if frame == 1 {
                    find(&update, "thinking");
                }
                for item in &update.items {
                    animator.apply(item);
                }
            }
            assert!(animator.wants_frames(|id| spinners.contains(&id)));
            animator.tick_frame(f64::from(frame + 1) / 60.);
            let mut next = BTreeMap::new();
            animator.write_dirty(Some, |id, values, _| {
                if spinners.contains(&id) {
                    next.insert(id, values.transform);
                }
            });
            assert_eq!(next.len(), spinners.len(), "frame {frame}: {next:?}");
            for (id, previous) in &transforms {
                assert_ne!(next[id], *previous, "spinner {id} stalled at frame {frame}");
            }
            transforms = next;
        }
        for item in &press(&mut core, toggle).items {
            animator.apply(item);
        }
        assert!(!animator.wants_frames(|id| spinners.contains(&id)));
    }

    #[test]
    fn dragging_the_cluster_reflows_all_four_curves_with_the_cards() {
        use nsh_core::canvas::{CanvasOp, Num, PathOp};
        let curve_rows = |batch: &MountBatch| {
            batch
                .items
                .iter()
                .rev()
                .find_map(|item| {
                    let MountItem::Canvas { drawing, .. } = item else {
                        return None;
                    };
                    let mut rows = BTreeMap::new();
                    for op in &drawing.ops {
                        if let CanvasOp::Path(PathOp::CubicTo([_, _, _, _, _, Num::Const(y)])) = op
                        {
                            *rows.entry(*y as i32).or_insert(0) += 1;
                        }
                    }
                    (!rows.is_empty()).then(|| rows.into_values().collect::<Vec<_>>())
                })
                .unwrap()
        };
        let mut core = Core::new(ApproxTextEngine, size(px(1960.), px(800.)));
        core.mount_root(&Root::of::<Panel>());
        let initial = layout(&mut core);
        let [_, right] = resize_handles(&core, &initial);
        assert_eq!(curve_rows(&initial), [2, 2]);
        let wide = drag(&mut core, right, -846.);
        find(&wide, "saved 284 1290");
        assert_eq!(curve_rows(&wide), [4]);
        let narrow = drag(&mut core, right, 970.);
        find(&narrow, "saved 284 320");
        assert_eq!(curve_rows(&narrow), [1, 1, 1, 1]);
    }

    #[test]
    fn dragging_each_sidebar_saves_its_width_and_window_resizes_only_limit_the_layout() {
        let mut core = Core::new(ApproxTextEngine, size(px(1440.), px(800.)));
        core.mount_root(&Root::of::<Panel>());
        let batch = layout(&mut core);
        let panes = ["projects", "chat", "workbench"].map(|label| find(&batch, label));
        let widths = |core: &Core<ApproxTextEngine>| {
            panes.map(|id| core.measure(id).unwrap().frame.size.width.0)
        };
        let handles = resize_handles(&core, &batch);
        assert_eq!(widths(&core), [284., 710., 444.]);

        let left = drag(&mut core, handles[0], 42.);
        find(&left, "saved 326 444");
        assert_eq!(widths(&core), [326., 668., 444.]);
        let right = drag(&mut core, handles[1], -68.);
        find(&right, "saved 326 512");
        assert_eq!(widths(&core), [326., 600., 512.]);

        core.set_viewport(size(px(1120.), px(800.)));
        layout(&mut core);
        assert_eq!(widths(&core), [326., 380., 412.]);
        core.set_viewport(size(px(1440.), px(800.)));
        layout(&mut core);
        assert_eq!(widths(&core), [326., 600., 512.]);

        let collapsed = press(&mut core, find(&batch, "Hide"));
        assert_eq!(widths(&core)[1], 1113.);
        press(&mut core, find(&collapsed, "Agent cluster"));
        assert_eq!(widths(&core), [326., 600., 512.]);
        let collapsed = press(&mut core, find(&batch, "Hide sidebar"));
        assert_eq!(widths(&core)[1], 927.);
        press(&mut core, find(&collapsed, "Show sidebar"));
        assert_eq!(widths(&core), [326., 600., 512.]);
    }

    #[test]
    fn whiteboard_opens_from_the_menu_and_updates_independently_of_chat() {
        let mut core = Core::new(ApproxTextEngine, size(px(1240.), px(800.)));
        core.mount_root(&Root::of::<Panel>());
        let batch = layout(&mut core);
        let menu = press(&mut core, find(&batch, "New tab"));
        let whiteboard = find(&menu, "Whiteboard");
        press(&mut core, find(&batch, "stream"));
        let opened = press(&mut core, whiteboard);
        let empty = find(&opened, "Whiteboard is empty");
        let add = find(&opened, "New tab");
        let updated = press(&mut core, find(&batch, "write board"));
        assert!(core.measure(empty).is_none());
        let heading = find(&updated, "Team plan");
        let body = find(&updated, "Review finished");
        press(&mut core, find(&batch, "stream"));
        for id in [heading, body, add] {
            assert!(core.measure(id).is_some());
        }
    }

    #[test]
    fn streaming_keeps_the_new_tab_menu_open_and_header_buttons_live() {
        for action in ["Close", "Hide"] {
            let mut core = Core::new(ApproxTextEngine, size(px(1240.), px(800.)));
            core.mount_root(&Root::of::<Panel>());
            let batch = layout(&mut core);
            let stream = find(&batch, "stream");
            let add = find(&batch, "New tab");
            let button = find(&batch, action);
            let menu = press(&mut core, add);
            let btw = find(&menu, "Btw");
            press(&mut core, stream);
            for id in [add, button, btw] {
                assert!(core.measure(id).is_some(), "lost interactive node {id}");
            }
            press(&mut core, add);
            let collapsed = press(&mut core, button);
            assert!(core.measure(add).is_none());
            let reopen = find(&collapsed, "Agent cluster");
            press(&mut core, stream);
            assert!(
                core.measure(reopen).is_some(),
                "streaming replaced the panel toggle after {action}"
            );
            let opened = press(&mut core, reopen);
            let add = find(&opened, "New tab");
            assert!(core.measure(add).is_some());
        }
    }
}

use super::{subagents::*, tests::text_id, *};
use jarvix_transport::subagent::{SubagentListItem, SubagentStatus};
use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountBatch};

fn rects_overlap(a: NodeRect, b: NodeRect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

#[test]
fn graph_layout_positions_nodes_without_overlap_and_matches_anchors() {
    for count in [0, 1, 2, 3, 6] {
        let layout = graph_layout(443.0, count);
        assert_eq!(layout.children.len(), count);
        assert_eq!(layout.edges.len(), count);
        assert!(layout.main.x >= 0.0);
        assert!(layout.main.x + layout.main.w <= layout.width);
        assert!(layout.height >= 320.0);

        let main_bottom = layout.main.bottom_center();
        for (i, child) in layout.children.iter().enumerate() {
            assert!(child.x >= 0.0);
            assert!(child.x + child.w <= layout.width);
            assert!(child.y + child.h <= layout.height);
            assert!(!rects_overlap(layout.main, *child));
            for other in &layout.children[i + 1..] {
                assert!(!rects_overlap(*child, *other));
            }
            assert_eq!(layout.edges[i].from, main_bottom);
            assert_eq!(layout.edges[i].to, child.top_center());
        }
    }

    let three = graph_layout(443.0, 3);
    assert!(three.edges[0].trunk_y.is_none());
    assert!(three.edges[1].trunk_y.is_none());
    assert!(three.edges[2].trunk_y.is_some());
    assert!((three.children[2].top_center().0 - three.main.bottom_center().0).abs() < 0.01);
}

#[test]
fn graph_centres_each_row_and_routes_branches_in_the_gap_above_it() {
    let one = graph_layout(460., 1);
    assert_eq!(
        one.main,
        NodeRect {
            x: 128.,
            y: 30.,
            w: 204.,
            h: 54.
        }
    );
    assert_eq!(
        one.children,
        [NodeRect {
            x: 128.,
            y: 138.,
            w: 204.,
            h: 64.
        }]
    );
    assert_eq!(one.height, 320.);
    assert_eq!(
        one.edges[0],
        EdgeGeometry {
            from: (230., 84.),
            to: (230., 138.),
            trunk_y: None,
            c1: (230., 111.),
            c2: (230., 111.),
        }
    );
    let grid = graph_layout(460., 5);
    assert_eq!(grid.height, 426.);
    for (i, (x, y)) in [
        (22., 138.),
        (238., 138.),
        (22., 232.),
        (238., 232.),
        (130., 326.),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            grid.children[i],
            NodeRect {
                x,
                y,
                w: 200.,
                h: 64.
            }
        );
    }
    assert_eq!(
        grid.edges[1],
        EdgeGeometry {
            from: (230., 84.),
            to: (338., 138.),
            trunk_y: None,
            c1: (230., 111.),
            c2: (338., 111.),
        }
    );
    let edge = grid.edges[2];
    assert_eq!(edge.from, (230., 84.));
    assert_eq!(edge.to, (122., 232.));
    assert_eq!(edge.trunk_y, Some(212.5));
    assert_eq!(edge.c1, (230., 222.25));
    assert_eq!(edge.c2.0, 122.);
    assert!((edge.c2.1 - 221.275).abs() < 0.001);
}

#[test]
fn background_grid_excludes_the_canvas_edge_and_includes_fractional_space() {
    assert_eq!(dot_positions(16.).next(), None);
    assert_eq!(dot_positions(52.).collect::<Vec<_>>(), [16., 34.]);
    assert_eq!(dot_positions(52.1).collect::<Vec<_>>(), [16., 34., 52.]);
}

#[test]
fn agent_graph_fits_the_panel_and_paints_active_edges_above_idle_edges() {
    use super::{
        right_panel::{self, RightTab},
        tests::{mount, press, state_with_session, test_agent, text_id},
        *,
    };
    use jarvix_transport::subagent::SubagentStatus;
    use nsh_core::{
        MountItem,
        canvas::{CanvasOp, Num, PathOp},
    };

    for width in [320., 380., 444.] {
        let (mut core, mut batch) = mount(move || {
            let mut session = Session::default();
            session.id = "s".into();
            session.model = "Base".into();
            let agents = Arc::make_mut(&mut session.agents);
            for (id, status) in [
                ("A", SubagentStatus::Running),
                ("B", SubagentStatus::Failed),
                ("C", SubagentStatus::Waiting),
            ] {
                let mut agent = test_agent(status);
                agent.name = format!("Worker {id}");
                agents.insert(id.into(), agent);
            }
            let tabs = signal(BTreeMap::new());
            right_panel::open_tab(tabs, "s", RightTab::Subagent("B".into()));
            right_panel::open_tab(tabs, "s", RightTab::Cluster);
            view()
                .w(px(width))
                .h_full()
                .child(right_panel::pane(
                    state_with_session(session),
                    signal(BTreeSet::new()),
                    signal(BTreeSet::new()),
                    signal(None),
                    tabs,
                ))
                .into_element()
        });
        let settled = super::right_panel_tests::interaction::layout(&mut core);
        batch.items.extend(settled.items);
        assert!(text_id(&batch, "Base").is_some());
        let (canvas, drawing) = batch
            .items
            .iter()
            .rev()
            .find_map(|item| match item {
                MountItem::Canvas { id, drawing }
                    if drawing.ops.iter().any(|op| {
                        matches!(
                            op,
                            CanvasOp::Path(PathOp::Arc {
                                radius: Num::Const(2.75),
                                ..
                            })
                        )
                    }) =>
                {
                    Some((*id, drawing))
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(core.measure(canvas).unwrap().frame.size.width.0, width);
        let widths = drawing
            .ops
            .iter()
            .filter_map(|op| match op {
                CanvasOp::LineWidth(Num::Const(width)) => Some(*width),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(widths, [1.25, 1.75, 1.5]);
        let tab = press(&mut core, &batch, "Worker A");
        assert!(text_id(&tab, "Agent answer").is_some());
    }
}

struct AgentPane;

impl Component for AgentPane {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
            theme_appearance(ThemePreference::default())
        });
        let mut initial = State::default();
        let session = initial.sessions.entry("chat".into()).or_default();
        session.id = "chat".into();
        for i in 0..16 {
            let id = format!("worker-{i}");
            let live = SubagentListItem {
                parent_agent_id: "main".into(),
                depth: 2,
                id: id.clone(),
                name: None,
                status: SubagentStatus::Running,
                is_self: false,
                task_preview: String::new(),
                pending: Default::default(),
                live_step: Default::default(),
                current_activity: Some("responding".into()),
                turns_completed: 0,
                last_worked: None,
                last_reply_preview: None,
                last_error: None,
            };
            Arc::make_mut(&mut session.agents).insert(
                id.clone(),
                Agent {
                    name: id,
                    live: Some(live),
                    transcript: Transcript::default(),
                },
            );
        }
        let state = signal_with(Arc::new(initial), SignalEquals::Never);
        let update = move |activity: bool| {
            let mut next = state.get_untracked();
            let session = Arc::make_mut(&mut next).sessions.get_mut("chat").unwrap();
            let agent = Arc::make_mut(&mut session.agents)
                .get_mut("worker-0")
                .unwrap();
            if activity {
                agent.live.as_mut().unwrap().current_activity = Some("checking files".into());
            } else {
                Arc::make_mut(&mut agent.transcript.0)
                    .push(Arc::new(Block::Markdown("more".into())));
            }
            state.set(next);
        };
        view()
            .size_full()
            .flex_col()
            .child(text("reply").on_press(move || update(false)))
            .child(text("activity").on_press(move || update(true)))
            .child(canvas_view(
                state,
                "chat".into(),
                signal(BTreeMap::new()),
                signal(None),
            ))
    }
}

fn mount_agent_pane() -> (Core<ApproxTextEngine>, MountBatch) {
    let mut core = Core::new(ApproxTextEngine, size(px(444.), px(800.)));
    core.mount_root(&Root::of::<AgentPane>());
    let initial = core.commit().unwrap();
    (core, initial)
}

#[test]
fn streaming_keeps_agent_nodes_mounted_and_activity_changes_refresh_labels() {
    let (mut core, initial) = mount_agent_pane();
    let worker = text_id(&initial, "worker-0").unwrap();
    let reply = text_id(&initial, "reply").unwrap();
    let activity = text_id(&initial, "activity").unwrap();
    assert!(core.component_event(reply, EventKind::Press, &EventPayload::None));
    let batch = core.commit().unwrap_or_default();
    assert!(core.measure(worker).is_some());
    assert!(text_id(&batch, "worker-0").is_none());
    assert!(core.component_event(activity, EventKind::Press, &EventPayload::None));
    assert!(text_id(&core.commit().unwrap(), "checking files").is_some());
}

#[test]
#[ignore = "manual release timing"]
fn measure_agent_graph() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    let (mut core, initial) = mount_agent_pane();
    let reply = text_id(&initial, "reply").unwrap();
    let before = core.work_counts();
    let mut samples = Vec::new();
    for _ in 0..51 {
        let start = std::time::Instant::now();
        assert!(core.component_event(reply, EventKind::Press, &EventPayload::None));
        let batch = core.commit().unwrap_or_default();
        samples.push(start.elapsed().as_nanos());
        drop(batch);
    }
    samples.sort_unstable();
    let work = core.work_counts().since(before);
    tracing::info!(
        median_ns = samples[25],
        p95_ns = samples[48],
        items = work.mount_items,
        layouts = work.layouts
    );
}

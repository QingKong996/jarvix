use super::{subagents::*, tests::text_id, *};
use jarvix_transport::subagent::{SubagentListItem, SubagentStatus};
use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountBatch};

fn rects_overlap(a: NodeRect, b: NodeRect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

#[test]
fn graph_layout_positions_nodes_without_overlap_and_matches_anchors() {
    for width in [
        300., 320., 431., 432., 444., 648., 864., 1080., 1290., 1296., 1920.,
    ] {
        for count in 0..=16 {
            let layout = graph_layout(width, count);
            assert_eq!(layout.children.len(), count);
            assert_eq!(layout.edges.len(), count);
            assert_eq!(layout.main.top_center().0, width / 2.);
            assert!(layout.height >= 320.);
            let stacked = width < 432. && count > 1;
            let anchor = if stacked {
                layout.main.left_center()
            } else {
                layout.main.bottom_center()
            };
            assert_eq!(layout.anchor, anchor);
            for row in layout.children.chunk_by(|a, b| a.y == b.y) {
                let last = row.last().unwrap();
                assert_eq!(row[0].x + last.x + last.w, width);
            }
            for (i, child) in layout.children.iter().enumerate() {
                assert_eq!(child.w, 192.);
                assert!(child.x > 0. && child.x + child.w < width);
                assert!(child.y + child.h <= layout.height);
                assert!(!rects_overlap(layout.main, *child));
                let edge = layout.edges[i];
                assert_eq!(edge.from.0, edge.c1.0);
                assert!(edge.from.1 < edge.c1.1 && edge.c1.1 < edge.to.1);
                if stacked {
                    assert_eq!(edge.to, child.left_center());
                    assert_eq!(edge.c2.1, edge.to.1);
                    assert!(edge.from.0 > 0. && edge.from.0 < anchor.0);
                } else {
                    assert_eq!(edge.from.0, anchor.0);
                    assert_eq!(edge.to, child.top_center());
                    assert_eq!(edge.c2.0, edge.to.0);
                    assert!(edge.from.1 < edge.c2.1 && edge.c2.1 < edge.to.1);
                }
                for previous in &layout.children[..i] {
                    assert!(!rects_overlap(*previous, *child));
                    if previous.y < child.y {
                        assert!(previous.y + previous.h < edge.from.1);
                        assert!(edge.from.0 < previous.x || edge.from.0 > previous.x + previous.w);
                    }
                }
            }
        }
    }
}

#[test]
fn wide_rows_fan_out_symmetrically_and_wrapped_rows_share_the_space() {
    let rows = |width, count| {
        graph_layout(width, count)
            .children
            .chunk_by(|a, b| a.y == b.y)
            .map(<[_]>::len)
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(320., 4), [1, 1, 1, 1]);
    assert_eq!(rows(444., 4), [2, 2]);
    assert_eq!(rows(648., 3), [3]);
    assert_eq!(rows(864., 5), [2, 3]);
    assert_eq!(rows(1080., 7), [4, 3]);
    assert_eq!(rows(1290., 4), [4]);
    assert_eq!(rows(1440., 16), [6, 6, 4]);

    let layout = graph_layout(1290., 4);
    let edges = &layout.edges;
    assert_eq!(edges[0].from, edges[3].from);
    assert_eq!(edges[1].from, edges[2].from);
    assert!(edges[0].from.1 < edges[1].from.1);
    assert!(edges[1].to.1 - edges[1].from.1 >= 60.);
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

    for (width, starting) in [(320., false), (380., true), (444., false)] {
        let (mut core, mut batch) = mount(move || {
            let mut session = Session::default();
            session.id = "s".into();
            session.model = "Base".into();
            session.starting = starting;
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
        let subtitle = if starting { "Base" } else { "waiting" };
        assert!(text_id(&batch, subtitle).is_some());
        assert_eq!(text_id(&batch, "Base").is_some(), starting);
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
        assert!(widths.ends_with(&[1.25, 1.5, 1.75]), "{widths:?}");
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
                    parent_agent_id: "main".into(),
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

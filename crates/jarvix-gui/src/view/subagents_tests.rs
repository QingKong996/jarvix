use super::subagents::*;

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

    for (window, width) in [(680., 319.), (760., 379.), (1240., 443.)] {
        let (mut core, batch) = mount(move || {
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
            right_panel::pane(
                state_with_session(session),
                signal(BTreeSet::new()),
                signal(BTreeSet::new()),
                signal(None),
                tabs,
                signal(window),
            )
        });
        assert!(text_id(&batch, "Base").is_some());
        let (canvas, drawing) = batch
            .items
            .iter()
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

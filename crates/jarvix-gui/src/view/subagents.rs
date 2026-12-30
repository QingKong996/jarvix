use super::{format::*, motion, right_panel, *};
use jarvix_transport::subagent::SubagentStatus;
use nsh_core::canvas::LineCap;
use nsh_ui::{
    IconName, scroll_area, spinner,
    theme::{
        semantic::{
            BORDER, CARD, DESTRUCTIVE, FOREGROUND, INFO, MUTED_FOREGROUND, PRIMARY, SIDEBAR_ACCENT,
            SUCCESS, WARNING,
        },
        theme,
    },
    tooltip,
};
use std::f32::consts::TAU;

const MAIN_WIDTH: f32 = 204.0;
const MAIN_HEIGHT: f32 = 54.0;
const MAIN_Y: f32 = 30.0;
const FIRST_ROW_GAP: f32 = 54.0;
const GRID_PAD_X: f32 = 22.0;
const GRID_GAP_X: f32 = 16.0;
const GRID_GAP_Y: f32 = 30.0;
const CHILD_HEIGHT: f32 = 64.0;
const MIN_CANVAS_HEIGHT: f32 = 320.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct NodeRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl NodeRect {
    pub(super) fn top_center(self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y)
    }

    pub(super) fn bottom_center(self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EdgeGeometry {
    pub from: (f32, f32),
    pub trunk_y: Option<f32>,
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub to: (f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GraphLayout {
    pub width: f32,
    pub height: f32,
    pub main: NodeRect,
    pub children: Vec<NodeRect>,
    pub edges: Vec<EdgeGeometry>,
}

pub(super) fn graph_layout(width: f32, child_count: usize) -> GraphLayout {
    let main = NodeRect {
        x: (width - MAIN_WIDTH) * 0.5,
        y: MAIN_Y,
        w: MAIN_WIDTH,
        h: MAIN_HEIGHT,
    };
    let from = main.bottom_center();
    let first_y = main.y + main.h + FIRST_ROW_GAP;
    let mut children = Vec::with_capacity(child_count);
    let mut edges = Vec::with_capacity(child_count);

    if child_count == 1 {
        let rect = NodeRect {
            x: (width - MAIN_WIDTH) * 0.5,
            y: first_y,
            w: MAIN_WIDTH,
            h: CHILD_HEIGHT,
        };
        let to = rect.top_center();
        let mid_y = (from.1 + to.1) * 0.5;
        edges.push(EdgeGeometry {
            from,
            trunk_y: None,
            c1: (from.0, mid_y),
            c2: (to.0, mid_y),
            to,
        });
        children.push(rect);
    } else if child_count > 1 {
        let col_w = (width - GRID_PAD_X * 2.0 - GRID_GAP_X) * 0.5;
        for idx in 0..child_count {
            let row = idx / 2;
            let col = idx % 2;
            let is_lone_last = idx + 1 == child_count && col == 0;
            let x = if is_lone_last {
                (width - col_w) * 0.5
            } else {
                GRID_PAD_X + (col as f32) * (col_w + GRID_GAP_X)
            };
            let y = first_y + (row as f32) * (CHILD_HEIGHT + GRID_GAP_Y);
            let rect = NodeRect {
                x,
                y,
                w: col_w,
                h: CHILD_HEIGHT,
            };
            let to = rect.top_center();
            let edge = if row == 0 {
                let mid_y = (from.1 + to.1) * 0.5;
                EdgeGeometry {
                    from,
                    trunk_y: None,
                    c1: (from.0, mid_y),
                    c2: (to.0, mid_y),
                    to,
                }
            } else {
                let branch_y = y - GRID_GAP_Y * 0.65;
                EdgeGeometry {
                    from,
                    trunk_y: Some(branch_y),
                    c1: (from.0, branch_y + (to.1 - branch_y) * 0.5),
                    c2: (to.0, branch_y + (to.1 - branch_y) * 0.45),
                    to,
                }
            };
            edges.push(edge);
            children.push(rect);
        }
    }

    let bottom = children
        .last()
        .map_or(main.y + main.h + 48.0, |r| r.y + r.h + 36.0);
    GraphLayout {
        width,
        height: bottom.max(MIN_CANVAS_HEIGHT),
        main,
        children,
        edges,
    }
}

#[derive(Clone, Copy)]
struct EdgeStyle {
    running: bool,
    open_tab: bool,
}

#[derive(PartialEq)]
struct AgentNode {
    id: String,
    name: String,
    status: Option<SubagentStatus>,
    meta: String,
    open_tab: bool,
}

#[derive(PartialEq)]
struct AgentGraph {
    session: String,
    locale: Locale,
    model: String,
    running: bool,
    filtered: bool,
    nodes: Vec<AgentNode>,
}

pub(super) fn canvas_view(
    state: Snapshot,
    id: String,
    workbench: RightWorkbench,
    optimistic_filter: OptimisticFilter,
) -> AnyElement {
    let viewport = signal(size(
        px(f32::from(SidebarWidths::default().right)),
        px(MIN_CANVAS_HEIGHT),
    ));
    let canvas_sid = stored(id.clone());
    let inputs = computed(move || {
        state.with(|st| {
            let session = st.session(&canvas_sid.get())?;
            Some((
                st.locale,
                session.model.clone(),
                session.starting || session.main.turn.is_some() || session.compacting,
                active_filter(session, optimistic_filter) != Filter::All,
                Shared(session.agents.clone()),
            ))
        })
    });
    let graph = computed(move || {
        let (locale, model, running, filtered, Shared(agents)) = inputs.get()?;
        let session = canvas_sid.get();
        let nodes = agents
            .iter()
            .map(|(id, agent)| AgentNode {
                id: id.clone(),
                name: truncate_line(&agent.name, 18),
                status: agent.live.as_ref().map(|live| live.status),
                meta: agent
                    .live
                    .as_ref()
                    .map(|live| subagent_meta(live, locale))
                    .unwrap_or_else(|| locale.strings().status_idle.to_owned()),
                open_tab: right_panel::has_tab(
                    workbench,
                    &session,
                    &right_panel::RightTab::Subagent(id.clone()),
                ),
            })
            .collect();
        Some(AgentGraph {
            session,
            locale,
            model,
            running,
            filtered,
            nodes,
        })
    });
    let interrupt = computed(move || {
        state.with(|st| {
            st.session(&canvas_sid.get())?
                .has_running_subagents()
                .then_some(st.strings().interrupt_subagents)
        })
    });
    let stop_sid = id;

    motion::enter_fade(
        view()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex_col()
            .child(
                scroll_area()
                    .flex_1()
                    .min_h(px(0.))
                    .on_layout(move |frame: &Bounds<Points>| {
                        if frame.size.width.0 > 0.0 {
                            viewport.set(frame.size);
                        }
                    })
                    .child(dynamic(move || {
                        let viewport = viewport.get();
                        graph.with(|graph| {
                            Some(ownership_canvas(
                                graph.as_ref()?,
                                workbench,
                                optimistic_filter,
                                viewport.width.0.max(300.0),
                                viewport.height.0,
                            ))
                        })
                    })),
            )
            .child(dynamic(move || {
                let label = interrupt.get()?;
                let pending = signal(false);
                let sid = stop_sid.clone();
                Some(
                    view()
                        .absolute()
                        .top(px(10.))
                        .right(px(12.))
                        .tooltip(tooltip().delay(Some(150.0)).child(text(label)))
                        .child(
                            button()
                                .variant(ButtonVariant::Ghost)
                                .size(Size::Xs)
                                .icon_only(true)
                                .icon(Some(IconName::OctagonX))
                                .accessibility_label(label)
                                .loading(move || pending.get())
                                .on_press(move |_: &_| {
                                    dispatch_with_feedback(
                                        pending,
                                        Action::Session(sid.clone(), Command::InterruptSubagents),
                                        || {},
                                    )
                                }),
                        ),
                )
            })),
        140.0,
    )
    .into_element()
}

pub(super) fn dot_positions(length: f32) -> impl Iterator<Item = f32> {
    (16..length.ceil() as u32).step_by(18).map(|pos| pos as f32)
}

fn ownership_canvas(
    graph: &AgentGraph,
    workbench: RightWorkbench,
    optimistic_filter: OptimisticFilter,
    canvas_width: f32,
    viewport_h: f32,
) -> AnyElement {
    let t = theme();
    let str_tbl = graph.locale.strings();
    let layout = graph_layout(canvas_width, graph.nodes.len());
    let edge_pairs: Vec<(EdgeGeometry, EdgeStyle)> = layout
        .edges
        .iter()
        .zip(&graph.nodes)
        .map(|(geom, agent)| {
            let style = EdgeStyle {
                running: agent.status == Some(SubagentStatus::Running),
                open_tab: agent.open_tab,
            };
            (*geom, style)
        })
        .collect();
    let root_anchor = (!graph.nodes.is_empty()).then_some(layout.main.bottom_center());
    let canvas_w = layout.width;
    let canvas_h = layout.height.max(viewport_h);

    let backdrop = canvas(move || {
        let dot_color = resolve_color(t.color(MUTED_FOREGROUND).opacity(0.22));
        let idle_stroke = resolve_color(t.color(MUTED_FOREGROUND).opacity(0.38));
        let open_stroke = resolve_color(t.color(FOREGROUND).opacity(0.62));
        let running_stroke = resolve_color(t.color(PRIMARY).opacity(0.90));
        let mut p = Painter::new();

        for y in dot_positions(canvas_h) {
            for x in dot_positions(canvas_w) {
                p = p
                    .begin_path()
                    .arc(x, y, 0.85f32, 0.0f32, TAU)
                    .fill_color(dot_color)
                    .fill();
            }
        }

        for pass in 0..2 {
            for (geom, style) in &edge_pairs {
                let active = style.running || style.open_tab;
                if (pass == 0) == active {
                    continue;
                }
                let (color, width) = if style.running {
                    (running_stroke, 1.75f32)
                } else if style.open_tab {
                    (open_stroke, 1.5f32)
                } else {
                    (idle_stroke, 1.25f32)
                };
                p = p.begin_path().move_to(geom.from.0, geom.from.1);
                if let Some(trunk_y) = geom.trunk_y {
                    p = p.line_to(geom.from.0, trunk_y);
                }
                p = p
                    .bezier_curve_to(
                        point(px(geom.c1.0), px(geom.c1.1)),
                        point(px(geom.c2.0), px(geom.c2.1)),
                        point(px(geom.to.0), px(geom.to.1)),
                    )
                    .stroke_color(color)
                    .line_width(width)
                    .line_cap(LineCap::Round)
                    .stroke();
                p = p
                    .begin_path()
                    .arc(geom.to.0, geom.to.1, 2.5f32, 0.0f32, TAU)
                    .fill_color(color)
                    .fill();
            }
        }

        if let Some((ax, ay)) = root_anchor {
            p = p
                .begin_path()
                .arc(ax, ay, 2.75f32, 0.0f32, TAU)
                .fill_color(open_stroke)
                .fill();
        }
        p
    })
    .absolute()
    .inset_0()
    .w(px(canvas_w))
    .h(px(canvas_h))
    .pointer_events(PointerEvents::None);

    let is_filtered = graph.filtered;
    let main_sid = graph.session.clone();

    let mut main_header = view().flex_row().items_center().gap(px(6.)).min_w(px(0.));
    if graph.running {
        main_header = main_header.child(spinner().size(Some(Size::Xs)));
    } else {
        main_header = main_header.child(
            view()
                .w(px(6.))
                .h(px(6.))
                .rounded(px(3.))
                .flex_shrink_0()
                .bg(move || t.color(SUCCESS)),
        );
    }
    main_header = main_header.child(
        text(str_tbl.main_agent)
            .text_size(px(14.))
            .truncate()
            .flex_1()
            .min_w(px(0.)),
    );

    let main_sub = (!graph.model.is_empty()).then(|| truncate_line(&graph.model, 24));

    let mut main_card = motion::all_transition(
        view()
            .absolute()
            .left(px(layout.main.x))
            .top(px(layout.main.y))
            .w(px(layout.main.w))
            .h(px(layout.main.h))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(8.))
            .flex_col()
            .justify_center()
            .gap(px(2.))
            .cursor_pointer()
            .border(px(1.))
            .border_color(move || {
                if !is_filtered {
                    t.color(PRIMARY).opacity(0.65)
                } else {
                    t.color(BORDER)
                }
            })
            .bg(move || t.color(CARD))
            .hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.65)))
            .on_press(move || {
                if is_filtered {
                    dispatch_preview(
                        optimistic_filter,
                        (main_sid.clone(), Filter::All),
                        Action::Session(main_sid.clone(), Command::Filter(Filter::All)),
                    );
                }
            })
            .child(main_header),
        150.0,
    );

    if let Some(sub) = main_sub {
        main_card = main_card.child(
            text(sub)
                .pl(px(12.))
                .text_size(px(12.))
                .text_color(move || t.color(MUTED_FOREGROUND))
                .truncate(),
        );
    }

    let mut container = view()
        .relative()
        .w(px(canvas_w))
        .h(px(canvas_h))
        .child(backdrop)
        .child(main_card);

    for (agent, rect) in graph.nodes.iter().zip(layout.children) {
        let open_tab = agent.open_tab;
        let running = agent.status == Some(SubagentStatus::Running);
        let sid = graph.session.clone();
        let aid = agent.id.clone();
        let status_indicator = agent_indicator(agent.status);

        let node = motion::all_transition(
            view()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.w))
                .h(px(rect.h))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .flex_col()
                .justify_center()
                .gap(px(3.))
                .cursor_pointer()
                .border(px(1.))
                .border_color(move || {
                    if open_tab {
                        t.color(PRIMARY)
                    } else if running {
                        t.color(FOREGROUND).opacity(0.55)
                    } else {
                        t.color(BORDER)
                    }
                })
                .bg(move || {
                    if open_tab {
                        t.color(SIDEBAR_ACCENT)
                    } else {
                        t.color(CARD)
                    }
                })
                .hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT)))
                .on_press(move || {
                    right_panel::open_tab(
                        workbench,
                        &sid,
                        right_panel::RightTab::Subagent(aid.clone()),
                    );
                })
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .min_w(px(0.))
                        .child(status_indicator)
                        .child(
                            text(agent.name.clone())
                                .text_size(px(14.))
                                .truncate()
                                .flex_1()
                                .min_w(px(0.)),
                        ),
                )
                .child(
                    text(agent.meta.clone())
                        .pl(px(12.))
                        .text_size(px(12.))
                        .text_color(move || t.color(MUTED_FOREGROUND))
                        .truncate(),
                ),
            150.0,
        );
        container = container.child(node);
    }

    container.into_element()
}

pub(super) fn agent_indicator(status: Option<SubagentStatus>) -> AnyElement {
    match status {
        Some(SubagentStatus::Running) => spinner().size(Some(Size::Xs)).into_element(),
        Some(status) => subagent_dot(status),
        None => muted_dot(),
    }
}

pub(super) fn subagent_dot(status: SubagentStatus) -> AnyElement {
    let t = theme();
    let pulse = motion::pulse_running();
    let is_running = status == SubagentStatus::Running;
    view()
        .w(px(6.))
        .h(px(6.))
        .rounded(px(3.))
        .flex_shrink_0()
        .bg(move || match status {
            SubagentStatus::Running => t.color(INFO),
            SubagentStatus::Waiting | SubagentStatus::Interrupted => t.color(WARNING),
            SubagentStatus::Idle => t.color(SUCCESS),
            SubagentStatus::Failed => t.color(DESTRUCTIVE),
            SubagentStatus::Killed => t.color(MUTED_FOREGROUND),
        })
        .style_with(move |st| {
            if is_running && pulse.get() {
                st.animation(motion::breathing_pulse())
            } else {
                st
            }
        })
        .into_element()
}

fn muted_dot() -> AnyElement {
    let t = theme();
    view()
        .w(px(6.))
        .h(px(6.))
        .rounded(px(3.))
        .flex_shrink_0()
        .bg(move || t.color(MUTED_FOREGROUND).opacity(0.5))
        .into_element()
}

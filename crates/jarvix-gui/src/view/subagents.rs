mod tree;

use super::{format::*, motion, right_panel, *};
use jarvix_transport::subagent::SubagentStatus;
use nsh_core::canvas::{LineCap, LineJoin};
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
const CHILD_WIDTH: f32 = 192.0;
const CHILD_HEIGHT: f32 = 64.0;
const COLUMN_STEP: f32 = CHILD_WIDTH + 24.0;
const MAX_COLUMNS: usize = 6;
const STEM_GAP: f32 = 10.0;
const CURVE_HEIGHT: f32 = 70.0;
const BRANCH_STEP: f32 = 14.0;
const SIDE_TURN: f32 = 26.0;
const MIN_CANVAS_HEIGHT: f32 = 320.0;

#[derive(PartialEq)]
struct Cluster {
    session_id: String,
    locale: Locale,
    model: String,
    parents: BTreeMap<String, String>,
}

#[derive(PartialEq)]
pub(super) struct AgentInfo {
    pub name: String,
    pub status: Option<SubagentStatus>,
    pub meta: String,
}

pub(super) fn agent_info(
    state: Snapshot,
    session_id: &str,
    agent_id: &str,
) -> Memo<Option<AgentInfo>> {
    let sid = session_id.to_owned();
    let aid = agent_id.to_owned();
    computed(move || {
        state.with(|st| {
            let agent = st.session(&sid)?.agents.get(&aid)?;
            let live = agent.live.as_ref();
            Some(AgentInfo {
                name: agent.name.clone(),
                status: live.map(|item| item.status),
                meta: live
                    .map(|item| subagent_meta(item, st.locale))
                    .unwrap_or_else(|| st.strings().status_idle.to_owned()),
            })
        })
    })
}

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

    pub(super) fn left_center(self) -> (f32, f32) {
        (self.x, self.y + self.h * 0.5)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct EdgeGeometry {
    pub from: (f32, f32),
    pub c1: (f32, f32),
    pub c2: (f32, f32),
    pub to: (f32, f32),
}

impl EdgeGeometry {
    fn down(from: (f32, f32), to: (f32, f32)) -> Self {
        let handle = (to.1 - from.1) * 0.64;
        Self {
            from,
            c1: (from.0, from.1 + handle),
            c2: (to.0, to.1 - handle),
            to,
        }
    }

    fn side(spine_x: f32, to: (f32, f32)) -> Self {
        Self {
            from: (spine_x, to.1 - SIDE_TURN),
            c1: (spine_x, to.1 - SIDE_TURN * 0.36),
            c2: (to.0 - (to.0 - spine_x) * 0.64, to.1),
            to,
        }
    }

    fn path(self, painter: Painter) -> Painter {
        painter.move_to(self.from.0, self.from.1).bezier_curve_to(
            point(px(self.c1.0), px(self.c1.1)),
            point(px(self.c2.0), px(self.c2.1)),
            point(px(self.to.0), px(self.to.1)),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct GraphLayout {
    pub width: f32,
    pub height: f32,
    pub main: NodeRect,
    pub anchor: (f32, f32),
    pub children: Vec<NodeRect>,
    pub edges: Vec<EdgeGeometry>,
}

fn row_sizes(count: usize, columns: usize) -> Vec<usize> {
    if columns == 1 || count < 2 {
        return vec![1; count];
    }
    // Only the last row can place a card on the center line of the tree.
    let pairs = count / 2;
    let rows = 1 + count.saturating_sub(columns).div_ceil(columns / 2 * 2);
    let mut sizes = vec![2 * (pairs / rows); rows];
    for size in &mut sizes[..pairs % rows] {
        *size += 2;
    }
    sizes[rows - 1] += count % 2;
    sizes
}

pub(super) fn graph_layout(width: f32, child_count: usize) -> GraphLayout {
    let main = NodeRect {
        x: (width - MAIN_WIDTH) * 0.5,
        y: MAIN_Y,
        w: MAIN_WIDTH,
        h: MAIN_HEIGHT,
    };
    let columns = ((width / COLUMN_STEP) as usize).clamp(1, MAX_COLUMNS);
    let stacked = columns == 1 && child_count > 1;
    let anchor = if stacked {
        main.left_center()
    } else {
        main.bottom_center()
    };
    let mut children = Vec::with_capacity(child_count);
    let mut edges = Vec::with_capacity(child_count);
    let mut bottom = main.y + main.h;

    for size in row_sizes(child_count, columns) {
        let span = (size - 1) as f32 * COLUMN_STEP;
        let left = (width - span - CHILD_WIDTH) * 0.5;
        let gap = if stacked {
            SIDE_TURN
        } else if size == 1 {
            52.0
        } else {
            STEM_GAP + CURVE_HEIGHT + ((size - 1) / 2) as f32 * BRANCH_STEP
        };
        for col in 0..size {
            let rect = NodeRect {
                x: left + col as f32 * COLUMN_STEP,
                y: bottom + gap,
                w: CHILD_WIDTH,
                h: CHILD_HEIGHT,
            };
            let edge = if stacked {
                EdgeGeometry::side(main.x - 28.0, rect.left_center())
            } else {
                let depth = col.min(size - 1 - col);
                let y = bottom + STEM_GAP + depth as f32 * BRANCH_STEP;
                EdgeGeometry::down((anchor.0, y), rect.top_center())
            };
            edges.push(edge);
            children.push(rect);
        }
        bottom += gap + CHILD_HEIGHT;
    }

    GraphLayout {
        width,
        height: (bottom + 36.0).max(MIN_CANVAS_HEIGHT),
        main,
        anchor,
        children,
        edges,
    }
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
    let canvas_sid = id.clone();
    // Keep the card and spinner owners alive while their activity text streams.
    let cluster = computed(move || {
        state.with(|st| {
            let session = st.session(&canvas_sid)?;
            Some(Cluster {
                session_id: session.id.clone(),
                locale: st.locale,
                model: truncate_line(&session.model, 24),
                parents: session
                    .agents
                    .iter()
                    .map(|(id, agent)| (id.clone(), agent.parent_agent_id.clone()))
                    .collect(),
            })
        })
    });
    let stop_sid = id.clone();
    let stop_label = computed(move || {
        state.with(|st| {
            st.session(&stop_sid)?
                .has_running_subagents()
                .then_some(st.strings().interrupt_subagents)
        })
    });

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
                        cluster.with(|cluster| {
                            Some(ownership_canvas(
                                cluster.as_ref()?,
                                state,
                                workbench,
                                optimistic_filter,
                                viewport.width.0.max(300.0),
                                viewport.height.0,
                            ))
                        })
                    })),
            )
            .child(dynamic(move || {
                let label = stop_label.get()?;
                let pending = signal(false);
                let sid = id.clone();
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

fn draw_connections(
    painter: Painter,
    anchor: (f32, f32),
    layers: &[(&[EdgeGeometry], Hsla, f32)],
) -> Painter {
    let mut p = painter.line_cap(LineCap::Round).line_join(LineJoin::Round);
    let mut spine = anchor;
    // Paint each shared section once, giving running branches priority.
    for &(edges, color, width) in layers {
        let Some(end) = edges
            .iter()
            .map(|edge| edge.from)
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            continue;
        };
        if end.1 <= spine.1 {
            continue;
        }
        p = p.begin_path().move_to(spine.0, spine.1);
        if spine.0 != end.0 {
            p = p.arc_to(
                point(px(end.0), px(spine.1)),
                point(px(end.0), px(end.1)),
                px(SIDE_TURN),
            );
        }
        p = p
            .line_to(end.0, end.1)
            .stroke_color(color)
            .line_width(width)
            .stroke();
        spine = end;
    }

    for &(edges, color, width) in layers.iter().rev() {
        if edges.is_empty() {
            continue;
        }
        p = p.begin_path();
        for edge in edges {
            p = edge.path(p);
        }
        p = p.stroke_color(color).line_width(width).stroke();
        for edge in edges {
            p = p
                .begin_path()
                .arc(edge.to.0, edge.to.1, 2.5f32, 0.0f32, TAU)
                .fill_color(color)
                .fill();
        }
    }
    p
}

fn ownership_canvas(
    cluster: &Cluster,
    state: Snapshot,
    workbench: RightWorkbench,
    optimistic_filter: OptimisticFilter,
    canvas_width: f32,
    viewport_h: f32,
) -> AnyElement {
    let t = theme();
    let str_tbl = cluster.locale.strings();
    let (layout, branches) = tree::layout(canvas_width, &cluster.parents);
    let mut agents = Vec::with_capacity(cluster.parents.len());
    for agent_id in cluster.parents.keys() {
        let sid = cluster.session_id.clone();
        let tab = right_panel::RightTab::Subagent(agent_id.clone());
        let open_tab = computed(move || right_panel::has_tab(workbench, &sid, &tab));
        let info = agent_info(state, &cluster.session_id, agent_id);
        let status = computed(move || info.with(|a| a.as_ref()?.status));
        agents.push((agent_id, info, status, open_tab));
    }
    let canvas_w = layout.width;
    let canvas_h = layout.height.max(viewport_h);
    let edge_states: Vec<_> = agents
        .iter()
        .map(|&(_, _, status, open)| (status, open))
        .collect();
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

        for branch in &branches {
            let mut running = Vec::new();
            let mut open = Vec::new();
            let mut idle = Vec::new();
            for &index in &branch.children {
                let (status, open_tab) = edge_states[index];
                let edge = layout.edges[index];
                if status.get() == Some(SubagentStatus::Running) {
                    running.push(edge);
                } else if open_tab.get() {
                    open.push(edge);
                } else {
                    idle.push(edge);
                }
            }
            let anchor = branch.anchor;
            p = draw_connections(
                p,
                anchor,
                &[
                    (&running, running_stroke, 1.75),
                    (&open, open_stroke, 1.5),
                    (&idle, idle_stroke, 1.25),
                ],
            )
            .begin_path()
            .arc(anchor.0, anchor.1, 2.75f32, 0.0f32, TAU)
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

    let status_sid = cluster.session_id.clone();
    let main_status = computed(move || {
        state.with(|st| {
            let session = st.session(&status_sid)?;
            Some(
                if session.starting
                    || session.main.turn.is_some()
                    || session.compacting
                    || session.reviewing_turn.is_some()
                {
                    SubagentStatus::Running
                } else if session.has_running_subagents() {
                    SubagentStatus::Waiting
                } else {
                    SubagentStatus::Idle
                },
            )
        })
    });
    let filter_sid = cluster.session_id.clone();
    let is_filtered = computed(move || {
        state.with(|st| {
            st.session(&filter_sid)
                .is_some_and(|s| active_filter(s, optimistic_filter) != Filter::All)
        })
    });
    let main_sid = cluster.session_id.clone();
    let main_header = view()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .min_w(px(0.))
        .child(dynamic(move || agent_indicator(main_status.get())))
        .child(
            text(str_tbl.main_agent)
                .text_size(px(14.))
                .truncate()
                .flex_1()
                .min_w(px(0.)),
        );

    let model = cluster.model.clone();
    let main_card = motion::color_transition(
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
                if !is_filtered.get() {
                    t.color(PRIMARY).opacity(0.65)
                } else {
                    t.color(BORDER)
                }
            })
            .bg(move || t.color(CARD))
            .hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.65)))
            .on_press(move || {
                if is_filtered.get_untracked() {
                    dispatch_preview(
                        optimistic_filter,
                        (main_sid.clone(), Filter::All),
                        Action::Session(main_sid.clone(), Command::Filter(Filter::All)),
                    );
                }
            })
            .child(main_header)
            .child(dynamic(move || {
                let subtitle = if main_status.get() == Some(SubagentStatus::Waiting) {
                    str_tbl.status_waiting
                } else {
                    model.as_str()
                };
                (!subtitle.is_empty()).then(|| {
                    text(subtitle.to_owned())
                        .pl(px(12.))
                        .text_size(px(12.))
                        .text_color(move || t.color(MUTED_FOREGROUND))
                        .truncate()
                })
            })),
    );

    let mut container = view()
        .relative()
        .w(px(canvas_w))
        .h(px(canvas_h))
        .child(backdrop)
        .child(main_card);

    for ((agent_id, info, status, open_tab), rect) in agents.into_iter().zip(layout.children) {
        let sid = cluster.session_id.clone();
        let aid = agent_id.clone();
        let node = motion::color_transition(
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
                    if open_tab.get() {
                        t.color(PRIMARY)
                    } else if status.get() == Some(SubagentStatus::Running) {
                        t.color(FOREGROUND).opacity(0.55)
                    } else {
                        t.color(BORDER)
                    }
                })
                .bg(move || {
                    if open_tab.get() {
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
                        .child(dynamic(move || agent_indicator(status.get())))
                        .child(
                            text(move || {
                                info.with(|agent| {
                                    agent
                                        .as_ref()
                                        .map(|a| truncate_line(&a.name, 18))
                                        .unwrap_or_default()
                                })
                            })
                            .text_size(px(14.))
                            .truncate()
                            .flex_1()
                            .min_w(px(0.)),
                        ),
                )
                .child(
                    text(move || {
                        info.with(|agent| {
                            agent.as_ref().map(|a| a.meta.clone()).unwrap_or_default()
                        })
                    })
                    .pl(px(12.))
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .truncate(),
                ),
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

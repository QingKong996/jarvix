use super::{drawer, format::*, motion, subagent_tab, subagents, *};
use jarvix_transport::subagent::SubagentStatus;
use nsh_ui::{
    IconName, TabsListOverflow, TabsVariant, dropdown_menu, dropdown_menu_item,
    dropdown_menu_separator, icon, scroll_area, spinner, tabs, tabs_close, tabs_list, tabs_trigger,
    theme::{
        semantic::{INFO, MUTED_FOREGROUND, SIDEBAR, SIDEBAR_BORDER, SIDEBAR_FOREGROUND},
        theme,
    },
};
use std::collections::BTreeMap;

#[derive(PartialEq, Eq)]
struct TabHeader {
    id: String,
    locale: Locale,
    entry: SessionTabs,
    running: bool,
    drawer_running: bool,
    drawer_has_messages: bool,
    agents: Arc<BTreeMap<String, (String, Option<SubagentStatus>)>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RightTab {
    Cluster,
    Whiteboard,
    Btw,
    Subagent(String),
}

impl RightTab {
    pub(super) fn key(&self) -> String {
        match self {
            Self::Cluster => "cluster".into(),
            Self::Whiteboard => "whiteboard".into(),
            Self::Btw => "btw".into(),
            Self::Subagent(id) => format!("agent:{id}"),
        }
    }

    pub(super) fn from_key(key: &str) -> Option<Self> {
        match key {
            "cluster" => Some(Self::Cluster),
            "whiteboard" => Some(Self::Whiteboard),
            "btw" => Some(Self::Btw),
            other => other
                .strip_prefix("agent:")
                .filter(|id| !id.is_empty())
                .map(|id| Self::Subagent(id.to_owned())),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SessionTabs {
    pub open: bool,
    pub tabs: Vec<RightTab>,
    pub active: Option<RightTab>,
}

impl SessionTabs {
    pub(super) fn open_tab(&mut self, tab: RightTab) {
        if !self.tabs.contains(&tab) {
            self.tabs.push(tab.clone());
        }
        self.active = Some(tab);
        self.open = true;
    }

    pub(super) fn select_tab(&mut self, tab: &RightTab) {
        if self.tabs.contains(tab) {
            self.active = Some(tab.clone());
            self.open = true;
        }
    }

    pub(super) fn close_tab(&mut self, tab: &RightTab) {
        let Some(pos) = self.tabs.iter().position(|t| t == tab) else {
            return;
        };
        self.tabs.remove(pos);
        if self.tabs.is_empty() {
            self.active = None;
            self.open = false;
        } else if self.active.as_ref() == Some(tab) {
            let next = pos.min(self.tabs.len() - 1);
            self.active = Some(self.tabs[next].clone());
        }
    }

    pub(super) fn toggle_sidebar(&mut self) {
        if self.open {
            self.open = false;
            return;
        }
        if self.tabs.is_empty() {
            self.tabs.push(RightTab::Cluster);
            self.active = Some(RightTab::Cluster);
        } else if !self
            .active
            .as_ref()
            .is_some_and(|active| self.tabs.contains(active))
        {
            self.active = self.tabs.first().cloned();
        }
        self.open = true;
    }

    pub(super) fn prune_missing_subagents(&mut self, agents: &BTreeMap<String, Agent>) {
        let missing: Vec<RightTab> = self
            .tabs
            .iter()
            .filter(|tab| matches!(tab, RightTab::Subagent(id) if !agents.contains_key(id)))
            .cloned()
            .collect();
        for tab in missing {
            self.close_tab(&tab);
        }
    }
}

pub(super) fn is_open(workbench: RightWorkbench, session_id: &str) -> bool {
    workbench.with(|map| map.get(session_id).is_some_and(|s| s.open))
}

pub(super) fn has_tab(workbench: RightWorkbench, session_id: &str, tab: &RightTab) -> bool {
    workbench.with(|map| map.get(session_id).is_some_and(|s| s.tabs.contains(tab)))
}

pub(super) fn open_tab(workbench: RightWorkbench, session_id: &str, tab: RightTab) {
    workbench.update(|map| {
        map.entry(session_id.to_owned()).or_default().open_tab(tab);
    });
}

fn select_tab(workbench: RightWorkbench, session_id: &str, tab: &RightTab) {
    workbench.update(|map| {
        if let Some(entry) = map.get_mut(session_id) {
            entry.select_tab(tab);
        }
    });
}

fn close_tab(workbench: RightWorkbench, session_id: &str, tab: &RightTab) {
    workbench.update(|map| {
        if let Some(entry) = map.get_mut(session_id) {
            entry.close_tab(tab);
        }
    });
}

pub(super) fn toggle_sidebar(workbench: RightWorkbench, session_id: &str) {
    workbench.update(|map| {
        map.entry(session_id.to_owned())
            .or_default()
            .toggle_sidebar();
    });
}

pub(super) fn collapse_sidebar(workbench: RightWorkbench, session_id: &str) {
    workbench.update(|map| {
        if let Some(entry) = map.get_mut(session_id) {
            entry.open = false;
        }
    });
}

pub(super) fn sync_sessions(
    workbench: &mut BTreeMap<String, SessionTabs>,
    previous: &State,
    next: &State,
) {
    workbench.retain(|id, _| next.session(id).is_some());
    for session in next.pages() {
        let id = &session.id;
        let before = previous.session(id);
        if session.drawer.is_some() && before.map_or(0, |s| s.btw_open_seq) != session.btw_open_seq
        {
            workbench
                .entry(id.clone())
                .or_default()
                .open_tab(RightTab::Btw);
        } else if session.drawer.is_none()
            && let Some(tabs) = workbench.get_mut(id)
            && (before.is_some_and(|s| s.drawer.is_some()) || next.error.is_some())
        {
            tabs.close_tab(&RightTab::Btw);
        }
        if let Some(tabs) = workbench.get_mut(id)
            && before.is_none_or(|s| !Arc::ptr_eq(&s.agents, &session.agents))
        {
            tabs.prune_missing_subagents(&session.agents);
        }
        if before.is_some_and(|s| s.cluster_toggle != session.cluster_toggle) {
            let tabs = workbench.entry(id.clone()).or_default();
            if tabs.open && tabs.active == Some(RightTab::Cluster) {
                tabs.open = false;
            } else {
                tabs.open_tab(RightTab::Cluster);
            }
        }
    }
}

pub(super) fn pane(
    state: Snapshot,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
    optimistic_filter: OptimisticFilter,
    workbench: RightWorkbench,
) -> AnyElement {
    let win = desktop::current_window();
    let active_panel = computed(move || {
        state.with(|st| {
            let sid = st.active()?.id.clone();
            let entry = workbench.with(|map| map.get(&sid).cloned())?;
            if !entry.open {
                return None;
            }
            let active_tab = entry.active.or_else(|| entry.tabs.first().cloned())?;
            Some((sid, active_tab))
        })
    });

    dynamic(move || {
        let t = theme();
        let win = win.clone();
        let (sid, active_tab) = active_panel.get()?;
        let agent_sid = sid.clone();
        let agents =
            computed(move || state.with(|st| Some(Shared(st.session(&agent_sid)?.agents.clone()))));
        let labels = computed(move || {
            let Shared(agents) = agents.get()?;
            Some(Arc::new(
                agents
                    .iter()
                    .map(|(id, agent)| {
                        let status = agent.live.as_ref().map(|live| live.status);
                        (id.clone(), (agent.name.clone(), status))
                    })
                    .collect::<BTreeMap<_, _>>(),
            ))
        });
        let header_sid = sid.clone();
        let header = computed(move || {
            state.with(|st| {
                let s = st.session(&header_sid)?;
                Some(TabHeader {
                    id: header_sid.clone(),
                    locale: st.locale,
                    entry: workbench.with(|map| map.get(&header_sid).cloned())?,
                    running: s.has_running_subagents(),
                    drawer_running: s.drawer.as_ref().is_some_and(|d| d.chat.turn.is_some()),
                    drawer_has_messages: s
                        .drawer
                        .as_ref()
                        .is_some_and(|d| !d.chat.transcript.0.is_empty()),
                    agents: labels.get()?,
                })
            })
        });
        let win_header = win.clone();

        let content: AnyElement = match active_tab {
            RightTab::Cluster => subagents::canvas_view(state, sid, workbench, optimistic_filter),
            RightTab::Whiteboard => whiteboard(state, sid),
            RightTab::Btw => drawer::body(state, sid, thinking, expanded_tools),
            RightTab::Subagent(agent_id) => {
                subagent_tab::body(state, sid, agent_id, thinking, expanded_tools)
            }
        };

        Some(
            motion::enter_slide_right(view().size_full().flex_col(), 180.0)
                .bg(move || t.color(SIDEBAR))
                .text_color(move || t.color(SIDEBAR_FOREGROUND))
                .child(dynamic(move || {
                    header.with(|header| {
                        Some(tab_bar(header.as_ref()?, workbench, win_header.clone()))
                    })
                }))
                .child(content),
        )
    })
}

fn whiteboard(state: Snapshot, sid: String) -> AnyElement {
    let t = theme();
    let board =
        computed(move || state.with(|st| Some((st.session(&sid)?.whiteboard.clone(), st.locale))));
    scroll_area()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .child(
            view()
                .w_full()
                .flex_col()
                .p(px(16.))
                .selectable(true)
                .child(dynamic(move || {
                    let (content, locale) = board.get()?;
                    if content.trim().is_empty() {
                        return Some(
                            text(locale.strings().whiteboard_empty)
                                .self_center()
                                .pt(px(16.))
                                .text_size(px(13.))
                                .text_color(move || t.color(MUTED_FOREGROUND))
                                .into_element(),
                        );
                    }
                    Some(markdown::render_markdown(&content, locale))
                })),
        )
        .into_element()
}

fn tab_bar(s: &TabHeader, workbench: RightWorkbench, win: desktop::WindowRef) -> AnyElement {
    let t = theme();
    let entry = &s.entry;
    let str_tbl = s.locale.strings();
    let sid = s.id.clone();
    let collapse_sid = sid.clone();
    let active_key = entry
        .active
        .as_ref()
        .or_else(|| entry.tabs.first())
        .map(|tab| SharedString::from(tab.key()));

    let mut list = tabs_list()
        .variant(TabsVariant::Line)
        .size(Size::Xs)
        .overflow(Some(TabsListOverflow::Menu));

    for tab in &entry.tabs {
        let key = SharedString::from(tab.key());
        let close_tab_item = tab.clone();
        let close_sid = sid.clone();
        let trigger = tabs_trigger()
            .value(key)
            .on_close(move || match &close_tab_item {
                RightTab::Btw => dispatch(Action::Session(close_sid.clone(), Command::CloseBtw)),
                tab => close_tab(workbench, &close_sid, tab),
            });

        let trigger = match tab {
            RightTab::Cluster => {
                let running = s.running;
                let pulse = motion::pulse_running();
                trigger
                    .text_value(Some(SharedString::from(str_tbl.agent_cluster)))
                    .child(subagents_icon(13.))
                    .child(text(str_tbl.agent_cluster).max_w(px(76.)).truncate())
                    .when(running, |tr| {
                        tr.child(
                            view()
                                .w(px(5.))
                                .h(px(5.))
                                .rounded(px(2.5))
                                .flex_shrink_0()
                                .bg(move || t.color(INFO))
                                .style_with(move |st| {
                                    if pulse.get() {
                                        st.animation(motion::breathing_pulse())
                                    } else {
                                        st
                                    }
                                }),
                        )
                    })
                    .child(
                        tabs_close().accessibility_label(Some(SharedString::from(str_tbl.close))),
                    )
            }
            RightTab::Whiteboard => trigger
                .text_value(Some(SharedString::from(str_tbl.whiteboard)))
                .child(icon().name(IconName::File).size(Some(Size::Xs)))
                .child(text(str_tbl.whiteboard))
                .child(tabs_close().accessibility_label(Some(SharedString::from(str_tbl.close)))),
            RightTab::Btw => {
                let running = s.drawer_running;
                let has_messages = s.drawer_has_messages;
                trigger
                    .text_value(Some(SharedString::from("Btw")))
                    .when(running, |tr| tr.child(spinner().size(Some(Size::Xs))))
                    .when(!running && has_messages, |tr| {
                        tr.child(
                            view()
                                .w(px(5.))
                                .h(px(5.))
                                .rounded(px(2.5))
                                .flex_shrink_0()
                                .bg(move || t.color(INFO)),
                        )
                    })
                    .child(text("Btw"))
                    .child(
                        tabs_close().accessibility_label(Some(SharedString::from(str_tbl.close))),
                    )
            }
            RightTab::Subagent(agent_id) => {
                let agent = s.agents.get(agent_id);
                let full_name = agent
                    .map(|(name, _)| name.clone())
                    .unwrap_or_else(|| agent_id.clone());
                let label = truncate_line(&full_name, 16);
                let indicator = subagents::agent_indicator(agent.and_then(|(_, status)| *status));
                trigger
                    .text_value(Some(SharedString::from(full_name)))
                    .child(indicator)
                    .child(text(label).max_w(px(76.)).truncate())
                    .child(
                        tabs_close().accessibility_label(Some(SharedString::from(str_tbl.close))),
                    )
            }
        };
        list = list.child(trigger);
    }

    let select_sid = sid.clone();
    let tab_strip = tabs()
        .value(active_key)
        .on_change(move |val: &SharedString| {
            if let Some(tab) = RightTab::from_key(val.as_str()) {
                select_tab(workbench, &select_sid, &tab);
            }
        })
        .child(list);

    let add_trigger = button()
        .variant(ButtonVariant::Ghost)
        .size(Size::Xs)
        .icon_only(true)
        .icon(Some(IconName::Plus))
        .accessibility_label(str_tbl.new_tab);

    let cluster_sid = sid.clone();
    let whiteboard_sid = sid.clone();
    let btw_sid = sid.clone();
    let mut add_menu = dropdown_menu()
        .placement(Placement::Bottom)
        .align(Align::End)
        .trigger(add_trigger)
        .child(
            dropdown_menu_item()
                .on_select(move || open_tab(workbench, &cluster_sid, RightTab::Cluster))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(subagents_icon(14.))
                        .child(text(str_tbl.agent_cluster)),
                ),
        )
        .child(
            dropdown_menu_item()
                .icon(Some(IconName::File))
                .accessibility_label(Some(SharedString::from(str_tbl.whiteboard)))
                .on_select(move || open_tab(workbench, &whiteboard_sid, RightTab::Whiteboard))
                .child(text(str_tbl.whiteboard)),
        )
        .child(
            dropdown_menu_item()
                .on_select(move || {
                    open_tab(workbench, &btw_sid, RightTab::Btw);
                    dispatch(Action::Session(btw_sid.clone(), Command::OpenBtw));
                })
                .child(text("Btw")),
        );

    if !s.agents.is_empty() {
        add_menu = add_menu.child(dropdown_menu_separator());
        for (aid, (name, status)) in s.agents.iter() {
            let open_sid = sid.clone();
            let open_aid = aid.clone();
            let indicator = subagents::agent_indicator(*status);
            add_menu = add_menu.child(
                dropdown_menu_item()
                    .on_select(move || {
                        open_tab(workbench, &open_sid, RightTab::Subagent(open_aid.clone()))
                    })
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(indicator)
                            .child(text(truncate_line(name, 26))),
                    ),
            );
        }
    }

    view()
        .h(px(TITLE_BAR_HEIGHT))
        .w_full()
        .pl(px(8.))
        .pr(move || px(8.) + win.title_bar().right)
        .flex_row()
        .items_center()
        .gap(px(4.))
        .border_b(px(1.))
        .border_b_color(move || t.color(SIDEBAR_BORDER))
        .window_drag(true)
        .child(
            view().flex_shrink_0().window_drag(false).child(
                button()
                    .variant(ButtonVariant::Ghost)
                    .size(Size::Sm)
                    .icon_only(true)
                    .accessibility_label(str_tbl.hide)
                    .on_press(move |_: &_| collapse_sidebar(workbench, &collapse_sid))
                    .child(panel_right_icon(16.)),
            ),
        )
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .flex_row()
                .items_center()
                .gap(px(2.))
                .child(
                    view()
                        .min_w(px(0.))
                        .flex_shrink(1.0)
                        .window_drag(false)
                        .child(tab_strip),
                )
                .child(view().flex_shrink_0().window_drag(false).child(add_menu)),
        )
        .into_element()
}

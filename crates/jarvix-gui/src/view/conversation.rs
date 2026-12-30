use super::{
    ask_user, composer, format::*, goal_bar, motion, right_panel, subagents::subagent_dot,
    transcript, *,
};
use nsh_ui::{
    IconName, dropdown_menu, dropdown_menu_item, empty, empty_content, empty_header, empty_title,
    spinner,
    theme::{
        semantic::{BORDER, CARD, INFO, MUTED_FOREGROUND},
        theme,
    },
};

#[derive(Clone, PartialEq, Eq)]
enum CenterMode {
    Landing,
    Loading(Locale),
    EmptyWritable {
        session_id: String,
        heading: String,
    },
    Transcript {
        session_id: String,
        project_id: String,
        read_only_reason: Option<String>,
    },
}

#[derive(Clone, PartialEq, Eq)]
struct Header {
    session_id: String,
    working: bool,
    compacting: bool,
    queued: Option<String>,
    steering: Option<String>,
    background_active: bool,
}

pub(super) fn pane(
    state: Snapshot,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
    optimistic_filter: OptimisticFilter,
    sidebar_open: Signal<bool>,
    workbench: RightWorkbench,
) -> impl IntoElement {
    let win = desktop::current_window();
    let copied = signal(None);
    let title_bar = computed(move || {
        state.with(|st| {
            let active = st.active().map(|s| Header {
                session_id: s.id.clone(),
                working: s.starting
                    || (s.main.turn.is_some()
                        && s.main.ask.is_none()
                        && s.main.retry.is_none()
                        && matches!(
                            s.main.transcript.0.last().map(Arc::as_ref),
                            Some(Block::User(_))
                        )),
                compacting: s.compacting,
                queued: queued_slash_summary(&s.queued, st.locale),
                steering: s.main.pending_steers.front().map(|first| {
                    let label = if first.label.is_empty() {
                        st.locale.image_chip(1)
                    } else {
                        truncate_line(&first.label, 36)
                    };
                    st.locale
                        .queued_slash(&label, s.main.pending_steers.len() - 1)
                }),
                background_active: s.has_running_subagents()
                    || s.drawer.as_ref().is_some_and(|d| d.chat.turn.is_some()),
            });
            (st.locale, active)
        })
    });
    let mode = computed(move || {
        state.with(|st| {
            if st.opening.is_some() {
                return CenterMode::Loading(st.locale);
            }
            let Some(s) = st.active() else {
                return CenterMode::Landing;
            };
            let active_filter = active_filter(s, optimistic_filter);
            if matches!(active_filter, Filter::All | Filter::Main)
                && s.main.transcript.0.is_empty()
                && s.main.pending_steers.is_empty()
                && s.agents.is_empty()
                && s.read_only_reason.is_none()
            {
                let project_name = st
                    .projects
                    .iter()
                    .find(|p| p.id == s.project)
                    .map(|p| p.info.project.name.clone())
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| "Jarvix".into());
                CenterMode::EmptyWritable {
                    session_id: s.id.clone(),
                    heading: project_name,
                }
            } else {
                CenterMode::Transcript {
                    session_id: s.id.clone(),
                    project_id: s.project.clone(),
                    read_only_reason: s.read_only_reason.clone(),
                }
            }
        })
    });

    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .child(dynamic({
            let win = win.clone();
            move || {
                let (locale, active) = title_bar.get();
                let show_expand = !sidebar_open.get();
                match active {
                    Some(s) => {
                        let right_open = right_panel::is_open(workbench, &s.session_id);
                        header(
                            s,
                            locale,
                            show_expand,
                            sidebar_open,
                            right_open,
                            workbench,
                            win.clone(),
                        )
                    }
                    None => landing_header(locale, show_expand, sidebar_open, win.clone()),
                }
            }
        }))
        .child(error_banner(state))
        .child(dynamic(move || match mode.get() {
            CenterMode::Landing => landing_no_session(&state.get()),
            CenterMode::Loading(locale) => loading(locale),
            CenterMode::EmptyWritable {
                session_id,
                heading,
            } => {
                let t = theme();
                view()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .px(px(24.))
                    .pb(px(56.))
                    .gap(px(20.))
                    .child(
                        text(heading)
                            .text_size(px(22.))
                            .font_weight(FontWeight(600))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    )
                    .child(view().w_full().max_w(px(740.)).child(composer::pane(
                        state,
                        session_id,
                        Pane::Main,
                    )))
                    .into_element()
            }
            CenterMode::Transcript {
                session_id,
                project_id,
                read_only_reason,
            } => view()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .flex_col()
                .child(body(
                    state,
                    session_id.clone(),
                    thinking,
                    expanded_tools,
                    optimistic_filter,
                    copied,
                ))
                .child(
                    view()
                        .w_full()
                        .px(px(24.))
                        .pb(px(18.))
                        .pt(px(8.))
                        .items_center()
                        .child(
                            view()
                                .w_full()
                                .max_w(px(740.))
                                .flex_col()
                                .gap(px(8.))
                                .child(ask_user::dock(state, session_id.clone()))
                                .child(match read_only_reason {
                                    Some(reason) => {
                                        read_only_footer(state, session_id, project_id, reason)
                                    }
                                    None => composer::pane(state, session_id, Pane::Main),
                                }),
                        ),
                )
                .into_element(),
        }))
}

fn read_only_footer(
    state: Snapshot,
    session_id: String,
    project_id: String,
    reason: String,
) -> AnyElement {
    let t = theme();
    view()
        .w_full()
        .flex_col()
        .rounded(px(10.))
        .overflow_hidden()
        .border(px(1.))
        .border_color(move || t.color(BORDER))
        .bg(move || t.color(CARD))
        .child(goal_bar::render(state, session_id))
        .child(dynamic(move || {
            let s = state.get().strings();
            let pid = project_id.clone();
            let title = s.repoint_primary;
            view()
                .w_full()
                .px(px(16.))
                .py(px(11.))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    text(truncate_line(&reason, 84))
                        .text_size(px(13.))
                        .text_color(move || t.color(MUTED_FOREGROUND))
                        .truncate()
                        .flex_1()
                        .min_w(px(0.)),
                )
                .child(
                    button()
                        .variant(ButtonVariant::Outline)
                        .size(Size::Xs)
                        .icon(Some(IconName::Folder))
                        .on_press(move |_: &_| {
                            let project = pid.clone();
                            pick_folder(title, move |path| {
                                dispatch(Action::Project(ProjectAction::Repoint { project, path }))
                            });
                        })
                        .child(text(s.repoint_primary)),
                )
        }))
        .into_element()
}

fn landing_header(
    locale: Locale,
    show_expand: bool,
    sidebar_open: Signal<bool>,
    win: desktop::WindowRef,
) -> AnyElement {
    let s = locale.strings();
    let win_left = win.clone();
    view()
        .h(px(TITLE_BAR_HEIGHT))
        .w_full()
        .pl(move || {
            if show_expand {
                px(14.) + win_left.title_bar().left
            } else {
                px(20.)
            }
        })
        .pr(move || px(16.) + win.title_bar().right)
        .flex_row()
        .items_center()
        .window_drag(true)
        .when(show_expand, |v| {
            v.child(
                view().window_drag(false).child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Sm)
                        .icon_only(true)
                        .accessibility_label(s.expand_sidebar)
                        .on_press(move |_: &_| sidebar_open.set(true))
                        .child(panel_left_icon(16.)),
                ),
            )
        })
        .into_element()
}

fn header(
    s: Header,
    locale: Locale,
    show_expand: bool,
    sidebar_open: Signal<bool>,
    right_open: bool,
    workbench: RightWorkbench,
    win: desktop::WindowRef,
) -> AnyElement {
    let t = theme();
    let str_tbl = locale.strings();
    let pulse = motion::pulse_running();
    let sid = s.session_id;

    let mut left = view()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .flex_1()
        .min_w(px(0.));

    if show_expand {
        left = left.child(
            view().window_drag(false).child(
                button()
                    .variant(ButtonVariant::Ghost)
                    .size(Size::Sm)
                    .icon_only(true)
                    .accessibility_label(str_tbl.expand_sidebar)
                    .on_press(move |_: &_| sidebar_open.set(true))
                    .child(panel_left_icon(16.)),
            ),
        );
    }

    if s.compacting || s.working {
        left = left.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(spinner().size(Some(Size::Xs)))
                .child(
                    text(if s.compacting {
                        str_tbl.compacting
                    } else {
                        str_tbl.working
                    })
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
                ),
        );
    }
    for queued in [s.steering, s.queued].into_iter().flatten() {
        left = left.child(
            text(queued)
                .truncate()
                .min_w(px(0.))
                .font_family(MONO_FONT)
                .text_size(px(12.))
                .text_color(move || t.color(MUTED_FOREGROUND)),
        );
    }

    let win_left = win.clone();
    view()
        .h(px(TITLE_BAR_HEIGHT))
        .w_full()
        .pl(move || {
            if show_expand {
                px(14.) + win_left.title_bar().left
            } else {
                px(20.)
            }
        })
        .pr(move || {
            px(12.)
                + if right_open {
                    px(0.)
                } else {
                    win.title_bar().right
                }
        })
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .window_drag(true)
        .child(left)
        .when(!right_open, |v| {
            v.child(
                view()
                    .relative()
                    .window_drag(false)
                    .child(
                        button()
                            .variant(ButtonVariant::Ghost)
                            .size(Size::Sm)
                            .icon_only(true)
                            .accessibility_label(str_tbl.agent_cluster)
                            .on_press(move |_: &_| right_panel::toggle_sidebar(workbench, &sid))
                            .child(panel_right_icon(16.)),
                    )
                    .when(s.background_active, |dot_wrap| {
                        dot_wrap.child(
                            view()
                                .absolute()
                                .top(px(5.))
                                .right(px(5.))
                                .w(px(5.))
                                .h(px(5.))
                                .rounded(px(2.5))
                                .pointer_events(PointerEvents::None)
                                .bg(move || t.color(INFO))
                                .style_with(move |st| {
                                    if pulse.get() {
                                        st.animation(motion::breathing_pulse())
                                    } else {
                                        st
                                    }
                                }),
                        )
                    }),
            )
        })
        .into_element()
}

fn landing_no_session(st: &State) -> AnyElement {
    let s = st.strings();
    let title = s.choose_folder;
    let first_writable = st
        .projects
        .iter()
        .find(|p| p.read_only_reason.is_none())
        .map(|p| p.id.clone());

    let mut actions = view().flex_row().items_center().gap(px(8.));
    if let Some(pid) = first_writable {
        actions = actions.child(
            button()
                .variant(ButtonVariant::Default)
                .size(Size::Sm)
                .icon(Some(IconName::Plus))
                .on_press(move |_: &_| dispatch(Action::New(pid.clone())))
                .child(text(s.new_chat)),
        );
    }
    let mut menu = dropdown_menu().trigger(
        button()
            .variant(ButtonVariant::Outline)
            .size(Size::Sm)
            .icon(Some(IconName::Folder))
            .icon_end(Some(IconName::ChevronDown))
            .child(text(s.add_project)),
    );
    for mode in MODES {
        menu = menu.child(
            dropdown_menu_item()
                .on_select(move || add_project(title, mode))
                .child(text(st.locale.mode_label(mode))),
        );
    }
    actions = actions.child(menu);

    view()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .items_center()
        .justify_center()
        .child(
            empty()
                .child(empty_header().child(empty_title().child(text("Jarvix"))))
                .child(empty_content().child(actions)),
        )
        .into_element()
}

fn body(
    state: Snapshot,
    session_id: String,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
    optimistic_filter: OptimisticFilter,
    copied: transcript::CopiedMessage,
) -> AnyElement {
    let child = computed(move || {
        state.with(|st| match active_filter(st.active()?, optimistic_filter) {
            Filter::Child(id) => Some(id),
            Filter::All | Filter::Main => None,
        })
    });
    dynamic(move || {
        let (source, header) = match child.get() {
            Some(agent_id) => {
                let header = agent_header(state, agent_id.clone(), optimistic_filter);
                (transcript::Source::Child(agent_id), Some(header))
            }
            None => (transcript::Source::Main, None),
        };
        transcript::messages(
            state,
            session_id.clone(),
            source,
            thinking,
            expanded_tools,
            copied,
            header,
        )
    })
    .into_element()
}

fn agent_header(
    state: Snapshot,
    agent_id: String,
    optimistic_filter: OptimisticFilter,
) -> AnyElement {
    dynamic(move || {
        let t = theme();
        let st = state.get();
        let s = st.active()?;
        let agent = s.agents.get(&agent_id);
        let name = agent
            .map(|a| a.name.clone())
            .unwrap_or_else(|| agent_id.clone());
        let sid = s.id.clone();
        let mut left = view().flex_row().items_center().gap(px(8.));
        if let Some(live) = agent.and_then(|a| a.live.as_ref()) {
            left = left.child(subagent_dot(live.status));
        }
        left = left.child(text(name).text_size(px(14.)).selectable(false));
        if let Some(live) = agent.and_then(|a| a.live.as_ref()) {
            left = left.child(
                text(subagent_meta(live, st.locale))
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .selectable(false),
            );
        }
        Some(
            view()
                .flex_row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .pb(px(20.))
                .child(left)
                .child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Xs)
                        .on_press(move |_: &_| {
                            dispatch_preview(
                                optimistic_filter,
                                (sid.clone(), Filter::All),
                                Action::Session(sid.clone(), Command::Filter(Filter::All)),
                            );
                        })
                        .child(text(st.strings().all).selectable(false)),
                ),
        )
    })
    .into_element()
}

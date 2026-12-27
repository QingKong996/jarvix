use super::{
    ask_user, composer, format::*, goal_bar, motion, right_panel, subagents::subagent_dot,
    transcript, *,
};
use nsh_ui::{
    AlertVariant, IconName, alert, alert_title, empty, empty_content, empty_header, empty_title,
    spinner,
    theme::{
        semantic::{BORDER, CARD, FOREGROUND, INFO, MUTED_FOREGROUND},
        theme,
    },
};

#[derive(Clone, PartialEq, Eq)]
enum CenterMode {
    Landing,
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

pub(super) fn pane(
    state: Snapshot,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
    optimistic_filter: OptimisticFilter,
    sidebar_open: Signal<bool>,
    workbench: RightWorkbench,
) -> impl IntoElement {
    let win = desktop::current_window();
    let scroll_ref = element_ref();
    let pinned = signal(true);
    let copied: transcript::CopiedMessage = signal(None);
    let last_session = signal(None::<String>);
    let last_user_count = signal(0usize);

    let mode = computed(move || {
        state.with(|st| {
            let Some(s) = st.active() else {
                return CenterMode::Landing;
            };
            let active_filter = active_filter(s, optimistic_filter);
            if matches!(active_filter, Filter::All | Filter::Main)
                && s.main.transcript.0.is_empty()
                && s.agents.is_empty()
                && s.read_only_reason.is_none()
            {
                let project_name = st
                    .projects
                    .iter()
                    .find(|p| p.info.project.id.as_str() == s.project)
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

    let scroll_key = computed(move || {
        state.with(|st| {
            let s = st.active()?;
            let active_filter = active_filter(s, optimistic_filter);
            let log = s.transcript(&active_filter);
            let total_blocks = log.map_or(0, |l| l.0.len());
            let user_blocks = log.map_or(0, |l| {
                l.0.iter()
                    .filter(|b| matches!(b.as_ref(), Block::User(_)))
                    .count()
            });
            let tail_len = log
                .and_then(|l| l.0.last())
                .map_or(0, |last| block_len(last));
            Some((s.id.clone(), total_blocks, user_blocks, tail_len))
        })
    });

    effect(move || {
        let Some((sid, _total, users, _tail)) = scroll_key.get() else {
            return;
        };
        let switched = last_session.get_untracked().as_deref() != Some(sid.as_str());
        let new_user = !switched && users > last_user_count.get_untracked();
        if switched || new_user {
            last_session.set(Some(sid));
            last_user_count.set(users);
            pinned.set(true);
            scroll_ref.scroll_to_end(false);
        } else {
            last_user_count.set(users);
            if pinned.get_untracked() {
                scroll_ref.scroll_to_end(false);
            }
        }
    });

    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .child(dynamic({
            let win = win.clone();
            move || {
                let st = state.get();
                let show_expand = !sidebar_open.get();
                match st.active() {
                    Some(s) => {
                        let right_open = right_panel::is_open(workbench, &s.id);
                        header(
                            s,
                            st.locale,
                            show_expand,
                            sidebar_open,
                            right_open,
                            workbench,
                            win.clone(),
                        )
                    }
                    None => landing_header(st.locale, show_expand, sidebar_open, win.clone()),
                }
            }
        }))
        .child(error_banner(state))
        .child(dynamic(move || match mode.get() {
            CenterMode::Landing => landing_no_session(&state.get()),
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
                .child(
                    view()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .w_full()
                        .flex_col()
                        .child(
                            platform_scroll()
                                .flex_1()
                                .min_h(px(0.))
                                .scrollbar(true)
                                .element_ref(&scroll_ref)
                                .on_scroll(move |e: &ScrollEvent| {
                                    let remaining =
                                        e.content_size.height.0 - e.size.height.0 - e.offset.y.0;
                                    let at_bottom = remaining <= 40.0;
                                    if pinned.get_untracked() != at_bottom {
                                        pinned.set(at_bottom);
                                    }
                                })
                                .child(dynamic(move || {
                                    let st = state.get();
                                    st.active().map(|s| {
                                        body(
                                            s,
                                            st.locale,
                                            thinking,
                                            expanded_tools,
                                            optimistic_filter,
                                            copied,
                                        )
                                    })
                                })),
                        )
                        .child(scroll_to_bottom_button(pinned, scroll_ref, state)),
                )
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

pub(super) fn block_len(block: &Block) -> usize {
    match block {
        Block::User(s)
        | Block::Markdown(s)
        | Block::Thinking(s)
        | Block::Notice(s)
        | Block::Error(s) => s.len(),
        Block::Tool(tool) => tool.output.len() + tool.result.as_ref().map_or(0, String::len),
    }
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
    s: &Session,
    locale: Locale,
    show_expand: bool,
    sidebar_open: Signal<bool>,
    right_open: bool,
    workbench: RightWorkbench,
    win: desktop::WindowRef,
) -> AnyElement {
    let t = theme();
    let str_tbl = locale.strings();
    let bg_active =
        s.has_running_subagents() || s.drawer.as_ref().is_some_and(|d| d.chat.turn.is_some());
    let pulse = motion::pulse_running();
    let sid = s.id.clone();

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

    if s.compacting {
        left = left.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .child(spinner().size(Some(Size::Xs)))
                .child(
                    text(str_tbl.compacting)
                        .text_size(px(12.))
                        .text_color(move || t.color(MUTED_FOREGROUND)),
                ),
        );
    }
    if let Some(queued) = queued_slash_summary(&s.queued, locale) {
        left = left.child(
            text(queued)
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
                    .when(bg_active, |dot_wrap| {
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
        .map(|p| p.info.project.id.to_string());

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
    actions = actions.child(
        button()
            .variant(ButtonVariant::Outline)
            .size(Size::Sm)
            .icon(Some(IconName::Folder))
            .on_press(move |_: &_| {
                pick_folder(title, |path| {
                    dispatch(Action::Project(ProjectAction::Create { path, name: None }))
                })
            })
            .child(text(s.add_project)),
    );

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
    s: &Session,
    locale: Locale,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
    optimistic_filter: OptimisticFilter,
    copied: transcript::CopiedMessage,
) -> AnyElement {
    let t = theme();
    let str_tbl = locale.strings();
    let active_filter = active_filter(s, optimistic_filter);
    let mut col = view()
        .flex_col()
        .w_full()
        .max_w(px(740.))
        .px(px(24.))
        .py(px(16.))
        .gap(px(16.));

    if let Filter::Child(agent_id) = &active_filter {
        let agent = s.agents.get(agent_id);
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
                text(subagent_meta(live, locale))
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .selectable(false),
            );
        }
        col = col.child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .pb(px(4.))
                .child(left)
                .child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Xs)
                        .on_press(move |_: &_| {
                            optimistic_filter.set(Some((sid.clone(), Filter::All)));
                            dispatch(Action::Session(sid.clone(), Command::Filter(Filter::All)))
                        })
                        .child(text(str_tbl.all).selectable(false)),
                ),
        );
    }

    if let Some(log) = s.transcript(&active_filter) {
        let scope = match &active_filter {
            Filter::Child(aid) => format!("{}:agent:{aid}", s.id),
            Filter::All | Filter::Main => format!("{}:main", s.id),
        };
        let streaming = match &active_filter {
            Filter::Child(aid) => {
                s.agents
                    .get(aid)
                    .and_then(|a| a.live.as_ref())
                    .is_some_and(|l| {
                        matches!(
                            l.status,
                            jarvix_transport::subagent::SubagentStatus::Running
                                | jarvix_transport::subagent::SubagentStatus::Waiting
                        )
                    })
            }
            Filter::All | Filter::Main => s.main.turn.is_some(),
        };
        let (fork_session, fork_indices) = match &active_filter {
            Filter::All | Filter::Main => (
                Some(s.id.clone()),
                assistant_fork_indices(&log.0, &s.fork_points),
            ),
            Filter::Child(_) => (None, BTreeMap::new()),
        };
        col = col.child(transcript::messages(
            log,
            &scope,
            locale,
            thinking,
            expanded_tools,
            transcript::TranscriptOptions {
                copied,
                streaming,
                fork_session,
                fork_disabled: s.busy() || s.syncing || s.read_only_reason.is_some(),
                fork_indices,
            },
        ));
    }

    if let Some(retry) = &s.main.retry {
        col = col.child(
            alert()
                .variant(AlertVariant::Info)
                .icon(Some(IconName::Info))
                .child(alert_title().child(text(retry.clone()))),
        );
    }

    view()
        .w_full()
        .items_center()
        .selectable(true)
        .selection_color(move || resolve_color(t.color(FOREGROUND).opacity(0.16)))
        .child(col)
        .into_element()
}

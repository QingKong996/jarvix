use super::{format::*, motion, *};
use nsh_ui::{
    IconName, MenuItemVariant, context_menu, dropdown_menu_item, dropdown_menu_separator, empty,
    empty_content, empty_header, empty_title, icon, scroll_area, spinner,
    theme::{
        semantic::{
            INFO, MUTED_FOREGROUND, SIDEBAR, SIDEBAR_ACCENT, SIDEBAR_ACCENT_FOREGROUND,
            SIDEBAR_BORDER, SIDEBAR_FOREGROUND, WARNING,
        },
        theme,
    },
};
use std::collections::HashSet;

pub(super) const SIDEBAR_WIDTH: f32 = 284.0;
const DEFAULT_VISIBLE_SESSIONS: usize = 6;

pub(super) fn pane(
    state: Snapshot,
    pending_delete: PendingDelete,
    sidebar_open: Signal<bool>,
    toggled_projects: ProjectSet,
    expanded_lists: ProjectSet,
    optimistic_focus: OptimisticFocus,
) -> impl IntoElement {
    let t = theme();
    let win = desktop::current_window();
    view()
        .w(px(SIDEBAR_WIDTH))
        .flex_shrink_0()
        .h_full()
        .flex_col()
        .bg(move || t.color(SIDEBAR))
        .text_color(move || t.color(SIDEBAR_FOREGROUND))
        .child(
            view()
                .h(px(TITLE_BAR_HEIGHT))
                .pl(move || px(16.) + win.title_bar().left)
                .pr(px(12.))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .window_drag(true)
                .child(
                    text("Jarvix")
                        .text_size(px(15.))
                        .font_weight(FontWeight(600))
                        .letter_spacing(px(-0.2))
                        .text_color(move || t.color(SIDEBAR_FOREGROUND)),
                )
                .child(view().window_drag(false).child(dynamic(move || {
                    let s = state.get().strings();
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Sm)
                        .icon_only(true)
                        .accessibility_label(s.collapse_sidebar)
                        .on_press(move |_: &_| sidebar_open.set(false))
                        .child(panel_left_icon(16.))
                }))),
        )
        .child(dynamic(move || {
            let s = state.get().strings();
            let add_title = s.choose_folder;
            view()
                .px(px(16.))
                .pt(px(8.))
                .pb(px(6.))
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(s.projects)
                        .text_size(px(13.))
                        .text_color(move || t.color(MUTED_FOREGROUND)),
                )
                .child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Xs)
                        .icon_only(true)
                        .icon(Some(IconName::Plus))
                        .accessibility_label(s.add_project)
                        .on_press(move |_: &_| {
                            pick_folder(add_title, |path| {
                                dispatch(Action::Project(ProjectAction::Create {
                                    path,
                                    name: None,
                                }))
                            })
                        }),
                )
        }))
        .child(scroll_area().flex_1().min_h(px(0.)).child(dynamic(move || {
            tree(
                &state.get(),
                pending_delete,
                toggled_projects,
                expanded_lists,
                optimistic_focus,
            )
        })))
        .child(dynamic(move || {
            let s = state.get().strings();
            view()
                .w_full()
                .border_t(px(1.))
                .border_t_color(move || t.color(SIDEBAR_BORDER))
                .px(px(12.))
                .py(px(10.))
                .child(motion::color_transition(
                    view()
                        .w_full()
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(6.))
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .cursor_pointer()
                        .focusable(true)
                        .role(AccessibilityRole::Button)
                        .label(s.settings)
                        .hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.65)))
                        .on_press(move || dispatch(Action::OpenSettings(SettingsTab::General)))
                        .child(
                            icon()
                                .name(IconName::Settings)
                                .size(Some(Size::Sm))
                                .text_color(move || t.color(MUTED_FOREGROUND)),
                        )
                        .child(text(s.settings).text_size(px(14.))),
                ))
        }))
}

fn tree(
    state: &State,
    pending_delete: PendingDelete,
    toggled_projects: ProjectSet,
    expanded_lists: ProjectSet,
    optimistic_focus: OptimisticFocus,
) -> AnyElement {
    let t = theme();
    let locale = state.locale;
    let s = locale.strings();
    if state.projects.is_empty() {
        let title = s.choose_folder;
        return empty()
            .child(empty_header().child(empty_title().child(text(s.no_projects))))
            .child(
                empty_content().child(
                    button()
                        .variant(ButtonVariant::Outline)
                        .size(Size::Sm)
                        .icon(Some(IconName::Plus))
                        .on_press(move |_: &_| {
                            pick_folder(title, |path| {
                                dispatch(Action::Project(ProjectAction::Create {
                                    path,
                                    name: None,
                                }))
                            })
                        })
                        .child(text(s.add_project)),
                ),
            )
            .into_element();
    }

    let expanded_set = expanded_lists.get();
    let current_focus = optimistic_focus.get().or_else(|| state.focused.clone());
    let mut ordered: Vec<&ProjectRow> = state.projects.iter().collect();
    ordered.sort_by_key(|p| p.read_only_reason.is_some());

    let mut list = view().flex_col().px(px(12.)).py(px(4.)).gap(px(10.));
    for project in ordered {
        let info = &project.info;
        let project_id = info.project.id.to_string();
        let name = info.project.name.clone();
        let primary_path = info.primary().to_path_buf();
        let read_only = project.read_only_reason.is_some();

        let open_check_id = project_id.clone();
        let is_open = computed(move || {
            !(read_only ^ toggled_projects.with(|set| set.contains(&open_check_id)))
        });

        let toggle_id = project_id.clone();
        let new_pid = project_id.clone();
        let menu_new_pid = project_id.clone();
        let open_dir = primary_path.clone();
        let edit_pid = project_id.clone();
        let del_project = DeleteConfirm::Project {
            id: project_id.clone(),
            name: name.clone(),
        };

        let chevron = motion::rotating_chevron(is_open, false);

        let header_row = motion::color_transition(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(4.))
                .pl(px(8.))
                .pr(px(4.))
                .py(px(3.))
                .rounded(px(6.))
                .hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.5)))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .flex_1()
                        .min_w(px(0.))
                        .py(px(4.))
                        .cursor_pointer()
                        .on_press(move || {
                            toggled_projects.update(|set| {
                                if !set.remove(&toggle_id) {
                                    set.insert(toggle_id.clone());
                                }
                            });
                        })
                        .child(
                            icon()
                                .name(IconName::Folder)
                                .size(Some(Size::Sm))
                                .text_color(move || {
                                    if read_only {
                                        t.color(MUTED_FOREGROUND).opacity(0.5)
                                    } else {
                                        t.color(MUTED_FOREGROUND)
                                    }
                                }),
                        )
                        .child(
                            text(truncate_line(&name, 64))
                                .flex_shrink(1.0)
                                .min_w(px(0.))
                                .text_size(px(14.))
                                .text_color(move || {
                                    if read_only {
                                        t.color(MUTED_FOREGROUND).opacity(0.6)
                                    } else {
                                        t.color(MUTED_FOREGROUND)
                                    }
                                })
                                .truncate(),
                        )
                        .child(chevron),
                )
                .when(!read_only, |v| {
                    v.child(
                        button()
                            .variant(ButtonVariant::Ghost)
                            .size(Size::Xs)
                            .icon_only(true)
                            .icon(Some(IconName::Plus))
                            .accessibility_label(s.new_chat)
                            .on_press(move |_: &_| dispatch(Action::New(new_pid.clone()))),
                    )
                }),
        );

        let header_with_menu = context_menu()
            .trigger(header_row)
            .child(
                dropdown_menu_item()
                    .icon(Some(IconName::Plus))
                    .disabled(read_only)
                    .on_select(move || dispatch(Action::New(menu_new_pid.clone())))
                    .child(text(s.new_chat)),
            )
            .child(
                dropdown_menu_item()
                    .icon(Some(IconName::Folder))
                    .disabled(read_only)
                    .on_select(move || open_folder(open_dir.clone()))
                    .child(text(s.open_folder)),
            )
            .child(
                dropdown_menu_item()
                    .icon(Some(IconName::Settings))
                    .on_select(move || {
                        dispatch(Action::Overlay(Some(Overlay::Project(edit_pid.clone()))))
                    })
                    .child(text(s.project_settings)),
            )
            .child(dropdown_menu_separator())
            .child(
                dropdown_menu_item()
                    .variant(MenuItemVariant::Destructive)
                    .icon(Some(IconName::Trash2))
                    .on_select(move || pending_delete.set(Some(del_project.clone())))
                    .child(text(s.delete_project)),
            );

        let indexed_ids: HashSet<&str> =
            project.rows.iter().map(|r| r.summary.id.as_str()).collect();
        let live_sessions: Vec<Session> = state
            .sessions
            .values()
            .filter(|sess| sess.project == project_id && !indexed_ids.contains(sess.id.as_str()))
            .cloned()
            .collect();
        let indexed_rows = project.rows.clone();
        let active_sessions: Vec<(String, Session)> = project
            .rows
            .iter()
            .filter_map(|item| {
                state
                    .sessions
                    .get(&item.summary.id)
                    .map(|s| (item.summary.id.clone(), s.clone()))
            })
            .collect();
        let is_expanded = expanded_set.contains(&project_id);
        let has_more = project.has_more;
        let focus_owned = current_focus.clone();
        let pid_owned = project_id.clone();

        let body = motion::disclosure_panel(is_open, move || {
            let mut entries: Vec<(String, AnyElement)> = Vec::new();
            for session in &live_sessions {
                entries.push((
                    session.id.clone(),
                    active_session_row(
                        session,
                        focus_owned.as_deref() == Some(session.id.as_str()),
                        locale,
                        pending_delete,
                        optimistic_focus,
                    ),
                ));
            }
            for item in indexed_rows.iter() {
                let summary = &item.summary;
                let row = if let Some((_, session)) =
                    active_sessions.iter().find(|(id, _)| id == &summary.id)
                {
                    active_session_row(
                        session,
                        focus_owned.as_deref() == Some(session.id.as_str()),
                        locale,
                        pending_delete,
                        optimistic_focus,
                    )
                } else {
                    indexed_session_row(
                        &pid_owned,
                        item,
                        focus_owned.as_deref() == Some(summary.id.as_str()),
                        locale,
                        pending_delete,
                        optimistic_focus,
                    )
                };
                entries.push((summary.id.clone(), row));
            }

            let mut rows_col = view()
                .flex_col()
                .w_full()
                .pl(px(16.))
                .pt(px(2.))
                .gap(px(2.));
            let total_entries = entries.len();
            let hidden_local = !is_expanded && total_entries > DEFAULT_VISIBLE_SESSIONS;

            if hidden_local {
                let focused_pos = focus_owned
                    .as_deref()
                    .and_then(|fid| entries.iter().position(|(id, _)| id == fid));
                for (idx, (_, row)) in entries.into_iter().enumerate() {
                    if idx < DEFAULT_VISIBLE_SESSIONS || focused_pos == Some(idx) {
                        rows_col = rows_col.child(row);
                    }
                }
                let expand_pid = pid_owned.clone();
                rows_col = rows_col.child(show_more_row(s.show_more, move || {
                    expanded_lists.update(|set| {
                        set.insert(expand_pid.clone());
                    });
                }));
            } else {
                for (_, row) in entries {
                    rows_col = rows_col.child(row);
                }
                if has_more {
                    let pid = pid_owned.clone();
                    rows_col = rows_col.child(show_more_row(s.show_more, move || {
                        dispatch(Action::More(pid.clone()))
                    }));
                }
            }
            rows_col.into_element()
        });

        let group = view()
            .flex_col()
            .w_full()
            .child(header_with_menu)
            .child(body);
        list = list.child(group);
    }
    list.into_element()
}

fn show_more_row(label: &'static str, on_press: impl Fn() + 'static) -> AnyElement {
    let t = theme();
    motion::color_transition(
        view()
            .px(px(12.))
            .py(px(7.))
            .cursor_pointer()
            .rounded(px(6.))
            .hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.5)))
            .on_press(on_press)
            .child(
                text(label)
                    .text_size(px(13.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
            ),
    )
    .into_element()
}

fn active_session_row(
    session: &Session,
    active: bool,
    locale: Locale,
    pending_delete: PendingDelete,
    optimistic_focus: OptimisticFocus,
) -> AnyElement {
    let t = theme();
    let s = locale.strings();
    let ask_waiting = session.ask().is_some();
    let busy = session.busy();
    let unread = session.unread;
    let locked = busy || session.syncing;
    let title = if session.generating && session.title.is_none() {
        s.generating.to_owned()
    } else {
        truncate_line(session.display_title_for(locale), 64)
    };

    let open_id = session.id.clone();
    let title_id = session.id.clone();
    let fork_id = session.id.clone();
    let rewind_id = session.id.clone();
    let compact_id = session.id.clone();
    let archive_project = session.project.clone();
    let archive_id = session.id.clone();
    let del_confirm = DeleteConfirm::Session {
        project: session.project.clone(),
        session: session.id.clone(),
        title: title.clone(),
        archived: false,
    };

    let mut lead = view()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .w_full()
        .min_w(px(0.));
    if ask_waiting {
        lead = lead.child(
            text("?")
                .text_size(px(12.))
                .text_color(move || t.color(WARNING)),
        );
    } else if busy || session.generating {
        lead = lead.child(spinner().size(Some(Size::Xs)));
    } else if unread {
        lead = lead.child(
            view()
                .w(px(6.))
                .h(px(6.))
                .rounded(px(3.))
                .flex_shrink_0()
                .bg(move || t.color(INFO)),
        );
    }
    lead = lead.child(
        text(title)
            .text_size(px(14.))
            .truncate()
            .flex_1()
            .min_w(px(0.)),
    );

    let row_trigger = motion::color_transition(
        view()
            .w_full()
            .px(px(12.))
            .py(px(7.))
            .rounded(px(6.))
            .border(px(1.))
            .border_color(move || {
                if active {
                    t.color(SIDEBAR_BORDER)
                } else {
                    t.color(SIDEBAR).opacity(0.0)
                }
            })
            .cursor_pointer()
            .when(active, |v| {
                v.bg(move || t.color(SIDEBAR_ACCENT))
                    .text_color(move || t.color(SIDEBAR_ACCENT_FOREGROUND))
            })
            .when(!active, |v| {
                v.hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.55)))
            })
            .on_press(move || {
                optimistic_focus.set(Some(open_id.clone()));
                dispatch(Action::Open(open_id.clone()));
            })
            .child(lead),
    );

    let main_row = context_menu()
        .trigger(row_trigger)
        .child(
            dropdown_menu_item()
                .on_select(move || dispatch(Action::Session(title_id.clone(), Command::Title)))
                .child(text(s.regenerate_title)),
        )
        .child(
            dropdown_menu_item()
                .on_select(move || {
                    dispatch(Action::Session(
                        fork_id.clone(),
                        Command::Slash(Slash::Fork),
                    ))
                })
                .child(text(s.fork_ellipsis)),
        )
        .child(
            dropdown_menu_item()
                .on_select(move || {
                    dispatch(Action::Session(
                        rewind_id.clone(),
                        Command::Slash(Slash::Rewind),
                    ))
                })
                .child(text(s.rewind_ellipsis)),
        )
        .child(
            dropdown_menu_item()
                .on_select(move || {
                    dispatch(Action::Overlay(Some(Overlay::Compact(compact_id.clone()))))
                })
                .child(text(s.compact_ellipsis)),
        )
        .child(dropdown_menu_separator())
        .child(
            dropdown_menu_item()
                .icon(Some(IconName::Archive))
                .disabled(locked)
                .on_select(move || {
                    dispatch(Action::Library {
                        project: archive_project.clone(),
                        session: archive_id.clone(),
                        operation: LibraryAction::Archive,
                    })
                })
                .child(text(s.archive)),
        )
        .child(
            dropdown_menu_item()
                .variant(MenuItemVariant::Destructive)
                .icon(Some(IconName::Trash2))
                .disabled(locked)
                .on_select(move || pending_delete.set(Some(del_confirm.clone())))
                .child(text(s.delete)),
        );

    main_row.into_element()
}

fn indexed_session_row(
    project_id: &str,
    item: &jarvix_transport::directory::IndexedSession,
    active: bool,
    locale: Locale,
    pending_delete: PendingDelete,
    optimistic_focus: OptimisticFocus,
) -> AnyElement {
    let summary = &item.summary;
    let t = theme();
    let s = locale.strings();
    let label = if summary.title_generating && summary.title.is_none() {
        s.generating.to_owned()
    } else {
        let raw = summary
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| (!summary.preview.trim().is_empty()).then_some(summary.preview.as_str()))
            .unwrap_or(s.new_session);
        truncate_line(raw, 64)
    };
    let open_id = summary.id.clone();
    let archive_project = project_id.to_owned();
    let archive_id = summary.id.clone();
    let del_confirm = DeleteConfirm::Session {
        project: project_id.to_owned(),
        session: summary.id.clone(),
        title: label.clone(),
        archived: false,
    };

    let mut lead = view()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .w_full()
        .min_w(px(0.));
    if summary.title_generating {
        lead = lead.child(spinner().size(Some(Size::Xs)));
    }
    lead = lead.child(
        text(label)
            .text_size(px(14.))
            .truncate()
            .flex_1()
            .min_w(px(0.)),
    );

    let row_trigger = motion::color_transition(
        view()
            .w_full()
            .px(px(12.))
            .py(px(7.))
            .rounded(px(6.))
            .border(px(1.))
            .border_color(move || {
                if active {
                    t.color(SIDEBAR_BORDER)
                } else {
                    t.color(SIDEBAR).opacity(0.0)
                }
            })
            .cursor_pointer()
            .when(active, |v| {
                v.bg(move || t.color(SIDEBAR_ACCENT))
                    .text_color(move || t.color(SIDEBAR_ACCENT_FOREGROUND))
            })
            .when(!active, |v| {
                v.hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.55)))
            })
            .on_press(move || {
                optimistic_focus.set(Some(open_id.clone()));
                dispatch(Action::Open(open_id.clone()));
            })
            .child(lead),
    );

    context_menu()
        .trigger(row_trigger)
        .child(
            dropdown_menu_item()
                .icon(Some(IconName::Archive))
                .on_select(move || {
                    dispatch(Action::Library {
                        project: archive_project.clone(),
                        session: archive_id.clone(),
                        operation: LibraryAction::Archive,
                    })
                })
                .child(text(s.archive)),
        )
        .child(
            dropdown_menu_item()
                .variant(MenuItemVariant::Destructive)
                .icon(Some(IconName::Trash2))
                .on_select(move || pending_delete.set(Some(del_confirm.clone())))
                .child(text(s.delete)),
        )
        .into_element()
}

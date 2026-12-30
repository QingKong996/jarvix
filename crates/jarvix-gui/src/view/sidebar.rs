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

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq)]
struct SessionItem {
    id: String,
    title: String,
    open: bool,
    waiting: bool,
    running: bool,
    unread: bool,
    locked: bool,
}

impl SessionItem {
    fn open(session: &Session, locale: Locale) -> Self {
        let busy = session.busy();
        let title = if session.generating && session.title.is_none() {
            locale.strings().generating.to_owned()
        } else {
            truncate_line(session.display_title_for(locale), 64)
        };
        Self {
            id: session.id.clone(),
            title,
            open: true,
            waiting: session.ask().is_some(),
            running: busy || session.generating,
            unread: session.unread,
            locked: busy || session.syncing,
        }
    }

    fn indexed(item: &jarvix_transport::directory::IndexedSession, locale: Locale) -> Self {
        let summary = &item.summary;
        let title = if summary.title_generating && summary.title.is_none() {
            locale.strings().generating.to_owned()
        } else {
            let raw = summary
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .or_else(|| {
                    (!summary.preview.trim().is_empty()).then_some(summary.preview.as_str())
                })
                .unwrap_or(locale.strings().new_session);
            truncate_line(raw, 64)
        };
        Self {
            id: summary.id.clone(),
            title,
            open: false,
            waiting: false,
            running: summary.title_generating,
            unread: false,
            locked: false,
        }
    }
}

#[derive(PartialEq)]
struct ProjectItem {
    id: String,
    name: String,
    primary: PathBuf,
    read_only: bool,
    sessions: Vec<SessionItem>,
    hidden: bool,
    has_more: bool,
}

fn project_item(
    live: &BTreeMap<String, (String, SessionItem)>,
    locale: Locale,
    project: &ProjectRow,
    expanded: bool,
    focus: Option<&str>,
) -> ProjectItem {
    let info = &project.info;
    let id = info.project.id.as_str();
    let indexed: HashSet<_> = project
        .rows
        .iter()
        .map(|row| row.summary.id.as_str())
        .collect();
    let unindexed = live
        .values()
        .filter(|(project, item)| project == id && !indexed.contains(item.id.as_str()));
    let visible =
        |i: usize, sid: &str| expanded || i < DEFAULT_VISIBLE_SESSIONS || focus == Some(sid);
    let mut sessions = Vec::new();
    let mut total = 0;
    for (_, session) in unindexed {
        if visible(total, &session.id) {
            sessions.push(session.clone());
        }
        total += 1;
    }
    for row in project.rows.iter() {
        if visible(total, &row.summary.id) {
            let item = match live.get(&row.summary.id) {
                Some((_, item)) => item.clone(),
                None => SessionItem::indexed(row, locale),
            };
            sessions.push(item);
        }
        total += 1;
    }
    ProjectItem {
        id: id.to_owned(),
        name: info.project.name.clone(),
        primary: info.primary().to_path_buf(),
        read_only: project.read_only_reason.is_some(),
        sessions,
        hidden: !expanded && total > DEFAULT_VISIBLE_SESSIONS,
        has_more: project.has_more,
    }
}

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
    let locale = computed(move || state.with(|st| st.locale));
    let focus = computed(move || {
        optimistic_focus
            .get()
            .map(|(_, id)| id)
            .or_else(|| state.with(|st| st.opening.as_ref().or(st.focused.as_ref()).cloned()))
    });
    let rows = computed(move || state.with(|st| Shared(st.projects.clone())));
    let live = computed(move || {
        state.with(|st| {
            st.sessions
                .iter()
                .filter(|(id, _)| st.removing.as_ref() != Some(*id))
                .map(|(id, session)| {
                    (
                        id.clone(),
                        (
                            session.project.clone(),
                            SessionItem::open(session, st.locale),
                        ),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        })
    });
    let projects = computed(move || {
        let Shared(rows) = rows.get();
        let focus = focus.get();
        let locale = locale.get();
        live.with(|live| {
            expanded_lists.with(|expanded| {
                rows.iter()
                    .map(|p| {
                        project_item(
                            live,
                            locale,
                            p,
                            expanded.contains(p.info.project.id.as_str()),
                            focus.as_deref(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
        })
    });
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
                    let s = locale.get().strings();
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
            let s = locale.get().strings();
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
            projects.with(|items| {
                tree(
                    items,
                    locale.get(),
                    focus,
                    pending_delete,
                    toggled_projects,
                    expanded_lists,
                    optimistic_focus,
                )
            })
        })))
        .child(dynamic(move || {
            let s = locale.get().strings();
            view()
                .w_full()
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
    projects: &[ProjectItem],
    locale: Locale,
    focus: Memo<Option<String>>,
    pending_delete: PendingDelete,
    toggled_projects: ProjectSet,
    expanded_lists: ProjectSet,
    optimistic_focus: OptimisticFocus,
) -> AnyElement {
    let t = theme();
    let s = locale.strings();
    if projects.is_empty() {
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
    let mut ordered: Vec<_> = projects.iter().collect();
    ordered.sort_by_key(|p| p.read_only);

    let mut list = view().flex_col().px(px(12.)).py(px(4.)).gap(px(10.));
    for project in ordered {
        let project_id = project.id.clone();
        let name = project.name.clone();
        let primary_path = project.primary.clone();
        let read_only = project.read_only;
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

        let sessions = project.sessions.clone();
        let hidden = project.hidden;
        let has_more = project.has_more;
        let body = motion::disclosure_panel(is_open, move || {
            let mut rows = view()
                .flex_col()
                .w_full()
                .pl(px(16.))
                .pt(px(2.))
                .gap(px(2.));
            let session_project = project_id.clone();
            rows = rows.child(scroll_rows(sessions.clone(), 34., 2., move |_, item| {
                session_row(
                    &session_project,
                    &item,
                    focus,
                    locale,
                    pending_delete,
                    optimistic_focus,
                )
            }));
            let pid = project_id.clone();
            if hidden {
                rows = rows.child(show_more_row(s.show_more, move |_| {
                    expanded_lists.update(|set| {
                        set.insert(pid.clone());
                    });
                }));
            } else if has_more {
                rows = rows.child(show_more_row(s.show_more, move |pending| {
                    dispatch_with_feedback(pending, Action::More(pid.clone()), || {})
                }));
            }
            rows.into_element()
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

fn show_more_row(label: &'static str, on_press: impl Fn(Signal<bool>) + 'static) -> AnyElement {
    let t = theme();
    let pending = signal(false);
    motion::color_transition(
        view()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(7.))
            .cursor_pointer()
            .rounded(px(6.))
            .hover(move |st| st.bg(move || t.color(SIDEBAR_ACCENT).opacity(0.5)))
            .on_press(move || on_press(pending))
            .child(when(
                move || pending.get(),
                || spinner().size(Some(Size::Xs)),
            ))
            .child(
                text(label)
                    .text_size(px(13.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
            ),
    )
    .into_element()
}

fn session_row(
    project_id: &str,
    session: &SessionItem,
    focus: Memo<Option<String>>,
    locale: Locale,
    pending_delete: PendingDelete,
    optimistic_focus: OptimisticFocus,
) -> AnyElement {
    let t = theme();
    let s = locale.strings();
    let sid = session.id.clone();
    let active = computed(move || focus.with(|id| id.as_ref() == Some(&sid)));
    let busy = session.locked;
    let indexed = !session.open;
    let locked = move || busy || (indexed && active.get());
    let open_id = session.id.clone();
    let title_id = session.id.clone();
    let fork_id = session.id.clone();
    let rewind_id = session.id.clone();
    let compact_id = session.id.clone();
    let archive_project = project_id.to_owned();
    let archive_id = session.id.clone();
    let del_confirm = DeleteConfirm::Session {
        project: project_id.to_owned(),
        session: session.id.clone(),
        title: session.title.clone(),
        archived: false,
    };

    let mut lead = view()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .w_full()
        .min_w(px(0.));
    if session.waiting {
        lead = lead.child(
            text("?")
                .text_size(px(12.))
                .text_color(move || t.color(WARNING)),
        );
    } else if session.running {
        lead = lead.child(spinner().size(Some(Size::Xs)));
    } else if session.unread {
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
        text(session.title.clone())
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
                if active.get() {
                    t.color(SIDEBAR_BORDER)
                } else {
                    t.color(SIDEBAR).opacity(0.0)
                }
            })
            .cursor_pointer()
            .style_when(
                move || active.get(),
                |st| {
                    st.bg(move || t.color(SIDEBAR_ACCENT))
                        .text_color(move || t.color(SIDEBAR_ACCENT_FOREGROUND))
                },
            )
            .hover(move |st| {
                st.bg(move || {
                    t.color(SIDEBAR_ACCENT)
                        .opacity(if active.get() { 1.0 } else { 0.55 })
                })
            })
            .on_press(move || {
                dispatch_preview(
                    optimistic_focus,
                    open_id.clone(),
                    Action::Open(open_id.clone()),
                );
            })
            .child(lead),
    );

    let main_row = context_menu()
        .trigger(row_trigger)
        .when(session.open, |menu| {
            menu.child(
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
        })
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

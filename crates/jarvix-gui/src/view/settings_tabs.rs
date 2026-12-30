use super::{format::*, *};
use nsh_core::element::ImageSrc;
use nsh_ui::{
    IconName, switch,
    theme::{
        semantic::{DESTRUCTIVE, MUTED_FOREGROUND},
        theme,
    },
};

const RESTORE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/></svg>"#;

pub(super) fn skills_tab(state: Snapshot) -> AnyElement {
    let t = theme();
    let entries = computed(move || state.with(|st| Shared(st.settings.skills.clone())));
    let count = computed(move || entries.with(|Shared(items)| items.len()));
    let no_skills = state.get_untracked().strings().no_skills;
    when(
        move || count.get() == 0,
        move || {
            text(no_skills)
                .text_size(px(14.))
                .text_color(move || t.color(MUTED_FOREGROUND))
        },
    )
    .otherwise(move || {
        list(
            move || count.get(),
            move |at| {
                let item =
                    computed(move || entries.with(|Shared(items)| items.get(at.index()).cloned()));
                let details = computed(move || {
                    let entry = item.get()?;
                    Some((entry.name, entry.argument_hint, entry.description))
                });
                dynamic(move || {
                    let (name, hint, description) = details.get()?;
                    let checked = preview(state);
                    let mut head = view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .child(text(name.clone()).text_size(px(14.)));
                    if let Some(hint) = hint {
                        head = head.child(
                            text(hint)
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .text_color(move || t.color(MUTED_FOREGROUND)),
                        );
                    }
                    let mut info = view()
                        .flex_col()
                        .gap(px(2.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(head);
                    if !description.trim().is_empty() {
                        info = info.child(
                            text(truncate_line(&description, 96))
                                .text_size(px(13.))
                                .text_color(move || t.color(MUTED_FOREGROUND))
                                .truncate(),
                        );
                    }
                    Some(
                        card_surface(view())
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .px(px(16.))
                            .py(px(12.))
                            .child(info)
                            .child(
                                switch()
                                    .checked(move || {
                                        checked.get().map(|(_, value)| value).unwrap_or_else(|| {
                                            item.with(|entry| {
                                                entry.as_ref().is_some_and(|entry| entry.enabled)
                                            })
                                        })
                                    })
                                    .size(Size::Sm)
                                    .accessibility_label(SharedString::from(name))
                                    .on_change(move |next: &bool| {
                                        let Some(mut entry) = item.get_untracked() else {
                                            return;
                                        };
                                        entry.enabled = *next;
                                        dispatch_preview(
                                            checked,
                                            *next,
                                            Action::GlobalSettings(SettingsAction::ApplySkills(
                                                vec![entry],
                                            )),
                                        );
                                    }),
                            ),
                    )
                })
            },
        )
        .viewport(ListViewport::Parent)
        .w_full()
        .estimated_item_size(px(64.))
        .row_gap(px(8.))
    })
    .into_element()
}

pub(super) fn archived_tab(state: Snapshot, pending_delete: PendingDelete) -> AnyElement {
    let projects = computed(move || state.with(|st| Shared(st.archived_projects.clone())));
    dynamic(move || {
        let t = theme();
        let st = state.get_untracked();
        let s = st.strings();
        let Shared(projects) = projects.get();
        let non_empty: Vec<&ProjectRow> = projects.iter().filter(|p| !p.rows.is_empty()).collect();

        if non_empty.is_empty() {
            return text(s.no_archived)
                .text_size(px(14.))
                .text_color(move || t.color(MUTED_FOREGROUND))
                .into_element();
        }

        let mut col = view().flex_col().gap(px(20.));
        for project in non_empty {
            let pid = project.id.clone();
            let items = project.rows.clone();
            let rows = scroll_rows(
                (0..items.len()).collect(),
                54.,
                8.,
                move |_, index: usize| {
                    let summary = &items[index].summary;
                    let raw = summary
                        .title
                        .as_deref()
                        .filter(|v| !v.trim().is_empty())
                        .or_else(|| {
                            (!summary.preview.trim().is_empty()).then_some(summary.preview.as_str())
                        })
                        .unwrap_or(s.new_session);
                    let title = truncate_line(raw, 56);
                    let restore_project = pid.clone();
                    let restore_id = summary.id.clone();
                    let del_confirm = DeleteConfirm::Session {
                        project: pid.clone(),
                        session: summary.id.clone(),
                        title: title.clone(),
                        archived: true,
                    };

                    let restoring = signal(false);
                    card_surface(view())
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .px(px(16.))
                        .py(px(10.))
                        .child(
                            text(title)
                                .text_size(px(14.))
                                .truncate()
                                .flex_1()
                                .min_w(px(0.)),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .flex_shrink_0()
                                .child(
                                    button()
                                        .variant(ButtonVariant::Ghost)
                                        .size(Size::Xs)
                                        .px(px(6.))
                                        .loading(move || restoring.get())
                                        .on_press(move |_: &_| {
                                            dispatch_with_feedback(
                                                restoring,
                                                Action::Library {
                                                    project: restore_project.clone(),
                                                    session: restore_id.clone(),
                                                    operation: LibraryAction::Restore,
                                                },
                                                || {},
                                            )
                                        })
                                        .child(
                                            svg(|| ImageSrc::svg_markup(RESTORE_SVG))
                                                .w(px(12.))
                                                .h(px(12.))
                                                .flex_shrink_0()
                                                .accessibility_elements_hidden(true),
                                        )
                                        .child(text(s.restore)),
                                )
                                .child(
                                    button()
                                        .variant(ButtonVariant::Ghost)
                                        .size(Size::Xs)
                                        .icon(Some(IconName::Trash2))
                                        .disabled(move || restoring.get())
                                        .accessibility_hint(s.delete_permanently)
                                        .text_color(move || t.color(DESTRUCTIVE))
                                        .hover(move |st| {
                                            st.bg(move || t.color(DESTRUCTIVE).opacity(0.12))
                                                .text_color(move || t.color(DESTRUCTIVE))
                                        })
                                        .active(move |st| {
                                            st.bg(move || t.color(DESTRUCTIVE).opacity(0.18))
                                                .text_color(move || t.color(DESTRUCTIVE))
                                        })
                                        .on_press(move |_: &_| {
                                            pending_delete.set(Some(del_confirm.clone()))
                                        })
                                        .child(text(s.delete)),
                                ),
                        )
                        .into_element()
                },
            );

            let mut group = view()
                .flex_col()
                .gap(px(8.))
                .child(
                    text(format!(
                        "{} · {}",
                        st.locale.mode_label(id_mode(&project.id)),
                        project.info.project.name
                    ))
                    .text_size(px(13.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
                )
                .child(rows);

            if project.has_more {
                let more_pid = project.id.clone();
                let loading = signal(false);
                group = group.child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Xs)
                        .loading(move || loading.get())
                        .on_press(move |_: &_| {
                            dispatch_with_feedback(
                                loading,
                                Action::MoreArchived(more_pid.clone()),
                                || {},
                            )
                        })
                        .child(text(s.more)),
                );
            }
            col = col.child(group);
        }
        col.into_element()
    })
    .into_element()
}

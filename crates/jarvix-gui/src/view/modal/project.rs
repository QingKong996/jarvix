use super::super::*;
use nsh_ui::{
    AlertVariant, IconName, alert, alert_title, input, label, separator,
    theme::{
        semantic::{BORDER, BORDER_WIDTH, CARD, MUTED_FOREGROUND, RADIUS_MD, WARNING},
        theme,
    },
};
use std::collections::HashSet;
use std::path::PathBuf;

pub(super) fn render(
    state: Snapshot,
    project_id: String,
    initial_name: String,
    pending_delete: PendingDelete,
) -> AnyElement {
    let t = theme();
    let s = state.get_untracked().strings();
    let pid = stored(project_id);
    let name = signal(initial_name);
    let renaming = signal(false);
    let adding = signal(false);
    let repointing = signal(false);
    let projects = computed(move || state.with(|st| Shared(st.projects.clone())));
    let workspaces = computed(move || {
        let Shared(projects) = projects.get();
        let id = pid.get();
        let row = projects.iter().find(|p| p.info.project.id.as_str() == id)?;
        Some((row.info.clone(), row.read_only_reason.clone()))
    });
    let submit_rename = move || {
        let val = name.get_untracked();
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            dispatch_with_feedback(
                renaming,
                Action::Project(ProjectAction::Rename {
                    project: pid.get(),
                    workspace: None,
                    name: trimmed.to_owned(),
                }),
                || {},
            );
        }
    };

    view()
        .flex_col()
        .gap(px(14.))
        .pt(px(4.))
        .child(
            view()
                .flex_col()
                .gap(px(6.))
                .child(label().child(text(s.name)))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            view().flex_1().min_w(px(0.)).child(
                                input()
                                    .size(Size::Sm)
                                    .disabled(move || renaming.get())
                                    .placeholder(s.project_name_placeholder)
                                    .value(move || Some(SharedString::from(name.get())))
                                    .on_change(move |v: &String| name.set(v.clone()))
                                    .on_submit(move |_: &String| submit_rename()),
                            ),
                        )
                        .child(
                            button()
                                .variant(ButtonVariant::Outline)
                                .size(Size::Sm)
                                .loading(move || renaming.get())
                                .disabled(move || name.get().trim().is_empty())
                                .on_press(move |_: &_| submit_rename())
                                .child(text(s.rename)),
                        ),
                ),
        )
        .child(separator())
        .child(dynamic(move || {
            let id = pid.get();
            let (info, reason) = workspaces.get()?;
            let live_set: HashSet<PathBuf> = info.live_paths().into_iter().collect();

            let mut section = view()
                .flex_col()
                .gap(px(8.))
                .child(label().child(text(s.workspaces)));

            if let Some(reason) = reason {
                section = section.child(
                    alert()
                        .variant(AlertVariant::Warning)
                        .icon(Some(IconName::TriangleAlert))
                        .child(alert_title().child(text(reason))),
                );
            }

            let mut list = view().flex_col().gap(px(6.));
            for entry in &info.workspaces {
                let is_live = live_set.contains(&entry.path);
                let ws_id = entry.id.to_string();
                let proj = id.clone();
                let open_dir = entry.path.clone();

                let mut info_col = view().flex_col().gap(px(3.)).flex_1().min_w(px(0.));
                if entry.is_primary || !is_live {
                    let mut meta = view().flex_row().items_center().gap(px(8.));
                    if entry.is_primary {
                        meta = meta.child(
                            text(s.primary)
                                .text_size(px(12.))
                                .text_color(move || t.color(MUTED_FOREGROUND)),
                        );
                    }
                    if !is_live {
                        meta = meta.child(
                            text(s.unavailable)
                                .text_size(px(12.))
                                .text_color(move || t.color(WARNING)),
                        );
                    }
                    info_col = info_col.child(meta);
                }
                info_col = info_col.child(
                    text(entry.path.display().to_string())
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .text_color(move || t.color(MUTED_FOREGROUND))
                        .truncate(),
                );

                let mut row_actions = view().flex_row().items_center().gap(px(2.)).flex_shrink_0();
                if is_live {
                    row_actions = row_actions.child(
                        button()
                            .variant(ButtonVariant::Ghost)
                            .size(Size::Xs)
                            .icon_only(true)
                            .icon(Some(IconName::Folder))
                            .accessibility_label(s.open_folder)
                            .on_press(move |_: &_| open_folder(open_dir.clone())),
                    );
                }
                if !entry.is_primary {
                    let removing = signal(false);
                    row_actions = row_actions.child(
                        button()
                            .variant(ButtonVariant::Ghost)
                            .size(Size::Xs)
                            .icon_only(true)
                            .icon(Some(IconName::Trash2))
                            .accessibility_label(s.remove_workspace)
                            .loading(move || removing.get())
                            .on_press(move |_: &_| {
                                dispatch_with_feedback(
                                    removing,
                                    Action::Project(ProjectAction::Remove {
                                        project: proj.clone(),
                                        workspace: ws_id.clone(),
                                    }),
                                    || {},
                                )
                            }),
                    );
                }

                list = list.child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(move || t.length(RADIUS_MD))
                        .border(move || t.length(BORDER_WIDTH))
                        .border_color(move || t.color(BORDER))
                        .bg(move || t.color(CARD))
                        .child(info_col)
                        .child(row_actions),
                );
            }
            Some(section.child(list))
        }))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    button()
                        .variant(ButtonVariant::Outline)
                        .size(Size::Sm)
                        .icon(Some(IconName::Plus))
                        .loading(move || adding.get())
                        .on_press(move |_: &_| {
                            let project = pid.get();
                            pick_folder(s.add_workspace, move |path| {
                                dispatch_with_feedback(
                                    adding,
                                    Action::Project(ProjectAction::Add { project, path }),
                                    || {},
                                )
                            });
                        })
                        .child(text(s.add_workspace)),
                )
                .child(
                    button()
                        .variant(ButtonVariant::Outline)
                        .size(Size::Sm)
                        .icon(Some(IconName::Folder))
                        .loading(move || repointing.get())
                        .on_press(move |_: &_| {
                            let project = pid.get();
                            pick_folder(s.repoint_primary, move |path| {
                                dispatch_with_feedback(
                                    repointing,
                                    Action::Project(ProjectAction::Repoint { project, path }),
                                    || {},
                                )
                            });
                        })
                        .child(text(s.repoint_primary)),
                ),
        )
        .child(separator())
        .child({
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    button()
                        .variant(ButtonVariant::Destructive)
                        .size(Size::Sm)
                        .on_press(move |_: &_| {
                            let id = pid.get();
                            let current_name = state.with_untracked(|st| {
                                st.projects
                                    .iter()
                                    .find(|p| p.info.project.id.as_str() == id)
                                    .map(|p| p.info.project.name.clone())
                                    .unwrap_or_else(|| name.get_untracked())
                            });
                            pending_delete.set(Some(DeleteConfirm::Project {
                                id,
                                name: current_name,
                            }));
                        })
                        .child(text(s.delete_project)),
                )
                .child(
                    button()
                        .variant(ButtonVariant::Outline)
                        .size(Size::Sm)
                        .on_press(move |_: &_| dispatch(Action::Overlay(None)))
                        .child(text(s.done)),
                )
        })
        .into_element()
}

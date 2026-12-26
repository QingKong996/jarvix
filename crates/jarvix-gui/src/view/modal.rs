mod project;
mod session_dialogs;

use super::*;
use nsh_ui::{
    alert_dialog, alert_dialog_action, alert_dialog_cancel, alert_dialog_content,
    alert_dialog_footer, alert_dialog_header, alert_dialog_title, dialog, dialog_content,
    dialog_header, dialog_title, scroll_area,
};

#[derive(Clone, PartialEq, Eq)]
enum ModalKey {
    Delete(DeleteConfirm),
    CloseBtw(String),
    AskUser(String, u64),
    Project(String),
    Fork(String),
    Rewind(String),
    Compact(String),
}

pub(super) fn host(state: Snapshot, pending_delete: PendingDelete) -> AnyElement {
    let active_modal = computed(move || {
        if let Some(target) = pending_delete.get() {
            return Some(ModalKey::Delete(target));
        }
        state.with(|s| {
            if let Some(active) = s.active() {
                if active.drawer.as_ref().is_some_and(|d| d.confirm_close) {
                    return Some(ModalKey::CloseBtw(active.id.clone()));
                }
                if let Some(prompt) = active.ask() {
                    return Some(ModalKey::AskUser(active.id.clone(), prompt.request_id));
                }
            }
            match s.overlay.as_ref()? {
                Overlay::Project(pid) => Some(ModalKey::Project(pid.clone())),
                Overlay::Settings { .. } => None,
                Overlay::Fork { session, .. } => Some(ModalKey::Fork(session.clone())),
                Overlay::Rewind { session, .. } => Some(ModalKey::Rewind(session.clone())),
                Overlay::Compact(session) => Some(ModalKey::Compact(session.clone())),
            }
        })
    });

    dynamic(move || {
        let key = active_modal.get()?;
        match key {
            ModalKey::Delete(target) => Some(delete_confirm_dialog(state, target, pending_delete)),
            ModalKey::CloseBtw(session_id) => Some(close_btw_dialog(state, session_id)),
            other => render_dialog(other, state, pending_delete),
        }
    })
}

fn title_for(key: &ModalKey, locale: Locale) -> &'static str {
    let s = locale.strings();
    match key {
        ModalKey::AskUser(_, _) => s.question,
        ModalKey::Project(_) => s.project,
        ModalKey::Fork(_) => s.fork,
        ModalKey::Rewind(_) => s.rewind,
        ModalKey::Compact(_) => s.compact,
        ModalKey::Delete(_) | ModalKey::CloseBtw(_) => "",
    }
}

fn render_dialog(
    key: ModalKey,
    state: Snapshot,
    pending_delete: PendingDelete,
) -> Option<AnyElement> {
    let latest = state.get_untracked();
    let title_key = key.clone();
    let mut cancel = Action::Overlay(None);

    let body = match key {
        ModalKey::AskUser(session_id, _) => {
            let s = latest.sessions.get(&session_id)?;
            let prompt = s.ask()?;
            cancel = Action::Session(
                session_id.clone(),
                Command::Respond {
                    request: prompt.request_id,
                    answers: None,
                },
            );
            session_dialogs::ask_user(state, &session_id, prompt)
        }
        ModalKey::Project(pid) => {
            let project = latest
                .projects
                .iter()
                .find(|p| p.info.project.id.as_str() == pid)?;
            project::render(
                state,
                pid,
                project.info.project.name.clone(),
                pending_delete,
            )
        }
        ModalKey::Fork(_) => {
            let Some(Overlay::Fork { session, points }) = latest.overlay.as_ref() else {
                return None;
            };
            session_dialogs::fork(state, session.clone(), points.clone())
        }
        ModalKey::Rewind(_) => {
            let Some(Overlay::Rewind {
                session, entries, ..
            }) = latest.overlay.as_ref()
            else {
                return None;
            };
            session_dialogs::rewind(state, session.clone(), entries.clone())
        }
        ModalKey::Compact(session_id) => session_dialogs::compact(state, session_id),
        ModalKey::Delete(_) | ModalKey::CloseBtw(_) => return None,
    };

    let content = dialog_content()
        .child(dialog_header().child(dialog_title().child(dynamic(move || {
            text(title_for(&title_key, state.get().locale))
        }))))
        .child(scroll_area().max_h(px(480.)).child(body));

    Some(
        dialog()
            .open(true)
            .on_cancel(move || dispatch(cancel.clone()))
            .child(content)
            .into_element(),
    )
}

fn delete_confirm_dialog(
    state: Snapshot,
    target: DeleteConfirm,
    pending_delete: PendingDelete,
) -> AnyElement {
    let locale = state.get_untracked().locale;
    let s = locale.strings();
    let heading = match &target {
        DeleteConfirm::Session {
            title, archived, ..
        } => locale.delete_session_heading(title, *archived),
        DeleteConfirm::Project { name, .. } => locale.delete_project_heading(name),
    };
    alert_dialog()
        .open(true)
        .on_cancel(move || pending_delete.set(None))
        .child(
            alert_dialog_content()
                .size(Size::Sm)
                .child(alert_dialog_header().child(alert_dialog_title().child(text(heading))))
                .child(
                    alert_dialog_footer()
                        .child(
                            alert_dialog_cancel()
                                .on_press(move |_: &_| pending_delete.set(None))
                                .child(text(s.cancel)),
                        )
                        .child(
                            alert_dialog_action()
                                .variant(ButtonVariant::Destructive)
                                .on_press(move |_: &_| {
                                    pending_delete.set(None);
                                    match &target {
                                        DeleteConfirm::Session {
                                            project,
                                            session,
                                            archived,
                                            ..
                                        } => dispatch(Action::Library {
                                            project: project.clone(),
                                            session: session.clone(),
                                            operation: if *archived {
                                                LibraryAction::DeleteArchived
                                            } else {
                                                LibraryAction::Delete
                                            },
                                        }),
                                        DeleteConfirm::Project { id, .. } => dispatch(
                                            Action::Project(ProjectAction::Delete(id.clone())),
                                        ),
                                    }
                                })
                                .child(text(s.delete)),
                        ),
                ),
        )
        .into_element()
}

fn close_btw_dialog(state: Snapshot, session_id: String) -> AnyElement {
    let s = state.get_untracked().strings();
    let cancel_id = session_id.clone();
    alert_dialog()
        .open(true)
        .on_cancel(move || {
            dispatch(Action::Session(
                cancel_id.clone(),
                Command::ConfirmCloseBtw(false),
            ))
        })
        .child(
            alert_dialog_content()
                .size(Size::Sm)
                .child(
                    alert_dialog_header()
                        .child(alert_dialog_title().child(text(s.close_btw_title))),
                )
                .child(
                    alert_dialog_footer()
                        .child(
                            alert_dialog_cancel()
                                .on_press({
                                    let id = session_id.clone();
                                    move |_: &_| {
                                        dispatch(Action::Session(
                                            id.clone(),
                                            Command::ConfirmCloseBtw(false),
                                        ))
                                    }
                                })
                                .child(text(s.cancel)),
                        )
                        .child(
                            alert_dialog_action()
                                .variant(ButtonVariant::Destructive)
                                .on_press(move |_: &_| {
                                    dispatch(Action::Session(session_id.clone(), Command::CloseBtw))
                                })
                                .child(text(s.close)),
                        ),
                ),
        )
        .into_element()
}

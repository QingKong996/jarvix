use super::{format::*, motion, *};
use jarvix_transport::{GoalState, GoalStatus};
use nsh_ui::{
    IconName, InputVariant, input, spinner,
    theme::{
        semantic::{BORDER, DESTRUCTIVE, INFO, MUTED, MUTED_FOREGROUND, WARNING},
        theme,
    },
    tooltip,
};

#[derive(Clone, PartialEq, Eq)]
struct GoalBarKey {
    goal: Option<GoalState>,
    reviewing: bool,
    read_only: bool,
    locale: Locale,
}

pub(super) fn render(state: Snapshot, session_id: String) -> AnyElement {
    let t = theme();
    let sid_stored = stored(session_id);
    let is_editing = signal(false);
    let edit_text = signal(String::new());

    let key = computed(move || {
        state.with(|st| {
            let sid = sid_stored.get();
            let s = st.sessions.get(&sid)?;
            let reviewing = s.reviewing_turn.is_some();
            if !reviewing && s.goal.is_none() {
                return None;
            }
            Some(GoalBarKey {
                goal: s.goal.clone(),
                reviewing,
                read_only: s.read_only_reason.is_some(),
                locale: st.locale,
            })
        })
    });

    effect(move || {
        if key.get().is_none() && is_editing.get_untracked() {
            is_editing.set(false);
        }
    });

    dynamic(move || {
        let info = key.get()?;
        let locale = info.locale;
        let str_tbl = locale.strings();
        let sid = sid_stored.get();

        if is_editing.get() && !info.read_only {
            let save_sid = sid.clone();
            let enter_sid = sid;
            return Some(
                view()
                    .w_full()
                    .px(px(14.))
                    .py(px(5.))
                    .border_b(px(1.))
                    .border_b_color(move || t.color(BORDER))
                    .bg(move || t.color(MUTED))
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        view()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded(px(3.))
                            .flex_shrink_0()
                            .bg(move || t.color(INFO)),
                    )
                    .child(
                        view().flex_1().min_w(px(0.)).child(
                            input()
                                .variant(InputVariant::Unstyled)
                                .size(Size::Xs)
                                .auto_focus(true)
                                .placeholder(str_tbl.goal_placeholder)
                                .value(move || Some(SharedString::from(edit_text.get())))
                                .on_change(move |v: &String| edit_text.set(v.clone()))
                                .on_submit(move |_: &String| {
                                    let trimmed = edit_text.get_untracked().trim().to_owned();
                                    if !trimmed.is_empty() {
                                        is_editing.set(false);
                                        dispatch(Action::Session(
                                            enter_sid.clone(),
                                            Command::SetGoal(trimmed),
                                        ));
                                    }
                                }),
                        ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(2.))
                            .flex_shrink_0()
                            .child(
                                button()
                                    .variant(ButtonVariant::Ghost)
                                    .size(Size::Xs)
                                    .icon_only(true)
                                    .icon(Some(IconName::Check))
                                    .accessibility_label(str_tbl.save)
                                    .disabled(move || edit_text.with(|v| v.trim().is_empty()))
                                    .on_press(move |_: &_| {
                                        let trimmed = edit_text.get_untracked().trim().to_owned();
                                        if !trimmed.is_empty() {
                                            is_editing.set(false);
                                            dispatch(Action::Session(
                                                save_sid.clone(),
                                                Command::SetGoal(trimmed),
                                            ));
                                        }
                                    }),
                            )
                            .child(
                                button()
                                    .variant(ButtonVariant::Ghost)
                                    .size(Size::Xs)
                                    .icon_only(true)
                                    .icon(Some(IconName::X))
                                    .accessibility_label(str_tbl.cancel)
                                    .on_press(move |_: &_| is_editing.set(false)),
                            ),
                    ),
            );
        }

        let goal = info.goal.as_ref();
        let pulse = motion::pulse_running();
        let (indicator, status_label, paused): (AnyElement, &'static str, bool) = if info.reviewing
        {
            (
                spinner().size(Some(Size::Xs)).into_element(),
                str_tbl.goal_reviewing,
                false,
            )
        } else if let Some(g) = goal
            && g.status == GoalStatus::Paused
        {
            (
                view()
                    .w(px(6.))
                    .h(px(6.))
                    .rounded(px(3.))
                    .flex_shrink_0()
                    .bg(move || t.color(WARNING))
                    .into_element(),
                str_tbl.goal_paused,
                true,
            )
        } else {
            (
                view()
                    .w(px(6.))
                    .h(px(6.))
                    .rounded(px(3.))
                    .flex_shrink_0()
                    .bg(move || t.color(INFO))
                    .style_with(move |s| {
                        if pulse.get() {
                            s.animation(motion::breathing_pulse())
                        } else {
                            s
                        }
                    })
                    .into_element(),
                str_tbl.goal_active,
                false,
            )
        };
        let tip = match goal {
            Some(g) => locale.goal_status_notice(Some(g)),
            None => status_label.to_owned(),
        };

        let mut left = view()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .flex_1()
            .min_w(px(0.))
            .tooltip(tooltip().delay(Some(150.0)).child(text(tip)))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .flex_shrink_0()
                    .child(indicator)
                    .child(
                        text(status_label)
                            .text_size(px(12.))
                            .font_weight(FontWeight(500))
                            .text_color(move || {
                                if paused {
                                    t.color(WARNING)
                                } else {
                                    t.color(INFO)
                                }
                            }),
                    ),
            );
        if let Some(g) = goal {
            left = left.child(
                text(truncate_line(&g.text, 160))
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .truncate()
                    .flex_1()
                    .min_w(px(0.)),
            );
        }

        let mut row = view()
            .w_full()
            .px(px(14.))
            .py(px(6.))
            .border_b(px(1.))
            .border_b_color(move || t.color(BORDER))
            .bg(move || t.color(MUTED))
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(left);

        if !info.read_only
            && let Some(g) = goal
        {
            let toggle_sid = sid.clone();
            let start_text = g.text.clone();
            let edit_initial = g.text.clone();
            let clear_sid = sid;

            let toggle_btn = if paused {
                view()
                    .tooltip(tooltip().delay(Some(150.0)).child(text(str_tbl.goal_start)))
                    .child(
                        button()
                            .variant(ButtonVariant::Ghost)
                            .size(Size::Xs)
                            .icon_only(true)
                            .accessibility_label(str_tbl.goal_start)
                            .on_press(move |_: &_| {
                                dispatch(Action::Session(
                                    toggle_sid.clone(),
                                    Command::SetGoal(start_text.clone()),
                                ))
                            })
                            .child(play_icon(13.)),
                    )
            } else {
                view()
                    .tooltip(tooltip().delay(Some(150.0)).child(text(str_tbl.goal_pause)))
                    .child(
                        button()
                            .variant(ButtonVariant::Ghost)
                            .size(Size::Xs)
                            .icon_only(true)
                            .accessibility_label(str_tbl.goal_pause)
                            .on_press(move |_: &_| {
                                dispatch(Action::Session(toggle_sid.clone(), Command::PauseGoal))
                            })
                            .child(pause_icon(13.)),
                    )
            };

            let edit_btn = view()
                .tooltip(tooltip().delay(Some(150.0)).child(text(str_tbl.edit)))
                .child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Xs)
                        .icon_only(true)
                        .accessibility_label(str_tbl.edit)
                        .on_press(move |_: &_| {
                            edit_text.set(edit_initial.clone());
                            is_editing.set(true);
                        })
                        .child(pencil_icon(13.)),
                );

            let delete_btn = view()
                .tooltip(tooltip().delay(Some(150.0)).child(text(str_tbl.delete)))
                .child(
                    button()
                        .variant(ButtonVariant::Ghost)
                        .size(Size::Xs)
                        .icon_only(true)
                        .icon(Some(IconName::Trash2))
                        .accessibility_label(str_tbl.delete)
                        .hover(move |st| {
                            st.bg(move || t.color(DESTRUCTIVE).opacity(0.12))
                                .text_color(move || t.color(DESTRUCTIVE))
                        })
                        .on_press(move |_: &_| {
                            dispatch(Action::Session(clear_sid.clone(), Command::ClearGoal))
                        }),
                );

            row = row.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .flex_shrink_0()
                    .child(toggle_btn)
                    .child(edit_btn)
                    .child(delete_btn),
            );
        }

        Some(row)
    })
    .into_element()
}

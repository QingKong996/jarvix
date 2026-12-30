use super::{format::*, motion, *};
use jarvix_transport::models::ModelChoice;
use nsh_core::element::Spring;
use nsh_ui::{
    IconName, PopoverEvent, icon, input, popover, scroll_area,
    theme::{
        ScopeTokens,
        semantic::{ACCENT, ACCENT_FOREGROUND, BORDER, MUTED_FOREGROUND},
        theme, theme_scope,
    },
};
use std::sync::LazyLock;

const PICKER_WIDTH: f32 = 288.0;
const STEP_SLIDE_OFFSET: f32 = 76.0;
const STEP_SPRING_MS: f32 = 240.0;

static PICKER_POPOVER_TOKENS: LazyLock<ScopeTokens> =
    LazyLock::new(|| ScopeTokens::new().set("duration", "200"));

#[derive(Clone, PartialEq, Eq)]
enum PickerStep {
    Model,
    Effort(String),
}

pub(super) fn render(state: Snapshot, session: Stored<String>) -> AnyElement {
    let has_models = computed(move || {
        state.with(|st| {
            st.session(&session.get())
                .and_then(|s| s.models.as_ref())
                .is_some()
        })
    });

    dynamic(move || {
        if !has_models.get() {
            return None;
        }
        let t = theme();
        let open = signal(false);
        let open_memo = computed(move || open.get());
        let step = signal(PickerStep::Model);
        let query = signal(String::new());

        let trigger_info = computed(move || {
            state.with(|st| {
                let s = st.session(&session.get())?;
                let choice = s
                    .models
                    .as_ref()
                    .and_then(|snap| snap.models.iter().find(|m| m.spec == s.model_spec));
                let name = choice
                    .map(clean_model_name)
                    .unwrap_or_else(|| s.model.clone());
                let reasoning = choice.is_some_and(supports_reasoning) || s.effort.is_some();
                let effort = reasoning
                    .then_some(s.effort)
                    .flatten()
                    .map(|e| st.locale.effort_label(Some(e)));
                Some((name, effort))
            })
        });

        let trigger = button()
            .variant(ButtonVariant::Ghost)
            .size(Size::Xs)
            .disabled(move || {
                state.with(|st| {
                    let id = session.get();
                    st.is_draft(&id) && st.session(&id).is_some_and(|s| s.starting)
                })
            })
            .max_w(px(260.))
            .child(dynamic(move || {
                let (name, effort) = trigger_info.get()?;
                Some(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .min_w(px(0.))
                        .child(text(name).truncate().min_w(px(0.)).flex_shrink(1.0))
                        .when_some(effort, |v, eff| {
                            v.child(
                                text(format!("· {eff}"))
                                    .flex_shrink_0()
                                    .text_color(move || t.color(MUTED_FOREGROUND)),
                            )
                        })
                        .child(motion::rotating_chevron_down(open_memo)),
                )
            }));

        Some(
            theme_scope().tokens(PICKER_POPOVER_TOKENS.clone()).child(
                popover()
                    .placement(Placement::Top)
                    .align(Align::End)
                    .open(move || Some(open.get()))
                    .style(|s| s.p(px(0.)).w(px(PICKER_WIDTH)))
                    .on_open_change(move |ev: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(next, _) = ev {
                            if *next {
                                step.set(PickerStep::Model);
                                query.set(String::new());
                            }
                            open.set(*next);
                        }
                    })
                    .on_close(move || {
                        step.set(PickerStep::Model);
                        query.set(String::new());
                    })
                    .trigger(trigger)
                    .child(dynamic(move || {
                        picker_stage(state, session, open, step, query)
                    })),
            ),
        )
    })
    .into_element()
}

fn picker_stage(
    state: Snapshot,
    session: Stored<String>,
    open: Signal<bool>,
    step: Signal<PickerStep>,
    query: Signal<String>,
) -> AnyElement {
    let stage_ref = element_ref();
    let progress = animated_value(0.0);
    let last_effort_spec = signal(None::<String>);
    let is_effort = computed(move || matches!(step.get(), PickerStep::Effort(_)));

    let was_open = stored(open.get_untracked());
    effect(move || {
        let now = open.get();
        if !was_open.replace(now) && now && !is_effort.get_untracked() {
            progress.set(0.0);
            last_effort_spec.set(None);
        }
    });

    let model_x = progress.interpolate(&[0.0, 1.0], &[0.0, -STEP_SLIDE_OFFSET]);
    let model_opacity = progress.interpolate(&[0.0, 0.52, 1.0], &[1.0, 0.0, 0.0]);
    let effort_x = progress.interpolate(&[0.0, 1.0], &[STEP_SLIDE_OFFSET, 0.0]);
    let effort_opacity = progress.interpolate(&[0.0, 0.28, 1.0], &[0.0, 0.0, 1.0]);

    let enter_effort = move |spec: String| {
        last_effort_spec.set(Some(spec.clone()));
        if reduce_motion() {
            progress.set(1.0);
        } else {
            stage_ref.animate_layout(motion::spring(STEP_SPRING_MS));
            let _ = progress.spring(1.0, Spring::new(STEP_SPRING_MS));
        }
        step.set(PickerStep::Effort(spec));
    };

    let back_to_model = move || {
        if reduce_motion() {
            progress.set(0.0);
        } else {
            stage_ref.animate_layout(motion::spring(STEP_SPRING_MS));
            let _ = progress.spring(0.0, Spring::new(STEP_SPRING_MS));
        }
        step.set(PickerStep::Model);
    };

    let model_pane = view()
        .w_full()
        .accessibility_elements_hidden(move || is_effort.get())
        .style_with(move |s| {
            if is_effort.get() {
                s.absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .right(px(0.))
                    .pointer_events(PointerEvents::None)
            } else {
                s.relative().pointer_events(PointerEvents::Auto)
            }
        })
        .bind_translate_x(&model_x)
        .bind_opacity(&model_opacity)
        .child(model_step(state, session, open, query, enter_effort));

    let effort_pane = view()
        .w_full()
        .accessibility_elements_hidden(move || !is_effort.get())
        .style_with(move |s| {
            if is_effort.get() {
                s.relative().pointer_events(PointerEvents::Auto)
            } else {
                s.absolute()
                    .top(px(0.))
                    .left(px(0.))
                    .right(px(0.))
                    .pointer_events(PointerEvents::None)
            }
        })
        .bind_translate_x(&effort_x)
        .bind_opacity(&effort_opacity)
        .child(effort_step(
            state,
            session,
            last_effort_spec,
            is_effort,
            open,
            back_to_model,
        ));

    view()
        .element_ref(&stage_ref)
        .relative()
        .w_full()
        .overflow_hidden()
        .child(model_pane)
        .child(effort_pane)
        .into_element()
}

fn model_step(
    state: Snapshot,
    session: Stored<String>,
    open: Signal<bool>,
    query: Signal<String>,
    on_pick_reasoning: impl Fn(String) + Copy + 'static,
) -> AnyElement {
    let t = theme();
    let show_search = computed(move || {
        state.with(|st| {
            st.session(&session.get())
                .and_then(|s| s.models.as_ref())
                .is_some_and(|snap| snap.models.len() > 6)
        })
    });
    let search_placeholder = computed(move || state.with(|st| st.strings().filter_models));

    view()
        .flex_col()
        .w_full()
        .child(dynamic(move || {
            if !show_search.get() {
                return None;
            }
            Some(
                view()
                    .w_full()
                    .p(px(8.))
                    .border_b(px(1.))
                    .border_b_color(move || t.color(BORDER))
                    .child(
                        input()
                            .size(Size::Xs)
                            .placeholder(move || Some(SharedString::from(search_placeholder.get())))
                            .value(move || Some(SharedString::from(query.get())))
                            .on_change(move |v: &String| query.set(v.clone())),
                    ),
            )
        }))
        .child(scroll_area().max_h(px(280.)).child(dynamic(move || {
            let st = state.get();
            let locale = st.locale;
            let str_tbl = locale.strings();
            let sid = session.get();
            let s = st.session(&sid)?;
            let snapshot = s.models.as_ref()?;
            let current_spec = s.model_spec.as_str();
            let current_effort = s.effort;
            let needle = query.get().trim().to_ascii_lowercase();

            let mut groups: Vec<(String, Vec<&ModelChoice>)> = Vec::new();
            for choice in &snapshot.models {
                let display = clean_model_name(choice);
                let matched = needle.is_empty()
                    || display.to_ascii_lowercase().contains(&needle)
                    || choice.model_id.to_ascii_lowercase().contains(&needle)
                    || choice.provider_name.to_ascii_lowercase().contains(&needle)
                    || choice.provider_id.to_ascii_lowercase().contains(&needle);
                if !matched {
                    continue;
                }
                if let Some((_, items)) = groups
                    .iter_mut()
                    .find(|(provider, _)| provider == &choice.provider_name)
                {
                    items.push(choice);
                } else {
                    groups.push((choice.provider_name.clone(), vec![choice]));
                }
            }

            if groups.is_empty() {
                return Some(
                    view()
                        .w_full()
                        .px(px(12.))
                        .py(px(16.))
                        .items_center()
                        .child(
                            text(str_tbl.no_models)
                                .text_size(px(13.))
                                .text_color(move || t.color(MUTED_FOREGROUND)),
                        ),
                );
            }

            let mut list = view().flex_col().w_full().p(px(6.)).gap(px(2.));
            for (group_idx, (provider_name, items)) in groups.into_iter().enumerate() {
                list = list.child(
                    text(provider_name)
                        .px(px(8.))
                        .pt(px(if group_idx == 0 { 2. } else { 8. }))
                        .pb(px(2.))
                        .text_size(px(11.))
                        .text_color(move || t.color(MUTED_FOREGROUND)),
                );
                for choice in items {
                    let active = choice.spec == current_spec;
                    let reasoning = supports_reasoning(choice);
                    let display = clean_model_name(choice);
                    let spec = choice.spec.clone();
                    let row_sid = sid.clone();
                    let active_effort_label =
                        (active && reasoning).then(|| locale.effort_label(current_effort));

                    let check_slot = view()
                        .w(px(14.))
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .when(active, |v| {
                            v.child(icon().name(IconName::Check).size(Some(Size::Xs)))
                        });

                    let row = motion::color_transition(
                        view()
                            .w_full()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .role(AccessibilityRole::Button)
                            .when(active, |v| {
                                v.bg(move || t.color(ACCENT))
                                    .text_color(move || t.color(ACCENT_FOREGROUND))
                            })
                            .when(!active, |v| {
                                v.hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.75)))
                            })
                            .on_press(move || {
                                if reasoning {
                                    on_pick_reasoning(spec.clone());
                                } else {
                                    dispatch(Action::Session(
                                        row_sid.clone(),
                                        Command::SwitchModel(spec.clone(), None),
                                    ));
                                    open.set(false);
                                }
                            })
                            .child(check_slot)
                            .child(
                                text(display)
                                    .text_size(px(13.))
                                    .truncate()
                                    .flex_1()
                                    .min_w(px(0.)),
                            )
                            .when_some(active_effort_label, |v, eff| {
                                v.child(
                                    text(eff)
                                        .text_size(px(12.))
                                        .flex_shrink_0()
                                        .text_color(move || t.color(MUTED_FOREGROUND)),
                                )
                            })
                            .when(reasoning, |v| {
                                v.child(
                                    icon()
                                        .name(IconName::ChevronRight)
                                        .size(Some(Size::Xs))
                                        .text_color(move || t.color(MUTED_FOREGROUND)),
                                )
                            }),
                    );
                    list = list.child(row);
                }
            }
            Some(list)
        })))
        .into_element()
}

fn effort_step(
    state: Snapshot,
    session: Stored<String>,
    selected_spec: Signal<Option<String>>,
    is_effort: Memo<bool>,
    open: Signal<bool>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let t = theme();
    dynamic(move || {
        let spec = selected_spec.get()?;
        let st = state.get();
        let locale = st.locale;
        let str_tbl = locale.strings();
        let sid = session.get();
        let s = st.session(&sid)?;
        let snapshot = s.models.as_ref()?;
        let Some(choice) = snapshot.models.iter().find(|m| m.spec == spec) else {
            if is_effort.get_untracked() {
                on_back();
            }
            return None;
        };

        let display = clean_model_name(choice);
        let is_current_model = choice.spec == s.model_spec;
        let current_effort = s.effort;
        let options = effort_choices(Some(choice));

        let header = view()
            .w_full()
            .px(px(6.))
            .py(px(6.))
            .flex_row()
            .items_center()
            .gap(px(4.))
            .border_b(px(1.))
            .border_b_color(move || t.color(BORDER))
            .child(
                button()
                    .variant(ButtonVariant::Ghost)
                    .size(Size::Xs)
                    .icon_only(true)
                    .icon(Some(IconName::ChevronLeft))
                    .accessibility_label(str_tbl.back)
                    .on_press(move |_: &_| on_back()),
            )
            .child(
                text(display)
                    .text_size(px(13.))
                    .truncate()
                    .flex_1()
                    .min_w(px(0.)),
            );

        let mut list = view().flex_col().w_full().p(px(6.)).gap(px(2.));
        for effort in options {
            let active = is_current_model && effort == current_effort;
            let row_sid = sid.clone();
            let row_spec = choice.spec.clone();
            let label = locale.effort_label(effort);

            let check_slot = view()
                .w(px(14.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .when(active, |v| {
                    v.child(icon().name(IconName::Check).size(Some(Size::Xs)))
                });

            list = list.child(motion::color_transition(
                view()
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .role(AccessibilityRole::Button)
                    .when(active, |v| {
                        v.bg(move || t.color(ACCENT))
                            .text_color(move || t.color(ACCENT_FOREGROUND))
                    })
                    .when(!active, |v| {
                        v.hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.75)))
                    })
                    .on_press(move || {
                        dispatch(Action::Session(
                            row_sid.clone(),
                            Command::SwitchModel(row_spec.clone(), effort),
                        ));
                        open.set(false);
                    })
                    .child(check_slot)
                    .child(text(label).text_size(px(13.))),
            ));
        }

        Some(view().flex_col().w_full().child(header).child(list))
    })
    .into_element()
}

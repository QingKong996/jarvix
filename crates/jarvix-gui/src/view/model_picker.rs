use super::{format::*, motion, *};
use jarvix_transport::{
    ReasoningEffort,
    models::{ModelChoice, ModelsSnapshot},
};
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

#[cfg(test)]
mod tests;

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

#[derive(Clone, PartialEq)]
struct Selection {
    models: Shared<ModelsSnapshot>,
    locale: Locale,
    name: String,
    spec: String,
    effort: Option<ReasoningEffort>,
}

#[derive(Clone, Copy)]
struct Picker {
    session: Stored<String>,
    current: Memo<Option<Selection>>,
    pending: Preview<(String, Option<ReasoningEffort>)>,
}

impl Picker {
    fn select(self, spec: String, effort: Option<ReasoningEffort>) {
        dispatch_preview(
            self.pending,
            (spec.clone(), effort),
            Action::Session(self.session.get(), Command::SwitchModel(spec, effort)),
        );
    }
}

pub(super) fn render(state: Snapshot, session: Stored<String>) -> AnyElement {
    let pending = preview(state);
    let current = computed(move || {
        state.with(|st| {
            let s = st.session(&session.get())?;
            let (spec, effort) = pending
                .get()
                .map(|(_, value)| value)
                .unwrap_or_else(|| (s.model_spec.clone(), s.effort));
            Some(Selection {
                models: Shared(s.models.clone()?),
                locale: st.locale,
                name: s.model.clone(),
                spec,
                effort,
            })
        })
    });
    let picker = Picker {
        session,
        current,
        pending,
    };
    let has_models = computed(move || current.with(Option::is_some));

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
            current.with(|selection| {
                let s = selection.as_ref()?;
                let choice = s.models.0.models.iter().find(|m| m.spec == s.spec);
                let name = choice
                    .map(clean_model_name)
                    .unwrap_or_else(|| s.name.clone());
                let reasoning = choice.is_none_or(supports_reasoning);
                let effort = reasoning
                    .then_some(s.effort)
                    .flatten()
                    .map(|e| s.locale.effort_label(Some(e)));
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
            .min_w(px(0.))
            .overflow_hidden()
            .child(dynamic(move || {
                let (name, effort) = trigger_info.get()?;
                Some(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .min_w(px(0.))
                        .flex_shrink(1.0)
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
            theme_scope()
                .tokens(PICKER_POPOVER_TOKENS.clone())
                .min_w(px(0.))
                .max_w(px(260.))
                .flex_shrink(1.0)
                .child(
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
                        .child(dynamic(move || picker_stage(picker, open, step, query))),
                ),
        )
    })
    .into_element()
}

fn picker_stage(
    picker: Picker,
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
        .child(model_step(picker, open, query, enter_effort));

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
            picker,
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

#[derive(Clone)]
enum ModelRow {
    Provider(String),
    Choice(usize),
}

fn model_rows(models: &[ModelChoice], names: &[String], needle: &str) -> Vec<ModelRow> {
    let mut positions = std::collections::HashMap::new();
    let mut groups = Vec::new();
    for (index, choice) in models.iter().enumerate() {
        if !needle.is_empty()
            && !names[index].to_ascii_lowercase().contains(needle)
            && !choice.model_id.to_ascii_lowercase().contains(needle)
            && !choice.provider_name.to_ascii_lowercase().contains(needle)
            && !choice.provider_id.to_ascii_lowercase().contains(needle)
        {
            continue;
        }
        let group = positions
            .entry(choice.provider_id.as_str())
            .or_insert_with(|| {
                groups.push(vec![ModelRow::Provider(choice.provider_name.clone())]);
                groups.len() - 1
            });
        groups[*group].push(ModelRow::Choice(index));
    }
    groups.into_iter().flatten().collect()
}

fn model_step(
    picker: Picker,
    open: Signal<bool>,
    query: Signal<String>,
    on_pick_reasoning: impl Fn(String) + Copy + 'static,
) -> AnyElement {
    let t = theme();
    let option_names = computed(move || {
        let models = picker.current.get()?.models;
        Some(Arc::new(model_option_names(&models.0.models)))
    });
    let search_placeholder = computed(move || {
        picker.current.with(|selection| {
            let s = selection.as_ref()?;
            (s.models.0.models.len() > 6).then_some(s.locale.strings().filter_models)
        })
    });

    view()
        .flex_col()
        .w_full()
        .child(dynamic(move || {
            let placeholder = search_placeholder.get()?;
            Some(
                view()
                    .w_full()
                    .p(px(8.))
                    .border_b(px(1.))
                    .border_b_color(move || t.color(BORDER))
                    .child(
                        input()
                            .size(Size::Xs)
                            .placeholder(placeholder)
                            .value(move || Some(SharedString::from(query.get())))
                            .on_change(move |v: &String| query.set(v.clone())),
                    ),
            )
        }))
        .child(dynamic(move || {
            let s = picker.current.get()?;
            let locale = s.locale;
            let str_tbl = locale.strings();
            let snapshot = s.models.0;
            let current_spec = s.spec;
            let current_effort = s.effort;
            let needle = query.get().trim().to_ascii_lowercase();
            let names = option_names.get()?;
            let entries = model_rows(&snapshot.models, &names, &needle);
            let results = scroll_area().max_h(px(280.));
            if entries.is_empty() {
                let empty = view()
                    .w_full()
                    .px(px(12.))
                    .py(px(16.))
                    .items_center()
                    .child(
                        text(str_tbl.no_models)
                            .text_size(px(13.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    );
                return Some(results.child(empty));
            }

            let rows = scroll_rows(entries, 30., 2., move |index, entry| {
                let at = match entry {
                    ModelRow::Provider(name) => {
                        return text(name)
                            .px(px(8.))
                            .pt(px(if index == 0 { 2. } else { 8. }))
                            .pb(px(2.))
                            .text_size(px(11.))
                            .text_color(move || t.color(MUTED_FOREGROUND))
                            .into_element();
                    }
                    ModelRow::Choice(at) => at,
                };
                let choice = &snapshot.models[at];
                let active = choice.spec == current_spec;
                let reasoning = supports_reasoning(choice);
                let display = names[at].clone();
                let spec = choice.spec.clone();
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

                motion::color_transition(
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
                                picker.select(spec.clone(), None);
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
                )
                .into_element()
            });
            Some(results.child(view().flex_col().w_full().p(px(6.)).child(rows)))
        }))
        .into_element()
}

fn effort_step(
    picker: Picker,
    selected_spec: Signal<Option<String>>,
    is_effort: Memo<bool>,
    open: Signal<bool>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let t = theme();
    dynamic(move || {
        let spec = selected_spec.get()?;
        let s = picker.current.get()?;
        let locale = s.locale;
        let str_tbl = locale.strings();
        let snapshot = s.models.0;
        let Some(choice) = snapshot.models.iter().find(|m| m.spec == spec) else {
            if is_effort.get_untracked() {
                on_back();
            }
            return None;
        };

        let display = clean_model_name(choice);
        let is_current_model = choice.spec == s.spec;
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
                        picker.select(row_spec.clone(), effort);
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

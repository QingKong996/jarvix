use super::{format::*, settings_providers::RightPane, *};
use jarvix_transport::{ReasoningEffort, config::Modality};
use nsh_ui::{AlertVariant, alert, alert_title, checkbox, input, label, scroll_area, switch};

pub(super) fn render(
    state: Snapshot,
    initial: ModelFormDraft,
    mode: Signal<RightPane>,
    form_error: Signal<Option<String>>,
) -> AnyElement {
    let locale = state.get_untracked().locale;
    let s = locale.strings();
    let creating = initial.original_model_id.is_none();
    let draft = signal(initial);
    let saving = signal(false);
    let title = if creating { s.add_model } else { s.edit_model };

    let mut modality_row = view().flex_row().flex_wrap().items_center().gap(px(10.));
    for modality in Modality::ALL {
        modality_row = modality_row.child(
            checkbox()
                .size(Size::Sm)
                .disabled(move || saving.get())
                .checked(move || draft.with(|draft| draft.input_modalities.contains(&modality)))
                .on_change(move |_: &bool| draft.update(|d| d.toggle_modality(modality)))
                .child(text(modality.as_str())),
        );
    }

    let mut efforts_row = view().flex_row().flex_wrap().items_center().gap(px(10.));
    for effort in ReasoningEffort::ALL {
        efforts_row = efforts_row.child(
            checkbox()
                .size(Size::Sm)
                .disabled(move || saving.get() || !draft.with(|d| d.reasoning))
                .checked(move || draft.with(|draft| draft.reasoning_efforts.contains(&effort)))
                .on_change(move |_: &bool| draft.update(|d| d.toggle_effort(effort)))
                .child(text(locale.effort_label(Some(effort)))),
        );
    }

    scroll_area()
        .size_full()
        .child(
            view().w_full().items_center().p(px(24.)).child(
                view()
                    .w_full()
                    .max_w(px(640.))
                    .flex_col()
                    .gap(px(12.))
                    .child(text(title).text_size(px(18.)).font_weight(FontWeight(600)))
                    .child(dynamic(move || {
                        form_error.get().map(|err| {
                            alert()
                                .variant(AlertVariant::Destructive)
                                .child(alert_title().child(text(err)))
                        })
                    }))
                    .child(
                        view()
                            .flex_row()
                            .gap(px(8.))
                            .child(field_input(
                                s.model_id,
                                "",
                                saving,
                                move || draft.with(|draft| draft.model_id.clone()),
                                move |v| draft.update(|d| d.model_id = v),
                            ))
                            .child(field_input(
                                s.display_name,
                                "",
                                saving,
                                move || draft.with(|draft| draft.name.clone()),
                                move |v| draft.update(|d| d.name = v),
                            )),
                    )
                    .child(
                        view()
                            .flex_row()
                            .gap(px(8.))
                            .child(field_input(
                                s.context_window,
                                "200000",
                                saving,
                                move || draft.with(|draft| draft.context_window.clone()),
                                move |v| draft.update(|d| d.context_window = v),
                            ))
                            .child(field_input(
                                s.max_output,
                                "16384",
                                saving,
                                move || draft.with(|draft| draft.max_output_tokens.clone()),
                                move |v| draft.update(|d| d.max_output_tokens = v),
                            )),
                    )
                    .child(
                        view()
                            .flex_row()
                            .gap(px(8.))
                            .child(field_input(
                                s.cost_in,
                                "",
                                saving,
                                move || draft.with(|draft| draft.cost_input.clone()),
                                move |v| draft.update(|d| d.cost_input = v),
                            ))
                            .child(field_input(
                                s.cost_out,
                                "",
                                saving,
                                move || draft.with(|draft| draft.cost_output.clone()),
                                move |v| draft.update(|d| d.cost_output = v),
                            ))
                            .child(field_input(
                                s.cost_cache,
                                "",
                                saving,
                                move || draft.with(|draft| draft.cost_cache_read.clone()),
                                move |v| draft.update(|d| d.cost_cache_read = v),
                            )),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap(px(6.))
                            .child(label().child(text(s.input_modalities)))
                            .child(modality_row),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(18.))
                            .child(
                                switch()
                                    .size(Size::Sm)
                                    .disabled(move || saving.get())
                                    .checked(move || draft.with(|draft| draft.reasoning))
                                    .on_change(move |on: &bool| {
                                        draft.update(|d| d.set_reasoning(*on))
                                    })
                                    .child(text(s.reasoning)),
                            )
                            .child(
                                switch()
                                    .size(Size::Sm)
                                    .disabled(move || saving.get())
                                    .checked(move || draft.with(|draft| draft.subagent))
                                    .on_change(move |on: &bool| draft.update(|d| d.subagent = *on))
                                    .child(text(s.subagent)),
                            ),
                    )
                    .child(
                        view()
                            .flex_col()
                            .gap(px(6.))
                            .child(label().child(text(s.reasoning_efforts)))
                            .child(efforts_row),
                    )
                    .child(
                        view()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.))
                            .pt(px(6.))
                            .child(
                                button()
                                    .variant(ButtonVariant::Outline)
                                    .size(Size::Sm)
                                    .disabled(move || saving.get())
                                    .on_press(move |_: &_| {
                                        form_error.set(None);
                                        mode.set(RightPane::Overview);
                                    })
                                    .child(text(s.cancel)),
                            )
                            .child(
                                button()
                                    .size(Size::Sm)
                                    .loading(move || saving.get())
                                    .on_press(move |_: &_| {
                                        let current = draft.get_untracked();
                                        let loc = state.get_untracked().locale;
                                        match current.to_config(loc) {
                                            Ok((model_id, detail)) => {
                                                form_error.set(None);
                                                settings_providers::save(
                                                    SettingsAction::SaveModel {
                                                        provider: current.provider_id,
                                                        original: current.original_model_id,
                                                        id: model_id,
                                                        detail: Box::new(detail),
                                                    },
                                                    saving,
                                                    mode,
                                                );
                                            }
                                            Err(err) => form_error.set(Some(err)),
                                        }
                                    })
                                    .child(text(s.save)),
                            ),
                    ),
            ),
        )
        .into_element()
}

fn field_input(
    title: &'static str,
    placeholder: &'static str,
    saving: Signal<bool>,
    get: impl Fn() -> String + 'static,
    set: impl Fn(String) + 'static,
) -> AnyElement {
    view()
        .flex_1()
        .min_w(px(0.))
        .flex_col()
        .gap(px(5.))
        .child(label().child(text(title)))
        .child(
            input()
                .size(Size::Sm)
                .placeholder(placeholder)
                .disabled(move || saving.get())
                .value(move || Some(SharedString::from(get())))
                .on_change(move |v: &String| set(v.clone())),
        )
        .into_element()
}

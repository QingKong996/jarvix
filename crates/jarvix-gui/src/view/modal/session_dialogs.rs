use super::super::{format::*, *};
use jarvix_transport::{
    ForkPoint, RewindEntry,
    ask_user::{Answer, Prompt},
};
use nsh_ui::{
    SelectItem, SelectValue, checkbox, dialog_footer, input, label, select, separator,
    theme::{
        semantic::{ACCENT, BORDER, BORDER_WIDTH, CARD, MUTED_FOREGROUND, PRIMARY, RADIUS_MD},
        theme,
    },
};

pub(super) fn fork(state: Snapshot, session_id: String, points: Vec<ForkPoint>) -> AnyElement {
    let t = theme();
    let s = state.get_untracked().strings();
    let target = signal(None::<String>);

    let project_items: Vec<SelectItem> = state.with_untracked(|st| {
        let mut items = vec![SelectItem::new("", st.strings().current_project)];
        for p in &st.projects {
            items.push(SelectItem::new(
                p.info.project.id.to_string(),
                p.info.project.name.clone(),
            ));
        }
        items
    });

    let mut list = view().flex_col().gap(px(6.));
    if points.is_empty() {
        list = list.child(
            text(s.no_messages)
                .text_size(px(13.))
                .text_color(move || t.color(MUTED_FOREGROUND)),
        );
    } else {
        for point in points {
            let sid = session_id.clone();
            let index = point.message_index;
            let mut card = view()
                .flex_col()
                .gap(px(4.))
                .px(px(12.))
                .py(px(9.))
                .rounded(move || t.length(RADIUS_MD))
                .border(move || t.length(BORDER_WIDTH))
                .border_color(move || t.color(BORDER))
                .bg(move || t.color(CARD))
                .hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.5)))
                .cursor_pointer()
                .on_press(move || {
                    dispatch(Action::Session(
                        sid.clone(),
                        Command::Fork {
                            index,
                            project: target.get_untracked(),
                        },
                    ))
                });
            if point.turn_number.is_some() || point.is_latest {
                let mut meta = view().flex_row().items_center().gap(px(8.));
                if let Some(turn) = point.turn_number {
                    meta = meta.child(
                        text(format!("#{turn}"))
                            .font_family(MONO_FONT)
                            .text_size(px(12.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    );
                }
                if point.is_latest {
                    meta = meta.child(
                        text(s.latest)
                            .text_size(px(12.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    );
                }
                card = card.child(meta);
            }
            list = list.child(
                card.child(
                    text(truncate_line(&point.preview, 96))
                        .text_size(px(13.))
                        .truncate(),
                ),
            );
        }
    }

    view()
        .flex_col()
        .gap(px(12.))
        .pt(px(4.))
        .child(
            view()
                .flex_col()
                .gap(px(6.))
                .child(label().child(text(s.target_project)))
                .child(
                    select()
                        .size(Size::Sm)
                        .items(project_items)
                        .value(move || {
                            SelectValue::Controlled(Some(SharedString::from(
                                target.get().unwrap_or_default(),
                            )))
                        })
                        .on_change(move |value: &Option<SharedString>| {
                            let next = value
                                .as_deref()
                                .filter(|v| !v.is_empty())
                                .map(str::to_owned);
                            target.set(next);
                        }),
                ),
        )
        .child(separator())
        .child(list)
        .into_element()
}

pub(super) fn rewind(state: Snapshot, session_id: String, entries: Vec<RewindEntry>) -> AnyElement {
    let t = theme();
    let locale = state.get_untracked().locale;
    let s = locale.strings();
    if entries.is_empty() {
        return view()
            .py(px(12.))
            .child(
                text(s.no_checkpoints)
                    .text_size(px(13.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
            )
            .into_element();
    }

    let first_id = entries.first().map(|e| e.id.clone());
    let selected = signal(first_id);

    let mut list = view().flex_col().gap(px(8.)).pt(px(4.));
    for entry in entries {
        let entry_id = entry.id.clone();
        let select_id = entry.id.clone();
        let kind_label = locale.checkpoint_kind_tag(entry.kind);
        let ts = format_timestamp(entry.created_at);
        let diff_str = locale.diff_compact(entry.diff);
        let meta_line = format!(
            "{kind_label} · {}",
            locale.skipped_meta(&diff_str, &entry.skipped, &ts)
        );
        let modes = entry.available_modes();
        let sid = session_id.clone();

        list = list.child(dynamic(move || {
            let is_selected = selected.get().as_deref() == Some(entry_id.as_str());
            let click_id = select_id.clone();
            let mut card = view()
                .flex_col()
                .gap(px(6.))
                .px(px(12.))
                .py(px(10.))
                .rounded(move || t.length(RADIUS_MD))
                .border(move || t.length(BORDER_WIDTH))
                .border_color(move || {
                    if is_selected {
                        t.color(PRIMARY)
                    } else {
                        t.color(BORDER)
                    }
                })
                .bg(move || t.color(CARD))
                .child(
                    view()
                        .flex_col()
                        .gap(px(4.))
                        .cursor_pointer()
                        .on_press(move || selected.set(Some(click_id.clone())))
                        .child(
                            text(truncate_line(&entry.label, 72))
                                .text_size(px(13.))
                                .truncate(),
                        )
                        .child(
                            text(meta_line.clone())
                                .font_family(MONO_FONT)
                                .text_size(px(12.))
                                .text_color(move || t.color(MUTED_FOREGROUND)),
                        ),
                );
            if is_selected {
                let mut actions = view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .pt(px(2.));
                for mode in &modes {
                    let mode_val = *mode;
                    let id = sid.clone();
                    let cp = entry_id.clone();
                    actions = actions.child(
                        button()
                            .variant(ButtonVariant::Outline)
                            .size(Size::Xs)
                            .on_press(move |_: &_| {
                                dispatch(Action::Session(
                                    id.clone(),
                                    Command::Rewind(cp.clone(), mode_val),
                                ))
                            })
                            .child(text(locale.rewind_mode_label(mode_val))),
                    );
                }
                card = card.child(actions);
            }
            card
        }));
    }
    list.into_element()
}

pub(super) fn ask_user(state: Snapshot, session_id: &str, prompt: &Prompt) -> AnyElement {
    let t = theme();
    let s = state.get_untracked().strings();
    let answers = signal(vec![Answer::default(); prompt.questions.len()]);
    let request = prompt.request_id;
    let sid = session_id.to_owned();
    let cancel_sid = sid.clone();

    let mut form = view().flex_col().gap(px(14.)).pt(px(4.));
    for (i, q) in prompt.questions.iter().enumerate() {
        let multi = q.multi_select;
        let mut block = view().flex_col().gap(px(8.));
        if let Some(h) = q.header.as_deref().filter(|v| !v.trim().is_empty()) {
            block = block.child(
                text(h.to_owned())
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND)),
            );
        }
        block = block.child(
            text(q.question.clone())
                .text_size(px(14.))
                .font_weight(FontWeight(600)),
        );

        let mut opts = view().flex_col().gap(px(6.));
        for option in &q.options {
            let opt_label = option.label.clone();
            let opt_check = option.label.clone();
            let opt_desc = option
                .description
                .as_deref()
                .filter(|d| !d.trim().is_empty())
                .map(str::to_owned);

            if multi {
                let mut content = view()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(text(opt_label.clone()).text_size(px(13.)));
                if let Some(desc) = opt_desc {
                    content = content.child(
                        text(desc)
                            .text_size(px(12.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    );
                }
                opts = opts.child(
                    view()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(move || t.length(RADIUS_MD))
                        .border(move || t.length(BORDER_WIDTH))
                        .border_color(move || t.color(BORDER))
                        .bg(move || t.color(CARD))
                        .child(
                            checkbox()
                                .size(Size::Sm)
                                .checked(move || answers.get()[i].selected.contains(&opt_check))
                                .on_change(move |checked: &bool| {
                                    answers.update(|values| {
                                        let sel = &mut values[i].selected;
                                        if *checked {
                                            if !sel.contains(&opt_label) {
                                                sel.push(opt_label.clone());
                                            }
                                        } else {
                                            sel.retain(|v| v != &opt_label);
                                        }
                                    });
                                }),
                        )
                        .child(content),
                );
            } else {
                let check_border = opt_check.clone();
                let mut content = view()
                    .flex_col()
                    .gap(px(2.))
                    .flex_1()
                    .min_w(px(0.))
                    .child(text(opt_label.clone()).text_size(px(13.)));
                if let Some(desc) = opt_desc {
                    content = content.child(
                        text(desc)
                            .text_size(px(12.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    );
                }
                opts = opts.child(
                    view()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(move || t.length(RADIUS_MD))
                        .border(move || t.length(BORDER_WIDTH))
                        .border_color(move || {
                            if answers.get()[i].selected.contains(&check_border) {
                                t.color(PRIMARY)
                            } else {
                                t.color(BORDER)
                            }
                        })
                        .bg(move || t.color(CARD))
                        .cursor_pointer()
                        .on_press(move || {
                            answers.update(|values| {
                                let sel = &mut values[i].selected;
                                if sel.contains(&opt_label) {
                                    sel.clear();
                                } else {
                                    sel.clear();
                                    sel.push(opt_label.clone());
                                }
                            });
                        })
                        .child(content),
                );
            }
        }

        block = block.child(opts).child(
            input()
                .size(Size::Sm)
                .placeholder(s.other_placeholder)
                .value(move || {
                    Some(SharedString::from(
                        answers.get()[i].custom.clone().unwrap_or_default(),
                    ))
                })
                .on_change(move |v: &String| {
                    answers.update(|values| {
                        values[i].custom = (!v.trim().is_empty()).then(|| v.clone());
                    });
                }),
        );
        form = form.child(block);
    }

    form.child(
        dialog_footer()
            .child(
                button()
                    .variant(ButtonVariant::Outline)
                    .size(Size::Sm)
                    .on_press(move |_: &_| {
                        dispatch(Action::Session(
                            cancel_sid.clone(),
                            Command::Respond {
                                request,
                                answers: None,
                            },
                        ))
                    })
                    .child(text(s.cancel)),
            )
            .child(
                button()
                    .size(Size::Sm)
                    .on_press(move |_: &_| {
                        dispatch(Action::Session(
                            sid.clone(),
                            Command::Respond {
                                request,
                                answers: Some(answers.get_untracked()),
                            },
                        ))
                    })
                    .child(text(s.submit)),
            ),
    )
    .into_element()
}

pub(super) fn compact(state: Snapshot, session_id: String) -> AnyElement {
    let s = state.get_untracked().strings();
    let focus = signal(String::new());
    let submit_compact = {
        let session_id = session_id.clone();
        move || {
            let val = focus.get_untracked();
            let trimmed = val.trim();
            let opt = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            dispatch(Action::Overlay(None));
            dispatch(Action::Session(
                session_id.clone(),
                Command::Slash(Slash::Compact(opt)),
            ));
        }
    };
    let submit_on_enter = submit_compact.clone();
    view()
        .flex_col()
        .gap(px(12.))
        .pt(px(4.))
        .child(
            view()
                .flex_col()
                .gap(px(6.))
                .child(label().child(text(s.focus)))
                .child(
                    input()
                        .size(Size::Sm)
                        .placeholder(s.focus_placeholder)
                        .value(move || Some(SharedString::from(focus.get())))
                        .on_change(move |v: &String| focus.set(v.clone()))
                        .on_submit(move |_: &String| submit_on_enter()),
                ),
        )
        .child(
            dialog_footer()
                .child(
                    button()
                        .variant(ButtonVariant::Outline)
                        .size(Size::Sm)
                        .on_press(move |_: &_| dispatch(Action::Overlay(None)))
                        .child(text(s.cancel)),
                )
                .child(
                    button()
                        .size(Size::Sm)
                        .on_press(move |_: &_| submit_compact())
                        .child(text(s.compact)),
                ),
        )
        .into_element()
}

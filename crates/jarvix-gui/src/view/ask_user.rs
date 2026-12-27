use super::{motion, *};
use jarvix_transport::ask_user::{Answer, Prompt};
use nsh_ui::{
    InputVariant, checkbox, input, scroll_area,
    theme::{
        semantic::{
            ACCENT, BORDER, BORDER_WIDTH, CARD, FOREGROUND, MUTED_FOREGROUND, PRIMARY, WARNING,
        },
        theme,
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AskDraft {
    pub(super) multi: Vec<bool>,
    pub(super) selected: Vec<Vec<String>>,
    pub(super) customs: Vec<String>,
}

impl AskDraft {
    pub(super) fn new(multi: Vec<bool>) -> Self {
        let len = multi.len();
        Self {
            multi,
            selected: vec![Vec::new(); len],
            customs: vec![String::new(); len],
        }
    }

    pub(super) fn toggle_single(&mut self, index: usize, label: &str) {
        let sel = &mut self.selected[index];
        if sel.len() == 1 && sel[0] == label {
            sel.clear();
        } else {
            sel.clear();
            sel.push(label.to_owned());
            self.customs[index].clear();
        }
    }

    pub(super) fn set_multi(&mut self, index: usize, label: &str, checked: bool) {
        let sel = &mut self.selected[index];
        if checked {
            if !sel.iter().any(|v| v == label) {
                sel.push(label.to_owned());
            }
        } else {
            sel.retain(|v| v != label);
        }
    }

    pub(super) fn toggle_multi(&mut self, index: usize, label: &str) {
        let checked = !self.selected[index].iter().any(|v| v == label);
        self.set_multi(index, label, checked);
    }

    pub(super) fn set_custom(&mut self, index: usize, text: String) {
        if !self.multi[index] && !text.trim().is_empty() {
            self.selected[index].clear();
        }
        self.customs[index] = text;
    }

    pub(super) fn can_submit(&self) -> bool {
        self.selected
            .iter()
            .zip(&self.customs)
            .all(|(sel, custom)| !sel.is_empty() || !custom.trim().is_empty())
    }

    pub(super) fn build_answers(&self) -> Vec<Answer> {
        self.selected
            .iter()
            .zip(&self.customs)
            .zip(&self.multi)
            .map(|((sel, raw), &multi)| {
                let trimmed = raw.trim();
                let custom = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                if !multi && custom.is_some() {
                    Answer {
                        selected: Vec::new(),
                        custom,
                    }
                } else {
                    Answer {
                        selected: sel.clone(),
                        custom,
                    }
                }
            })
            .collect()
    }
}

pub(super) fn dock(state: Snapshot, session_id: String) -> AnyElement {
    let ask_key = computed(move || {
        state.with(|st| {
            let s = st.sessions.get(&session_id)?;
            let prompt = s.ask()?;
            Some((s.id.clone(), prompt.request_id))
        })
    });

    dynamic(move || {
        let (sid, _) = ask_key.get()?;
        let latest = state.get_untracked();
        let prompt = latest.sessions.get(&sid)?.ask()?;
        Some(render_card(state, &sid, prompt))
    })
    .into_element()
}

fn render_card(state: Snapshot, session_id: &str, prompt: &Prompt) -> AnyElement {
    let t = theme();
    let s = state.get_untracked().strings();
    let multi_flags: Vec<bool> = prompt.questions.iter().map(|q| q.multi_select).collect();
    let draft = signal(AskDraft::new(multi_flags));
    let can_submit = computed(move || draft.with(AskDraft::can_submit));
    let request = prompt.request_id;
    let sid = session_id.to_owned();
    let cancel_sid = sid.clone();
    let submit_sid = sid.clone();

    let mut form = view().flex_col().gap(px(12.));
    for (i, q) in prompt.questions.iter().enumerate() {
        let multi = q.multi_select;
        let mut block = view().flex_col().gap(px(6.));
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

        let mut opts = view().flex_col().gap(px(2.));
        for (opt_idx, option) in q.options.iter().enumerate() {
            let number = format!("{}.", opt_idx + 1);
            let opt_label = option.label.clone();
            let opt_check = option.label.clone();
            let opt_bg = option.label.clone();
            let opt_num = option.label.clone();
            let opt_desc = option
                .description
                .as_deref()
                .filter(|d| !d.trim().is_empty())
                .map(str::to_owned);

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

            let num_el = text(number)
                .font_family(MONO_FONT)
                .text_size(px(12.))
                .w(px(20.))
                .flex_shrink_0()
                .pt(px(2.))
                .text_color(move || {
                    if draft.with(|d| d.selected[i].contains(&opt_num)) {
                        t.color(PRIMARY)
                    } else {
                        t.color(MUTED_FOREGROUND)
                    }
                });

            if multi {
                let click_label = opt_label.clone();
                opts = opts.child(motion::color_transition(
                    view()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(move || {
                            if draft.with(|d| d.selected[i].contains(&opt_bg)) {
                                t.color(ACCENT)
                            } else {
                                t.color(CARD).opacity(0.0)
                            }
                        })
                        .hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.7)))
                        .child(num_el)
                        .child(
                            checkbox()
                                .size(Size::Sm)
                                .checked(move || draft.with(|d| d.selected[i].contains(&opt_check)))
                                .on_change(move |checked: &bool| {
                                    draft.update(|d| d.set_multi(i, &opt_label, *checked));
                                }),
                        )
                        .child(content.cursor_pointer().on_press(move || {
                            draft.update(|d| d.toggle_multi(i, &click_label));
                        })),
                ));
            } else {
                opts = opts.child(motion::color_transition(
                    view()
                        .flex_row()
                        .items_start()
                        .gap(px(8.))
                        .px(px(8.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(move || {
                            if draft.with(|d| d.selected[i].contains(&opt_bg)) {
                                t.color(ACCENT)
                            } else {
                                t.color(CARD).opacity(0.0)
                            }
                        })
                        .hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.7)))
                        .on_press(move || {
                            draft.update(|d| d.toggle_single(i, &opt_label));
                        })
                        .child(num_el)
                        .child(content),
                ));
            }
        }

        let other_number = format!("{}.", q.options.len() + 1);
        let enter_sid = submit_sid.clone();
        let other_row = view()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(move || {
                if draft.with(|d| !d.customs[i].trim().is_empty()) {
                    t.color(ACCENT)
                } else {
                    t.color(CARD).opacity(0.0)
                }
            })
            .child(
                text(other_number)
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .w(px(20.))
                    .flex_shrink_0()
                    .text_color(move || {
                        if draft.with(|d| !d.customs[i].trim().is_empty()) {
                            t.color(PRIMARY)
                        } else {
                            t.color(MUTED_FOREGROUND)
                        }
                    }),
            )
            .child(
                view().flex_1().min_w(px(0.)).child(
                    input()
                        .variant(InputVariant::Unstyled)
                        .size(Size::Sm)
                        .placeholder(s.other_placeholder)
                        .value(move || {
                            Some(SharedString::from(draft.with(|d| d.customs[i].clone())))
                        })
                        .on_change(move |v: &String| {
                            draft.update(|d| d.set_custom(i, v.clone()));
                        })
                        .on_submit(move |_: &String| {
                            if can_submit.get_untracked() {
                                let answers = draft.with_untracked(AskDraft::build_answers);
                                dispatch(Action::Session(
                                    enter_sid.clone(),
                                    Command::Respond {
                                        request,
                                        answers: Some(answers),
                                    },
                                ));
                            }
                        }),
                ),
            );

        block = block.child(opts).child(other_row);
        form = form.child(block);
    }

    motion::enter_slide_up(
        view()
            .flex_col()
            .w_full()
            .rounded(px(10.))
            .border(move || t.length(BORDER_WIDTH))
            .border_color(move || t.color(BORDER))
            .bg(move || t.color(CARD))
            .text_color(move || t.color(FOREGROUND))
            .px(px(14.))
            .py(px(12.))
            .gap(px(10.))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        view()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded(px(3.))
                            .flex_shrink_0()
                            .bg(move || t.color(WARNING)),
                    )
                    .child(
                        text(s.question)
                            .text_size(px(13.))
                            .font_weight(FontWeight(600)),
                    ),
            )
            .child(scroll_area().max_h(px(280.)).child(form))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button()
                            .variant(ButtonVariant::Outline)
                            .size(Size::Xs)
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
                            .size(Size::Xs)
                            .disabled(move || !can_submit.get())
                            .on_press(move |_: &_| {
                                let answers = draft.with_untracked(AskDraft::build_answers);
                                dispatch(Action::Session(
                                    sid.clone(),
                                    Command::Respond {
                                        request,
                                        answers: Some(answers),
                                    },
                                ))
                            })
                            .child(text(s.submit)),
                    ),
            ),
        150.0,
    )
    .into_element()
}

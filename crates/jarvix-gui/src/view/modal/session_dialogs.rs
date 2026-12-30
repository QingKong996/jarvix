use super::super::{format::*, *};
use jarvix_transport::{ForkPoint, RewindEntry};
use nsh_ui::{
    SelectItem, SelectValue, dialog_footer, input, label, select, separator,
    theme::{
        semantic::{ACCENT, BORDER, BORDER_WIDTH, CARD, MUTED_FOREGROUND, PRIMARY, RADIUS_MD},
        theme,
    },
};

pub(super) fn fork(state: Snapshot, session_id: String, points: Arc<Vec<ForkPoint>>) -> AnyElement {
    let t = theme();
    let s = state.get_untracked().strings();
    let target = signal(None::<String>);
    let pending = preview(state);
    let sid = stored(session_id);

    let project_items: Vec<SelectItem> = state.with_untracked(|st| {
        let mut items = vec![SelectItem::new("", st.strings().current_project)];
        let mode = id_mode(&sid.get());
        for p in st.projects.iter().filter(|p| id_mode(&p.id) == mode) {
            items.push(SelectItem::new(p.id.clone(), p.info.project.name.clone()));
        }
        items
    });

    let count = points.len();
    let rows = if count == 0 {
        text(s.no_messages)
            .text_size(px(13.))
            .text_color(move || t.color(MUTED_FOREGROUND))
            .into_element()
    } else {
        let rows = list(
            move || count,
            move |at| {
                let points = points.clone();
                dynamic(move || {
                    let point = points.get(at.index())?;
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
                            if pending.get_untracked().is_some() {
                                return;
                            }
                            dispatch_preview(
                                pending,
                                index,
                                Action::Session(
                                    sid.get(),
                                    Command::Fork {
                                        index,
                                        project: target.get_untracked(),
                                    },
                                ),
                            )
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
                    Some(
                        card.child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    text(truncate_line(&point.preview, 96))
                                        .text_size(px(13.))
                                        .min_w(px(0.))
                                        .flex_1()
                                        .truncate(),
                                )
                                .child(dynamic(move || {
                                    pending
                                        .with(|p| {
                                            p.as_ref().is_some_and(|(_, value)| *value == index)
                                        })
                                        .then(|| spinner().size(Some(Size::Xs)))
                                })),
                        ),
                    )
                })
            },
        )
        .h(px((count as f32 * 70.).min(352.)))
        .w_full()
        .estimated_item_size(px(64.))
        .row_gap(px(6.))
        .scrollbar(true);
        #[cfg(target_os = "windows")]
        let rows = rows.wheel_line_height(px(WINDOWS_WHEEL_LINE_HEIGHT));
        rows.into_element()
    };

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
                        .disabled(move || pending.get().is_some())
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
        .child(rows)
        .into_element()
}

pub(super) fn rewind(
    state: Snapshot,
    session_id: String,
    entries: Arc<Vec<RewindEntry>>,
) -> AnyElement {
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

    let selected = signal(0usize);
    let pending = preview(state);
    let count = entries.len();
    let sid = stored(session_id);
    let rows = list(
        move || count,
        move |at| {
            let entries = entries.clone();
            let is_selected = computed(move || selected.get() == at.index());
            dynamic(move || {
                let index = at.index();
                let entry = entries.get(index)?;
                let kind_label = locale.checkpoint_kind_tag(entry.kind);
                let ts = format_timestamp(entry.created_at);
                let diff_str = locale.diff_compact(entry.diff);
                let meta_line = format!(
                    "{kind_label} · {}",
                    locale.skipped_meta(&diff_str, &entry.skipped, &ts)
                );
                let is_selected = is_selected.get();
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
                            .on_press(move || {
                                if pending.get_untracked().is_none() {
                                    selected.set(index);
                                }
                            })
                            .child(
                                text(truncate_line(&entry.label, 72))
                                    .text_size(px(13.))
                                    .truncate(),
                            )
                            .child(
                                text(meta_line)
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
                    for mode_val in entry.available_modes() {
                        let cp = entry.id.clone();
                        actions = actions.child(
                            button()
                                .variant(ButtonVariant::Outline)
                                .size(Size::Xs)
                                .loading(move || {
                                    pending.with(|p| {
                                        p.as_ref().is_some_and(|(_, mode)| *mode == mode_val)
                                    })
                                })
                                .disabled(move || pending.get().is_some())
                                .on_press(move |_: &_| {
                                    dispatch_preview(
                                        pending,
                                        mode_val,
                                        Action::Session(
                                            sid.get(),
                                            Command::Rewind(cp.clone(), mode_val),
                                        ),
                                    )
                                })
                                .child(text(locale.rewind_mode_label(mode_val))),
                        );
                    }
                    card = card.child(actions);
                }
                Some(card)
            })
        },
    )
    .h(px((count as f32 * 72. + 44.).min(440.)))
    .w_full()
    .estimated_item_size(px(66.))
    .row_gap(px(8.))
    .scrollbar(true);
    #[cfg(target_os = "windows")]
    let rows = rows.wheel_line_height(px(WINDOWS_WHEEL_LINE_HEIGHT));
    rows.into_element()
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

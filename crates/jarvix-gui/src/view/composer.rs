use super::{format::*, model_picker, motion, *};
use jarvix_transport::config::PermissionMode;
use nsh_core::{
    canvas::LineCap,
    element::{KeyOptions, on_key_with},
    keymap::When,
};
use nsh_ui::{
    ButtonShape, IconName, InputPasteEvent, InputVariant, dropdown_menu, dropdown_menu_item,
    dropdown_menu_radio_group, dropdown_menu_radio_item, icon, scroll_area, textarea,
    theme::{
        semantic::{
            ACCENT, ACCENT_FOREGROUND, BORDER, BORDER_WIDTH, CARD, DESTRUCTIVE, INFO,
            MUTED_FOREGROUND, POPOVER, POPOVER_FOREGROUND, PRIMARY, RADIUS_MD, WARNING,
        },
        theme,
    },
    tooltip,
};
use std::f32::consts::{FRAC_PI_2, TAU};

const COMPLETION_LIMIT: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimaryAction {
    Stop,
    Send { disabled: bool, steer: bool },
}

pub(super) fn pane(state: Snapshot, id: String, pane: Pane) -> AnyElement {
    let t = theme();
    let session = stored(id);
    let selected = signal(0usize);
    let caret_utf16 = signal(None::<u32>);
    let initial_ratio = state.with_untracked(|st| {
        if pane != Pane::Main {
            return 0.0;
        }
        st.session(&session.get())
            .and_then(|s| context_usage_ratio(s.main.tokens, s.context_window))
            .unwrap_or(0.0)
    });
    let ring_end = animated_value(context_arc_end(initial_ratio));
    let last_ratio = stored(initial_ratio);
    effect(move || {
        if pane != Pane::Main {
            return;
        }
        let next_ratio = state.with(|st| {
            st.session(&session.get())
                .and_then(|s| context_usage_ratio(s.main.tokens, s.context_window))
                .unwrap_or(0.0)
        });
        if (last_ratio.get() - next_ratio).abs() < 1e-5 {
            return;
        }
        last_ratio.replace(next_ratio);
        let target = context_arc_end(next_ratio);
        if reduce_motion() {
            ring_end.set(target);
        } else {
            let _ = ring_end.timing(target, 220.0, Easing::Bezier(0.2, 0.8, 0.2, 1.0));
        }
    });

    let draft = computed(move || {
        state
            .with(|s| {
                let current = s.session(&session.get())?;
                match pane {
                    Pane::Main => Some(current.main.composer.clone()),
                    Pane::Btw => current.drawer.as_ref().map(|d| d.chat.composer.clone()),
                }
            })
            .unwrap_or_default()
    });

    let read_only = computed(move || {
        state.with(|s| {
            s.session(&session.get()).is_some_and(|cur| {
                cur.read_only_reason.is_some() || (cur.starting && s.is_draft(&cur.id))
            })
        })
    });

    let locale = computed(move || state.with(|st| st.locale));
    let recipient = computed(move || {
        if pane == Pane::Btw {
            return None;
        }
        let st = state.get();
        let s = st.session(&session.get())?;
        let id = s.recipient()?;
        Some(s.agents.get(id).map_or(id, |a| &a.name).to_owned())
    });
    let placeholder_text = computed(move || {
        let locale = locale.get();
        match pane {
            Pane::Btw => SharedString::from(locale.strings().placeholder_btw),
            Pane::Main => match recipient.get() {
                Some(name) => SharedString::from(locale.message_agent_placeholder(&name)),
                None => match draft.get().prediction {
                    Some(text) => SharedString::from(text),
                    None => SharedString::from(locale.strings().placeholder_message),
                },
            },
        }
    });

    let completion_popup = dynamic(move || {
        let current = draft.get();
        let menu = current.completion?;
        if menu.items.is_empty() {
            return None;
        }
        let id = session.get();
        let count = menu.items.len().min(COMPLETION_LIMIT);
        let active_idx = selected.get().min(count.saturating_sub(1));
        let mut list = view().flex_col().w_full().p(px(4.)).gap(px(2.));

        for (i, item) in menu.items.into_iter().take(COMPLETION_LIMIT).enumerate() {
            let highlighted = i == active_idx;
            let sid = id.clone();
            list = list.child(motion::color_transition(
                view()
                    .flex_row()
                    .items_center()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(highlighted, |v| {
                        v.bg(move || t.color(ACCENT))
                            .text_color(move || t.color(ACCENT_FOREGROUND))
                    })
                    .when(!highlighted, |v| {
                        v.hover(move |s| s.bg(move || t.color(ACCENT).opacity(0.75)))
                    })
                    .on_press(move || {
                        selected.set(0);
                        dispatch(Action::Session(sid.clone(), Command::Accept(pane, i)));
                    })
                    .child(
                        text(item)
                            .font_family(MONO_FONT)
                            .text_size(px(13.))
                            .truncate()
                            .flex_1()
                            .min_w(px(0.)),
                    ),
            ));
        }
        Some(motion::enter_slide_up(
            view()
                .flex_col()
                .w_full()
                .rounded(move || t.length(RADIUS_MD))
                .border(move || t.length(BORDER_WIDTH))
                .border_color(move || t.color(BORDER))
                .bg(move || t.color(POPOVER))
                .text_color(move || t.color(POPOVER_FOREGROUND))
                .overflow_hidden()
                .child(scroll_area().max_h(px(240.)).child(list)),
            150.0,
        ))
    });

    let attachments_strip = dynamic(move || {
        let current = draft.get();
        if current.attachments.is_empty() {
            return None;
        }
        let locale = locale.get();
        let id = session.get();
        let mut row = view().flex_row().flex_wrap().items_center().gap(px(6.));
        for i in 0..current.attachments.len() {
            let sid = id.clone();
            row = row.child(
                button()
                    .variant(ButtonVariant::Secondary)
                    .size(Size::Xs)
                    .icon_end(Some(IconName::X))
                    .on_press(move |_: &_| {
                        dispatch(Action::Session(sid.clone(), Command::RemoveImage(pane, i)))
                    })
                    .child(text(locale.image_chip(i + 1))),
            );
        }
        Some(row)
    });

    let focused = signal(false);
    effect(move || {
        if pane == Pane::Main && focused.get() && draft.with(|d| d.prediction.is_some()) {
            on_key_with(
                "tab",
                KeyOptions {
                    when: When::Always,
                    for_focus: true,
                    ..Default::default()
                },
                move |_| dispatch(Action::Session(session.get(), Command::Accept(pane, 0))),
            );
        }
    });
    let editor = textarea()
        .variant(InputVariant::Unstyled)
        .auto_focus(pane == Pane::Main && state.with_untracked(|s| s.is_draft(&session.get())))
        .placeholder(move || Some(placeholder_text.get()))
        .submit_behavior(SubmitBehavior::Submit)
        .disabled(move || read_only.get())
        .value(move || Some(SharedString::from(draft.get().text)))
        .min_h(px(44.))
        .max_h(px(180.))
        .on_focus(move || focused.set(true))
        .on_blur(move || focused.set(false))
        .on_selection_change(move |ev: &nsh_ui::TextareaEvent| {
            if let nsh_ui::TextareaEvent::SelectionChange { end, .. } = ev {
                caret_utf16.set(Some(*end));
            }
        })
        .on_change(move |value: &String| {
            let prev = draft.get_untracked().text;
            let cursor = next_cursor_byte_offset(&prev, value, caret_utf16.get_untracked());
            caret_utf16.set(Some(value[..cursor].encode_utf16().count() as u32));
            selected.set(0);
            dispatch(Action::Session(
                session.get(),
                Command::Edit {
                    pane,
                    text: value.clone(),
                    cursor,
                },
            ));
        })
        .on_paste(move |ev: &InputPasteEvent| {
            if ev.text.is_empty() {
                dispatch(Action::Session(session.get(), Command::Paste(pane)));
            }
        })
        .on_key_press(move |key: &String| {
            let current = draft.get_untracked();
            if pane == Pane::Main && current.text.is_empty() && key == "Escape" {
                dispatch(Action::Session(
                    session.get(),
                    Command::DismissCompletion(pane),
                ));
                return;
            }
            let Some(menu) = current.completion else {
                return;
            };
            if menu.items.is_empty() {
                return;
            }
            let len = menu.items.len().min(COMPLETION_LIMIT);
            match key.as_str() {
                "ArrowUp" => {
                    let cur = selected.get_untracked();
                    selected.set(if cur == 0 { len - 1 } else { cur - 1 });
                }
                "ArrowDown" => {
                    let cur = selected.get_untracked();
                    selected.set((cur + 1) % len);
                }
                "Escape" => {
                    selected.set(0);
                    dispatch(Action::Session(
                        session.get(),
                        Command::DismissCompletion(pane),
                    ));
                }
                "Tab" => {
                    let idx = selected.get_untracked().min(len - 1);
                    selected.set(0);
                    dispatch(Action::Session(session.get(), Command::Accept(pane, idx)));
                }
                _ => {}
            }
        })
        .on_submit(move |_: &String| {
            if read_only.get_untracked() {
                return;
            }
            let current = draft.get_untracked();
            if let Some(menu) = &current.completion
                && !menu.items.is_empty()
            {
                let token = current.text.get(menu.range.clone()).unwrap_or("");
                let exact_single = menu.items.len() == 1 && menu.items[0] == token;
                if !exact_single {
                    let idx = selected
                        .get_untracked()
                        .min(menu.items.len().min(COMPLETION_LIMIT) - 1);
                    selected.set(0);
                    dispatch(Action::Session(session.get(), Command::Accept(pane, idx)));
                    return;
                }
            }
            let can_submit = state.with_untracked(|st| {
                let Some(s) = st.session(&session.get()) else {
                    return false;
                };
                match pane {
                    Pane::Main => s.read_only_reason.is_none() && !s.starting,
                    Pane::Btw => {
                        s.read_only_reason.is_none()
                            && s.drawer.as_ref().is_some_and(|d| d.chat.turn.is_none())
                    }
                }
            });
            if can_submit {
                dispatch(Action::Session(session.get(), Command::Submit(pane)));
            }
        });

    let interrupt_subagents = computed(move || {
        let st = state.get();
        let s = st.session(&session.get())?;
        match pane {
            Pane::Main => Some(s.has_running_subagents()),
            Pane::Btw => s.drawer.as_ref().map(|_| false),
        }
    });
    let attachments_button = dynamic(move || {
        let show_interrupt = interrupt_subagents.get()?;
        let id = session.get();
        let str_tbl = locale.get().strings();
        let is_ro = read_only.get();

        let plus_control: AnyElement = if show_interrupt {
            let attach_sid = id.clone();
            let filter_label = str_tbl.images_filter;
            let trigger = button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .icon_only(true)
                .icon(Some(IconName::Plus))
                .accessibility_label(str_tbl.session_actions)
                .disabled(is_ro);

            dropdown_menu()
                .placement(Placement::Top)
                .align(Align::Start)
                .trigger(trigger)
                .child(
                    dropdown_menu_item()
                        .icon(Some(IconName::Upload))
                        .disabled(is_ro)
                        .on_select(move || {
                            let sid = attach_sid.clone();
                            pick_images(filter_label, move |paths| {
                                for path in paths {
                                    dispatch(Action::Session(
                                        sid.clone(),
                                        Command::Attach(pane, path),
                                    ));
                                }
                            });
                        })
                        .child(text(str_tbl.add_image_ellipsis)),
                )
                .child(
                    dropdown_menu_item()
                        .on_select({
                            let sid = id.clone();
                            move || {
                                dispatch(Action::Session(sid.clone(), Command::InterruptSubagents))
                            }
                        })
                        .child(text(str_tbl.interrupt_subagents)),
                )
                .into_element()
        } else {
            let attach_sid = id.clone();
            let filter_label = str_tbl.images_filter;
            button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .icon_only(true)
                .icon(Some(IconName::Plus))
                .accessibility_label(str_tbl.attach_image)
                .tooltip(
                    tooltip()
                        .delay(Some(250.0))
                        .child(text(str_tbl.attach_image)),
                )
                .disabled(is_ro)
                .on_press(move |_: &_| {
                    let sid = attach_sid.clone();
                    pick_images(filter_label, move |paths| {
                        for path in paths {
                            dispatch(Action::Session(sid.clone(), Command::Attach(pane, path)));
                        }
                    });
                })
                .into_element()
        };

        Some(plus_control)
    });

    let recipient_chip = dynamic(move || {
        let id = session.get();
        let target_name = recipient.get()?;
        Some(
            view()
                .flex_row()
                .min_w(px(0.))
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.6)))
                .on_press(move || {
                    dispatch(Action::Session(id.clone(), Command::Filter(Filter::All)))
                })
                .child(
                    text(format!("→ {target_name}"))
                        .text_size(px(12.))
                        .text_color(move || t.color(INFO))
                        .min_w(px(0.))
                        .truncate(),
                )
                .child(
                    icon()
                        .name(IconName::X)
                        .size(Some(Size::Xs))
                        .text_color(move || t.color(MUTED_FOREGROUND)),
                ),
        )
    });

    let action = computed(move || {
        let st = state.get();
        let s = st.session(&session.get())?;
        let running = match pane {
            Pane::Main => s.running(),
            Pane::Btw => s.drawer.as_ref()?.chat.turn.is_some(),
        };
        let empty = draft.with(|d| d.text.trim().is_empty() && d.attachments.is_empty());
        let disabled = read_only.get() || empty || (pane == Pane::Main && s.starting);
        if running && (pane == Pane::Btw || disabled) {
            return Some(PrimaryAction::Stop);
        }
        Some(PrimaryAction::Send {
            disabled,
            steer: running && s.recipient().is_none(),
        })
    });
    let primary_button = dynamic(move || {
        let action = action.get()?;
        let action_sid = session.get();
        let str_tbl = locale.get().strings();
        let button = button()
            .variant(ButtonVariant::Default)
            .shape(ButtonShape::Round)
            .size(Size::Xs)
            .icon_only(true);
        Some(match action {
            PrimaryAction::Stop => button
                .accessibility_label(str_tbl.stop)
                .on_press(move |_: &_| {
                    let command = match pane {
                        Pane::Main => Command::Interrupt,
                        Pane::Btw => Command::InterruptBtw,
                    };
                    dispatch(Action::Session(action_sid.clone(), command))
                })
                .child(stop_icon(14.)),
            PrimaryAction::Send { disabled, steer } => button
                .accessibility_label(if steer { str_tbl.steer } else { str_tbl.send })
                .disabled(disabled)
                .on_press(move |_: &_| {
                    dispatch(Action::Session(action_sid.clone(), Command::Submit(pane)))
                })
                .child(arrow_up_icon(14.)),
        })
    });
    let context = computed(move || {
        let st = state.get();
        let s = st.session(&session.get())?;
        Some((s.main.tokens, s.context_window))
    });

    let toolbar = view()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .child(attachments_button)
        .when(pane == Pane::Main, |v| v.child(permission_picker(state)))
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.))
                .when(pane == Pane::Main, |v| v.child(recipient_chip)),
        )
        .when(pane == Pane::Main, |v| {
            v.child(model_picker::render(state, session))
                .child(dynamic(move || {
                    let (tokens, window) = context.get()?;
                    let tip = format_context_tooltip(tokens, window)?;
                    Some(context_ring(tokens, window, ring_end, tip))
                }))
        })
        .child(primary_button);

    view()
        .flex_col()
        .w_full()
        .gap(px(6.))
        .child(completion_popup)
        .child(attachments_strip)
        .child(
            view()
                .flex_col()
                .w_full()
                .rounded(px(10.))
                .overflow_hidden()
                .border(move || t.length(BORDER_WIDTH))
                .border_color(move || t.color(BORDER))
                .bg(move || t.color(CARD))
                .when(pane == Pane::Main, |v| {
                    v.child(goal_bar::render(state, session.get()))
                })
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .px(px(14.))
                        .pt(px(12.))
                        .pb(px(10.))
                        .gap(px(10.))
                        .child(editor)
                        .child(toolbar),
                ),
        )
        .into_element()
}

fn permission_picker(state: Snapshot) -> AnyElement {
    let selection = computed(move || state.with(|st| (st.locale, st.settings.permission_mode)));
    dynamic(move || {
        let (locale, mode) = selection.get();
        let s = locale.strings();
        let label = match mode {
            PermissionMode::AutoReview => s.auto_review,
            PermissionMode::FullAccess => s.full_access,
        };
        let trigger = button()
            .variant(ButtonVariant::Ghost)
            .size(Size::Xs)
            .icon_end(Some(IconName::ChevronDown))
            .accessibility_label(format!("{} · {label}", s.shell_permissions))
            .tooltip(
                tooltip()
                    .delay(Some(250.0))
                    .child(text(s.shell_permissions)),
            )
            .child(text(label));

        dropdown_menu()
            .placement(Placement::Top)
            .align(Align::Start)
            .trigger(trigger)
            .child(
                dropdown_menu_radio_group()
                    .value(mode.as_str())
                    .on_change(move |value: &SharedString| {
                        if let Ok(next) = value.as_str().parse()
                            && next != mode
                        {
                            dispatch(Action::GlobalSettings(SettingsAction::SetPermissionMode(
                                next,
                            )));
                        }
                    })
                    .child(
                        dropdown_menu_radio_item()
                            .value(PermissionMode::AutoReview.as_str())
                            .child(text(s.auto_review)),
                    )
                    .child(
                        dropdown_menu_radio_item()
                            .value(PermissionMode::FullAccess.as_str())
                            .child(text(s.full_access)),
                    ),
            )
    })
    .into_element()
}

fn context_arc_end(ratio: f32) -> f32 {
    if ratio <= 0.0 {
        -FRAC_PI_2
    } else {
        -FRAC_PI_2 + (ratio * TAU).clamp(0.14, TAU)
    }
}

fn context_ring(
    tokens: u64,
    context_window: Option<u64>,
    ring_end: AnimatedValue,
    tip: String,
) -> AnyElement {
    let t = theme();
    let ratio = context_usage_ratio(tokens, context_window).unwrap_or(0.0);
    let ring = canvas(move || {
        let track = resolve_color(t.color(BORDER));
        let fill = resolve_color(if ratio >= 0.90 {
            t.color(DESTRUCTIVE)
        } else if ratio >= 0.75 {
            t.color(WARNING)
        } else {
            t.color(PRIMARY)
        });
        let mut p = Painter::new()
            .begin_path()
            .arc(9.0f32, 9.0f32, 6.5f32, 0.0f32, TAU)
            .stroke_color(track)
            .line_width(2.0f32)
            .stroke();
        if ratio > 0.0 {
            p = p
                .begin_path()
                .arc(9.0f32, 9.0f32, 6.5f32, -FRAC_PI_2, &ring_end)
                .stroke_color(fill)
                .line_width(2.0f32)
                .line_cap(LineCap::Round)
                .stroke();
        }
        p
    })
    .w(px(18.))
    .h(px(18.))
    .flex_shrink_0();

    view()
        .w(px(22.))
        .h(px(22.))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .tooltip(tooltip().delay(Some(150.0)).child(text(tip)))
        .child(ring)
        .into_element()
}

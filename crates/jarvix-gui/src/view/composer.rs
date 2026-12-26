use super::{format::*, model_picker, motion, right_panel, *};
use nsh_core::canvas::LineCap;
use nsh_ui::{
    ButtonShape, IconName, InputPasteEvent, InputVariant, dropdown_menu, dropdown_menu_item,
    dropdown_menu_separator, icon, spinner, textarea,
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

pub(super) fn pane(
    state: Snapshot,
    id: String,
    pane: Pane,
    workbench: RightWorkbench,
) -> AnyElement {
    let t = theme();
    let session = stored(id);
    let selected = signal(0usize);
    let caret_utf16 = signal(None::<u32>);
    let focused = signal(false);
    let initial_ratio = state.with_untracked(|st| {
        if pane != Pane::Main {
            return 0.0;
        }
        st.sessions
            .get(&session.get())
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
            st.sessions
                .get(&session.get())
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
                let current = s.sessions.get(&session.get())?;
                match pane {
                    Pane::Main => Some(current.main.composer.clone()),
                    Pane::Btw => current.drawer.as_ref().map(|d| d.chat.composer.clone()),
                }
            })
            .unwrap_or_default()
    });

    let read_only = computed(move || {
        state.with(|s| {
            s.sessions
                .get(&session.get())
                .is_some_and(|cur| cur.read_only_reason.is_some())
        })
    });

    let placeholder_text = computed(move || {
        state.with(|s| {
            let cur = s.sessions.get(&session.get());
            match pane {
                Pane::Btw => SharedString::from(s.strings().placeholder_btw),
                Pane::Main => match cur.and_then(|c| c.recipient()) {
                    Some(agent_id) => {
                        let name = cur
                            .and_then(|c| c.agents.get(agent_id))
                            .map(|a| a.name.as_str())
                            .unwrap_or(agent_id);
                        SharedString::from(s.locale.message_agent_placeholder(name))
                    }
                    None => SharedString::from(s.strings().placeholder_message),
                },
            }
        })
    });

    let completion_popup = dynamic(move || {
        let current = draft.get();
        let menu = current.completion?;
        if menu.items.is_empty() {
            return None;
        }
        let id = session.get();
        let count = menu.items.len().min(8);
        let active_idx = selected.get().min(count.saturating_sub(1));
        let mut list = motion::enter_slide_up(
            view()
                .flex_col()
                .w_full()
                .p(px(4.))
                .gap(px(2.))
                .rounded(move || t.length(RADIUS_MD))
                .border(move || t.length(BORDER_WIDTH))
                .border_color(move || t.color(BORDER))
                .bg(move || t.color(POPOVER))
                .text_color(move || t.color(POPOVER_FOREGROUND)),
            150.0,
        );

        for (i, item) in menu.items.into_iter().take(8).enumerate() {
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
                        v.hover(move |s| s.bg(move || t.color(ACCENT).opacity(0.6)))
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
        Some(list)
    });

    let attachments_strip = dynamic(move || {
        let current = draft.get();
        if current.attachments.is_empty() {
            return None;
        }
        let locale = state.get().locale;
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

    let editor = textarea()
        .variant(InputVariant::Unstyled)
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
            let Some(menu) = draft.get_untracked().completion else {
                return;
            };
            if menu.items.is_empty() {
                return;
            }
            let len = menu.items.len().min(8);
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
                    let idx = selected.get_untracked().min(menu.items.len().min(8) - 1);
                    selected.set(0);
                    dispatch(Action::Session(session.get(), Command::Accept(pane, idx)));
                    return;
                }
            }
            let can_submit = state.with_untracked(|st| {
                let Some(s) = st.sessions.get(&session.get()) else {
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

    let left_toolbar = dynamic(move || {
        let id = session.get();
        let st = state.get();
        let locale = st.locale;
        let str_tbl = locale.strings();
        let s = st.sessions.get(&id)?;
        let is_ro = s.read_only_reason.is_some();

        let (subagent_target, running) = match pane {
            Pane::Main => {
                let target = s.recipient().map(|agent_id| {
                    s.agents
                        .get(agent_id)
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| agent_id.to_owned())
                });
                (target, s.running())
            }
            Pane::Btw => (None, s.drawer.as_ref()?.chat.turn.is_some()),
        };

        let plus_control: AnyElement = if pane == Pane::Main {
            let drawer_exists = s.drawer.is_some();
            let drawer_running = s.drawer.as_ref().is_some_and(|d| d.chat.turn.is_some());
            let btw_in_tabs = right_panel::has_tab(workbench, &id, &right_panel::RightTab::Btw);
            let attach_sid = id.clone();
            let filter_label = str_tbl.images_filter;
            let trigger = button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .icon_only(true)
                .icon(Some(IconName::Plus))
                .accessibility_label(str_tbl.session_actions)
                .disabled(is_ro);

            let mut btw_item_content = view()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(text(str_tbl.side_chat));
            if drawer_running {
                btw_item_content = btw_item_content.child(spinner().size(Some(Size::Xs)));
            } else if drawer_exists || btw_in_tabs {
                btw_item_content = btw_item_content.child(
                    view()
                        .w(px(6.))
                        .h(px(6.))
                        .rounded(px(3.))
                        .bg(move || t.color(INFO)),
                );
            }

            let mut menu = dropdown_menu()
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
                .child(dropdown_menu_separator())
                .child(
                    dropdown_menu_item()
                        .on_select({
                            let sid = id.clone();
                            move || {
                                right_panel::open_tab(workbench, &sid, right_panel::RightTab::Btw);
                                dispatch(Action::Session(sid.clone(), Command::OpenBtw));
                            }
                        })
                        .child(btw_item_content),
                )
                .child(
                    dropdown_menu_item()
                        .on_select({
                            let sid = id.clone();
                            move || {
                                dispatch(Action::Session(sid.clone(), Command::Slash(Slash::Fork)))
                            }
                        })
                        .child(text(str_tbl.fork_ellipsis)),
                )
                .child(
                    dropdown_menu_item()
                        .on_select({
                            let sid = id.clone();
                            move || {
                                dispatch(Action::Session(
                                    sid.clone(),
                                    Command::Slash(Slash::Rewind),
                                ))
                            }
                        })
                        .child(text(str_tbl.rewind_ellipsis)),
                )
                .child(
                    dropdown_menu_item()
                        .disabled(running)
                        .on_select({
                            let sid = id.clone();
                            move || dispatch(Action::Overlay(Some(Overlay::Compact(sid.clone()))))
                        })
                        .child(text(str_tbl.compact_ellipsis)),
                );

            if s.has_running_subagents() {
                menu = menu.child(
                    dropdown_menu_item()
                        .on_select({
                            let sid = id.clone();
                            move || {
                                dispatch(Action::Session(sid.clone(), Command::InterruptSubagents))
                            }
                        })
                        .child(text(str_tbl.interrupt_subagents)),
                );
            }
            menu.into_element()
        } else {
            let attach_sid = id.clone();
            let filter_label = str_tbl.images_filter;
            button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .icon_only(true)
                .icon(Some(IconName::Plus))
                .accessibility_label(str_tbl.attach_image)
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

        let mut left = view()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .flex_1()
            .min_w(px(0.))
            .child(plus_control);

        if let Some(target_name) = subagent_target {
            let clear_sid = id.clone();
            left = left.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.6)))
                    .on_press(move || {
                        dispatch(Action::Session(
                            clear_sid.clone(),
                            Command::Filter(Filter::All),
                        ))
                    })
                    .child(
                        text(format!("→ {target_name}"))
                            .text_size(px(12.))
                            .text_color(move || t.color(INFO))
                            .truncate(),
                    )
                    .child(
                        icon()
                            .name(IconName::X)
                            .size(Some(Size::Xs))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    ),
            );
        }

        Some(left)
    });

    let right_actions = dynamic(move || {
        let id = session.get();
        let st = state.get();
        let str_tbl = st.locale.strings();
        let s = st.sessions.get(&id)?;
        let current_draft = match pane {
            Pane::Main => &s.main.composer,
            Pane::Btw => &s.drawer.as_ref()?.chat.composer,
        };
        let empty_draft =
            current_draft.text.trim().is_empty() && current_draft.attachments.is_empty();
        let is_ro = s.read_only_reason.is_some();

        let (running, stop_cmd) = match pane {
            Pane::Main => (s.running(), Command::Interrupt),
            Pane::Btw => (
                s.drawer.as_ref()?.chat.turn.is_some(),
                Command::InterruptBtw,
            ),
        };

        let send_disabled = is_ro
            || empty_draft
            || (pane == Pane::Btw && running)
            || (pane == Pane::Main && s.starting);
        let send_label = if running && pane == Pane::Main && s.recipient().is_none() {
            str_tbl.steer
        } else {
            str_tbl.send
        };

        let stop_sid = id.clone();
        let submit_sid = id;
        let mut right = view().flex_row().items_center().gap(px(6.)).flex_shrink_0();

        if pane == Pane::Main
            && let Some(tip) = format_context_tooltip(s.main.tokens, s.context_window)
        {
            right = right.child(context_ring(s.main.tokens, s.context_window, ring_end, tip));
        }
        if running {
            right = right.child(
                button()
                    .variant(ButtonVariant::Outline)
                    .size(Size::Xs)
                    .on_press(move |_: &_| {
                        dispatch(Action::Session(stop_sid.clone(), stop_cmd.clone()))
                    })
                    .child(text(str_tbl.stop)),
            );
        }
        right = right.child(
            button()
                .variant(ButtonVariant::Default)
                .shape(ButtonShape::Round)
                .size(Size::Xs)
                .icon_only(true)
                .accessibility_label(send_label)
                .disabled(send_disabled)
                .on_press(move |_: &_| {
                    dispatch(Action::Session(submit_sid.clone(), Command::Submit(pane)))
                })
                .child(arrow_up_icon(14.)),
        );

        Some(right)
    });

    let toolbar = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(view().flex_1().min_w(px(0.)).child(left_toolbar))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .flex_shrink_0()
                .when(pane == Pane::Main, |v| {
                    v.child(model_picker::render(state, session))
                })
                .child(right_actions),
        );

    view()
        .flex_col()
        .w_full()
        .gap(px(6.))
        .child(completion_popup)
        .child(attachments_strip)
        .child(motion::color_transition(
            view()
                .flex_col()
                .w_full()
                .rounded(px(10.))
                .border(move || t.length(BORDER_WIDTH))
                .border_color(move || {
                    if focused.get() {
                        t.color(PRIMARY).opacity(0.65)
                    } else {
                        t.color(BORDER)
                    }
                })
                .bg(move || t.color(CARD))
                .px(px(14.))
                .pt(px(12.))
                .pb(px(10.))
                .gap(px(10.))
                .child(editor)
                .child(toolbar),
        ))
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

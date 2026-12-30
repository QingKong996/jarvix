mod completion;

use super::{format::*, model_picker, motion, *};
use jarvix_transport::config::PermissionMode;
use nsh_core::{
    canvas::LineCap,
    element::{KeyOptions, component_ref, on_key_with},
    keymap::When,
};
use nsh_ui::{
    ButtonShape, IconName, InputPasteEvent, InputVariant, dropdown_menu, dropdown_menu_item,
    dropdown_menu_radio_group, dropdown_menu_radio_item, icon, textarea,
    theme::{
        semantic::{
            ACCENT, BORDER, BORDER_WIDTH, CARD, DESTRUCTIVE, INFO, MUTED_FOREGROUND, PRIMARY,
            WARNING,
        },
        theme,
    },
    tooltip,
};
use std::f32::consts::{FRAC_PI_2, TAU};

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimaryAction {
    Stop,
    Submitting,
    Compacting,
    Send { disabled: bool, steer: bool },
}

fn preview_edit(
    previous: &Composer,
    text: &str,
    caret_utf16: Option<u32>,
    pane: Pane,
    skills: &[jarvix_transport::skills::SkillEntry],
) -> (Composer, usize) {
    let cursor = next_cursor_byte_offset(&previous.text, text, caret_utf16);
    let mut local = Composer {
        attachments: previous.attachments.clone(),
        ..Default::default()
    };
    local.edit(text.to_owned(), cursor, pane, skills);
    (local, cursor)
}

fn selection_invalidates_completion(draft: &Composer, start: u32, end: u32) -> bool {
    draft.completion.as_ref().is_some_and(|menu| {
        start != end || utf16_to_byte_offset(&draft.text, end) != menu.range.end
    })
}

fn can_submit(session: &Session, pane: Pane, text: &str) -> bool {
    if session.read_only_reason.is_some() {
        return false;
    }
    match pane {
        Pane::Main => !session.starting && (!session.compacting || Slash::parse(text).is_some()),
        Pane::Btw => session
            .drawer
            .as_ref()
            .is_some_and(|d| d.chat.turn.is_none()),
    }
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

    let editing: Preview<Composer> = preview(state);
    let submitting = preview(state);
    let attaching = preview(state);
    let removing = preview(state);
    let stopping = preview(state);
    let stop_pending = computed(move || {
        stopping.get().is_some()
            || state.with(|st| {
                st.session(&session.get()).is_some_and(|s| match pane {
                    Pane::Main => s.main.stopping,
                    Pane::Btw if s.starting && st.is_draft(&s.id) => s.main.stopping,
                    Pane::Btw => s.drawer.as_ref().is_some_and(|drawer| drawer.chat.stopping),
                })
            })
    });
    let draft = computed(move || {
        if let Some((_, local)) = editing.get() {
            return local;
        }
        if submitting.get().is_some() {
            return Composer::default();
        }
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
                cur.read_only_reason.is_some()
                    || (s.is_draft(&cur.id) && (cur.starting || submitting.get().is_some()))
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
                None => match draft.with(|d| d.prediction.clone()) {
                    Some(text) => SharedString::from(text),
                    None => SharedString::from(locale.strings().placeholder_message),
                },
            },
        }
    });

    let accept = move |index| {
        selected.set(0);
        let mut local = draft.get_untracked();
        local.accept(index);
        dispatch_preview(
            editing,
            local,
            Action::Session(session.get(), Command::Accept(pane, index)),
        );
    };
    let dismiss = move || {
        selected.set(0);
        let mut local = draft.get_untracked();
        local.dismiss_completion();
        dispatch_preview(
            editing,
            local,
            Action::Session(session.get(), Command::DismissCompletion(pane)),
        );
    };
    let attachment_count = computed(move || {
        removing
            .get()
            .map(|(_, count)| count)
            .unwrap_or_else(|| draft.with(|d| d.attachments.len()))
    });
    let empty =
        computed(move || draft.with(|d| d.text.trim().is_empty()) && attachment_count.get() == 0);
    let submit = move || {
        if read_only.get_untracked()
            || submitting.get_untracked().is_some()
            || attaching.get_untracked().is_some()
            || stop_pending.get_untracked()
            || empty.get_untracked()
        {
            return;
        }
        batch(|| {
            editing.set(None);
            removing.set(None);
            dispatch_preview(
                submitting,
                (),
                Action::Session(session.get(), Command::Submit(pane)),
            );
        });
    };
    let completion_popup = completion::popup(draft, locale, selected, accept);

    let attachments_strip = dynamic(move || {
        let count = attachment_count.get();
        if count == 0 {
            return None;
        }
        let locale = locale.get();
        let id = session.get();
        let mut row = view().flex_row().flex_wrap().items_center().gap(px(6.));
        for i in 0..count {
            let sid = id.clone();
            row = row.child(
                button()
                    .variant(ButtonVariant::Secondary)
                    .size(Size::Xs)
                    .icon_end(Some(IconName::X))
                    .disabled(move || read_only.get() || attaching.get().is_some())
                    .on_press(move |_: &_| {
                        dispatch_preview(
                            removing,
                            count - 1,
                            Action::Session(sid.clone(), Command::RemoveImage(pane, i)),
                        )
                    })
                    .child(text(locale.image_chip(i + 1))),
            );
        }
        Some(row)
    });

    let focused = signal(false);
    let composing = signal(false);
    let suggestions = computed(move || {
        draft.with(|d| match &d.completion {
            Some(menu) => Some(menu.items.len()),
            None if pane == Pane::Main && d.text.is_empty() => {
                Some(usize::from(d.prediction.is_some()))
            }
            None => None,
        })
    });
    effect(move || {
        if !focused.get() || composing.get() {
            return;
        }
        let Some(count) = suggestions.get() else {
            return;
        };
        let options = KeyOptions {
            when: When::Always,
            for_focus: true,
            ..Default::default()
        };
        on_key_with("escape", options, move |_| dismiss());
        if count > 0 {
            on_key_with("tab", options, move |_| {
                accept(selected.get_untracked().min(count - 1))
            });
        }
        if count > 1 {
            let arrows = KeyOptions {
                repeat: true,
                ..options
            };
            on_key_with("up", arrows, move |_| {
                selected.update(|i| *i = (*i + count - 1) % count);
            });
            on_key_with("down", arrows, move |_| {
                selected.update(|i| *i = (*i + 1) % count);
            });
        }
    });
    let field = component_ref::<nsh_ui::Textarea>();
    if pane == Pane::Btw {
        let open_seq =
            computed(move || state.with(|st| st.session(&session.get()).map(|s| s.btw_open_seq)));
        let last_open = stored(open_seq.get_untracked());
        effect(move || {
            let seq = open_seq.get();
            if last_open.replace(seq) != seq
                && seq.is_some()
                && let Some(editor) = field.api::<nsh_ui::TextareaApi>()
            {
                editor.focus();
            }
        });
    }
    let editor = textarea()
        .component_ref(&field)
        .variant(InputVariant::Unstyled)
        .auto_focus(pane == Pane::Btw || state.with_untracked(|s| s.is_draft(&session.get())))
        .placeholder(move || Some(placeholder_text.get()))
        .submit_behavior(SubmitBehavior::Submit)
        .disabled(move || read_only.get())
        .value(move || Some(draft.with(|d| SharedString::from(d.text.clone()))))
        .min_h(px(44.))
        .max_h(px(180.))
        .on_focus(move || focused.set(true))
        .on_blur(move || {
            focused.set(false);
            composing.set(false);
        })
        .on_composition_change(move |ev: &nsh_ui::TextareaEvent| {
            if let nsh_ui::TextareaEvent::CompositionChange {
                composing: active, ..
            } = ev
            {
                composing.set(*active);
            }
        })
        .on_selection_change(move |ev: &nsh_ui::TextareaEvent| {
            if let nsh_ui::TextareaEvent::SelectionChange { start, end } = ev {
                caret_utf16.set(Some(*end));
                if draft.with_untracked(|d| selection_invalidates_completion(d, *start, *end)) {
                    dismiss();
                }
            }
        })
        .on_change(move |value: &String| {
            let id = session.get();
            let st = state.get_untracked();
            let skills = st.session(&id).map_or(&[][..], |s| s.skills.as_slice());
            let (local, cursor) = draft.with_untracked(|previous| {
                preview_edit(previous, value, caret_utf16.get_untracked(), pane, skills)
            });
            caret_utf16.set(Some(value[..cursor].encode_utf16().count() as u32));
            selected.set(0);
            dispatch_preview(
                editing,
                local,
                Action::Session(
                    id,
                    Command::Edit {
                        pane,
                        text: value.clone(),
                        cursor,
                    },
                ),
            );
        })
        .on_paste(move |ev: &InputPasteEvent| {
            if ev.text.is_empty() {
                dispatch_preview(
                    attaching,
                    (),
                    Action::Session(session.get(), Command::Paste(pane)),
                );
            }
        })
        .on_submit(move |_: &String| {
            if read_only.get_untracked() || composing.get_untracked() {
                return;
            }
            let current = draft.get_untracked();
            if let Some(index) = completion::accept_on_enter(&current, selected.get_untracked()) {
                accept(index);
                return;
            }
            let can_submit = state.with_untracked(|st| {
                st.session(&session.get())
                    .is_some_and(|s| can_submit(s, pane, &current.text))
            });
            if can_submit {
                submit();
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
        let attach = move || {
            let sid = session.get();
            pick_images(str_tbl.images_filter, move |paths| {
                for path in paths {
                    dispatch_preview(
                        attaching,
                        (),
                        Action::Session(sid.clone(), Command::Attach(pane, path)),
                    );
                }
            });
        };

        let plus_control: AnyElement = if show_interrupt {
            let trigger = button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .icon_only(true)
                .icon(Some(IconName::Plus))
                .accessibility_label(str_tbl.session_actions)
                .loading(move || attaching.get().is_some())
                .disabled(is_ro);

            dropdown_menu()
                .placement(Placement::Top)
                .align(Align::Start)
                .trigger(trigger)
                .child(
                    dropdown_menu_item()
                        .icon(Some(IconName::Upload))
                        .disabled(is_ro)
                        .on_select(attach)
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
            button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .icon_only(true)
                .icon(Some(IconName::Plus))
                .accessibility_label(str_tbl.attach_image)
                .loading(move || attaching.get().is_some())
                .tooltip(
                    tooltip()
                        .delay(Some(250.0))
                        .child(text(str_tbl.attach_image)),
                )
                .disabled(is_ro)
                .on_press(move |_: &_| attach())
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
        if submitting.get().is_some() {
            return Some(PrimaryAction::Submitting);
        }
        let st = state.get();
        let s = st.session(&session.get())?;
        let running = match pane {
            Pane::Main => s.running(),
            Pane::Btw => {
                let chat = &s.drawer.as_ref()?.chat;
                chat.turn.is_some()
                    || (s.starting && st.is_draft(&s.id) && !chat.transcript.0.is_empty())
            }
        };
        let disabled = read_only.get()
            || empty.get()
            || attaching.get().is_some()
            || stop_pending.get()
            || (pane == Pane::Main && s.starting);
        if pane == Pane::Main && s.compacting {
            return Some(if draft.with(|d| Slash::parse(&d.text).is_some()) {
                PrimaryAction::Send {
                    disabled,
                    steer: false,
                }
            } else {
                PrimaryAction::Compacting
            });
        }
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
            PrimaryAction::Submitting => button.accessibility_label(str_tbl.working).loading(true),
            PrimaryAction::Compacting => {
                button.accessibility_label(str_tbl.compacting).loading(true)
            }
            PrimaryAction::Stop => button
                .accessibility_label(str_tbl.stop)
                .loading(move || stop_pending.get())
                .on_press(move |_: &_| {
                    let command = match pane {
                        Pane::Main => Command::Interrupt,
                        Pane::Btw => Command::InterruptBtw,
                    };
                    dispatch_preview(stopping, (), Action::Session(action_sid.clone(), command))
                })
                .child(stop_icon(14.)),
            PrimaryAction::Send { disabled, steer } => button
                .accessibility_label(if steer { str_tbl.steer } else { str_tbl.send })
                .disabled(disabled)
                .on_press(move |_: &_| submit())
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
        .w_full()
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
        .child(view().flex_shrink_0().child(primary_button));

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
    let pending = preview(state);
    let selection = computed(move || {
        state.with(|st| {
            (
                st.locale,
                pending
                    .get()
                    .map_or(st.settings.permission_mode, |(_, mode)| mode),
            )
        })
    });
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
                            dispatch_preview(
                                pending,
                                next,
                                Action::GlobalSettings(SettingsAction::SetPermissionMode(next)),
                            );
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

#[cfg(test)]
mod tests;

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

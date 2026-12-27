use super::{conversation::block_len, format::*, motion, subagents, transcript, *};
use nsh_ui::{
    ButtonShape, InputVariant, textarea,
    theme::{
        semantic::{BORDER, BORDER_WIDTH, CARD, FOREGROUND, MUTED_FOREGROUND, PRIMARY},
        theme,
    },
};

pub(super) fn body(
    state: Snapshot,
    sid: String,
    agent_id: String,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
) -> AnyElement {
    let t = theme();
    let scroll_ref = element_ref();
    let pinned = signal(true);
    let copied: transcript::CopiedMessage = signal(None);
    let focused = signal(false);
    let draft_session = stored(sid.clone());
    let draft_agent = stored(agent_id.clone());

    let scroll_sid = sid.clone();
    let scroll_aid = agent_id.clone();
    let scroll_key = computed(move || {
        state.with(|st| {
            let agent = st.sessions.get(&scroll_sid)?.agents.get(&scroll_aid)?;
            let len = agent.transcript.0.len();
            let tail = agent.transcript.0.last().map_or(0, |b| block_len(b));
            Some((len, tail))
        })
    });
    effect(move || {
        if scroll_key.get().is_some() && pinned.get_untracked() {
            scroll_ref.scroll_to_end(false);
        }
    });

    let header_sid = sid.clone();
    let header_aid = agent_id.clone();
    let msg_sid = sid.clone();
    let msg_aid = agent_id.clone();
    let read_only = computed({
        let sid = sid.clone();
        move || {
            state.with(|st| {
                st.sessions
                    .get(&sid)
                    .is_some_and(|s| s.read_only_reason.is_some())
            })
        }
    });
    let placeholder_text = computed({
        let sid = sid.clone();
        let aid = agent_id.clone();
        move || {
            state.with(|st| {
                let name = st
                    .sessions
                    .get(&sid)
                    .and_then(|s| s.agents.get(&aid))
                    .map(|a| a.name.as_str())
                    .unwrap_or(aid.as_str());
                SharedString::from(st.locale.message_agent_placeholder(name))
            })
        }
    });
    let draft_value = computed(move || {
        state.with(|st| {
            st.sessions
                .get(&draft_session.get())
                .and_then(|session| session.agent_drafts.get(&draft_agent.get()))
                .cloned()
                .unwrap_or_default()
        })
    });

    let submit_message = move || {
        if !read_only.get_untracked() {
            dispatch(Action::Session(
                draft_session.get(),
                Command::SubmitAgentDraft(draft_agent.get()),
            ));
        }
    };

    let editor = textarea()
        .variant(InputVariant::Unstyled)
        .placeholder(move || Some(placeholder_text.get()))
        .submit_behavior(SubmitBehavior::Submit)
        .disabled(move || read_only.get())
        .value(move || Some(SharedString::from(draft_value.get())))
        .min_h(px(36.))
        .max_h(px(140.))
        .on_focus(move || focused.set(true))
        .on_blur(move || focused.set(false))
        .on_change(move |value: &String| {
            dispatch(Action::Session(
                draft_session.get(),
                Command::EditAgentDraft(draft_agent.get(), value.clone()),
            ));
        })
        .on_submit(move |_: &String| submit_message());

    let submit_on_press = submit_message;
    let send_label = computed(move || state.with(|st| st.strings().send));
    let send_disabled = computed(move || read_only.get() || draft_value.get().trim().is_empty());

    motion::enter_fade(
        view()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex_col()
            .child(dynamic(move || {
                let st = state.get();
                let s = st.sessions.get(&header_sid)?;
                let agent = s.agents.get(&header_aid)?;
                let str_tbl = st.strings();
                let indicator = subagents::agent_indicator(Some(agent));
                let meta = agent
                    .live
                    .as_ref()
                    .map(|live| subagent_meta(live, st.locale))
                    .unwrap_or_else(|| str_tbl.status_idle.to_owned());
                Some(
                    view()
                        .w_full()
                        .px(px(16.))
                        .py(px(8.))
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .border_b(px(1.))
                        .border_b_color(move || t.color(BORDER).opacity(0.6))
                        .child(indicator)
                        .child(text(agent.name.clone()).text_size(px(14.)).truncate())
                        .child(
                            text(meta)
                                .text_size(px(12.))
                                .text_color(move || t.color(MUTED_FOREGROUND))
                                .truncate(),
                        ),
                )
            }))
            .child(
                view()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .flex_col()
                    .child(
                        platform_scroll()
                            .flex_1()
                            .min_h(px(0.))
                            .scrollbar(true)
                            .element_ref(&scroll_ref)
                            .on_scroll(move |e: &ScrollEvent| {
                                let remaining =
                                    e.content_size.height.0 - e.size.height.0 - e.offset.y.0;
                                let at_bottom = remaining <= 40.0;
                                if pinned.get_untracked() != at_bottom {
                                    pinned.set(at_bottom);
                                }
                            })
                            .child(dynamic(move || {
                                let st = state.get();
                                let s = st.sessions.get(&msg_sid)?;
                                let agent = s.agents.get(&msg_aid)?;
                                let scope = format!("{msg_sid}:tab:{msg_aid}");
                                Some(
                                    view()
                                        .flex_col()
                                        .w_full()
                                        .p(px(16.))
                                        .gap(px(12.))
                                        .selectable(true)
                                        .selection_color(move || {
                                            resolve_color(t.color(FOREGROUND).opacity(0.16))
                                        })
                                        .child(transcript::messages(
                                            &agent.transcript,
                                            &scope,
                                            st.locale,
                                            thinking,
                                            expanded_tools,
                                            transcript::TranscriptOptions {
                                                copied,
                                                streaming: agent.live.as_ref().is_some_and(|l| {
                                                    matches!(
                                                        l.status,
                                                        jarvix_transport::subagent::SubagentStatus::Running
                                                            | jarvix_transport::subagent::SubagentStatus::Waiting
                                                    )
                                                }),
                                                fork_session: None,
                                                fork_disabled: true,
                                                fork_indices: BTreeMap::new(),
                                            },
                                        )),
                                )
                            })),
                    )
                    .child(scroll_to_bottom_button(pinned, scroll_ref, state)),
            )
            .child(
                view()
                    .px(px(14.))
                    .pb(px(14.))
                    .pt(px(8.))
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
                            .px(px(12.))
                            .pt(px(10.))
                            .pb(px(8.))
                            .gap(px(8.))
                            .child(editor)
                            .child(
                                view().flex_row().justify_end().child(
                                    button()
                                        .variant(ButtonVariant::Default)
                                        .shape(ButtonShape::Round)
                                        .size(Size::Xs)
                                        .icon_only(true)
                                        .accessibility_label(move || {
                                            Some(SharedString::from(send_label.get()))
                                        })
                                        .disabled(move || send_disabled.get())
                                        .on_press(move |_: &_| submit_on_press())
                                        .child(arrow_up_icon(14.)),
                                ),
                            ),
                    )),
            ),
        140.0,
    )
    .into_element()
}

use super::{format::*, motion, subagents, transcript, *};
use nsh_ui::{
    ButtonShape, InputVariant, textarea,
    theme::{
        semantic::{BORDER, BORDER_WIDTH, CARD, MUTED_FOREGROUND, PRIMARY},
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
    let copied = signal(None);
    let focused = signal(false);
    let draft_session = stored(sid.clone());
    let draft_agent = stored(agent_id.clone());

    let header_sid = sid.clone();
    let header_aid = agent_id.clone();
    let header = computed(move || {
        state.with(|st| {
            let agent = st.sessions.get(&header_sid)?.agents.get(&header_aid)?;
            let status = agent.live.as_ref().map(|live| live.status);
            let meta = agent
                .live
                .as_ref()
                .map(|live| subagent_meta(live, st.locale))
                .unwrap_or_else(|| st.strings().status_idle.to_owned());
            Some((agent.name.clone(), status, meta))
        })
    });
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
    let editing: Preview<String> = preview(state);
    let draft_value = computed(move || {
        if let Some((_, text)) = editing.get() {
            return text;
        }
        state.with(|st| {
            st.sessions
                .get(&draft_session.get())
                .and_then(|session| session.agent_drafts.get(&draft_agent.get()))
                .cloned()
                .unwrap_or_default()
        })
    });

    let submit_message = move || {
        if !read_only.get_untracked() && draft_value.with_untracked(|text| !text.trim().is_empty())
        {
            dispatch_preview(
                editing,
                String::new(),
                Action::Session(
                    draft_session.get(),
                    Command::SubmitAgentDraft(draft_agent.get()),
                ),
            );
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
            dispatch_preview(
                editing,
                value.clone(),
                Action::Session(
                    draft_session.get(),
                    Command::EditAgentDraft(draft_agent.get(), value.clone()),
                ),
            );
        })
        .on_submit(move |_: &String| submit_message());

    let submit_on_press = submit_message;
    let send_label = computed(move || state.with(|st| st.strings().send));
    let send_disabled =
        computed(move || read_only.get() || draft_value.with(|s| s.trim().is_empty()));

    motion::enter_fade(
        view()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex_col()
            .child(dynamic(move || {
                let (name, status, meta) = header.get()?;
                let indicator = subagents::agent_indicator(status);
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
                        .child(text(name).text_size(px(14.)).truncate())
                        .child(
                            text(meta)
                                .text_size(px(12.))
                                .text_color(move || t.color(MUTED_FOREGROUND))
                                .truncate(),
                        ),
                )
            }))
            .child(transcript::messages(
                state,
                sid,
                transcript::Source::Tab(agent_id),
                thinking,
                expanded_tools,
                copied,
                None,
            ))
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

use super::{composer, conversation::block_len, format::*, motion, transcript, *};
use nsh_ui::{
    AlertVariant, IconName, alert, alert_title, spinner,
    theme::{
        semantic::{BORDER, FOREGROUND, MUTED_FOREGROUND},
        theme,
    },
};

pub(super) fn body(
    state: Snapshot,
    id: String,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
) -> AnyElement {
    let t = theme();
    let scroll_ref = element_ref();
    let pinned = signal(true);
    let copied: transcript::CopiedMessage = signal(None);
    let scroll_sid = id.clone();
    let scroll_key = computed(move || {
        state.with(|st| {
            let drawer = st.sessions.get(&scroll_sid)?.drawer.as_ref()?;
            let len = drawer.chat.transcript.0.len();
            let tail = drawer.chat.transcript.0.last().map_or(0, |b| block_len(b));
            Some((drawer.id, len, tail))
        })
    });
    effect(move || {
        if scroll_key.get().is_some() && pinned.get_untracked() {
            scroll_ref.scroll_to_end(false);
        }
    });

    let meta_sid = id.clone();
    let msg_sid = id.clone();
    motion::enter_fade(
        view()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex_col()
            .child(dynamic(move || {
                let st = state.get();
                let drawer = st.sessions.get(&meta_sid)?.drawer.as_ref()?;
                let running = drawer.chat.turn.is_some();
                let model = truncate_line(&drawer.model, 36);
                (!model.is_empty() || running).then(|| {
                    view()
                        .w_full()
                        .px(px(16.))
                        .py(px(6.))
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .border_b(px(1.))
                        .border_b_color(move || t.color(BORDER).opacity(0.6))
                        .when(running, |v| v.child(spinner().size(Some(Size::Xs))))
                        .child(
                            text(model)
                                .text_size(px(12.))
                                .text_color(move || t.color(MUTED_FOREGROUND))
                                .truncate(),
                        )
                })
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
                                let drawer = s.drawer.as_ref()?;
                                let scope = format!("{msg_sid}:btw:{}", drawer.id);
                                let mut content = view()
                                    .flex_col()
                                    .w_full()
                                    .p(px(16.))
                                    .gap(px(12.))
                                    .selectable(true)
                                    .selection_color(move || {
                                        resolve_color(t.color(FOREGROUND).opacity(0.16))
                                    })
                                    .child(transcript::messages(
                                        &drawer.chat.transcript,
                                        &scope,
                                        st.locale,
                                        thinking,
                                        expanded_tools,
                                        transcript::TranscriptOptions {
                                            copied,
                                            streaming: drawer.chat.turn.is_some(),
                                            fork_session: None,
                                            fork_disabled: true,
                                            fork_indices: BTreeMap::new(),
                                        },
                                    ));
                                if let Some(retry) = &drawer.chat.retry {
                                    content = content.child(
                                        alert()
                                            .variant(AlertVariant::Info)
                                            .icon(Some(IconName::Info))
                                            .child(alert_title().child(text(retry.clone()))),
                                    );
                                }
                                Some(content)
                            })),
                    )
                    .child(scroll_to_bottom_button(pinned, scroll_ref, state)),
            )
            .child(
                view()
                    .px(px(14.))
                    .pb(px(14.))
                    .pt(px(8.))
                    .child(composer::pane(state, id, Pane::Btw)),
            ),
        140.0,
    )
    .into_element()
}

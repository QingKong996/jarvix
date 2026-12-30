use super::{composer, format::*, motion, transcript, *};
use nsh_ui::{
    spinner,
    theme::{
        semantic::{BORDER, MUTED_FOREGROUND},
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
    let copied = signal(None);
    let drawer_id = computed({
        let id = id.clone();
        move || state.with(|st| Some(st.session(&id)?.drawer.as_ref()?.id))
    });
    let meta_sid = id.clone();
    let meta = computed(move || {
        state.with(|st| {
            let drawer = st.session(&meta_sid)?.drawer.as_ref()?;
            Some((truncate_line(&drawer.model, 36), drawer.chat.turn.is_some()))
        })
    });
    let msg_sid = id.clone();
    motion::enter_fade(
        view()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .flex_col()
            .child(dynamic(move || {
                let (model, running) = meta.get()?;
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
            .child(dynamic(move || {
                Some(transcript::messages(
                    state,
                    msg_sid.clone(),
                    transcript::Source::Drawer(drawer_id.get()?),
                    thinking,
                    expanded_tools,
                    copied,
                    None,
                ))
            }))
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

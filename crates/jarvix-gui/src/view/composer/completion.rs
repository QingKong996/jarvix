use super::*;
use nsh_core::{RevealOptions, ScrollAlignment};
use nsh_ui::{
    scroll_area,
    theme::semantic::{ACCENT_FOREGROUND, POPOVER, POPOVER_FOREGROUND, RADIUS_MD},
};

pub(super) fn accept_on_enter(draft: &Composer, selected: usize) -> Option<usize> {
    let menu = draft.completion.as_ref()?;
    if let [only] = menu.items.as_slice()
        && draft.text.get(menu.range.clone()) == Some(only.as_str())
    {
        return None;
    }
    Some(selected.min(menu.items.len().checked_sub(1)?))
}

pub(super) fn popup(
    draft: Memo<Composer>,
    locale: Memo<Locale>,
    selected: Signal<usize>,
    accept: impl Fn(usize) + Copy + 'static,
) -> AnyElement {
    let t = theme();
    let completion = computed(move || draft.with(|d| d.completion.clone()));
    dynamic(move || {
        let menu = completion.get()?;
        if menu.prefix == '@' && menu.items.is_empty() {
            let label = if menu.searching {
                SharedString::from(locale.get().strings().loading)
            } else {
                nsh_ui::labels::text(UiLabel::NoItems)
            };
            return Some(
                view()
                    .flex_row()
                    .items_center()
                    .px(px(8.))
                    .gap(px(6.))
                    .when(menu.searching, |v| v.child(spinner().size(Some(Size::Xs))))
                    .child(
                        text(label)
                            .text_size(px(12.))
                            .text_color(move || t.color(MUTED_FOREGROUND)),
                    ),
            );
        }
        if menu.items.is_empty() {
            return None;
        }
        let count = menu.items.len();
        let targets = (0..count).map(|_| element_ref()).collect::<Vec<_>>();
        let mut list = view().flex_col().w_full().p(px(4.)).gap(px(2.));

        for (i, item) in menu.items.into_iter().enumerate() {
            let highlighted = computed(move || i == selected.get().min(count - 1));
            list = list.child(motion::color_transition(
                view()
                    .element_ref(&targets[i])
                    .flex_row()
                    .items_center()
                    .px(px(8.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .style_when(
                        move || highlighted.get(),
                        |v| {
                            v.bg(move || t.color(ACCENT))
                                .text_color(move || t.color(ACCENT_FOREGROUND))
                        },
                    )
                    .hover(move |s| {
                        s.bg(move || {
                            t.color(ACCENT)
                                .opacity(if highlighted.get() { 1.0 } else { 0.75 })
                        })
                    })
                    .on_press(move || accept(i))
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
        effect(move || {
            let target = targets[selected.get().min(count - 1)];
            target.reveal(
                RevealOptions::default()
                    .vertical(ScrollAlignment::Nearest)
                    .animated(false),
            );
        });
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
    })
    .into_element()
}

mod parser;
#[cfg(test)]
mod tests;
use super::{MONO_FONT, dispatch, platform_scroll};
use crate::{
    hub::Action,
    state::{Block, Locale},
};
use nsh_core::prelude::*;
use nsh_ui::{
    ButtonVariant, IconName, Size, button,
    components::table::{TABLE_CELL_PADDING_X, TABLE_CELL_PADDING_Y},
    icon, separator, table, table_body, table_head, table_header, table_row,
    theme::{
        semantic::{
            BORDER, BORDER_WIDTH, CARD, FOREGROUND, MUTED, MUTED_FOREGROUND, RADIUS_MD, SUCCESS,
        },
        theme,
    },
};
use parser::*;
use std::{sync::Arc, time::Duration};

const INLINE_ROWS: usize = 32;

pub(super) fn render_tail(
    source: impl Fn() -> Option<Arc<Block>> + 'static,
    locale: Memo<Locale>,
) -> AnyElement {
    let blocks = computed(move || {
        let Some(block) = source() else {
            return Vec::new();
        };
        let Block::Markdown(src) = block.as_ref() else {
            return Vec::new();
        };
        let mut blocks = parse_blocks(src);
        if blocks.is_empty() {
            blocks.push(MdBlock::Paragraph(src.clone()));
        }
        blocks
    });
    let count = computed(move || blocks.with(Vec::len));
    let render = move |index: usize| blocks.with(|items| items.get(index).cloned());
    let cell = move |item: Memo<Option<MdBlock>>| {
        dynamic(move || {
            item.get()
                .map(|block| render_block(block, false, locale.get()))
        })
    };
    when(
        move || count.get() > INLINE_ROWS,
        move || {
            list(
                move || count.get(),
                move |at| cell(computed(move || render(at.index()))),
            )
            .viewport(ListViewport::Parent)
            .w_full()
            .estimated_item_size(px(48.))
            .row_gap(px(8.))
        },
    )
    .otherwise(move || {
        view().flex_col().gap(px(8.)).w_full().child(each(
            move || (0..count.get()).collect::<Vec<_>>(),
            |i| *i,
            move |i, _| cell(computed(move || render(i.get()))),
        ))
    })
    .into_element()
}

pub(super) fn render_markdown(src: &str, locale: Locale) -> AnyElement {
    let blocks = parse_blocks(src);
    if blocks.is_empty() {
        return text(src.to_owned())
            .text_size(px(15.))
            .line_height(px(24.))
            .selectable(true)
            .into_element();
    }
    render_blocks(blocks, false, locale)
}

fn rows<T: Clone + 'static>(
    items: Vec<T>,
    height: f32,
    gap: f32,
    render: impl Fn(usize, T) -> AnyElement + 'static,
) -> AnyElement {
    let count = items.len();
    if count <= INLINE_ROWS {
        let mut col = view().flex_col().gap(px(gap)).w_full();
        for (i, item) in items.into_iter().enumerate() {
            col = col.child(render(i, item));
        }
        return col.into_element();
    }

    let render = stored(move |i: usize| render(i, items[i].clone()));
    list(count, move |at| {
        dynamic(move || render.with(|render| render(at.index())))
    })
    .viewport(ListViewport::Parent)
    .w_full()
    .estimated_item_size(px(height))
    .row_gap(px(gap))
    .into_element()
}

fn render_blocks(blocks: Vec<MdBlock>, muted: bool, locale: Locale) -> AnyElement {
    rows(blocks, 48., 8., move |_, block| {
        render_block(block, muted, locale)
    })
}

fn code_body(code: SharedString) -> AnyElement {
    const CHUNK_LINES: usize = 8;
    const LINE_HEIGHT: f32 = 19.;
    let t = theme();
    let render = move |chunk: SharedString| {
        text(chunk)
            .font_family(MONO_FONT)
            .text_size(px(13.))
            .line_height(px(LINE_HEIGHT))
            .text_color(move || t.color(FOREGROUND))
            .selectable(true)
    };
    let mut ends: Vec<_> = code
        .match_indices('\n')
        .skip(CHUNK_LINES - 1)
        .step_by(CHUNK_LINES)
        .map(|(end, _)| end)
        .collect();
    if ends.len() < 8 {
        return render(code).into_element();
    }
    ends.push(code.len());
    let count = ends.len();
    let chunk = stored(move |index: usize| {
        let start = if index == 0 { 0 } else { ends[index - 1] + 1 };
        let body = &code[start..ends[index]];
        let lines = body.matches('\n').count() + 1;
        render(body.to_owned().into()).min_h(px(lines as f32 * LINE_HEIGHT))
    });
    list(count, move |at| {
        dynamic(move || chunk.with(|chunk| chunk(at.index())))
    })
    .viewport(ListViewport::Parent)
    .w_full()
    .estimated_item_size(px(CHUNK_LINES as f32 * LINE_HEIGHT))
    .into_element()
}

fn render_block(block: MdBlock, muted: bool, locale: Locale) -> AnyElement {
    let t = theme();
    let str_tbl = locale.strings();
    match block {
        MdBlock::Heading { level, text: body } => {
            let (size, lh) = match level {
                1 => (20., 29.),
                2 => (18., 27.),
                3 => (16., 25.),
                _ => (15., 24.),
            };
            render_inline_text(body, px(size), px(lh), true, muted).into_element()
        }
        MdBlock::Paragraph(body) => {
            render_inline_text(body, px(15.), px(24.), false, muted).into_element()
        }
        MdBlock::Rule => separator().into_element(),
        MdBlock::CodeBlock { lang, code } => {
            let copied = signal(false);
            let copy_gen = signal(0u64);
            let code = SharedString::from(code);
            let code_for_copy = code.clone();
            let header_left: AnyElement = match lang {
                Some(lang) => text(lang)
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .selectable(false)
                    .into_element(),
                None => view().into_element(),
            };
            let copy_btn = button()
                .variant(ButtonVariant::Ghost)
                .size(Size::Xs)
                .accessibility_label(move || {
                    Some(SharedString::from(if copied.get() {
                        str_tbl.copied
                    } else {
                        str_tbl.copy
                    }))
                })
                .on_press(move |_: &_| {
                    dispatch(Action::CopyText(code_for_copy.to_string()));
                    copied.set(true);
                    let next = copy_gen.get_untracked().wrapping_add(1);
                    copy_gen.set(next);
                    drop(set_timeout(Duration::from_millis(1500), move || {
                        if copy_gen.try_get() == Some(next) {
                            copied.try_set(false);
                        }
                    }));
                })
                .child(dynamic(move || {
                    if copied.get() {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                icon()
                                    .name(IconName::Check)
                                    .size(Some(Size::Xs))
                                    .text_color(move || t.color(SUCCESS)),
                            )
                            .child(
                                text(str_tbl.copied)
                                    .text_size(px(12.))
                                    .text_color(move || t.color(SUCCESS)),
                            )
                            .into_element()
                    } else {
                        icon()
                            .name(IconName::Copy)
                            .size(Some(Size::Xs))
                            .text_color(move || t.color(MUTED_FOREGROUND))
                            .into_element()
                    }
                }));

            view()
                .flex_col()
                .w_full()
                .rounded(move || t.length(RADIUS_MD))
                .border(move || t.length(BORDER_WIDTH))
                .border_color(move || t.color(BORDER))
                .bg(move || t.color(MUTED))
                .overflow_hidden()
                .child(
                    view()
                        .px(px(12.))
                        .py(px(4.))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .border_b(move || t.length(BORDER_WIDTH))
                        .border_b_color(move || t.color(BORDER))
                        .selectable(false)
                        .child(header_left)
                        .child(copy_btn),
                )
                .child(view().px(px(12.)).py(px(10.)).child(code_body(code)))
                .into_element()
        }
        MdBlock::Table { headers, rows } => render_table(headers, rows, muted),
        MdBlock::Quote(inner) => view()
            .flex_col()
            .pl(px(12.))
            .border_l(px(2.))
            .border_l_color(move || t.color(BORDER))
            .child(render_blocks(inner, true, locale))
            .into_element(),
        MdBlock::List { ordered, items } => rows(items, 24., 4., move |idx, item| {
            let marker = if ordered {
                SharedString::from(format!("{}.", idx + 1))
            } else {
                SharedString::from("•")
            };
            view()
                .flex_row()
                .items_start()
                .pl(px(4.))
                .gap(px(8.))
                .child(
                    text(marker)
                        .text_size(px(14.))
                        .line_height(px(24.))
                        .text_color(move || t.color(MUTED_FOREGROUND))
                        .selectable(false),
                )
                .child(
                    render_inline_text(item, px(15.), px(24.), false, muted)
                        .flex_1()
                        .min_w(px(0.)),
                )
                .into_element()
        }),
    }
}

fn render_table(headers: Vec<String>, body: Vec<Vec<String>>, muted: bool) -> AnyElement {
    let t = theme();
    let min_width = (headers.len() as f32) * 110.0;
    let mut head_row = table_row();
    for cell in headers {
        head_row = head_row.child(
            table_head()
                .label_class(Some(SharedString::from("whitespace-normal")))
                .child(render_inline_text(cell, px(13.), px(20.), false, muted)),
        );
    }

    let body = table_body().child(rows(body, 30., 0., move |_, cells| {
        let mut tr = table_row();
        for cell in cells {
            tr = tr.child(
                render_inline_text(cell, px(13.), px(20.), false, muted)
                    .role(AccessibilityRole::Cell)
                    .flex_1()
                    .min_w(px(0.))
                    .self_center()
                    .px(move || t.length(TABLE_CELL_PADDING_X))
                    .py(move || t.length(TABLE_CELL_PADDING_Y)),
            );
        }
        tr.into_element()
    }));

    view()
        .w_full()
        .rounded(move || t.length(RADIUS_MD))
        .border(move || t.length(BORDER_WIDTH))
        .border_color(move || t.color(BORDER))
        .bg(move || t.color(CARD))
        .overflow_hidden()
        .child(
            platform_scroll()
                .w_full()
                .horizontal()
                .scrollbar(true)
                .child(
                    view().w_full().min_w(px(min_width)).child(
                        table()
                            .size(Size::Sm)
                            .child(table_header().bg(move || t.color(MUTED)).child(head_row))
                            .child(body),
                    ),
                ),
        )
        .into_element()
}

fn render_inline_text(src: String, size: Points, lh: Points, bold: bool, muted: bool) -> Text {
    let t = theme();
    let (prefix, spans) = match src.find(['`', '*', '_', '~', '[']) {
        Some(start) => (src[..start].to_owned(), parse_inlines(&src[start..])),
        None => (src, Vec::new()),
    };
    let mut root = text(prefix)
        .text_size(size)
        .line_height(lh)
        .text_color(move || {
            if muted {
                t.color(MUTED_FOREGROUND)
            } else {
                t.color(FOREGROUND)
            }
        })
        .selectable(true);
    if bold {
        root = root.font_weight(FontWeight(600));
    }
    for span in spans {
        root = match span {
            MdSpan::Text(s) => root.child(s),
            MdSpan::Code(s) => root.child(
                text(s)
                    .font_family(MONO_FONT)
                    .text_size(px(f32::from(size) - 1.0))
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .bg(move || t.color(MUTED))
                    .text_color(move || {
                        if muted {
                            t.color(MUTED_FOREGROUND)
                        } else {
                            t.color(FOREGROUND)
                        }
                    }),
            ),
            MdSpan::Bold(s) => root.child(text(s).font_weight(FontWeight(600))),
            MdSpan::Italic(s) => root.child(text(s).italic()),
            MdSpan::Strike(s) => root.child(text(s).line_through()),
            MdSpan::Link { label, url } => {
                if is_safe_web_url(&url) {
                    let href = url.trim().to_owned();
                    root.child(
                        text(label)
                            .underline()
                            .cursor_pointer()
                            .role(AccessibilityRole::Link)
                            .on_press(move || {
                                drop(open_url(href.clone()));
                            }),
                    )
                } else {
                    root.child(text(label))
                }
            }
        };
    }
    root
}

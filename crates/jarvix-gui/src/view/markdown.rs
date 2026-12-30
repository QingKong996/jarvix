mod parser;
#[cfg(test)]
mod tests;
use super::{
    CHAT_FONT_SIZE, CHAT_LINE_HEIGHT, INLINE_ROWS, MONO_FONT, Shared, dispatch_with_feedback,
    platform_scroll, scroll_rows,
};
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
        Theme,
        semantic::{
            BORDER, BORDER_WIDTH, CARD, FOREGROUND, MUTED, MUTED_FOREGROUND, RADIUS_MD, SUCCESS,
        },
        theme,
    },
};
use parser::*;
use std::{sync::Arc, time::Duration};

#[derive(Default)]
struct StreamingMarkdown {
    source: Option<Shared<Block>>,
    stable: Boundary,
    blocks: Vec<MdBlock>,
}

impl StreamingMarkdown {
    fn read(&mut self, next: Option<Shared<Block>>) -> &[MdBlock] {
        if self.source == next {
            return &self.blocks;
        }
        let previous = std::mem::replace(&mut self.source, next);
        let Some(Block::Markdown(src)) = self.source.as_ref().map(|s| s.0.as_ref()) else {
            self.stable = Boundary::default();
            self.blocks.clear();
            return &[];
        };
        if let Some(Shared(old)) = previous
            && let Block::Markdown(old) = old.as_ref()
            && !src.starts_with(&old[..self.stable.bytes])
        {
            self.stable = Boundary::default();
        }
        parse_into(src, 0, &mut self.blocks, &mut self.stable);
        if self.blocks.is_empty() {
            self.blocks.push(MdBlock::Paragraph(src.clone()));
        }
        &self.blocks
    }
}

#[derive(Clone, PartialEq)]
enum TailBlock {
    Code(Option<String>),
    Table(Vec<String>),
    List { digits: u32 },
    Other(MdBlock),
}

#[derive(Clone, Copy)]
struct Tail {
    source: Memo<Option<Shared<Block>>>,
    blocks: Stored<StreamingMarkdown>,
}

impl Tail {
    fn with<R>(self, read: impl FnOnce(&[MdBlock]) -> R) -> R {
        let source = self.source.get();
        self.blocks.with(|cache| read(cache.read(source)))
    }

    fn block(self, index: usize) -> Option<TailBlock> {
        self.with(|blocks| {
            Some(match blocks.get(index)? {
                MdBlock::CodeBlock { lang, .. } => TailBlock::Code(lang.clone()),
                MdBlock::Table { headers, .. } => TailBlock::Table(headers.clone()),
                MdBlock::List(items) => TailBlock::List {
                    digits: items.last()?.marker_digits,
                },
                block => TailBlock::Other(block.clone()),
            })
        })
    }

    fn rows<T: Clone + PartialEq + 'static>(
        self,
        index: usize,
        height: f32,
        gap: f32,
        rows: fn(&MdBlock) -> &[T],
        render: impl Fn(usize, T) -> AnyElement + Copy + 'static,
    ) -> AnyElement {
        let count = computed(move || {
            self.with(|blocks| blocks.get(index).map_or(0, |block| rows(block).len()))
        });
        streaming_rows(
            count,
            height,
            gap,
            move |row| self.with(|blocks| rows(blocks.get(index)?).get(row).cloned()),
            render,
        )
    }
}

pub(super) fn render_tail(
    source: impl Fn() -> Option<Arc<Block>> + 'static,
    locale: Memo<Locale>,
) -> AnyElement {
    let t = theme();
    let tail = Tail {
        source: computed(move || source().map(Shared)),
        blocks: stored(StreamingMarkdown::default()),
    };
    let count = computed(move || tail.with(|blocks| blocks.len()));
    streaming_rows(
        count,
        48.,
        8.,
        move |index| tail.block(index),
        move |index, block| match block {
            TailBlock::Code(lang) => {
                let code = computed(move || {
                    tail.with(|blocks| match blocks.get(index) {
                        Some(MdBlock::CodeBlock { code, .. }) => code.clone(),
                        _ => Arc::default(),
                    })
                });
                code_block(lang, code, locale.get())
            }
            TailBlock::Table(headers) => {
                let body = tail.rows(
                    index,
                    30.,
                    0.,
                    |block| match block {
                        MdBlock::Table { rows, .. } => rows,
                        _ => &[],
                    },
                    move |_, cells| render_table_row(t, cells, false),
                );
                render_table(t, headers, body, false)
            }
            TailBlock::List { digits } => tail.rows(
                index,
                CHAT_LINE_HEIGHT,
                4.,
                |block| match block {
                    MdBlock::List(items) => items,
                    _ => &[],
                },
                move |_, item| render_list_item(t, item, digits, false),
            ),
            TailBlock::Other(block) => render_block(block, false, locale.get()),
        },
    )
}

fn streaming_rows<T: Clone + PartialEq + 'static>(
    count: Memo<usize>,
    height: f32,
    gap: f32,
    get: impl Fn(usize) -> Option<T> + Copy + 'static,
    render: impl Fn(usize, T) -> AnyElement + Copy + 'static,
) -> AnyElement {
    let row = move |index| get(index).map(|item| (index, item));
    let cell = move |item: Memo<Option<(usize, T)>>| {
        dynamic(move || item.get().map(|(index, value)| render(index, value)))
    };
    when(
        move || count.get() > INLINE_ROWS,
        move || {
            list(
                move || count.get(),
                move |at| cell(computed(move || row(at.index()))),
            )
            .viewport(ListViewport::Parent)
            .w_full()
            .estimated_item_size(px(height))
            .row_gap(px(gap))
        },
    )
    .otherwise(move || {
        view().flex_col().gap(px(gap)).w_full().child(each(
            move || (0..count.get()).collect::<Vec<_>>(),
            |i| *i,
            move |i, _| cell(computed(move || row(i.get()))),
        ))
    })
    .into_element()
}

pub(super) fn render_markdown(src: &str, locale: Locale) -> AnyElement {
    let blocks = parse_blocks(src);
    if blocks.is_empty() {
        return text(src.to_owned())
            .text_size(px(CHAT_FONT_SIZE))
            .line_height(px(CHAT_LINE_HEIGHT))
            .selectable(true)
            .into_element();
    }
    render_blocks(blocks, false, locale)
}

fn render_blocks(blocks: Vec<MdBlock>, muted: bool, locale: Locale) -> AnyElement {
    scroll_rows(blocks, 48., 8., move |_, block| {
        render_block(block, muted, locale)
    })
}

fn code_body(code: Memo<Arc<str>>) -> AnyElement {
    const CHUNK_LINES: usize = 8;
    const LINE_HEIGHT: f32 = 19.;
    let t = theme();
    let render = move |chunk: Memo<Arc<str>>| {
        text(move || chunk.get())
            .font_family(MONO_FONT)
            .text_size(px(13.))
            .line_height(px(LINE_HEIGHT))
            .text_color(move || t.color(FOREGROUND))
            .selectable(true)
    };
    let ends = computed(move || {
        code.with(|code| {
            code.match_indices('\n')
                .skip(CHUNK_LINES - 1)
                .step_by(CHUNK_LINES)
                .map(|(end, _)| end)
                .chain([code.len()])
                .collect::<Vec<_>>()
        })
    });
    let count = computed(move || ends.with(Vec::len));
    when(
        move || count.get() > 8,
        move || {
            list(
                move || count.get(),
                move |at| {
                    let chunk = computed(move || {
                        let index = at.index();
                        ends.with(|ends| {
                            let Some(&end) = ends.get(index) else {
                                return Arc::default();
                            };
                            let start = if index == 0 { 0 } else { ends[index - 1] + 1 };
                            code.with(|code| Arc::<str>::from(&code[start..end]))
                        })
                    });
                    render(chunk).min_h(move || {
                        let lines = chunk.with(|text| text.matches('\n').count() + 1);
                        px(lines as f32 * LINE_HEIGHT)
                    })
                },
            )
            .viewport(ListViewport::Parent)
            .w_full()
            .estimated_item_size(px(CHUNK_LINES as f32 * LINE_HEIGHT))
        },
    )
    .otherwise(move || render(code))
    .into_element()
}

fn code_block(lang: Option<String>, code: Memo<Arc<str>>, locale: Locale) -> AnyElement {
    let t = theme();
    let str_tbl = locale.strings();
    let copied = signal(None::<Arc<str>>);
    let is_copied = computed(move || {
        copied.with(|previous| {
            previous
                .as_ref()
                .is_some_and(|previous| code.with(|current| Arc::ptr_eq(previous, current)))
        })
    });
    let copying = signal(false);
    let copy_gen = signal(0u64);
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
        .loading(move || copying.get())
        .accessibility_label(move || {
            Some(SharedString::from(if is_copied.get() {
                str_tbl.copied
            } else {
                str_tbl.copy
            }))
        })
        .on_press(move |_: &_| {
            let code_for_copy = code.get_untracked();
            dispatch_with_feedback(
                copying,
                Action::CopyText(code_for_copy.to_string()),
                move || {
                    copied.set(Some(code_for_copy));
                    let next = copy_gen.get_untracked().wrapping_add(1);
                    copy_gen.set(next);
                    drop(set_timeout(Duration::from_millis(1500), move || {
                        if copy_gen.try_get() == Some(next) {
                            copied.try_set(None);
                        }
                    }));
                },
            );
        })
        .child(dynamic(move || {
            if is_copied.get() {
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

fn render_block(block: MdBlock, muted: bool, locale: Locale) -> AnyElement {
    let t = theme();
    match block {
        MdBlock::Heading { level, text: body } => {
            let (size, lh) = match level {
                1 => (19., 28.),
                2 => (17., 26.),
                3 => (15., 24.),
                _ => (CHAT_FONT_SIZE, CHAT_LINE_HEIGHT),
            };
            render_inline_text(t, body, px(size), px(lh), true, muted).into_element()
        }
        MdBlock::Paragraph(body) => body_text(t, body, muted).into_element(),
        MdBlock::Rule => separator().into_element(),
        MdBlock::CodeBlock { lang, code } => {
            code_block(lang, computed(move || code.clone()), locale)
        }
        MdBlock::Table { headers, rows } => {
            let body = scroll_rows(rows, 30., 0., move |_, cells| {
                render_table_row(t, cells, muted)
            });
            render_table(t, headers, body, muted)
        }
        MdBlock::Quote(inner) => view()
            .flex_col()
            .pl(px(12.))
            .border_l(px(2.))
            .border_l_color(move || t.color(BORDER))
            .child(render_blocks(inner, true, locale))
            .into_element(),
        MdBlock::List(items) => {
            let digits = items.last().unwrap().marker_digits;
            scroll_rows(items, CHAT_LINE_HEIGHT, 4., move |_, item| {
                render_list_item(t, item, digits, muted)
            })
        }
    }
}

fn body_text(t: Theme, body: String, muted: bool) -> Text {
    render_inline_text(
        t,
        body,
        px(CHAT_FONT_SIZE),
        px(CHAT_LINE_HEIGHT),
        false,
        muted,
    )
}

fn render_list_item(t: Theme, item: ListItem, digits: u32, muted: bool) -> AnyElement {
    let marker = match item.number {
        Some(number) => SharedString::from(format!("{number}.")),
        None => SharedString::from("•"),
    };
    view()
        .flex_row()
        .items_start()
        .pl(px(10. + item.depth.min(6) as f32 * 24.))
        .gap(px(8.))
        .child(
            text(marker)
                .w(px(4. + digits as f32 * 9.))
                .flex_shrink_0()
                .text_right()
                .text_size(px(13.))
                .line_height(px(CHAT_LINE_HEIGHT))
                .text_color(move || t.color(MUTED_FOREGROUND))
                .selectable(false),
        )
        .child(body_text(t, item.text, muted).flex_1().min_w(px(0.)))
        .into_element()
}

fn render_table_row(t: Theme, cells: Vec<String>, muted: bool) -> AnyElement {
    let mut tr = table_row();
    for cell in cells {
        tr = tr.child(
            render_inline_text(t, cell, px(13.), px(20.), false, muted)
                .role(AccessibilityRole::Cell)
                .flex_1()
                .min_w(px(0.))
                .self_center()
                .px(move || t.length(TABLE_CELL_PADDING_X))
                .py(move || t.length(TABLE_CELL_PADDING_Y)),
        );
    }
    tr.into_element()
}

fn render_table(t: Theme, headers: Vec<String>, body: AnyElement, muted: bool) -> AnyElement {
    let min_width = (headers.len() as f32) * 110.0;
    let mut head_row = table_row();
    for cell in headers {
        head_row = head_row.child(
            table_head()
                .label_class(Some(SharedString::from("whitespace-normal")))
                .child(render_inline_text(t, cell, px(13.), px(20.), false, muted)),
        );
    }

    let body = table_body().child(body);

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

fn render_inline_text(
    t: Theme,
    src: String,
    size: Points,
    lh: Points,
    bold: bool,
    muted: bool,
) -> Text {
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

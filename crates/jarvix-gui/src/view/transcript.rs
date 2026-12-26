use super::{format::*, markdown::render_markdown, motion, *};
use nsh_ui::{
    spinner,
    theme::{
        semantic::{
            ACCENT, BORDER, DESTRUCTIVE, FOREGROUND, INFO, MUTED, MUTED_FOREGROUND, RADIUS_MD,
            SUCCESS,
        },
        theme,
    },
};

fn is_activity_block(block: &Block) -> bool {
    matches!(block, Block::Thinking(_) | Block::Tool(_))
}

pub(super) fn messages(
    log: &Transcript,
    scope_key: &str,
    locale: Locale,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
) -> AnyElement {
    let t = theme();
    let mut list = view()
        .flex_col()
        .w_full()
        .selectable(true)
        .selection_color(move || resolve_color(t.color(FOREGROUND).opacity(0.16)));
    let mut prev_activity = false;
    for (idx, block) in log.0.iter().enumerate() {
        let activity = is_activity_block(block.as_ref());
        let top_gap = if idx == 0 {
            0.0
        } else if activity && prev_activity {
            4.0
        } else {
            14.0
        };
        prev_activity = activity;

        let el = match block.as_ref() {
            Block::User(body) => user_block(body),
            Block::Markdown(body) => assistant_block(body, locale),
            Block::Thinking(body) => thinking_block(body, scope_key, idx, locale, thinking),
            Block::Notice(body) => notice_block(body),
            Block::Tool(tool) => tool_row(tool, scope_key, locale, expanded_tools),
        };
        if top_gap > 0.0 {
            list = list.child(view().w_full().mt(px(top_gap)).child(el));
        } else {
            list = list.child(el);
        }
    }
    list.into_element()
}

fn assistant_block(body: &str, locale: Locale) -> AnyElement {
    render_markdown(body, locale)
}

fn user_block(body: &str) -> AnyElement {
    let t = theme();
    let bubble = view()
        .max_w(px(560.))
        .min_w(px(0.))
        .rounded(px(10.))
        .border(px(1.))
        .border_color(move || t.color(BORDER))
        .bg(move || t.color(MUTED))
        .px(px(15.))
        .py(px(10.))
        .child(
            text(body.to_owned())
                .min_w(px(0.))
                .text_size(px(15.))
                .line_height(px(23.))
                .text_color(move || t.color(FOREGROUND))
                .selectable(true),
        );
    view()
        .w_full()
        .min_w(px(0.))
        .flex_row()
        .justify_end()
        .child(view().max_w(relative(0.92)).min_w(px(0.)).child(bubble))
        .into_element()
}

fn thinking_block(
    body: &str,
    scope_key: &str,
    idx: usize,
    locale: Locale,
    expanded_map: ExpandedThinking,
) -> AnyElement {
    let t = theme();
    let s = locale.strings();
    let key = (scope_key.to_owned(), idx);
    let key_for_check = key.clone();
    let key_for_toggle = key;
    let is_open = computed(move || expanded_map.with(|set| set.contains(&key_for_check)));
    let body_owned = body.to_owned();

    let chevron = motion::rotating_chevron(is_open, false);

    let header = motion::color_transition(
        view()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .px(px(4.))
            .py(px(3.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.4)))
            .on_press(move || {
                expanded_map.update(|set| {
                    if !set.remove(&key_for_toggle) {
                        set.insert(key_for_toggle.clone());
                    }
                });
            })
            .child(
                text(s.thinking)
                    .text_size(px(13.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .selectable(false),
            )
            .child(chevron),
    );

    let detail = motion::disclosure_panel(is_open, move || {
        view()
            .flex_row()
            .w_full()
            .gap(px(10.))
            .pl(px(8.))
            .pt(px(4.))
            .pb(px(4.))
            .child(
                view()
                    .w(px(2.))
                    .rounded(px(1.))
                    .flex_shrink_0()
                    .bg(move || t.color(BORDER)),
            )
            .child(
                text(body_owned.clone())
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .selectable(true),
            )
            .into_element()
    });

    view()
        .flex_col()
        .w_full()
        .child(header)
        .child(detail)
        .into_element()
}

fn notice_block(body: &str) -> AnyElement {
    let t = theme();
    view()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(10.))
        .py(px(5.))
        .rounded(move || t.length(RADIUS_MD))
        .border(px(1.))
        .border_color(move || t.color(BORDER))
        .bg(move || t.color(MUTED))
        .child(
            text(body.to_owned())
                .text_size(px(13.))
                .line_height(px(19.))
                .text_color(move || t.color(MUTED_FOREGROUND))
                .selectable(true),
        )
        .into_element()
}

fn tool_row(
    tool: &ToolCard,
    scope_key: &str,
    locale: Locale,
    expanded_tools: ExpandedTools,
) -> AnyElement {
    let t = theme();
    let s = locale.strings();
    let (label, preview) = tool_summary(&tool.name, &tool.arguments);
    let running = tool.result.is_none();
    let is_error = tool.error;
    let key = (scope_key.to_owned(), tool.id.clone());
    let key_for_check = key.clone();
    let key_for_toggle = key;
    let is_open = computed(move || expanded_tools.with(|set| set.contains(&key_for_check)));

    let status: Option<AnyElement> = if running {
        (tool.name == jarvix_transport::ask_user::ASK_USER_TOOL).then(|| {
            text(s.status_waiting)
                .text_size(px(12.))
                .text_color(move || t.color(MUTED_FOREGROUND))
                .selectable(false)
                .into_element()
        })
    } else if is_error {
        let summary = tool
            .result
            .as_deref()
            .map(|res| truncate_line(res, 36))
            .filter(|res| !res.is_empty())
            .unwrap_or_else(|| s.status_error.to_owned());
        Some(
            text(summary)
                .text_size(px(12.))
                .text_color(move || t.color(DESTRUCTIVE))
                .truncate()
                .selectable(false)
                .into_element(),
        )
    } else {
        tool.result
            .as_deref()
            .map(|res| truncate_line(res, 36))
            .filter(|res| !res.is_empty())
            .map(|summary| {
                text(summary)
                    .text_size(px(12.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .truncate()
                    .selectable(false)
                    .into_element()
            })
    };

    let lead_icon: AnyElement = if running {
        spinner().size(Some(Size::Xs)).into_element()
    } else {
        motion::rotating_chevron(is_open, is_error)
    };

    let mut header = motion::color_transition(
        view()
            .w_full()
            .flex_row()
            .items_center()
            .gap(px(7.))
            .px(px(4.))
            .py(px(3.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(move |st| st.bg(move || t.color(ACCENT).opacity(0.4)))
            .on_press(move || {
                expanded_tools.update(|set| {
                    if !set.remove(&key_for_toggle) {
                        set.insert(key_for_toggle.clone());
                    }
                });
            })
            .child(lead_icon)
            .child(
                text(label)
                    .font_family(MONO_FONT)
                    .text_size(px(13.))
                    .text_color(move || {
                        if is_error {
                            t.color(DESTRUCTIVE)
                        } else {
                            t.color(FOREGROUND)
                        }
                    })
                    .selectable(false),
            ),
    );

    if let Some(arg_preview) = preview {
        header = header.child(
            text(arg_preview)
                .font_family(MONO_FONT)
                .text_size(px(12.))
                .text_color(move || t.color(MUTED_FOREGROUND))
                .truncate()
                .flex_1()
                .min_w(px(0.))
                .selectable(false),
        );
    } else {
        header = header.child(view().flex_1());
    }
    if let Some(status_el) = status {
        header = header.child(status_el);
    }

    let diff_owned = tool.diff.clone();
    let detail_text = if !tool.output.is_empty() {
        Some(tool.output.clone())
    } else if tool.diff.is_none() {
        tool.result.clone()
    } else {
        None
    };

    let has_detail = diff_owned.is_some() || detail_text.as_deref().is_some_and(|s| !s.is_empty());

    let mut row = view().flex_col().w_full().child(header);
    if has_detail {
        let detail = motion::disclosure_panel(is_open, move || {
            let mut body = view().flex_col().flex_1().min_w(px(0.)).gap(px(6.));
            if let Some(diff) = &diff_owned {
                body = body.child(diff_block(diff));
            }
            if let Some(content) = &detail_text
                && !content.is_empty()
            {
                body = body.child(
                    text(content.clone())
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(move || {
                            if is_error {
                                t.color(DESTRUCTIVE)
                            } else {
                                t.color(MUTED_FOREGROUND)
                            }
                        })
                        .selectable(true),
                );
            }
            view()
                .flex_row()
                .w_full()
                .gap(px(10.))
                .pl(px(8.))
                .pt(px(4.))
                .pb(px(4.))
                .child(
                    view()
                        .w(px(2.))
                        .rounded(px(1.))
                        .flex_shrink_0()
                        .bg(move || {
                            if is_error {
                                t.color(DESTRUCTIVE).opacity(0.45)
                            } else {
                                t.color(BORDER)
                            }
                        }),
                )
                .child(body)
                .into_element()
        });
        row = row.child(detail);
    }

    row.into_element()
}

fn diff_block(diff: &str) -> AnyElement {
    let t = theme();
    let mut lines = view().flex_col().w_full().gap(px(1.));
    for line in diff.lines() {
        let kind = classify_diff_line(line);
        let row = match kind {
            DiffLineKind::Added => view()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(3.))
                .bg(move || t.color(SUCCESS).opacity(0.12))
                .child(
                    text(line.to_owned())
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(move || t.color(SUCCESS))
                        .selectable(true),
                ),
            DiffLineKind::Removed => view()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(3.))
                .bg(move || t.color(DESTRUCTIVE).opacity(0.12))
                .child(
                    text(line.to_owned())
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(move || t.color(DESTRUCTIVE))
                        .selectable(true),
                ),
            DiffLineKind::Hunk => view()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(3.))
                .bg(move || t.color(INFO).opacity(0.10))
                .child(
                    text(line.to_owned())
                        .font_family(MONO_FONT)
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(move || t.color(INFO))
                        .selectable(true),
                ),
            DiffLineKind::FileHeader => view().px(px(6.)).py(px(2.)).child(
                text(line.to_owned())
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .font_weight(FontWeight(600))
                    .text_color(move || t.color(FOREGROUND))
                    .selectable(true),
            ),
            DiffLineKind::Context => view().px(px(6.)).py(px(1.)).child(
                text(line.to_owned())
                    .font_family(MONO_FONT)
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(move || t.color(MUTED_FOREGROUND))
                    .selectable(true),
            ),
        };
        lines = lines.child(row);
    }
    lines.into_element()
}

use super::*;
use nsh_ui::{AlertVariant, alert, alert_title};

#[cfg(test)]
mod tests;

pub(in crate::view) enum Source {
    Main,
    Child(String),
    Drawer(u64),
    Tab(String),
}

impl Source {
    fn log<'a>(&self, session: &'a Session) -> Option<&'a Transcript> {
        match self {
            Self::Main => Some(&session.main.transcript),
            Self::Child(id) | Self::Tab(id) => Some(&session.agents.get(id)?.transcript),
            Self::Drawer(id) => session
                .drawer
                .as_ref()
                .filter(|d| d.id == *id)
                .map(|d| &d.chat.transcript),
        }
    }

    fn streaming(&self, session: &Session) -> bool {
        use jarvix_transport::subagent::SubagentStatus;
        match self {
            Self::Main => session.main.turn.is_some(),
            Self::Child(id) | Self::Tab(id) => session
                .agents
                .get(id)
                .and_then(|a| a.live.as_ref())
                .is_some_and(|live| {
                    matches!(
                        live.status,
                        SubagentStatus::Running | SubagentStatus::Waiting
                    )
                }),
            Self::Drawer(_) => session
                .drawer
                .as_ref()
                .is_some_and(|d| d.chat.turn.is_some()),
        }
    }
}

fn is_activity_block(block: &Block) -> bool {
    matches!(block, Block::Thinking(_) | Block::Tool(_))
}

fn column(center: bool) -> View {
    view()
        .flex_col()
        .w_full()
        .self_center()
        .px(px(if center { 24. } else { 16. }))
        .when(center, |v| v.max_w(px(740.)))
}

pub(in crate::view) fn messages(
    state: Snapshot,
    session_id: String,
    source: Source,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
    copied: CopiedMessage,
    header: Option<AnyElement>,
) -> AnyElement {
    let t = theme();
    let scroll_ref = element_ref();
    let pinned = signal(true);
    let center = matches!(source, Source::Main | Source::Child(_));
    let main = matches!(source, Source::Main);
    let key = match &source {
        Source::Main => format!("{session_id}:main"),
        Source::Child(id) => format!("{session_id}:agent:{id}"),
        Source::Drawer(id) => format!("{session_id}:btw:{id}"),
        Source::Tab(id) => format!("{session_id}:tab:{id}"),
    };
    let scope = stored(key.clone());
    let id = stored(session_id);
    let source = stored(source);
    let blocks = computed(move || {
        state.with(|st| {
            let session = st.session(&id.get())?;
            source.with(|src| Some(Shared(src.log(session)?.0.clone())))
        })
    });
    let count = computed(move || blocks.get().map_or(0, |Shared(log)| log.len()));
    let pending = computed(move || {
        if !main {
            return 0;
        }
        state.with(|st| {
            st.session(&id.get())
                .map_or(0, |s| s.main.pending_steers.len())
        })
    });
    let streaming = computed(move || {
        state.with(|st| {
            st.session(&id.get())
                .is_some_and(|session| source.with(|src| src.streaming(session)))
        })
    });

    if center {
        let previous = stored(None);
        effect(move || {
            let end = count.get();
            let queued = pending.get();
            let Some((start, prior_queued)) = previous.replace(Some((end, queued))) else {
                return;
            };
            let new_user = start < end
                && blocks.get_untracked().is_some_and(|Shared(log)| {
                    (start..end).any(|i| matches!(log[i].as_ref(), Block::User(_)))
                });
            if queued > prior_queued || new_user {
                pinned.set(true);
                scroll_ref.scroll_to_end(false);
            }
        });
    }

    let locale = computed(move || state.with(|st| st.locale));
    let forks = computed(move || {
        state.with(|st| Some(Shared(st.session(&id.get())?.fork_indices.clone())))
    });
    let fork_disabled = computed(move || {
        let st = state.get();
        st.session(&id.get())
            .is_none_or(|s| s.busy() || s.syncing || s.read_only_reason.is_some())
    });
    let mut rows = list(
        move || count.get() + pending.get(),
        move |at| {
            let row = computed(move || {
                let index = at.index();
                let Shared(blocks) = blocks.get()?;
                let block = if index < blocks.len() {
                    blocks[index].clone()
                } else if main {
                    state.with(|st| {
                        let chat = &st.session(&id.get())?.main;
                        Some(chat.pending_steers.get(index - blocks.len())?.block.clone())
                    })?
                } else {
                    return None;
                };
                let compact =
                    index > 0 && is_activity_block(&block) && is_activity_block(&blocks[index - 1]);
                let streaming_tail = index + 1 == blocks.len() && streaming.get();
                Some(Row {
                    index,
                    block,
                    compact,
                    locale: locale.get(),
                    streaming_tail,
                })
            });
            let content = when(
                move || {
                    row.with(|row| {
                        row.as_ref().is_some_and(|r| {
                            r.index + 1 == count.get()
                                && matches!(r.block.as_ref(), Block::Markdown(_))
                        })
                    })
                },
                move || {
                    markdown::render_tail(
                        move || row.with(|row| Some(row.as_ref()?.block.clone())),
                        locale,
                    )
                },
            )
            .otherwise(move || {
                dynamic(move || {
                    row.with(|row| {
                        let row = row.as_ref()?;
                        Some(message(row, scope, thinking, expanded_tools))
                    })
                })
            });
            let actions = when(
                move || row.with(|r| r.as_ref().is_some_and(|r| r.copy_text().is_some())),
                move || {
                    let fork = computed(move || {
                        let index = row.with(|r| {
                            let row = r.as_ref()?;
                            (main && matches!(row.block.as_ref(), Block::Markdown(_)))
                                .then_some(row.index)
                        })?;
                        let Shared(forks) = forks.get()?;
                        let target = *forks.get(&index)?;
                        Some((target, fork_disabled.get()))
                    });
                    view()
                        .flex_row()
                        .items_center()
                        .pt(px(4.))
                        .gap(px(2.))
                        .selectable(false)
                        .style_when(
                            move || {
                                row.with(|r| {
                                    r.as_ref()
                                        .is_some_and(|r| matches!(r.block.as_ref(), Block::User(_)))
                                })
                            },
                            |s| s.justify_end(),
                        )
                        .child(copy_button(scope, row, locale, copied))
                        .child(when(
                            move || fork.get().is_some(),
                            move || fork_button(id, fork, locale),
                        ))
                },
            );
            column(center)
                .pt(move || {
                    row.with(|row| match row {
                        None | Some(Row { index: 0, .. }) => px(0.),
                        Some(row) if row.compact => px(4.),
                        Some(_) => px(14.),
                    })
                })
                .child(content)
                .child(actions)
        },
    )
    .key(key)
    .flex_1()
    .min_h(px(0.))
    .w_full()
    .estimated_item_size(px(80.))
    .content_padding_y(px(16.))
    .initial_scroll_at_end()
    .follow_end(px(40.))
    .scrollbar(true)
    .selectable(true)
    .selection_color(move || resolve_color(t.color(FOREGROUND).opacity(0.16)))
    .element_ref(&scroll_ref)
    .on_scroll(move |e: &ScrollEvent| {
        let remaining = e.content_size.height.0 - e.size.height.0 - e.offset.y.0;
        pinned.set(remaining <= 40.);
    });
    #[cfg(target_os = "windows")]
    {
        rows = rows.wheel_line_height(px(WINDOWS_WHEEL_LINE_HEIGHT));
    }
    if let Some(header) = header {
        rows = rows.header(column(center).child(header));
    }
    let retry = computed(move || {
        let st = state.get();
        let s = st.session(&id.get())?;
        source.with(|src| match src {
            Source::Main | Source::Child(_) => s.main.retry.clone(),
            Source::Drawer(_) => s.drawer.as_ref()?.chat.retry.clone(),
            Source::Tab(_) => None,
        })
    });
    let rows = rows.footer(dynamic(move || {
        let message = retry.get()?;
        let alert = alert()
            .variant(AlertVariant::Info)
            .icon(Some(IconName::Info))
            .child(alert_title().child(text(message)));
        Some(
            column(center)
                .pt(px(if center { 16. } else { 12. }))
                .child(alert),
        )
    }));
    view()
        .relative()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex_col()
        .child(rows)
        .child(scroll_to_bottom_button(pinned, scroll_ref, locale))
        .into_element()
}

fn message(
    row: &Row,
    scope: Stored<String>,
    thinking: ExpandedThinking,
    expanded_tools: ExpandedTools,
) -> AnyElement {
    let locale = row.locale;
    match row.block.as_ref() {
        Block::User(body) => user_block(body),
        Block::Markdown(body) => markdown::render_markdown(body, locale),
        Block::Thinking(body) => thinking_block(body, &scope.get(), row.index, locale, thinking),
        Block::Notice(body) => notice_block(&locale.localize_notice(body), false),
        Block::Error(body) => notice_block(body, true),
        Block::Tool(tool) => tool_row(tool, &scope.get(), locale, expanded_tools),
    }
}

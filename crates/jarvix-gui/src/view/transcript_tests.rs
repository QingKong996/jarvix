use super::*;
use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountBatch, MountItem, PayloadValue,
    TextEngine,
};
use std::{cell::RefCell, time::Instant};

thread_local! {
    static NEXT: RefCell<Arc<State>> = RefCell::default();
}

struct TestPane;

impl Component for TestPane {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<NoEvent>) -> impl IntoElement {
        let _ = provide_theme_scope_with(GITHUB_THEME.clone(), || {
            theme_appearance(ThemePreference::default())
        });
        let state = signal_with(NEXT.with_borrow(Arc::clone), SignalEquals::Never);
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(text("change").on_press(move || state.set(NEXT.with_borrow(Arc::clone))))
            .child(conversation::pane(
                state,
                signal(BTreeSet::new()),
                signal(BTreeSet::new()),
                signal(None),
                signal(true),
                signal(BTreeMap::new()),
            ))
    }
}

fn fixture(id: &str, turns: usize) -> Arc<State> {
    let mut state = State::default();
    let mut session = Session::default();
    session.id = id.to_owned();
    let mut blocks = Vec::new();
    let forks = Arc::make_mut(&mut session.fork_indices);
    for n in 0..turns {
        blocks.push(Arc::new(Block::User(format!("{id} question {n}"))));
        blocks.push(Arc::new(Block::Thinking(format!("Working on {n}"))));
        blocks.push(Arc::new(Block::Tool(ToolCard {
            id: format!("tool-{n}"),
            name: "shell".into(),
            arguments: serde_json::json!({"command": "cargo check"}),
            diff: None,
            output: String::new(),
            result: Some("Build completed successfully".into()),
            error: false,
        })));
        forks.insert(blocks.len(), n * 4 + 3);
        blocks.push(Arc::new(Block::Markdown(format!("{id} reply {n}"))));
    }
    session.main.transcript = Transcript::from(blocks);
    state.sessions.insert(id.to_owned(), session);
    state.focused = Some(id.to_owned());
    Arc::new(state)
}

fn find_text(batch: &MountBatch, expected: &str) -> Option<u32> {
    batch.items.iter().find_map(|item| match item {
        MountItem::Text { id, text, .. } if text.text == expected => Some(*id),
        _ => None,
    })
}

fn mount() -> (Core<ApproxTextEngine>, u32) {
    mount_with(ApproxTextEngine)
}

fn mount_with<M: TextEngine + 'static>(engine: M) -> (Core<M>, u32) {
    let mut core = Core::new(engine, size(px(956.), px(800.)));
    NEXT.set(fixture("previous", 2));
    let mut tokens = Tokens::default();
    tokens.set_font(FONT_SANS, UI_FONT);
    tokens.set_font(FONT_MONO, MONO_FONT);
    core.mount_root(&Root::of::<TestPane>().tokens(tokens));
    let trigger = find_text(&core.commit().unwrap(), "change").unwrap();
    (core, trigger)
}

fn update(core: &mut Core<impl TextEngine>, trigger: u32, next: &Arc<State>) -> MountBatch {
    NEXT.set(next.clone());
    assert!(core.component_event(trigger, EventKind::Press, &EventPayload::None));
    core.commit().unwrap_or_default()
}

fn list_id(core: &Core<impl TextEngine>, batch: &MountBatch) -> u32 {
    batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::ScrollContent { id, .. }
                if core.list_scroll_position(*id).is_some()
                    && core.scroll_listener(*id).is_some() =>
            {
                Some(*id)
            }
            _ => None,
        })
        .unwrap()
}

#[test]
fn prediction_shows_as_a_placeholder_and_only_captures_tab_while_focused() {
    use nsh_core::keymap::{KeyMatch, Keystroke};

    let (mut core, trigger) = mount();
    let mut state = fixture("previous", 2);
    Arc::make_mut(&mut state)
        .sessions
        .get_mut("previous")
        .unwrap()
        .main
        .composer
        .prediction = Some("运行测试".into());
    let batch = update(&mut core, trigger, &state);
    let editor = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Input { id, config } if config.placeholder == "运行测试" => Some(*id),
            _ => None,
        })
        .unwrap();
    assert!(!batch.items.iter().any(|item| matches!(item,
        MountItem::InputValue { id, text, .. } if *id == editor && !text.is_empty()
    )));

    let tab = Keystroke::parse_with("tab", false).unwrap();
    let tab_binding = |batch: &MountBatch| {
        batch.items.iter().rev().find_map(|item| match item {
            MountItem::Keymap(keys) => Some(keys.find(tab, true, false)),
            _ => None,
        })
    };
    assert!(!matches!(tab_binding(&batch), Some(KeyMatch::Fire(_))));
    assert!(core.component_event(editor, EventKind::Focus, &EventPayload::None));
    assert!(matches!(
        tab_binding(&core.commit().unwrap()),
        Some(KeyMatch::Fire(_))
    ));
    assert!(core.component_event(editor, EventKind::Blur, &EventPayload::None));
    assert_eq!(tab_binding(&core.commit().unwrap()), Some(KeyMatch::None));
}

#[test]
fn completion_keys_reveal_the_selected_row_and_yield_to_the_input_method() {
    use nsh_core::keymap::Keystroke;

    let (mut core, trigger) = mount();
    let mut state = fixture("next", 1);
    Arc::make_mut(&mut state)
        .sessions
        .get_mut("next")
        .unwrap()
        .main
        .composer
        .edit("/".into(), 1, Pane::Main, &[]);
    let batch = update(&mut core, trigger, &state);
    let editor = batch
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::InputValue { id, text, .. } if text == "/" => Some(*id),
            _ => None,
        })
        .unwrap();
    let binding = |batch: &MountBatch, key: &str| {
        let stroke = Keystroke::parse_with(key, false).unwrap();
        batch
            .items
            .iter()
            .rev()
            .find_map(|item| match item {
                MountItem::Keymap(keys) => Some(keys.find(stroke, true, false).fired()),
                _ => None,
            })
            .flatten()
    };
    assert!(core.component_event(editor, EventKind::Focus, &EventPayload::None));
    let focused = core.commit().unwrap();
    let up = binding(&focused, "up").unwrap();
    assert!(binding(&focused, "down").is_some());
    assert!(binding(&focused, "tab").is_some());
    assert!(binding(&focused, "escape").is_some());
    assert!(core.component_event(
        nsh_core::ROOT_ID,
        EventKind::KeyCommand,
        &EventPayload::Value(PayloadValue::Number(up as f64))
    ));
    let scrolled = core.commit().unwrap();
    assert!(scrolled.items.iter().any(|item| matches!(
        item, MountItem::Command {
            command: nsh_core::Command::ScrollTo { y, animated: false, .. }, ..
        } if y.0 > 0.
    )));
    for composing in [true, false] {
        assert!(core.component_event(
            editor,
            EventKind::CompositionChange,
            &EventPayload::Map(vec![("composing", PayloadValue::Bool(composing))])
        ));
        let change = core.commit().unwrap();
        for key in ["up", "down", "tab", "escape"] {
            assert_eq!(binding(&change, key).is_some(), !composing);
        }
    }
}

#[test]
fn opening_a_chat_replaces_the_previous_input_and_restores_it_on_failure() {
    let (mut core, trigger) = mount();
    let mut state = fixture("previous", 2);
    let next = Arc::make_mut(&mut state);
    next.opening = Some("other".into());
    let batch = update(&mut core, trigger, &state);
    assert!(find_text(&batch, state.strings().loading).is_some());
    let next = Arc::make_mut(&mut state);
    next.opening = None;
    next.error = Some("Session unavailable".into());
    let batch = update(&mut core, trigger, &state);
    assert!(find_text(&batch, "Session unavailable").is_some());
    assert!(find_text(&batch, "previous reply 1").is_some());
}

#[test]
fn long_sessions_open_at_the_end_and_recycle_rows_when_scrolling() {
    let (mut core, trigger) = mount();
    let mut state = fixture("next", 250);
    let batch = update(&mut core, trigger, &state);
    let list = list_id(&core, &batch);
    let last = find_text(&batch, "next reply 249").unwrap();
    assert!(find_text(&batch, "next question 0").is_none());
    assert!(core.node_count() < 1_000);

    Arc::make_mut(&mut state)
        .sessions
        .get_mut("next")
        .unwrap()
        .main
        .composer
        .text = "draft".into();
    let edit = update(&mut core, trigger, &state);
    assert!(find_text(&edit, "next reply 249").is_none());
    assert!(core.measure(last).is_some());

    core.set_scroll_offset(list, point(px(0.), px(0.)), u32::MAX);
    let first = core.commit().unwrap();
    assert!(find_text(&first, "next question 0").is_some());
    let chat = &mut Arc::make_mut(&mut state)
        .sessions
        .get_mut("next")
        .unwrap()
        .main;
    Arc::make_mut(&mut chat.transcript.0)
        .push(Arc::new(Block::Markdown("background reply".into())));
    update(&mut core, trigger, &state);
    assert_eq!(core.list_scroll_position(list).unwrap().index, 0);

    let chat = &mut Arc::make_mut(&mut state)
        .sessions
        .get_mut("next")
        .unwrap()
        .main;
    Arc::make_mut(&mut chat.transcript.0).push(Arc::new(Block::User("new question".into())));
    let sent = update(&mut core, trigger, &state);
    assert!(find_text(&sent, "new question").is_some());
    assert!(find_text(&sent, "background reply").is_some());
}

#[test]
fn switching_equal_length_sessions_and_replacing_the_tail_refreshes_visible_text() {
    let (mut core, trigger) = mount();
    let first = update(&mut core, trigger, &fixture("first", 250));
    let list = list_id(&core, &first);
    core.set_scroll_offset(list, point(px(0.), px(0.)), u32::MAX);
    core.commit();
    let mut next = fixture("second", 250);
    let switched = update(&mut core, trigger, &next);
    assert!(find_text(&switched, "second reply 249").is_some());
    let log = &mut Arc::make_mut(&mut next)
        .sessions
        .get_mut("second")
        .unwrap()
        .main
        .transcript
        .0;
    *Arc::make_mut(log).last_mut().unwrap() = Arc::new(Block::Markdown("updated response".into()));
    let delta = update(&mut core, trigger, &next);
    assert!(find_text(&delta, "updated response").is_some());
    assert!(find_text(&delta, "second question 249").is_none());
}

fn replace_reply(state: &mut Arc<State>, body: &str) {
    let session = Arc::make_mut(state).sessions.get_mut("next").unwrap();
    let blocks = Arc::make_mut(&mut session.main.transcript.0);
    *blocks.last_mut().unwrap() = Arc::new(Block::Markdown(body.into()));
}

#[test]
fn pending_steers_remain_visible_below_the_streaming_markdown() {
    let (mut core, trigger) = mount();
    let mut state = fixture("next", 1);
    replace_reply(&mut state, "First paragraph\n\nWorking");
    let first = update(&mut core, trigger, &state);
    let paragraph = find_text(&first, "First paragraph").unwrap();
    let chat = &mut Arc::make_mut(&mut state)
        .sessions
        .get_mut("next")
        .unwrap()
        .main;
    chat.queue_steer(jarvix_transport::UserMessage::text("继续处理"));
    let queued = update(&mut core, trigger, &state);
    let bubble = find_text(&queued, "继续处理").unwrap();
    replace_reply(&mut state, "First paragraph\n\nWorking on it");
    let delta = update(&mut core, trigger, &state);
    let reply = find_text(&delta, "Working on it").unwrap();
    assert!(core.measure(paragraph).is_some());
    assert!(core.measure(reply).unwrap().page.y < core.measure(bubble).unwrap().page.y);
}

#[test]
fn list_text_aligns_across_markers_and_indents_nested_rows() {
    check_list_layout(ApproxTextEngine);
    #[cfg(windows)]
    check_list_layout(nsh_platform_windows::DWriteTextEngine::default());
}

fn check_list_layout(engine: impl TextEngine + 'static) {
    let (mut core, trigger) = mount_with(engine);
    let mut state = fixture("next", 1);
    let long = "列表中的长句会自动换行。".repeat(10);
    replace_reply(
        &mut state,
        &format!("正文\n\n- {long}\n  - 子项\n\n9. 第一项\n10. 第二项"),
    );
    let batch = update(&mut core, trigger, &state);
    let bounds = |label| {
        let id = find_text(&batch, label).unwrap();
        core.measure(id).unwrap()
    };
    let body = bounds("正文");
    let bullet = bounds(&long);
    assert!(bullet.page.x - body.page.x >= px(32.));
    assert_eq!(bounds("第一项").page.x, bullet.page.x);
    assert_eq!(bounds("第二项").page.x, bullet.page.x);
    assert!(bounds("子项").page.x - bullet.page.x >= px(20.));
    assert!(bullet.frame.size.height > body.frame.size.height);
    for item in &batch.items {
        if let MountItem::Text { text, .. } = item
            && matches!(
                text.text.as_str(),
                "正文" | "第一项" | "子项" | "next question 0"
            )
        {
            assert_eq!(text.spans[0].style.font_size, px(14.));
            assert_eq!(text.spans[0].style.line_height, px(22.));
        }
    }
}

#[test]
fn updating_markdown_keeps_unchanged_blocks_and_handles_reparsing() {
    let (mut core, trigger) = mount();
    let mut state = fixture("next", 1);
    replace_reply(&mut state, "# Result\n\nPartial");
    let batch = update(&mut core, trigger, &state);
    let title = find_text(&batch, "Result").unwrap();
    replace_reply(&mut state, "# Result\n\nPartial **answer**");
    let edit = update(&mut core, trigger, &state);
    assert!(find_text(&edit, "Partial answer").is_some());
    assert!(find_text(&edit, "Result").is_none());
    assert!(core.measure(title).is_some());

    replace_reply(&mut state, &format!("{}\n\nLast", "Line\n\n".repeat(45)));
    let expanded = update(&mut core, trigger, &state);
    assert!(find_text(&expanded, "Last").is_some());
    replace_reply(
        &mut state,
        &format!("{}\n\nLast updated", "Line\n\n".repeat(45)),
    );
    let changed = update(&mut core, trigger, &state);
    assert!(find_text(&changed, "Last updated").is_some());
    assert!(find_text(&changed, "Line").is_none());
    replace_reply(&mut state, "Replacement");
    let replaced = update(&mut core, trigger, &state);
    assert!(find_text(&replaced, "Replacement").is_some());
}

#[test]
fn streaming_code_keeps_the_header_and_updates_only_changed_chunks() {
    let (mut core, trigger) = mount();
    let mut state = fixture("next", 1);
    replace_reply(&mut state, "```rust\nshort");
    let first = update(&mut core, trigger, &state);
    let header = find_text(&first, "rust").unwrap();
    let short = find_text(&first, "short").unwrap();
    replace_reply(&mut state, "```rust\nabcde");
    let edit = update(&mut core, trigger, &state);
    assert_eq!(find_text(&edit, "abcde"), Some(short));

    let lines = (0..80).map(|i| format!("line {i}\n")).collect::<String>();
    let previous = (72..80)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    replace_reply(&mut state, &format!("```rust\n{lines}last"));
    let expanded = update(&mut core, trigger, &state);
    let kept = find_text(&expanded, &previous).unwrap();
    let tail = find_text(&expanded, "last").unwrap();
    replace_reply(&mut state, &format!("```rust\n{lines}last updated\n```"));
    let changed = update(&mut core, trigger, &state);
    assert_eq!(find_text(&changed, "last updated"), Some(tail));
    assert!(find_text(&changed, &previous).is_none());
    assert!(core.measure(kept).is_some());
    assert!(core.measure(header).is_some());

    replace_reply(&mut state, "```rust\nshorter\n```");
    let shrunk = update(&mut core, trigger, &state);
    assert!(find_text(&shrunk, "shorter").is_some());
    replace_reply(&mut state, "```js\nnew language");
    let switched = update(&mut core, trigger, &state);
    assert!(find_text(&switched, "js").is_some());
    assert!(find_text(&switched, "new language").is_some());
    replace_reply(&mut state, "plain text");
    assert!(find_text(&update(&mut core, trigger, &state), "plain text").is_some());
}

#[test]
fn streaming_lists_and_tables_keep_unchanged_rows_when_editing_and_appending() {
    for (header, prefix) in [("", "1. "), ("| Key | Value |\n|---|---|\n", "| key | ")] {
        let (mut core, trigger) = mount();
        let mut state = fixture("next", 1);
        let initial = update(&mut core, trigger, &state);
        let list = list_id(&core, &initial);
        for count in [2, 80] {
            let mut body = header.to_owned();
            for i in 0..count {
                body.push_str(&format!("{prefix}row {i}\n"));
            }
            body.push_str(&format!("{prefix}pending"));
            replace_reply(&mut state, &body);
            let first = update(&mut core, trigger, &state);
            let previous = format!("row {}", count - 1);
            let kept = find_text(&first, &previous).unwrap();

            body.push_str(" **done**");
            replace_reply(&mut state, &body);
            let edited = update(&mut core, trigger, &state);
            let done = find_text(&edited, "pending done").unwrap();
            assert!(find_text(&edited, &previous).is_none());
            assert!(core.measure(kept).is_some());

            body.push_str(&format!("\n{prefix}next"));
            replace_reply(&mut state, &body);
            let appended = update(&mut core, trigger, &state);
            assert!(find_text(&appended, "next").is_some(), "{prefix:?} {count}");
            assert!(find_text(&appended, "pending done").is_none());
            assert!(core.measure(done).is_some());
        }

        replace_reply(&mut state, "| Title |\n|---|\n| shorter |");
        let shrunk = update(&mut core, trigger, &state);
        let top = scroll_step(&mut core, list, &mut 0., 0.);
        for label in ["Title", "shorter"] {
            let id = find_text(&top, label).or_else(|| find_text(&shrunk, label));
            let measurement = id.and_then(|id| core.measure(id)).unwrap();
            assert!(measurement.page.y.0 >= 0., "{prefix:?} {label}");
        }
    }
}

#[test]
fn long_fenced_code_renders_only_nearby_lines_in_both_directions() {
    let (mut core, trigger) = mount();
    let mut state = fixture("next", 1);
    let mut body = String::from("```rust\n");
    for i in 0..2_500 {
        body.push_str(&format!("    let value_{i} = {i};\n"));
    }
    body.push_str("```");
    replace_reply(&mut state, &body);
    let batch = update(&mut core, trigger, &state);
    let list = list_id(&core, &batch);
    let code = |batch: &MountBatch| {
        batch
            .items
            .iter()
            .filter_map(|item| match item {
                MountItem::Text { text, .. } if text.text.starts_with("    let value_") => {
                    Some(text.text.to_string())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let end = code(&batch);
    assert!(end.contains("value_2499 = 2499;"));
    assert!(end.lines().count() < 200);
    let mut y = 0.;
    let top = code(&scroll_step(&mut core, list, &mut y, 0.));
    assert!(top.contains("value_0 = 0;"));
    let bottom = code(&scroll_step(&mut core, list, &mut y, f32::INFINITY));
    assert!(bottom.contains("value_2499 = 2499;"));
    assert!(bottom.lines().count() < 200);
}

#[test]
#[ignore = "manual release timing"]
fn measure_conversation_pane() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    for turns in [3, 25, 250, 1000] {
        let target = fixture("next", turns);
        let mut draft = target.clone();
        Arc::make_mut(&mut draft)
            .sessions
            .get_mut("next")
            .unwrap()
            .main
            .composer
            .text = "hello".into();
        let mut delta = draft.clone();
        let log = &mut Arc::make_mut(&mut delta)
            .sessions
            .get_mut("next")
            .unwrap()
            .main
            .transcript
            .0;
        *Arc::make_mut(log).last_mut().unwrap() =
            Arc::new(Block::Markdown("streamed update".into()));
        for _ in 0..5 {
            let (mut core, trigger) = mount();
            let mut measure = |next| {
                let start = Instant::now();
                let batch = update(&mut core, trigger, next);
                (start.elapsed().as_micros(), batch)
            };
            let (switch_us, batch) = measure(&target);
            assert!(find_text(&batch, &format!("next reply {}", turns - 1)).is_some());
            let (edit_us, _) = measure(&draft);
            let (tail_us, batch) = measure(&delta);
            assert!(find_text(&batch, "streamed update").is_some());
            tracing::info!(
                turns,
                switch_us,
                edit_us,
                tail_us,
                nodes = core.node_count()
            );
        }
    }
}

fn markdown_fixture(turns: usize, long_blocks: bool) -> Arc<State> {
    let mut state = fixture("markdown", 0);
    let session = Arc::make_mut(&mut state)
        .sessions
        .get_mut("markdown")
        .unwrap();
    let blocks = Arc::make_mut(&mut session.main.transcript.0);
    let forks = Arc::make_mut(&mut session.fork_indices);
    for n in 0..turns {
        blocks.push(Arc::new(Block::User(format!("请检查第 {n} 组构建结果。"))));
        let mut reply = format!(
            "### 检查结果 {n}\n\n**构建完成**，运行 `cargo test` 查看详细结果。\
             关于编译参数，请参阅 [Rust](https://www.rust-lang.org/)。\n\n\
             - 检查 _工作区_ 和所有依赖\n- 读取 `src/lib.rs` 中的配置\n"
        );
        if n % 3 == 0 {
            reply.push_str(&format!(
                "\n```rust\nfn count() -> usize {{\n    {n}\n}}\n```\n"
            ));
        }
        if n % 6 == 0 {
            reply.push_str("\n| 任务 | 状态 | 耗时 |\n|---|---|---|\n| 构建 | 成功 | 3 s |\n| 测试 | 成功 | 2 s |\n");
        }
        if long_blocks && n % 72 == 0 {
            for i in 0..100 {
                reply.push_str(&format!("| 任务 {i} | **通过** | {i} ms |\n"));
            }
        }
        if long_blocks && n % 72 == 36 {
            reply.push('\n');
            for i in 0..200 {
                reply.push_str(&format!("- 文件 {i} 通过了 **检查**\n"));
            }
        }
        forks.insert(blocks.len(), blocks.len());
        blocks.push(Arc::new(Block::Markdown(reply)));
    }
    state
}

fn scroll_step(core: &mut Core<impl TextEngine>, list: u32, y: &mut f32, step: f32) -> MountBatch {
    let (_, content, viewport, _) = core.scroll_listener(list).unwrap();
    let mut end = (content.height.0 - viewport.height.0).max(0.);
    *y = (*y + step).clamp(0., end);
    let offset = point(px(0.), px(*y));
    core.set_scroll_offset(list, offset, u32::MAX);
    core.component_event(
        list,
        EventKind::Scroll,
        &EventPayload::Map(vec![
            ("offset", PayloadValue::Point(offset)),
            ("contentSize", PayloadValue::Size(content)),
            ("size", PayloadValue::Size(viewport)),
        ]),
    );
    let batch = core.commit().unwrap_or_default();
    for item in &batch.items {
        match item {
            MountItem::ScrollContent { id, size } if *id == list => {
                end = (size.height.0 - viewport.height.0).max(0.);
                *y = y.min(end);
            }
            MountItem::Command {
                id,
                command: nsh_core::Command::ScrollTo { y: target, .. },
            } if *id == list => *y = target.0.clamp(0., end),
            MountItem::ScrollBy { id, dy, .. } if *id == list => *y = (*y + dy.0).clamp(0., end),
            _ => {}
        }
    }
    batch
}

#[test]
#[ignore = "manual release timing"]
fn measure_long_replies() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    let history = markdown_fixture(12_000, true);
    for (case, start, line, lines) in [
        ("short", "", "**通过**，查看 `output`。\n\n", 24),
        ("long", "", "**通过**，查看 `output`。\n\n", 400),
        ("log", "", "[INFO] task {} completed in 12 ms\n", 1_000),
        (
            "code",
            "```rust\n",
            "    let result_{} = compute(&data);\n",
            2500,
        ),
        (
            "table",
            "| 任务 | 结果 |\n|---|---|\n",
            "| {} | **通过** |\n",
            400,
        ),
        (
            "table_cell",
            "| 任务 | 结果 |\n|---|---|",
            "\n| {} | **通过**",
            400,
        ),
        ("list_item", "", "\n- 任务 {} **通过**", 400),
    ] {
        #[cfg(windows)]
        let (mut core, trigger) = mount_with(nsh_platform_windows::DWriteTextEngine::default());
        #[cfg(not(windows))]
        let (mut core, trigger) = mount();
        let mut state = history.clone();
        let mut body = start.to_owned();
        for i in 0..lines {
            body.push_str(&line.replace("{}", &i.to_string()));
        }
        let session = Arc::make_mut(&mut state)
            .sessions
            .get_mut("markdown")
            .unwrap();
        let blocks = Arc::make_mut(&mut session.main.transcript.0);
        blocks.push(Arc::new(Block::User("请继续".into())));
        blocks.push(Arc::new(Block::Markdown(body)));
        let start = Instant::now();
        let batch = update(&mut core, trigger, &state);
        let open_us = start.elapsed().as_micros();
        let list = list_id(&core, &batch);
        tracing::info!(case, open_us, nodes = core.node_count());
        for reading_history in [false, true] {
            if reading_history {
                scroll_step(&mut core, list, &mut 0., 0.);
                assert_eq!(core.list_scroll_position(list).unwrap().index, 0);
            }
            let before = core.work_counts();
            let mut frames = Vec::new();
            let mut prep_us = 0;
            for _ in 0..50 {
                let start = Instant::now();
                let session = Arc::make_mut(&mut state)
                    .sessions
                    .get_mut("markdown")
                    .unwrap();
                let last = Arc::make_mut(&mut session.main.transcript.0)
                    .last_mut()
                    .unwrap();
                let Block::Markdown(body) = Arc::make_mut(last) else {
                    unreachable!()
                };
                body.push_str("更多");
                prep_us += start.elapsed().as_micros();
                let start = Instant::now();
                let _ = update(&mut core, trigger, &state);
                frames.push(start.elapsed().as_micros());
            }
            let work = core.work_counts().since(before);
            frames.sort_unstable();
            tracing::info!(
                case,
                reading_history,
                prep_us = prep_us / 50,
                p50_us = frames[24],
                p95_us = frames[47],
                max_us = frames[49],
                over_60hz = frames.iter().filter(|v| **v > 16_666).count(),
                items = work.mount_items,
                prepares = work.text_prepares,
                layouts = work.layouts,
            );
        }
    }
}

#[test]
fn long_markdown_sections_follow_the_conversation_viewport_in_both_directions() {
    for (heading, line) in [
        ("", "1. item **{}**\n"),
        ("| Key | Status |\n|---|---|\n", "| item **{}** | done |\n"),
        ("", "item **{}**\n\n"),
    ] {
        let (mut core, trigger) = mount();
        let mut state = fixture("scroll", 0);
        let mut body = heading.to_owned();
        for i in 0..400 {
            body.push_str(&line.replace("{}", &i.to_string()));
        }
        let chat = &mut Arc::make_mut(&mut state)
            .sessions
            .get_mut("scroll")
            .unwrap()
            .main;
        chat.transcript = Transcript::from(vec![Arc::new(Block::Markdown(body))]);
        let first = update(&mut core, trigger, &state);
        let list = list_id(&core, &first);
        let mut labels = BTreeMap::new();
        let mut record = |batch: MountBatch| {
            for item in batch.items {
                match item {
                    MountItem::Text { id, text, .. } => {
                        labels.remove(&id);
                        if let Some(i) = text.text.strip_prefix("item ") {
                            labels.insert(id, i.parse::<usize>().unwrap());
                        }
                    }
                    MountItem::Delete { id } => {
                        labels.remove(&id);
                    }
                    _ => {}
                }
            }
            labels.clone()
        };
        let initial = record(first);
        assert!(
            initial.len() < 120,
            "{line:?} mounted {} rows",
            initial.len()
        );
        let (_, content, viewport, _) = core.scroll_listener(list).unwrap();
        let mut y = content.height.0 - viewport.height.0;
        let middle = y / 2.;
        for step in [0., -middle, f32::NEG_INFINITY, middle, f32::INFINITY] {
            let batch = scroll_step(&mut core, list, &mut y, step);
            let bounds = core.measure(list).unwrap();
            let top = bounds.page.y.0;
            let bottom = top + bounds.frame.size.height.0;
            let mut visible: Vec<_> = record(batch)
                .into_iter()
                .filter_map(|(id, i)| {
                    let m = core.measure(id)?;
                    (m.page.y.0 >= top && m.page.y.0 < bottom && m.frame.size.width.0 > 0.)
                        .then_some(i)
                })
                .collect();
            visible.sort_unstable();
            assert!(visible.len() >= 12, "{line:?} at {step}: {visible:?}");
            assert!(
                visible.windows(2).all(|w| w[1] == w[0] + 1),
                "{line:?} at {step}: {visible:?}"
            );
            if step == f32::NEG_INFINITY {
                assert_eq!(visible[0], 0);
            } else if step == 0. || step == f32::INFINITY {
                assert_eq!(visible.last(), Some(&399), "{line:?} at {step}");
            } else {
                assert!(visible[0] > 0 && visible.last() < Some(&399));
            }
        }
    }
}

#[test]
#[ignore = "manual release timing"]
fn measure_markdown_scroll() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    for (distance, long_blocks, full) in [
        (100., false, false),
        (600., false, false),
        (600., true, false),
        (600., true, true),
    ] {
        let state = markdown_fixture(12_000, long_blocks);
        #[cfg(windows)]
        let (mut core, trigger) = mount_with(nsh_platform_windows::DWriteTextEngine::default());
        #[cfg(not(windows))]
        let (mut core, trigger) = mount();
        let start = Instant::now();
        let first = update(&mut core, trigger, &state);
        let list = list_id(&core, &first);
        let (_, content, viewport, _) = core.scroll_listener(list).unwrap();
        let mut y = content.height.0 - viewport.height.0;
        tracing::info!(
            open_us = start.elapsed().as_micros(),
            y,
            viewport = viewport.height.0,
            nodes = core.node_count(),
            long_blocks,
            full
        );
        assert!(find_text(&first, "检查结果 11999").is_some());
        for step in [-distance, distance] {
            let before = core.work_counts();
            let mut frames = Vec::new();
            let mut peak = 0;
            let from = core.list_scroll_position(list).unwrap().index;
            let limit = if full { 20_000 } else { 600 };
            for _ in 0..limit {
                let start = Instant::now();
                let batch = scroll_step(&mut core, list, &mut y, step);
                frames.push(start.elapsed().as_micros());
                peak = peak.max(core.node_count());
                drop(batch);
                if full {
                    let (_, content, viewport, _) = core.scroll_listener(list).unwrap();
                    if (step < 0. && y <= 0.)
                        || (step > 0. && y >= content.height.0 - viewport.height.0)
                    {
                        break;
                    }
                }
            }
            let to = core.list_scroll_position(list).unwrap().index;
            assert!(from.abs_diff(to) > 200, "{from} -> {to}");
            if full && step < 0. {
                assert_eq!(to, 0);
            }
            if full && step > 0. {
                assert!(to > 23_980);
            }
            let work = core.work_counts().since(before);
            frames.sort_unstable();
            tracing::info!(
                step,
                from,
                to,
                peak,
                binds = work.list_binds,
                items = work.mount_items,
                layouts = work.layouts,
                prepares = work.text_prepares,
                measures = work.text_measures,
                frames = frames.len(),
                p50_us = frames[frames.len() / 2 - 1],
                p95_us = frames[frames.len() * 95 / 100 - 1],
                p99_us = frames[frames.len() * 99 / 100 - 1],
                max_us = frames.last(),
                over_60hz = frames.iter().filter(|v| **v > 16_666).count()
            );
        }
    }
}

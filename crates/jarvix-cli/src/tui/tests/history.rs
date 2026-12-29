use std::{fs, io::Write as _, time::Duration};

use jarvix_core::{Core, TurnEvent, TurnEventKind, TurnExitReason};
use ratatui::{Terminal, backend::TestBackend};
use ratatui_textarea::Key;
use serde_json::Value;
use tempfile::tempdir;
use termina::event::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use tokio::sync::broadcast;

use super::{PendingAdapter, SETTLE, find_row};
use crate::tui::{
    composer,
    state::{Chat, InputHistory, KeyAction, PromptHistoryStore, history::HistoryLimits},
    view,
};
use jarvix_transport::skills::{SkillEntry, SkillInvocation};

fn type_text(chat: &mut Chat, core: &Core, text: &str) {
    for ch in text.chars() {
        chat.handle_key(KeyEvent::new(KeyCode::Char(ch), Modifiers::NONE), core);
    }
}

#[test]
fn a_prediction_is_only_editable_input_after_tab() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test".into());
    chat.view.input.set_placeholder_text("run the tests");
    let mut terminal = Terminal::new(TestBackend::new(90, 25)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    assert!(find_row(terminal.backend().buffer(), "run the tests").is_some());
    let enter = KeyCode::Enter.into();
    chat.handle_key(enter, &core);
    assert!(chat.pending_submit(enter).is_none());
    assert!(!chat.is_busy());
    chat.handle_key(KeyCode::Tab.into(), &core);
    assert_eq!(chat.pending_submit(enter).unwrap().0, "run the tests");
    assert!(chat.view.input.placeholder_text().is_empty());
    assert!(!chat.is_busy());

    chat.view.clear_input();
    chat.view.input.set_placeholder_text("discard");
    chat.handle_key(KeyCode::Escape.into(), &core);
    assert!(chat.view.input.placeholder_text().is_empty());
    chat.view.input.set_placeholder_text("discard");
    type_text(&mut chat, &core, "x");
    chat.handle_key(KeyCode::Backspace.into(), &core);
    assert!(chat.view.input.placeholder_text().is_empty());
    let (sender, receiver) = tokio::sync::oneshot::channel();
    chat.view.prediction = Some(Box::pin(async move { receiver.await.unwrap() }));
    chat.view.paste("用户草稿");
    assert!(sender.is_closed());
    assert_eq!(chat.pending_submit(enter).unwrap().0, "用户草稿");
}

async fn finish_active_turn(
    chat: &mut Chat,
    core: &Core,
    events: &mut broadcast::Receiver<TurnEvent>,
) {
    let started = events.try_recv().expect("turn started event");
    core.cancel_turn(started.turn_id);
    let exited = loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        if ev.turn_id == started.turn_id && matches!(ev.kind, TurnEventKind::Exited(_)) {
            break ev;
        }
    };
    chat.handle_turn_event(exited);
    assert!(!chat.is_busy());
}

async fn send_prompt(
    chat: &mut Chat,
    core: &Core,
    events: &mut broadcast::Receiver<TurnEvent>,
    text: &str,
) {
    type_text(chat, core, text);
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), core),
        KeyAction::Continue
    ));
    assert!(chat.is_busy());
    finish_active_turn(chat, core, events).await;
}

fn input_text(chat: &Chat) -> String {
    chat.view.input.lines().join("\n")
}

#[test]
fn history_store_defaults_roundtrip_dedup_and_entry_size_limits() {
    let defaults = HistoryLimits::default();
    assert_eq!(defaults.max_entries, 1_000);
    assert_eq!(defaults.max_entry_bytes, 8 * 1024);
    assert_eq!(defaults.max_file_bytes, 1024 * 1024);

    let dir = tempdir().unwrap();
    let path = dir.path().join("nested").join("history.jsonl");
    let mut default_store = PromptHistoryStore::new(path.clone());
    assert!(default_store.load().is_empty());
    default_store.append("hello");
    assert_eq!(default_store.load(), vec!["hello".to_owned()]);
    let raw = fs::read_to_string(&path).unwrap();
    let parsed: Value = serde_json::from_str(raw.trim()).unwrap();
    assert_eq!(parsed["text"], "hello");
    assert!(parsed["ts"].as_i64().unwrap() > 0);

    let path2 = dir.path().join("bounded.jsonl");
    let limits = HistoryLimits {
        max_entries: 10,
        max_entry_bytes: 16,
        max_file_bytes: 4096,
    };
    let mut history =
        InputHistory::from_store(PromptHistoryStore::with_limits(path2.clone(), limits));
    history.record("   \n\t ");
    history.record("first");
    history.record("first");
    history.record("line 1\nline 2");
    history.record("first");
    let exact_entry = "a".repeat(16);
    let oversized_entry = "b".repeat(17);
    history.record(&exact_entry);
    history.record(&oversized_entry);

    let mut mem_ed = composer::new_editor();
    assert!(history.navigate(&mut mem_ed, true));
    assert_eq!(mem_ed.lines().join("\n"), exact_entry);
    for expected in ["first", "line 1\nline 2", "first"] {
        assert!(history.navigate(&mut mem_ed, true));
        assert_eq!(mem_ed.lines().join("\n"), expected);
    }
    assert!(!history.navigate(&mut mem_ed, true));

    let mut reloaded = PromptHistoryStore::with_limits(path2, limits);
    assert_eq!(
        reloaded.load(),
        vec![
            "first".to_owned(),
            "line 1\nline 2".to_owned(),
            "first".to_owned(),
            exact_entry,
        ]
    );

    let mut direct = PromptHistoryStore::with_limits(
        dir.path().join("tiny.jsonl"),
        HistoryLimits {
            max_entries: 5,
            max_entry_bytes: 8,
            max_file_bytes: 10,
        },
    );
    assert_eq!(direct.append("   "), None);
    assert_eq!(direct.append("123456789"), None);
    assert_eq!(direct.append("12345678"), None);
    assert!(!dir.path().join("tiny.jsonl").exists());

    let mut exact_direct = PromptHistoryStore::with_limits(
        dir.path().join("exact_entry.jsonl"),
        HistoryLimits {
            max_entries: 5,
            max_entry_bytes: 8,
            max_file_bytes: 4096,
        },
    );
    assert_eq!(exact_direct.append("123456789"), None);
    assert_eq!(exact_direct.append("12345678"), None);
    assert_eq!(exact_direct.load(), vec!["12345678".to_owned()]);

    let mut zero_cap = InputHistory::with_limits(HistoryLimits {
        max_entries: 0,
        max_entry_bytes: 16,
        max_file_bytes: 1024,
    });
    zero_cap.record("ignored");
    let mut editor = composer::new_editor();
    assert!(!zero_cap.navigate(&mut editor, true));
}

#[test]
fn history_store_enforces_entry_and_file_byte_caps_and_cleans_corrupt_lines() {
    let dir = tempdir().unwrap();

    let count_path = dir.path().join("count.jsonl");
    let count_limits = HistoryLimits {
        max_entries: 2,
        max_entry_bytes: 64,
        max_file_bytes: 4096,
    };
    let mut count_store = PromptHistoryStore::with_limits(count_path.clone(), count_limits);
    assert_eq!(count_store.append("e1"), None);
    {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(&count_path)
            .unwrap();
        writeln!(file, r#"{{"text":"ext","ts":1}}"#).unwrap();
    }
    assert_eq!(count_store.append("e2"), None);
    assert_eq!(fs::read_to_string(&count_path).unwrap().lines().count(), 3);
    let synced = count_store.append("e3");
    assert_eq!(synced, Some(vec!["e2".to_owned(), "e3".to_owned()]));
    assert_eq!(fs::read_to_string(&count_path).unwrap().lines().count(), 2);

    let sample_path = dir.path().join("sample.jsonl");
    let mut sample = PromptHistoryStore::new(sample_path.clone());
    sample.append("one");
    let one_line_len = fs::metadata(&sample_path).unwrap().len() as usize;

    let mut exact_fit_append = PromptHistoryStore::with_limits(
        dir.path().join("fit_one.jsonl"),
        HistoryLimits {
            max_entries: 10,
            max_entry_bytes: 64,
            max_file_bytes: one_line_len,
        },
    );
    assert_eq!(exact_fit_append.append("one"), None);
    assert_eq!(exact_fit_append.load(), vec!["one".to_owned()]);

    let mut synced_history = InputHistory::from_store(PromptHistoryStore::with_limits(
        dir.path().join("sync_mem.jsonl"),
        HistoryLimits {
            max_entries: 10,
            max_entry_bytes: 64,
            max_file_bytes: one_line_len,
        },
    ));
    synced_history.record("one");
    synced_history.record("two");
    let mut synced_ed = composer::new_editor();
    assert!(synced_history.navigate(&mut synced_ed, true));
    assert_eq!(synced_ed.lines().join("\n"), "two");
    assert!(!synced_history.navigate(&mut synced_ed, true));

    let byte_path = dir.path().join("bytes.jsonl");
    fs::write(&byte_path, "bad\n").unwrap();
    let byte_limits = HistoryLimits {
        max_entries: 10,
        max_entry_bytes: 64,
        max_file_bytes: 4 + one_line_len,
    };
    let mut byte_store = PromptHistoryStore::with_limits(byte_path.clone(), byte_limits);
    assert_eq!(byte_store.append("one"), None);
    assert!(fs::read_to_string(&byte_path).unwrap().starts_with("bad\n"));
    let synced = byte_store.append("two");
    assert_eq!(synced, Some(vec!["two".to_owned()]));
    let after_raw = fs::read_to_string(&byte_path).unwrap();
    assert!(!after_raw.contains("bad"));
    assert!(after_raw.len() <= byte_limits.max_file_bytes);

    let exact_path = dir.path().join("exact.jsonl");
    let line_a = "{\"text\":\"aa\",\"ts\":1}\n";
    let line_b = "{\"text\":\"bb\",\"ts\":2}\n";
    let exact_two = line_a.len() + line_b.len();
    fs::write(&exact_path, format!("{line_a}\n{line_b}")).unwrap();

    let mut no_rewrite = PromptHistoryStore::with_limits(
        exact_path.clone(),
        HistoryLimits {
            max_entries: 2,
            max_entry_bytes: 64,
            max_file_bytes: exact_two + 1,
        },
    );
    assert_eq!(no_rewrite.load(), vec!["aa".to_owned(), "bb".to_owned()]);
    assert!(fs::read_to_string(&exact_path).unwrap().contains("\n\n"));

    let mut shrink_blank = PromptHistoryStore::with_limits(
        exact_path.clone(),
        HistoryLimits {
            max_entries: 2,
            max_entry_bytes: 64,
            max_file_bytes: exact_two,
        },
    );
    assert_eq!(shrink_blank.load(), vec!["aa".to_owned(), "bb".to_owned()]);
    assert_eq!(fs::read_to_string(&exact_path).unwrap().len(), exact_two);

    let mut drop_oldest = PromptHistoryStore::with_limits(
        exact_path.clone(),
        HistoryLimits {
            max_entries: 2,
            max_entry_bytes: 64,
            max_file_bytes: exact_two - 1,
        },
    );
    assert_eq!(drop_oldest.load(), vec!["bb".to_owned()]);
    assert!(fs::read_to_string(&exact_path).unwrap().len() < exact_two);

    let entry_trim_path = dir.path().join("entry_trim.jsonl");
    fs::write(
        &entry_trim_path,
        concat!(
            "{\"text\":\"e1\",\"ts\":1}\n",
            "{\"text\":\"e2\",\"ts\":2}\n",
            "{\"text\":\"e3\",\"ts\":3}\n",
        ),
    )
    .unwrap();
    let mut entry_trim_store = PromptHistoryStore::with_limits(
        entry_trim_path.clone(),
        HistoryLimits {
            max_entries: 2,
            max_entry_bytes: 64,
            max_file_bytes: 4096,
        },
    );
    assert_eq!(
        entry_trim_store.load(),
        vec!["e2".to_owned(), "e3".to_owned()]
    );
    assert_eq!(
        fs::read_to_string(&entry_trim_path)
            .unwrap()
            .lines()
            .count(),
        2
    );

    let dirty_path = dir.path().join("dirty.jsonl");
    fs::write(
        &dirty_path,
        concat!(
            "not json\n",
            "{\"text\":\"   \",\"ts\":1}\n",
            "{\"text\":\"too-long-entry\",\"ts\":2}\n",
            "{\"text\":\"ok123\",\"ts\":3}\n",
            "{\"text\":\"ok123\",\"ts\":4}\n",
            "{\"text\":\"ok2\",\"ts\":5}\n",
        ),
    )
    .unwrap();
    let mut clean_store = PromptHistoryStore::with_limits(
        dirty_path.clone(),
        HistoryLimits {
            max_entries: 5,
            max_entry_bytes: 5,
            max_file_bytes: 4096,
        },
    );
    assert_eq!(
        clean_store.load(),
        vec!["ok123".to_owned(), "ok2".to_owned()]
    );
    assert_eq!(fs::read_to_string(&dirty_path).unwrap().lines().count(), 2);

    let mut mem = InputHistory::with_limits(HistoryLimits {
        max_entries: 2,
        max_entry_bytes: 8,
        max_file_bytes: 4096,
    });
    mem.record("   ");
    mem.record("m1");
    mem.record("m2");
    mem.record("m3");
    mem.record("123456789");
    let mut ed = composer::new_editor();
    assert!(mem.navigate(&mut ed, true));
    assert_eq!(ed.lines().join("\n"), "m3");
    assert!(mem.navigate(&mut ed, true));
    assert_eq!(ed.lines().join("\n"), "m2");
    assert!(!mem.navigate(&mut ed, true));
    assert_eq!(ed.lines().join("\n"), "m2");
}

#[tokio::test]
async fn chat_up_down_history_handles_multiline_drafts_slash_commands_and_busy_turns() {
    let dir = tempdir().unwrap();
    let history_path = dir.path().join("history.jsonl");
    let core = Core::new(PendingAdapter);
    let mut events = core.subscribe();
    let mut chat = Chat::new("test-model".into());
    chat.set_input_history(InputHistory::from_store(PromptHistoryStore::new(
        history_path.clone(),
    )));
    chat.set_skills(vec![SkillEntry {
        name: "review".into(),
        description: "Review changes".into(),
        argument_hint: None,
        invocation: SkillInvocation::AutoAndManual,
        enabled: true,
    }]);

    send_prompt(&mut chat, &core, &mut events, "first prompt").await;

    type_text(&mut chat, &core, "line one");
    chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::SHIFT), &core);
    type_text(&mut chat, &core, "line two");
    chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), &core);
    finish_active_turn(&mut chat, &core, &mut events).await;

    for cmd in [
        "/models",
        "/models ",
        "/sessions",
        "/resume ",
        "/new ",
        "/clear",
        "/exit",
        "/quit ",
        "/compact ",
    ] {
        type_text(&mut chat, &core, cmd);
        let action = chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), &core);
        assert!(!matches!(action, KeyAction::Continue));
        chat.view.clear_overlays();
    }

    type_text(&mut chat, &core, "/compact focus on auth");
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), &core),
        KeyAction::Compact(Some(ref focus)) if focus == "focus on auth"
    ));
    type_text(&mut chat, &core, "/sessions abc123");
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), &core),
        KeyAction::ResumeSession(ref id) if id == "abc123"
    ));

    let mut reloaded_chat = Chat::new("test-model".into());
    reloaded_chat.set_input_history(InputHistory::from_store(PromptHistoryStore::new(
        history_path,
    )));
    reloaded_chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&reloaded_chat), "/sessions abc123");

    type_text(&mut chat, &core, "draft 1");
    chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::SHIFT), &core);
    type_text(&mut chat, &core, "draft 2");
    assert_eq!(chat.view.input.cursor(), (1, 7));

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "draft 1\ndraft 2");
    assert_eq!(chat.view.input.cursor().0, 0);

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123");
    assert!(chat.view.completion(false).is_none());

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/compact focus on auth");

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "line one\nline two");
    assert_eq!(chat.view.input.cursor(), (0, "line one".len()));

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "first prompt");
    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "first prompt");

    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "line one\nline two");
    assert_eq!(chat.view.input.cursor(), (1, "line two".len()));

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "line one\nline two");
    assert_eq!(chat.view.input.cursor().0, 0);

    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "line one\nline two");
    assert_eq!(chat.view.input.cursor().0, 1);

    chat.handle_key(KeyEvent::new(KeyCode::Left, Modifiers::NONE), &core);
    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/compact focus on auth");

    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123");

    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "draft 1\ndraft 2");

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123");
    type_text(&mut chat, &core, "!");
    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123!");

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123");
    chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::SHIFT), &core);
    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123\n");

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123");
    chat.view.paste(" extra");
    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123 extra");

    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::SHIFT), &core);
    assert_eq!(input_text(&chat), "/sessions abc123 extra");

    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    terminal
        .draw(|frame| view::render(frame, &mut chat, SETTLE))
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let y = find_row(&buf, "first prompt").unwrap();
    let start_x = (buf.area.left()..buf.area.right())
        .find(|&x| buf[(x, y)].symbol() == "f")
        .unwrap();
    for (kind, col) in [
        (MouseEventKind::Down(MouseButton::Left), start_x),
        (MouseEventKind::Drag(MouseButton::Left), start_x + 4),
        (MouseEventKind::Up(MouseButton::Left), start_x + 4),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column: col,
            row: y,
            modifiers: Modifiers::NONE,
        }));
    }
    assert!(chat.view.transcript.has_selection());
    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert!(!chat.view.transcript.has_selection());

    for (kind, col) in [
        (MouseEventKind::Down(MouseButton::Left), start_x),
        (MouseEventKind::Drag(MouseButton::Left), start_x + 4),
        (MouseEventKind::Up(MouseButton::Left), start_x + 4),
    ] {
        assert!(chat.view.handle_mouse(MouseEvent {
            kind,
            column: col,
            row: y,
            modifiers: Modifiers::NONE,
        }));
    }
    assert!(chat.view.transcript.has_selection());
    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert!(!chat.view.transcript.has_selection());

    chat.reset_to_empty_session();
    chat.handle_key(KeyEvent::new(KeyCode::Char('u'), Modifiers::CONTROL), &core);
    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "/sessions abc123");

    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "");
    type_text(&mut chat, &core, "/");
    let before_sel = chat.view.completion(false).unwrap().selected;
    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(
        chat.view.completion(false).unwrap().selected,
        before_sel + 1
    );
    assert_eq!(input_text(&chat), "/");

    chat.handle_key(KeyEvent::new(KeyCode::Char('u'), Modifiers::CONTROL), &core);
    type_text(&mut chat, &core, "run $review");
    assert!(chat.view.completion(false).is_some());
    chat.handle_key(KeyEvent::new(KeyCode::Escape, Modifiers::NONE), &core);
    chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), &core);
    finish_active_turn(&mut chat, &core, &mut events).await;
    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "run $review");
    assert!(chat.view.completion(false).is_none());

    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    type_text(&mut chat, &core, "active turn");
    chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), &core);
    assert!(chat.is_busy());
    type_text(&mut chat, &core, "queued draft");
    chat.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "active turn");
    chat.handle_key(KeyEvent::new(KeyCode::Down, Modifiers::NONE), &core);
    assert_eq!(input_text(&chat), "queued draft");

    finish_active_turn(&mut chat, &core, &mut events).await;
    let _ = TurnExitReason::Completed;
}

#[test]
fn composer_editor_input_maps_all_keys_and_modifiers() {
    let cases = [
        (
            KeyCode::Char('a'),
            Modifiers::NONE,
            Key::Char('a'),
            false,
            false,
            false,
        ),
        (
            KeyCode::Backspace,
            Modifiers::NONE,
            Key::Backspace,
            false,
            false,
            false,
        ),
        (
            KeyCode::Left,
            Modifiers::CONTROL,
            Key::Left,
            true,
            false,
            false,
        ),
        (
            KeyCode::Right,
            Modifiers::ALT,
            Key::Right,
            false,
            true,
            false,
        ),
        (KeyCode::Up, Modifiers::SHIFT, Key::Up, false, false, true),
        (
            KeyCode::Down,
            Modifiers::NONE,
            Key::Down,
            false,
            false,
            false,
        ),
        (KeyCode::Tab, Modifiers::NONE, Key::Tab, false, false, false),
        (
            KeyCode::BackTab,
            Modifiers::NONE,
            Key::Tab,
            false,
            false,
            true,
        ),
        (
            KeyCode::Delete,
            Modifiers::NONE,
            Key::Delete,
            false,
            false,
            false,
        ),
        (
            KeyCode::Home,
            Modifiers::NONE,
            Key::Home,
            false,
            false,
            false,
        ),
        (KeyCode::End, Modifiers::NONE, Key::End, false, false, false),
        (
            KeyCode::PageUp,
            Modifiers::NONE,
            Key::PageUp,
            false,
            false,
            false,
        ),
        (
            KeyCode::PageDown,
            Modifiers::NONE,
            Key::PageDown,
            false,
            false,
            false,
        ),
        (
            KeyCode::Function(5),
            Modifiers::NONE,
            Key::F(5),
            false,
            false,
            false,
        ),
        (
            KeyCode::Escape,
            Modifiers::NONE,
            Key::Null,
            false,
            false,
            false,
        ),
    ];
    for (code, modifiers, key, ctrl, alt, shift) in cases {
        let mapped = composer::editor_input(KeyEvent::new(code, modifiers));
        assert_eq!(mapped.key, key);
        assert_eq!(mapped.ctrl, ctrl);
        assert_eq!(mapped.alt, alt);
        assert_eq!(mapped.shift, shift);
    }
}

#[test]
fn resume_alias_with_id_is_recorded_in_prompt_history() {
    let dir = tempdir().unwrap();
    let history_path = dir.path().join("history.jsonl");
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("test-model".into());
    chat.set_input_history(InputHistory::from_store(PromptHistoryStore::new(
        history_path.clone(),
    )));

    type_text(&mut chat, &core, "/resume def456");
    assert!(matches!(
        chat.handle_key(KeyEvent::new(KeyCode::Enter, Modifiers::NONE), &core),
        KeyAction::ResumeSession(ref id) if id == "def456"
    ));

    let mut reloaded = Chat::new("test-model".into());
    reloaded.set_input_history(InputHistory::from_store(PromptHistoryStore::new(
        history_path,
    )));
    reloaded.handle_key(KeyEvent::new(KeyCode::Up, Modifiers::NONE), &core);
    assert_eq!(input_text(&reloaded), "/resume def456");
}

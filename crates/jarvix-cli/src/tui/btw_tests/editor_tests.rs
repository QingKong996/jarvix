use super::*;

#[test]
fn side_editor_moves_and_deletes_whole_images_without_swallowing_text_edits() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, _) = build_controller(dir.path(), PendingAdapter, None);
    let mut chat = Chat::new("mock::m1".into());
    controller.open_btw(&mut chat, None);
    let image = ImageContent {
        media_type: "image/png".into(),
        data: "YWJj".into(),
        width: None,
        height: None,
    };
    chat.view
        .btw
        .as_mut()
        .unwrap()
        .attach_image_content(image)
        .unwrap();
    let press = |chat: &mut Chat, code| chat.on_key(key(code), &controller.client);
    press(&mut chat, KeyCode::Left);
    let end = chat.view.btw.as_ref().unwrap().input.cursor();
    assert_eq!(end, (0, 10));
    press(&mut chat, KeyCode::Left);
    assert!(chat.view.btw_focused());
    assert_eq!(chat.view.btw.as_ref().unwrap().input.cursor(), (0, 0));
    press(&mut chat, KeyCode::Right);
    assert_eq!(chat.view.btw.as_ref().unwrap().input.cursor(), end);
    press(&mut chat, KeyCode::Left);
    press(&mut chat, KeyCode::Delete);
    let panel = chat.view.btw.as_ref().unwrap();
    assert!(panel.attachments.is_empty());
    assert!(panel.input.lines()[0].trim().is_empty());
    chat.view.paste("abc");
    press(&mut chat, KeyCode::Backspace);
    press(&mut chat, KeyCode::Left);
    press(&mut chat, KeyCode::Delete);
    assert_eq!(chat.view.btw.as_ref().unwrap().input.lines()[0].trim(), "a");
    assert!(chat.view.attachments.is_empty());
}

#[test]
fn side_chat_shortcuts_and_close_confirmation_respect_focus() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, _) = build_controller(dir.path(), PendingAdapter, None);
    let mut chat = Chat::new("mock::m1".into());
    controller.open_btw(&mut chat, None);
    for (modifier, fallback) in [(Modifiers::CONTROL, true), (Modifiers::ALT, false)] {
        assert!(
            matches!(chat.on_key(KeyEvent::new(KeyCode::Char('v'), modifier), &controller.client),KeyAction::PasteClipboard {allow_text_fallback} if allow_text_fallback == fallback)
        );
    }
    chat.view.paste("first");
    chat.on_key(
        KeyEvent::new(KeyCode::Char('j'), Modifiers::CONTROL),
        &controller.client,
    );
    chat.view.paste("second");
    assert_eq!(
        chat.view.btw.as_ref().unwrap().input.lines(),
        &["first", "second"]
    );
    let visible = chat.view.subagents.is_visible();
    chat.on_key(
        KeyEvent::new(KeyCode::Char('b'), Modifiers::CONTROL),
        &controller.client,
    );
    assert_ne!(chat.view.subagents.is_visible(), visible);
    for code in [KeyCode::Enter, KeyCode::Char('n'), KeyCode::Escape] {
        chat.on_key(key(KeyCode::Escape), &controller.client);
        assert!(chat.view.btw.as_ref().unwrap().confirm_close.is_some());
        assert!(matches!(
            chat.on_key(key(code), &controller.client),
            KeyAction::Continue
        ));
        assert!(chat.view.btw.as_ref().unwrap().confirm_close.is_none());
    }
    chat.on_key(key(KeyCode::Escape), &controller.client);
    chat.on_key(key(KeyCode::Tab), &controller.client);
    assert!(matches!(
        chat.on_key(key(KeyCode::Enter), &controller.client),
        KeyAction::CloseBtw
    ));
}

#[tokio::test]
async fn side_turn_reconciliation_ignores_old_events_and_replaces_stale_panels() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, _) = build_controller(dir.path(), PendingAdapter, None);
    let mut chat = Chat::new("mock::m1".into());
    controller.open_btw(&mut chat, None);
    controller.send_btw(&mut chat);
    assert!(chat.view.btw.as_ref().unwrap().activity().is_none());
    chat.view.paste("question");
    controller.send_btw(&mut chat);
    let panel = chat.view.btw.as_ref().unwrap();
    let turn = panel.active_turn.unwrap();
    assert!(panel.activity().is_some());
    assert!(panel.exchanges.last().unwrap().started_at.is_some());
    let id = panel.id;
    let activity = |chat: &mut Chat, kind| {
        chat.handle_btw_turn_event(
            id,
            TurnEvent {
                turn_id: turn,
                kind,
            },
        );
        chat.view.btw.as_ref().unwrap().activity()
    };
    let started = |name: &str| TurnEventKind::ToolCallStarted {
        call_id: "image".into(),
        name: name.into(),
        arguments: json!({"path":"photo.png"}),
    };
    use crate::tui::state::Activity;
    assert!(matches!(
        activity(&mut chat, started("exec_command")),
        Some(Activity::Waiting)
    ));
    assert!(matches!(
        activity(&mut chat, started("view_image")),
        Some(Activity::RunningTool)
    ));
    let finished = TurnEventKind::ToolCallFinished {
        call_id: "image".into(),
        summary: "ok".into(),
        is_error: false,
    };
    assert!(matches!(
        activity(&mut chat, finished),
        Some(Activity::Waiting)
    ));
    for (millis, expected) in [(1499, 1), (1500, 2)] {
        chat.handle_btw_turn_event(
            controller.client.btw_snapshot().unwrap().id,
            TurnEvent {
                turn_id: turn,
                kind: TurnEventKind::Retrying {
                    attempt: 1,
                    max_attempts: 2,
                    delay: Duration::from_millis(millis),
                    reason: "busy".into(),
                },
            },
        );
        assert_eq!(
            chat.view.btw.as_ref().unwrap().retrying,
            Some((1, 2, expected))
        );
    }
    let mut snapshot = controller.client.btw_snapshot().unwrap();
    chat.mark_btw_lagged();
    chat.reconcile_btw(Some(snapshot.clone()));
    assert!(chat.view.btw.as_ref().unwrap().is_running());
    let exit = TurnEvent {
        turn_id: turn,
        kind: TurnEventKind::Exited(TurnExitReason::Failed("lost".into())),
    };
    assert!(!chat.handle_btw_turn_event(snapshot.id + 1, exit.clone()));
    assert!(chat.handle_btw_turn_event(snapshot.id, exit));
    snapshot.active_turn = None;
    snapshot.messages.clear();
    chat.reconcile_btw(Some(snapshot.clone()));
    let panel = chat.view.btw.as_ref().unwrap();
    assert_eq!(panel.exchanges.len(), 1);
    assert!(matches!(
        panel.exchanges[0].exit,
        Some(TurnExitReason::Failed(_))
    ));
    snapshot.id += 1;
    chat.reconcile_btw(Some(snapshot.clone()));
    let panel = chat.view.btw.as_ref().unwrap();
    assert_eq!(panel.id, snapshot.id);
    assert!(panel.focused && panel.exchanges.is_empty());
    controller.client.close_btw().unwrap();
}

#[tokio::test]
async fn a_wakeup_dismisses_the_fork_picker_and_preserves_the_main_draft() {
    let dir = tempfile::tempdir().unwrap();
    let (controller, _) = build_controller(dir.path(), PendingAdapter, None);
    let mut chat = Chat::new("mock::m1".into());
    chat.view.paste("draft");
    controller.open_fork(&mut chat);
    assert!(chat.view.has_overlay());
    let turn = controller
        .client
        .send_prompt("trigger".into(), vec![])
        .unwrap();
    chat.show_wakeup(turn, "worker finished".into());
    assert!(chat.is_running());
    assert!(!chat.view.has_overlay());
    let row = chat.view.exchanges.last().unwrap();
    assert!(row.started_at.is_some());
    assert!(
        matches!(&row.items[..],[crate::tui::state::ExchangeItem::UserPrompt{text,..}] if text=="worker finished")
    );
    assert_eq!(chat.view.input.lines()[0], "draft");
    assert!(controller.client.interrupt(turn));
}

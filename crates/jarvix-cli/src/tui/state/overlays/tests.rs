use super::*;
use jarvix_transport::session_store::{ArchivedSessionSummary, SessionSummary};

#[test]
fn completion_obeys_quoting_focus_and_overlay_ownership() {
    assert_eq!(file_query("see @a b"), None);
    assert_eq!(file_query("see @a\"b"), None);
    assert_eq!(file_query("see @\"a b"), Some((4, "a b")));
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("notes"), "").unwrap();
    let mut chat = Chat::new("mock".into());
    chat.set_cwd(root.path().to_owned());
    let key = KeyEvent::from(KeyCode::Tab);
    chat.view.completion_state.pending = Some(key);
    chat.open_archive(Vec::new());
    assert!(chat.view.take_pending_completion().is_none());
    chat.view.archive = None;
    assert_eq!(chat.view.take_pending_completion(), Some(key));

    chat.open_btw(jarvix_transport::BtwSnapshot {
        id: 1,
        model: "mock".into(),
        model_label: "Mock".into(),
        options: Default::default(),
        messages: vec![],
        active_turn: None,
    });
    chat.view.paste("@notes");
    assert!(chat.view.btw_completion().is_some());
    chat.view.btw.as_mut().unwrap().focused = false;
    assert!(chat.view.btw_completion().is_none());
    let panel = chat.view.btw.as_mut().unwrap();
    panel.focused = true;
    panel.confirm_close = Some(super::super::BtwCloseConfirm::new());
    assert!(chat.view.btw_completion().is_none());
    chat.view.btw.as_mut().unwrap().confirm_close = None;
    chat.open_archive(Vec::new());
    assert!(chat.view.btw_completion().is_none());
}

#[tokio::test]
async fn completing_a_recalled_filename_detaches_it_from_history() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("notes"), "").unwrap();
    let mut chat = Chat::new("mock".into());
    chat.set_cwd(root.path().to_owned());
    let view = &mut chat.view;
    view.record_input_history("@not");
    view.input.insert_str("draft");
    assert!(view.input_history.navigate(&mut view.input, true));
    if view.completion(false).unwrap().items.is_empty() {
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            view.file_search.ready.notified(),
        )
        .await
        .unwrap();
    }
    chat.handle_completion_key(KeyCode::Tab.into()).unwrap();
    let view = &mut chat.view;
    assert_eq!(view.input.lines(), &["@notes "]);
    assert!(!view.input_history.navigate(&mut view.input, false));
}

#[test]
fn live_title_updates_drive_the_session_spinner_and_target_only_the_matching_archive_row() {
    let mut chat = Chat::new("mock".into());
    let now = chrono::Utc::now();
    chat.open_sessions(
        vec![SessionSummary {
            project_id: String::from("test").try_into().unwrap(),
            title: None,
            title_generating: false,
            parent_session_id: None,
            id: "main".into(),
            created_at: now.to_rfc3339(),
            updated_at: now,
            preview: "main".into(),
        }],
        "main".into(),
    );
    assert!(!chat.view.animating());
    chat.update_session_title("main", None, true);
    assert!(chat.view.animating());
    chat.update_session_title("main", Some("done".into()), false);
    assert!(!chat.view.animating());
    let archived = |id: &str| ArchivedSessionSummary {
        id: id.into(),
        title: None,
        title_generating: true,
        parent_session_id: None,
        archived_at: now,
        updated_at: now,
        preview: id.into(),
    };
    chat.open_archive(vec![archived("one"), archived("two")]);
    chat.update_session_title("two", Some("updated".into()), false);
    let entries = &chat.view.archive.as_ref().unwrap().entries;
    assert!(entries[0].title_generating);
    assert_eq!(entries[1].title.as_deref(), Some("updated"));
    assert!(!entries[1].title_generating);
}

#[test]
fn permissions_require_an_exact_command_boundary() {
    for (prompt, expected) in [
        ("/permissions", ""),
        ("/permissions\tfull-access", "full-access"),
    ] {
        assert!(
            matches!(resolve_slash_command(prompt), Some(KeyAction::Permissions(mode)) if mode == expected)
        );
    }
    assert!(!matches!(
        resolve_slash_command("/permissions-old"),
        Some(KeyAction::Permissions(_))
    ));
}

#[tokio::test]
async fn prediction_requires_idle_empty_input_and_yields_to_overlays_and_modifiers() {
    use jarvix_transport::{Directory, SessionStart};
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let client = Directory::at(home.path())
        .client(root.path().into(), SessionStart::New)
        .unwrap();
    let mut chat = Chat::new("mock".into());
    assert!(!chat.can_predict());
    chat.request_prediction(&client);
    assert!(!chat.view.has_prediction());
    assert!(!chat.view.prediction_key((KeyCode::Tab, Modifiers::NONE)));
    assert!(!chat.view.prediction_key((KeyCode::Escape, Modifiers::NONE)));
    chat.view.exchanges.push(Exchange::default());
    assert!(chat.can_predict());
    client.save_prompt_prediction(false).unwrap();
    chat.request_prediction(&client);
    assert!(!chat.view.has_prediction());
    client.save_prompt_prediction(true).unwrap();
    chat.request_prediction(&client);
    assert!(chat.view.has_prediction());
    chat.begin_compaction();
    assert!(!chat.can_predict());
    chat.request_prediction(&client);
    assert!(!chat.view.has_prediction());
    chat.fail_compaction("cancelled".into());

    chat.view.input.set_placeholder_text("next");
    assert!(!chat.view.prediction_key((KeyCode::Tab, Modifiers::SHIFT)));
    chat.open_archive(Vec::new());
    assert!(!chat.view.prediction_key((KeyCode::Escape, Modifiers::NONE)));
    chat.view.archive = None;
    chat.view.set_input("draft");
    chat.view.input.set_placeholder_text("next");
    assert!(!chat.view.prediction_key((KeyCode::Tab, Modifiers::NONE)));
    assert!(!chat.can_predict());
}

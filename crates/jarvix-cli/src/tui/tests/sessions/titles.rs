use super::{Chat, Duration, render_text};
use chrono::Utc;
use jarvix_transport::session_store::SessionSummary;

#[test]
fn title_updates_animate_only_the_matching_picker_row_and_preserve_navigation() {
    let mut chat = Chat::new("mock".into());
    let before = render_text(&mut chat, 100, 16);
    chat.update_session_title("s1", None, true);
    assert_eq!(render_text(&mut chat, 100, 16), before);
    assert!(!chat.view.motion.is_running());
    let now = Utc::now();
    let entries = ["s1", "s2"]
        .into_iter()
        .map(|id| SessionSummary {
            project_id: String::from("test").try_into().unwrap(),
            title: None,
            title_generating: false,
            id: id.into(),
            parent_session_id: None,
            created_at: now.to_rfc3339(),
            updated_at: now,
            preview: format!("preview {id}"),
        })
        .collect();
    chat.open_sessions(entries, "s2".into());
    chat.update_session_title("s1", None, true);
    let screen = render_text(&mut chat, 100, 16);
    assert!(
        screen
            .lines()
            .any(|line| line.contains("s1") && line.contains("⠋") && line.contains("preview s1"))
    );
    assert!(
        !screen
            .lines()
            .any(|line| line.contains("s2") && line.contains("⠋"))
    );
    let picker = chat.view.sessions.as_mut().unwrap();
    assert!(picker.animating());
    assert_eq!(picker.spinner(Duration::from_millis(100)), "⠙");
    chat.update_session_title("s1", None, false);
    assert!(render_text(&mut chat, 100, 16).contains("preview s1"));
    assert!(!chat.view.sessions.as_ref().unwrap().animating());
    chat.update_session_title("s1", Some("New title".into()), false);
    let screen = render_text(&mut chat, 100, 16);
    assert!(screen.contains("New title") && !screen.contains("preview s1"));
    assert!(screen.contains("▸ s2"));
    chat.close_sessions();
    assert!(!render_text(&mut chat, 100, 16).contains("New title"));
}

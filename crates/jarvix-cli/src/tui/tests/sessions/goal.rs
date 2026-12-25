use super::{Chat, Core, KeyAction, KeyCode, PendingAdapter, render_text};
use jarvix_transport::{GoalSnapshot, GoalState};

#[tokio::test]
async fn goal_commands_complete_and_stay_available_during_a_turn() {
    let core = Core::new(PendingAdapter);
    let mut chat = Chat::new("mock".into());
    chat.view.paste("/go");
    assert!(render_text(&mut chat, 80, 16).contains("▸ /goal"));
    assert!(
        matches!(chat.handle_key(KeyCode::Enter.into(), &core), KeyAction::Goal(args) if args.is_empty())
    );
    chat.show_goal();
    assert!(render_text(&mut chat, 80, 16).contains("No goal"));
    chat.view.paste("busy");
    chat.handle_key(KeyCode::Enter.into(), &core);
    for args in ["", "check all targets", "pause", "clear"] {
        chat.view.paste(&format!("/goal {args}"));
        assert!(
            matches!(chat.handle_key(KeyCode::Enter.into(), &core), KeyAction::Goal(input) if input == args)
        );
    }
    assert!(chat.view.queued_commands.is_empty());
    core.cancel_active_turn();
}

#[test]
fn paused_goal_displays_text_status_and_reason() {
    let mut chat = Chat::new("mock".into());
    chat.update_goal(GoalSnapshot {
        session_id: "1".into(),
        goal: Some(GoalState::active("run checks".into()).paused("interrupted".into())),
        reviewing_turn: None,
    });
    chat.show_goal();
    let text = render_text(&mut chat, 96, 16);
    assert!(text.contains("Goal paused"));
    assert!(text.contains("interrupted"));
    assert!(text.contains("run checks"));
}

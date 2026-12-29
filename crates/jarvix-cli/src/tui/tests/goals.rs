use super::*;
use crate::tui::Controller;
use jarvix_transport::{GoalState, GoalStatus};
use termina::event::KeyEventKind;

#[tokio::test]
async fn binding_and_goal_commands_mirror_the_client() {
    let dir = tempfile::tempdir().unwrap();
    let (client, _) = fixtures::test_client(dir.path(), PendingAdapter);
    let controller = Controller { client };
    let mut chat = Chat::new("mock".into());
    controller.goal(&mut chat, "check project".into());
    let active = GoalState::active("check project".into());
    assert_eq!(chat.view.goal.as_ref(), Some(&active));
    let mut restored = Chat::new("mock".into());
    controller.bind_project(&mut restored);
    assert_eq!(restored.view.cwd, Some(dir.path().join("workspace")));
    assert_eq!(
        restored.view.file_search.roots,
        Some(controller.client.roots())
    );
    assert_eq!(restored.view.goal, Some(active));
    controller.goal(&mut restored, "pause".into());
    assert_eq!(restored.view.goal.unwrap().status, GoalStatus::Paused);
    controller.goal(&mut chat, "clear".into());
    assert!(chat.view.goal.is_none());
    assert!(controller.client.goal().goal.is_none());
    controller.client.interrupt_all();
}

#[tokio::test]
async fn goal_interrupts_apply_to_workers_or_reviews_and_ignore_key_repeats() {
    let core = Core::new(PendingAdapter);
    let id = core
        .take_turn(jarvix_core::TurnRequest::new("mock", "task"))
        .unwrap();
    let interrupt = KeyEvent::new(KeyCode::Char('c'), Modifiers::CONTROL);
    for (workers, review) in [(0, None), (1, None), (0, Some(id))] {
        let mut chat = Chat::new("mock".into());
        chat.view.goal = Some(GoalState::active("task".into()));
        chat.view.running_subagents = workers;
        chat.view.reviewing_turn = review;
        let mut repeat = interrupt;
        repeat.kind = KeyEventKind::Repeat;
        assert!(matches!(
            chat.handle_key(repeat, &core),
            KeyAction::Continue
        ));
        let busy = workers > 0 || review.is_some();
        assert_eq!(
            matches!(chat.handle_key(interrupt, &core), KeyAction::InterruptGoal),
            busy
        );
        assert!(matches!(
            chat.handle_key(KeyCode::Escape.into(), &core),
            KeyAction::Continue
        ));
        let second = chat.handle_key(KeyCode::Escape.into(), &core);
        assert_eq!(matches!(second, KeyAction::InterruptGoal), busy);
    }
    assert!(core.cancel_turn(id));
}

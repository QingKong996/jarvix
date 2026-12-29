use super::*;
use crate::{GoalDecision, GoalState, tests::GoalSession};

#[tokio::test]
async fn pending_messages_delay_review_and_invalidate_a_verdict_until_delivery() {
    let adapter = RoutedAdapter::shared(vec![(
        MAIN_AGENT_ID,
        vec![reply_step(r#"{"met":true,"reason":"ready"}"#)],
    )]);
    let manager = test_manager(adapter.clone());
    let core = Core::new(adapter).with_session(Arc::new(GoalSession::default()));
    core.set_goal(Some(GoalState::active("build".into())))
        .unwrap();
    core.state.lock().unwrap().goal.completed = Some(Default::default());
    let wake = || {
        manager.requeue_main_inbox_front(vec![manager::MainInboxItem {
            body: "update".into(),
        }])
    };
    wake();
    assert!(core.review_goal(
        Some(&manager),
        "main".into(),
        Default::default(),
        |_| panic!("premature review")
    ));
    assert_eq!(core.reviewing_turn(), None);
    assert_eq!(manager.take_main_inbox().len(), 1);
    let (send, receive) = tokio::sync::oneshot::channel();
    assert!(core.review_goal(
        Some(&manager),
        "main".into(),
        Default::default(),
        move |review| {
            let _ = send.send(review);
        }
    ));
    let review = tokio::time::timeout(Duration::from_secs(2), receive)
        .await
        .unwrap()
        .unwrap();
    wake();
    assert_eq!(
        core.finish_goal_review(Some(&manager), &review),
        Ok(GoalDecision::Wait)
    );
    assert_eq!(core.reviewing_turn(), None);
}

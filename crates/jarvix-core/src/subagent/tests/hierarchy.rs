use super::wait::WaitMode;
use super::*;
use crate::{Message, TurnEventKind};

const TIMEOUT: Duration = Duration::from_secs(3);

fn pause() -> ScriptStep {
    tool_call_step("pause", WAIT_SUBAGENT_TOOL, json!({}))
}

fn delegate() -> ScriptStep {
    tool_call_step(
        "delegate",
        SPAWN_SUBAGENT_TOOL,
        json!({"task": "next level", "model": "test::model"}),
    )
}

fn spawn(manager: &SubagentManager, parent: &str) -> String {
    manager
        .spawn_from(parent, "work".into(), None, "test::model", None)
        .unwrap()
        .id
}

async fn settled(manager: &SubagentManager) {
    wait_until(TIMEOUT, || !manager.has_running()).await;
}

fn after_message(expected: &'static str, mut next: ScriptStep) -> ScriptStep {
    Box::new(move |request| {
        let Some(Message::User(message)) = request.messages.last() else {
            panic!("expected an incoming message");
        };
        assert!(
            message.text_body().contains(expected),
            "{}",
            message.text_body()
        );
        next(request)
    })
}

#[tokio::test]
async fn real_spawn_stops_at_five_and_results_wake_only_each_parent() {
    let manager = test_manager(RoutedAdapter::shared(vec![
        (
            "sa-1",
            vec![
                delegate(),
                pause(),
                after_message("level three", reply_step("level two")),
            ],
        ),
        (
            "sa-2",
            vec![
                delegate(),
                pause(),
                after_message("level four", reply_step("level three")),
            ],
        ),
        (
            "sa-3",
            vec![
                delegate(),
                pause(),
                after_message("level five", reply_step("level four")),
            ],
        ),
        (
            "sa-4",
            vec![
                Box::new(|request| {
                    let system = request.system.as_deref().unwrap();
                    assert!(system.contains("depth 5 of 5") && system.contains("parent is `sa-3`"));
                    assert!(!system.contains(WORKER_CLEANUP));
                    assert!(
                        !request
                            .tools
                            .iter()
                            .any(|tool| tool.name == SPAWN_SUBAGENT_TOOL)
                    );
                    let wait = request
                        .tools
                        .iter()
                        .find(|tool| tool.name == WAIT_SUBAGENT_TOOL)
                        .unwrap();
                    assert_eq!(wait.parameters["properties"], json!({}));
                    after_message("id=\"sa-3\"", delegate())(request)
                }),
                Box::new(|request| {
                    assert!(
                        matches!(request.messages.last(), Some(Message::ToolResult(result))
                    if result.is_error && result.text_body().contains("unknown tool"))
                    );
                    pause()(request)
                }),
                after_message("continue", reply_step("level five")),
            ],
        ),
    ]));
    spawn(&manager, MAIN_AGENT_ID);
    settled(&manager).await;
    let items = manager.list(MAIN_AGENT_ID);
    assert_eq!(items.len(), 4);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(item.depth, index + 2);
        assert_eq!(
            item.parent_agent_id,
            if index == 0 {
                MAIN_AGENT_ID
            } else {
                &items[index - 1].id
            }
        );
        assert_eq!(item.status, SubagentStatus::Waiting);
        assert_eq!(item.turns_completed, 1);
        assert_eq!(item.last_reply_preview, None);
    }
    assert!(!manager.has_pending_main_inbox());
    assert!(
        manager
            .spawn_from("sa-4", "extra".into(), None, "test::model", None)
            .unwrap_err()
            .contains("maximum agent depth")
    );
    manager
        .send_user_message("sa-4", UserMessage::text("continue"))
        .unwrap();
    settled(&manager).await;
    let inbox = manager.take_main_inbox();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].body.contains("from=\"sa-1\"") && inbox[0].body.contains("level two"));
    assert!(!inbox[0].body.contains(CLEANUP_HINT));
    assert!(
        manager
            .list(MAIN_AGENT_ID)
            .iter()
            .all(|item| item.status == SubagentStatus::Idle && item.turns_completed == 2)
    );
}

#[tokio::test]
async fn killing_a_descendant_preserves_its_workers_and_the_original_reporting_chain() {
    let manager = test_manager(RoutedAdapter::shared(vec![
        (
            "sa-1",
            vec![
                pause(),
                after_message(
                    "from=\"sa-4\"",
                    after_message(CLEANUP_HINT, reply_step("reviewed")),
                ),
            ],
        ),
        ("sa-2", vec![pause()]),
        ("sa-3", vec![pause()]),
        (
            "sa-4",
            vec![pause(), reply_step("survived"), error_step("late failure")],
        ),
        ("sa-5", vec![pause()]),
    ]));
    for parent in [MAIN_AGENT_ID, "sa-1", "sa-2", "sa-3", MAIN_AGENT_ID] {
        spawn(&manager, parent);
    }
    settled(&manager).await;
    for (caller, target) in [
        ("sa-1", "sa-1"),
        ("sa-1", "sa-5"),
        ("sa-2", "sa-1"),
        ("sa-5", "sa-3"),
        ("sa-1", "main"),
    ] {
        assert!(manager.kill_from(caller, target).is_err());
    }
    manager.kill_from("sa-1", "sa-3").unwrap();
    manager.kill_from("sa-1", "sa-2").unwrap();
    assert!(manager.kill_from("sa-2", "sa-4").is_err());
    assert!(
        manager
            .spawn_from("sa-2", "extra".into(), None, "test::model", None)
            .is_err()
    );
    let leaf = &manager.list(MAIN_AGENT_ID)[3];
    assert_eq!(leaf.status, SubagentStatus::Waiting);
    assert_eq!(leaf.parent_agent_id, "sa-3");
    assert_eq!(leaf.depth, 5);
    manager.send_message("sa-5", "sa-4", "go".into()).unwrap();
    settled(&manager).await;
    let inbox = manager.take_main_inbox();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].body.contains("reviewed"));
    manager.kill("sa-1").unwrap();
    manager
        .send_message(MAIN_AGENT_ID, "sa-4", "repeat".into())
        .unwrap();
    settled(&manager).await;
    let inbox = manager.take_main_inbox();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].body.contains("from=\"sa-4\"") && inbox[0].body.contains("late failure"));
}

#[tokio::test]
async fn cross_branch_message_does_not_replace_automatic_parent_report() {
    let manager = test_manager(RoutedAdapter::shared(vec![
        (
            "sa-1",
            vec![pause(), after_message("result", reply_step("received"))],
        ),
        ("sa-2", vec![pause(), after_message("request", pause())]),
        (
            "sa-3",
            vec![
                tool_call_step(
                    "ping",
                    SEND_MESSAGE_TOOL,
                    json!({"to": "sa-2", "content": "request"}),
                ),
                reply_step("result"),
            ],
        ),
    ]));
    spawn(&manager, MAIN_AGENT_ID);
    spawn(&manager, MAIN_AGENT_ID);
    settled(&manager).await;
    spawn(&manager, "sa-1");
    settled(&manager).await;
    let items = manager.list(MAIN_AGENT_ID);
    assert_eq!(items[1].turns_completed, 2);
    assert_eq!(items[1].status, SubagentStatus::Waiting);
    assert_eq!(items[2].status, SubagentStatus::Idle);
    let inbox = manager.take_main_inbox();
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].body.contains("received"));
}

#[tokio::test]
async fn ancestor_wait_does_not_consume_a_parent_report_or_wait_on_itself() {
    let manager = test_manager(RoutedAdapter::shared(vec![
        (
            "sa-1",
            vec![
                pause(),
                after_message(
                    "leaf answer",
                    tool_call_step("check", WAIT_SUBAGENT_TOOL, json!({"ids":["sa-2"]})),
                ),
                Box::new(|request| {
                    assert!(
                        matches!(request.messages.last(), Some(Message::ToolResult(result))
                        if !result.is_error && result.text_body().contains("leaf answer")
                            && result.text_body().contains(CLEANUP_HINT))
                    );
                    pause()(request)
                }),
            ],
        ),
        ("sa-2", vec![pause(), reply_step("leaf answer")]),
        ("sa-3", vec![pause()]),
    ]));
    spawn(&manager, MAIN_AGENT_ID);
    spawn(&manager, "sa-1");
    spawn(&manager, MAIN_AGENT_ID);
    settled(&manager).await;
    let targets = manager
        .wait("sa-1", None, WaitMode::All, TIMEOUT)
        .await
        .unwrap();
    assert_eq!(targets.entries.len(), 1);
    assert_eq!(targets.entries[0].id, "sa-2");
    assert!(!targets.entries[0].suggest_cleanup);
    assert!(!targets.timed_out);
    assert!(
        manager
            .wait("sa-1", Some(vec!["sa-3".into()]), WaitMode::All, TIMEOUT)
            .await
            .is_err()
    );
    manager
        .send_message(MAIN_AGENT_ID, "sa-2", "continue".into())
        .unwrap();
    let result = manager
        .wait(
            MAIN_AGENT_ID,
            Some(vec!["sa-2".into()]),
            WaitMode::All,
            TIMEOUT,
        )
        .await
        .unwrap();
    assert_eq!(result.entries[0].last_reply.as_deref(), Some("leaf answer"));
    assert!(!result.entries[0].suggest_cleanup);
    settled(&manager).await;
    assert_eq!(manager.list(MAIN_AGENT_ID)[0].turns_completed, 2);
    assert!(!manager.has_pending_main_inbox());
}

#[tokio::test]
async fn completion_with_queued_user_work_does_not_suggest_cleanup() {
    let manager = test_manager(RoutedAdapter::shared(vec![(
        "sa-1",
        vec![Box::new(|_| Box::pin(stream::pending()))],
    )]));
    let id = spawn(&manager, MAIN_AGENT_ID);
    wait_until(TIMEOUT, || {
        manager.list(MAIN_AGENT_ID)[0].current_activity.as_deref() == Some("thinking")
    })
    .await;
    manager
        .send_user_message(&id, UserMessage::text("next job"))
        .unwrap();
    manager
        .inner
        .on_turn_completed(&id, Some("previous result".into()), false, &[]);
    let inbox = manager.take_main_inbox();
    assert!(inbox[0].body.contains("previous result"));
    assert!(!inbox[0].body.contains(CLEANUP_HINT));
    assert_eq!(
        manager.list(MAIN_AGENT_ID)[0].status,
        SubagentStatus::Running
    );
}

#[tokio::test]
async fn pending_user_and_agent_messages_at_the_wait_boundary_continue_the_turn_once() {
    let adapter = RoutedAdapter::shared(vec![(
        MAIN_AGENT_ID,
        vec![
            pause(),
            Box::new(|request| {
                let users = request
                    .messages
                    .iter()
                    .filter_map(|msg| match msg {
                        Message::User(message) => Some(message.text_body()),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                assert_eq!(users, ["start", "steer", "update"]);
                reply_step("processed")(request)
            }),
        ],
    )]);
    let manager = test_manager(Arc::clone(&adapter));
    let core = Arc::new(Core::new(adapter).with_tools(tools::agent_tools(&manager, "sa-1", 2)));
    let mut events = core.subscribe();
    let observer = Arc::downgrade(&core);
    core.take_turn_observed(TurnRequest::new("test::model", "start"), move |event| {
        if matches!(event.kind, TurnEventKind::StepCompleted { .. }) {
            let core = observer.upgrade().unwrap();
            core.steer_turn(event.turn_id, UserMessage::text("steer"))
                .unwrap();
            core.deliver_wakeup(UserMessage::text("update")).unwrap();
        }
    })
    .unwrap();
    let result = tokio::time::timeout(TIMEOUT, async {
        loop {
            if let TurnEventKind::Exited(reason) = events.recv().await.unwrap().kind {
                break reason;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(result, TurnExitReason::Completed);
    assert!(matches!(core.history().last(), Some(Message::Assistant(_))));
}

#[tokio::test]
async fn invalid_wait_does_not_pause_or_discard_the_error() {
    let manager = test_manager(RoutedAdapter::shared(vec![(
        "sa-1",
        vec![
            tool_call_step("wrong", WAIT_SUBAGENT_TOOL, json!({"timeout_ms": 0})),
            Box::new(|request| {
                assert!(
                    matches!(request.messages.last(), Some(Message::ToolResult(result))
                if result.is_error && result.tool_name == WAIT_SUBAGENT_TOOL)
                );
                reply_step("handled")(request)
            }),
        ],
    )]));
    spawn(&manager, MAIN_AGENT_ID);
    settled(&manager).await;
    assert_eq!(manager.list(MAIN_AGENT_ID)[0].status, SubagentStatus::Idle);
    assert!(manager.take_main_inbox()[0].body.contains("handled"));
}

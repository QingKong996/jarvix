use super::*;
use std::{path::Path, time::Duration};

use crate::{
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
    subagent::{
        SubagentModel, SubagentModelContext, SubagentStatus, WhiteboardLimits, open_subagents,
        open_whiteboard,
    },
};
use futures_util::{StreamExt, stream};
use jarvix_core::{
    AssistantMessage, ModelAdapter, ModelError, ModelEvent, ModelRequest, ModelStream,
    ToolCallContent,
};
use tokio::sync::mpsc;
use tokio::time::timeout;

const GOAL: &str = "verify the feature";
const NO: &str = r#"{"met":false,"reason":"run the tests"}"#;
const YES: &str = r#"{"met":true,"reason":"tests passed"}"#;
const LIMIT: Duration = Duration::from_secs(10);

struct Call {
    request: ModelRequest,
    response: oneshot::Sender<Result<ModelEvent, ModelError>>,
}

impl Call {
    fn reply(self, text: &str) {
        self.response
            .send(Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text: text.into() })],
            })))
            .unwrap();
    }

    fn is_review(&self) -> bool {
        self.system().contains("Independently assess")
    }

    fn system(&self) -> &str {
        self.request.system.as_deref().unwrap_or_default()
    }
}

struct Adapter(mpsc::UnboundedSender<Call>);

impl ModelAdapter for Adapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let (response, rx) = oneshot::channel();
        self.0.send(Call { request, response }).unwrap();
        Box::pin(stream::once(async { rx.await.unwrap() }).flat_map(|event| {
            let mut events = Vec::new();
            if let Ok(ModelEvent::Completed(reply)) = &event {
                for part in &reply.content {
                    if let AssistantContent::Text(text) = part {
                        events.push(Ok(ModelEvent::TextDelta(text.text.clone())));
                    }
                }
            }
            events.push(event);
            stream::iter(events)
        }))
    }
}

struct Fixture {
    runtime: Arc<Runtime>,
    requests: mpsc::UnboundedReceiver<Call>,
    events: mpsc::UnboundedReceiver<Event>,
}

impl Fixture {
    fn new(dir: &Path) -> Self {
        let store = SessionStore::new(dir.join("sessions"), dir.join("archive"));
        let workspace_dir = dir.join("workspace");
        std::fs::create_dir(&workspace_dir).unwrap();
        let project = store.registry().resolve(&workspace_dir).unwrap();
        let session = Arc::new(store.create(&project.project.id, "mock::main"));
        let (tx, requests) = mpsc::unbounded_channel();
        let adapter = Arc::new(Adapter(tx));
        let board = open_whiteboard(None, session.id(), WhiteboardLimits::default());
        let (manager, changes) = open_subagents(
            adapter.clone(),
            &project,
            Arc::new(board),
            SubagentModelContext {
                models: vec![SubagentModel {
                    model: "mock::child".into(),
                    ..Default::default()
                }],
                agents_prompt: None,
            },
            store.clone(),
            session.id(),
        );
        let core = Core::new(adapter)
            .with_session(session.clone())
            .with_tools(manager.main_tools());
        let mut workspace = RuntimeState::new(
            store,
            workspace_dir.clone(),
            session,
            AgentsTracker::new(workspace_dir.clone(), AgentsDirs::default()),
            SkillsTracker::new(workspace_dir.clone(), SkillsDirs::default()),
            ModelManager::load(&workspace_dir, ConfigPaths::default()),
            Arc::new(Mutex::new(CheckpointManager::with_roots(
                workspace_dir,
                dir.join("checkpoints"),
            ))),
        )
        .with_subagents(manager, changes);
        workspace.needs_title = false;
        let (tx, events) = mpsc::unbounded_channel();
        let runtime = Runtime::interactive(core, workspace).connect(move |event| {
            let _ = tx.send(event);
        });
        Self {
            runtime,
            requests,
            events,
        }
    }

    async fn call(&mut self) -> Call {
        timeout(LIMIT, self.requests.recv()).await.unwrap().unwrap()
    }

    async fn main(&mut self) -> Call {
        let call = self.call().await;
        assert!(!call.is_review());
        assert!(call.system().contains(GOAL));
        assert!(!call.request.tools.is_empty());
        call
    }

    async fn review(&mut self) -> Call {
        let call = self.call().await;
        assert!(call.is_review());
        assert!(call.request.tools.is_empty());
        assert_eq!(call.request.model, "mock::main");
        assert!(
            matches!(&call.request.messages[..], [Message::User(user)] if user.text_body().contains(GOAL))
        );
        call
    }

    async fn start_review(&mut self) -> Call {
        self.runtime.set_goal(GOAL.into()).unwrap();
        assert!(
            matches!(self.events.try_recv(), Ok(Event::GoalChanged(snapshot)) if snapshot.goal == self.runtime.goal().goal)
        );
        self.main().await.reply("done");
        let review = self.review().await;
        assert!(self.runtime.goal().reviewing_turn.is_some());
        review
    }

    async fn assert_review_stopped(&mut self, mut review: Call, status: Option<GoalStatus>) {
        timeout(LIMIT, review.response.closed()).await.unwrap();
        let snapshot = self.runtime.goal();
        assert_eq!(snapshot.reviewing_turn, None);
        assert_eq!(snapshot.goal.map(|goal| goal.status), status);
        assert!(self.requests.try_recv().is_err());
    }

    async fn exhaust_format_retries(&mut self) {
        for text in ["looks done", "", "invalid"] {
            self.review().await.reply(text);
        }
    }

    async fn idle(&mut self) -> TurnExitReason {
        timeout(LIMIT, async {
            loop {
                if let Event::Idle(reason) = self.events.recv().await.unwrap() {
                    return reason;
                }
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn three_rejects_pause_then_normal_input_resets_the_budget_and_pass_clears() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let runtime = f.runtime.clone();
    let id = runtime.session_id();
    let store = runtime.state().store.clone();
    runtime.set_goal(GOAL.into()).unwrap();
    assert_eq!(
        store.open(&id).unwrap().goal(),
        Some(GoalState::active(GOAL.into()))
    );
    for index in 0..3 {
        let call = f.main().await;
        if index > 0 {
            assert!(
                matches!(call.request.messages.last(), Some(Message::User(user)) if
                user.text_body().contains("run the tests") && crate::subagent::wakeup_parts(&user.text_body()).is_some())
            );
        }
        call.reply("work");
        f.review().await.reply(NO);
    }
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    assert_eq!(runtime.goal().goal.unwrap().status, GoalStatus::Paused);
    assert_eq!(store.open(&id).unwrap().goal(), runtime.goal().goal);
    assert_eq!(runtime.list_checkpoints().len(), 3);
    runtime.send_prompt("resume".into(), vec![]).unwrap();
    assert_eq!(runtime.goal().goal, Some(GoalState::active(GOAL.into())));
    f.main().await.reply("more work");
    f.review().await.reply(NO);
    f.main().await.reply("done");
    f.review().await.reply(YES);
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    assert_eq!(store.open(&id).unwrap().goal(), None);
    runtime.send_prompt("normal".into(), vec![]).unwrap();
    let normal = f.call().await;
    assert!(!normal.system().contains(GOAL));
    normal.reply("done");
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn clearing_a_goal_set_during_work_removes_the_pending_wakeup() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    f.runtime.send_prompt("original".into(), vec![]).unwrap();
    let main = f.call().await;
    f.runtime.set_goal(GOAL.into()).unwrap();
    f.runtime.clear_goal().unwrap();
    main.reply("finished original");
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn invalid_or_failed_review_pauses_without_an_extra_turn() {
    for invalid in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut f = Fixture::new(dir.path());
        f.runtime.set_goal(GOAL.into()).unwrap();
        f.main().await.reply("work");
        if invalid {
            f.exhaust_format_retries().await;
        } else {
            f.review()
                .await
                .response
                .send(Err(ModelError::permanent("API unavailable")))
                .unwrap();
        }
        assert_eq!(f.idle().await, TurnExitReason::Completed);
        let goal = f.runtime.goal().goal.unwrap();
        assert_eq!(goal.status, GoalStatus::Paused);
        assert!(goal.reason.is_some());
        assert!(f.requests.try_recv().is_err());
    }
}

#[tokio::test]
async fn review_reports_failure_if_the_goal_cannot_be_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    f.runtime.set_goal(GOAL.into()).unwrap();
    f.main().await.reply("done");
    let review = f.review().await;
    let id = f.runtime.session_id();
    f.runtime.state().store.delete_active(&id).unwrap();
    review.reply(YES);
    assert!(matches!(f.idle().await, TurnExitReason::Failed(_)));
    assert_eq!(f.runtime.goal().goal.unwrap().status, GoalStatus::Active);
}

#[tokio::test]
async fn active_question_accepts_one_answer_and_stale_controls_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let rt = f.runtime.clone();
    let id = rt.send_prompt("choose".into(), vec![]).unwrap();
    assert_eq!(rt.active_turn(), Some(id));
    let checkpoint = rt.list_checkpoints()[0].id.clone();
    std::fs::write(rt.cwd().join("AGENTS.md"), "updated while asking").unwrap();
    let question = ToolCallContent {
        call_id: "q".into(),
        name: "ask_user".into(),
        arguments: serde_json::json!({"questions": [{
            "question": "Choose",
            "options": [{"label": "A"}, {"label": "B"}]
        }]}),
    };
    f.call()
        .await
        .response
        .send(Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::ToolCall(question)],
        })))
        .unwrap();
    let prompt = timeout(LIMIT, async {
        loop {
            if let Event::Turn(TurnEvent {
                kind: TurnEventKind::AskUserChanged(Some(prompt)),
                ..
            }) = f.events.recv().await.unwrap()
            {
                break prompt;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(rt.pending_ask_user(), Some(prompt.clone()));
    rt.respond_ask_user(prompt.request_id, None).unwrap();
    assert!(rt.respond_ask_user(prompt.request_id, None).is_err());
    assert!(rt.pending_ask_user().is_none());
    f.call().await.reply("done");
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    assert!(rt.history().iter().any(
        |message| matches!(message, Message::System(s) if s.text.contains("updated while asking"))
    ));
    assert!(rt.state().session.take_active_turn_seq().is_none());
    assert!(rt.steer(id, "late", UserMessage::text("late")).is_err());
    assert!(
        rt.send_to_subagent("missing", UserMessage::text("hello"))
            .is_err()
    );
    assert!(!rt.interrupt_all());
    assert!(rt.state().agents.current_instructions().is_some());
    rt.rewind(&checkpoint, RewindMode::ChatOnly).unwrap();
    assert!(rt.state().agents.current_instructions().is_none());
}

#[tokio::test]
async fn interrupt_turn_aborts_a_retried_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    f.start_review().await.reply("invalid");
    let review = f.review().await;
    assert!(
        f.runtime
            .interrupt(f.runtime.goal().reviewing_turn.unwrap())
    );
    assert_eq!(f.idle().await, TurnExitReason::Cancelled);
    f.assert_review_stopped(review, Some(GoalStatus::Paused))
        .await;
}

#[tokio::test]
async fn interrupt_all_aborts_a_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let review = f.start_review().await;
    assert!(f.runtime.interrupt_all());
    assert_eq!(f.idle().await, TurnExitReason::Cancelled);
    f.assert_review_stopped(review, Some(GoalStatus::Paused))
        .await;
}

#[tokio::test]
async fn interrupt_goal_aborts_a_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let review = f.start_review().await;
    f.runtime.interrupt_goal();
    assert_eq!(f.idle().await, TurnExitReason::Cancelled);
    f.assert_review_stopped(review, Some(GoalStatus::Paused))
        .await;
}

#[tokio::test]
async fn switching_sessions_aborts_a_review_and_resumes_with_a_paused_goal() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let id = f.runtime.session_id();
    let review = f.start_review().await;
    f.runtime.new_session().unwrap();
    assert!(f.runtime.goal().goal.is_none());
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    f.runtime.resume_session(&id).unwrap();
    assert!(
        matches!(f.events.try_recv(), Ok(Event::GoalChanged(snapshot)) if snapshot == f.runtime.goal())
    );
    f.assert_review_stopped(review, Some(GoalStatus::Paused))
        .await;
}

#[tokio::test]
async fn clearing_a_goal_aborts_its_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let review = f.start_review().await;
    f.runtime.clear_goal().unwrap();
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    f.assert_review_stopped(review, None).await;
}

#[tokio::test]
async fn pausing_a_goal_aborts_its_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let review = f.start_review().await;
    f.runtime.pause_goal().unwrap();
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    f.assert_review_stopped(review, Some(GoalStatus::Paused))
        .await;
}

#[tokio::test]
async fn replacing_a_goal_aborts_its_review_and_starts_the_new_goal() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let review = f.start_review().await;
    f.runtime.set_goal("replacement".into()).unwrap();
    let next = f.call().await;
    assert!(next.system().contains("replacement"));
    assert!(!next.system().contains(GOAL));
    assert!(f.runtime.interrupt_all());
    assert_eq!(f.idle().await, TurnExitReason::Cancelled);
    f.assert_review_stopped(review, Some(GoalStatus::Paused))
        .await;
}

#[tokio::test]
async fn late_verdict_cannot_finish_a_replacement_goal_or_publish_an_idle_event() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let core = f.runtime.core();
    core.set_goal(Some(GoalState::active(GOAL.into()))).unwrap();
    let mut events = core.subscribe();
    core.take_turn(TurnRequest::new("mock::main", "work"))
        .unwrap();
    f.main().await.reply("done");
    timeout(LIMIT, async {
        while !matches!(events.recv().await.unwrap().kind, TurnEventKind::Exited(_)) {}
    })
    .await
    .unwrap();
    let (sender, review) = oneshot::channel();
    assert!(core.review_goal(
        None,
        "mock::main".into(),
        Default::default(),
        move |result| {
            let _ = sender.send(result);
        }
    ));
    f.review().await.reply(YES);
    let review = timeout(LIMIT, review).await.unwrap().unwrap();
    let replacement = GoalState::active("new".into());
    core.set_goal(Some(replacement.clone())).unwrap();
    f.runtime.finish_review(review);
    assert_eq!(f.runtime.goal().goal, Some(replacement));
    assert!(f.events.try_recv().is_err());
}

#[tokio::test]
async fn verdict_waits_when_a_worker_starts_during_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    f.runtime.set_goal(GOAL.into()).unwrap();
    f.main().await.reply("done");
    let review = f.review().await;
    let manager = f.runtime.state().subagents.clone().unwrap();
    manager
        .spawn("check".into(), None, "mock::child", None)
        .unwrap();
    let worker = f.call().await;
    review.reply(YES);
    timeout(LIMIT, async {
        while f.runtime.goal().reviewing_turn.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(f.runtime.state().waiting_for_children);
    assert!(f.runtime.goal().goal.is_some());
    worker.reply("result");
    f.main().await.reply("verified");
    f.review().await.reply(YES);
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    assert!(f.runtime.goal().goal.is_none());
}

#[tokio::test]
async fn worker_messages_stay_queued_until_the_current_review_returns() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    f.runtime.set_goal(GOAL.into()).unwrap();
    f.main().await.reply("done");
    let review = f.review().await;
    let manager = f.runtime.state().subagents.clone().unwrap();
    manager
        .spawn("check".into(), None, "mock::child", None)
        .unwrap();
    f.call().await.reply("worker report");
    timeout(LIMIT, async {
        while manager.has_running() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    f.runtime.flush_inbox(&mut f.runtime.state());
    assert!(f.runtime.state().active.is_none());
    assert_eq!(f.runtime.active_turn(), f.runtime.goal().reviewing_turn);
    review.reply(YES);
    let resumed = f.main().await;
    assert!(
        matches!(resumed.request.messages.last(), Some(Message::User(user)) if user.text_body().contains("worker report"))
    );
    resumed.reply("processed");
    f.review().await.reply(YES);
    assert_eq!(f.idle().await, TurnExitReason::Completed);
}

#[tokio::test]
async fn cancelled_and_failed_main_turns_skip_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    f.runtime.set_goal(GOAL.into()).unwrap();
    f.main()
        .await
        .response
        .send(Err(ModelError::permanent("offline")))
        .unwrap();
    assert!(matches!(f.idle().await, TurnExitReason::Failed(_)));
    assert!(!f.runtime.interrupt_all());
    assert_eq!(f.runtime.goal().goal.unwrap().status, GoalStatus::Active);
    assert!(f.requests.try_recv().is_err());
    f.runtime.send_prompt("retry".into(), vec![]).unwrap();
    let _call = f.main().await;
    assert!(f.runtime.interrupt_all());
    assert_eq!(f.idle().await, TurnExitReason::Cancelled);
    assert_eq!(f.runtime.goal().goal.unwrap().status, GoalStatus::Paused);
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn review_waits_for_main_steps_child_and_inbox_then_keeps_idle_child_alive() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    f.runtime.set_goal(GOAL.into()).unwrap();
    f.main()
        .await
        .response
        .send(Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "1".into(),
                name: "spawn_subagent".into(),
                arguments: serde_json::json!({"task":"verify", "model":"mock::child"}),
            })],
        })))
        .unwrap();
    let a = f.call().await;
    let b = f.call().await;
    let (child, main) = if a.request.model == "mock::child" {
        (a, b)
    } else {
        (b, a)
    };
    assert!(!child.system().contains(GOAL));
    assert!(main.system().contains(GOAL));
    assert!(!main.is_review());
    main.reply("waiting");
    timeout(LIMIT, async {
        while !matches!(
            f.events.recv().await,
            Some(Event::Turn(TurnEvent {
                kind: TurnEventKind::Exited(TurnExitReason::Completed),
                ..
            }))
        ) {}
    })
    .await
    .unwrap();
    assert!(f.runtime.state().waiting_for_children);
    assert!(f.runtime.goal().reviewing_turn.is_none());
    assert!(f.requests.try_recv().is_err());
    child.reply("child evidence");
    let wakeup = f.main().await;
    assert!(
        matches!(wakeup.request.messages.last(), Some(Message::User(user)) if user.text_body().contains("child evidence"))
    );
    wakeup.reply("verified");
    let review = f.review().await;
    assert!(
        matches!(&review.request.messages[0], Message::User(user) if user.text_body().contains("child evidence") && user.text_body().contains("Tool spawn_subagent"))
    );
    review.reply(YES);
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    assert_eq!(f.runtime.subagents()[0].0.status, SubagentStatus::Idle);
}

#[tokio::test]
async fn goal_is_anchored_after_compaction_and_isolated_from_btw_fork_and_rewind() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let runtime = f.runtime.clone();
    let id = runtime.session_id();
    runtime.set_goal(GOAL.into()).unwrap();
    f.main().await.reply("done");
    let mut review = f.review().await;
    let checkpoint = runtime.list_checkpoints()[0].id.clone();
    runtime.rewind(&checkpoint, RewindMode::ChatOnly).unwrap();
    timeout(LIMIT, review.response.closed()).await.unwrap();
    assert_eq!(
        runtime.goal().goal,
        Some(GoalState::active(GOAL.into()).paused("Session rewound".into()))
    );
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    runtime.send_prompt("work".into(), vec![]).unwrap();
    let main = f.main().await;
    runtime.open_btw().unwrap();
    runtime
        .send_btw_message("side question".into(), vec![])
        .unwrap();
    let side = f.call().await;
    assert!(!side.system().contains(GOAL));
    side.reply("side answer");
    main.reply("main answer");
    f.exhaust_format_retries().await;
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    let compact = runtime.compact(None).unwrap();
    f.call().await.reply("short summary");
    compact.await.unwrap().unwrap();
    runtime.send_prompt("next".into(), vec![]).unwrap();
    f.main().await.reply("done");
    f.review().await.reply(NO);
    f.main().await.reply("fixed");
    f.exhaust_format_retries().await;
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    runtime.fork_session(None).unwrap();
    assert!(runtime.goal().goal.is_none());
    runtime.resume_session(&id).unwrap();
    assert_eq!(runtime.goal().goal.unwrap().status, GoalStatus::Paused);
}

#[tokio::test]
async fn prediction_uses_the_bound_model_without_starting_a_turn_or_goal_review() {
    let dir = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(dir.path());
    let runtime = f.runtime.clone();
    runtime.send_prompt("question".into(), vec![]).unwrap();
    f.call().await.reply("answer");
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    let history = runtime.history();
    let (prediction, ()) = tokio::join!(runtime.predict_prompt(), async {
        let call = f.call().await;
        assert_eq!(call.request.model, "mock::main");
        assert!(!call.is_review());
        call.reply("continue");
    });
    assert_eq!(prediction.text.as_deref(), Some("continue"));
    assert_eq!(runtime.history(), history);
    assert!(runtime.active_turn().is_none());
}

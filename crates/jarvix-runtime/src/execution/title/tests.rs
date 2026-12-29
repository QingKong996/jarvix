use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::stream;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelError, ModelEvent,
    ModelRequest, ModelStream, TextContent, ThinkingContent, ToolCallContent, TurnExitReason,
};
use jarvix_session::TitleSource;
use tokio::sync::{mpsc, oneshot};

use crate::{
    Event, ReasoningEffort, Runtime, RuntimeState,
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::{ConfigPaths, Modality, ModelConfig},
    models::{ModelManager, ModelRole},
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
};

type Reply = Result<ModelEvent, ModelError>;
type Request = (ModelRequest, oneshot::Sender<Reply>);

struct Adapter(mpsc::UnboundedSender<Request>);

impl ModelAdapter for Adapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let (tx, rx) = oneshot::channel();
        self.0.send((request, tx)).unwrap();
        Box::pin(stream::once(async move { rx.await.unwrap() }))
    }
}

fn answer(text: &str) -> Reply {
    Ok(ModelEvent::Completed(AssistantMessage {
        content: vec![
            AssistantContent::Thinking(ThinkingContent {
                text: Some("private reasoning".into()),
                signature: None,
            }),
            AssistantContent::Text(TextContent {
                text: text.to_owned(),
            }),
        ],
    }))
}

struct Fixture {
    rt: Arc<Runtime>,
    requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedReceiver<Event>,
}

impl Fixture {
    fn new(root: &Path) -> Self {
        let cwd = root.join("workspace");
        std::fs::create_dir(&cwd).unwrap();
        let store = SessionStore::new(root.join("sessions"), root.join("archive"));
        let session = Arc::new(store.create(
            &store.registry().resolve(&cwd).unwrap().project.id,
            "mock::selected",
        ));
        let (tx, requests) = mpsc::unbounded_channel();
        let core = Core::new(Adapter(tx))
            .with_session(session.clone())
            .with_system("workspace AGENTS and skills");
        let workspace = RuntimeState::new(
            store,
            cwd.clone(),
            session,
            AgentsTracker::new(cwd.clone(), AgentsDirs::default()),
            SkillsTracker::new(cwd.clone(), SkillsDirs::default()),
            ModelManager::load(&cwd, ConfigPaths::default()),
            Arc::new(Mutex::new(CheckpointManager::with_roots(
                cwd,
                root.join("checkpoints"),
            ))),
        );
        let (tx, events) = mpsc::unbounded_channel();
        let rt = Runtime::new(Arc::new(core), workspace).connect(move |event| {
            let _ = tx.send(event);
        });
        Self {
            rt,
            requests,
            events,
        }
    }

    async fn request(&mut self) -> Request {
        tokio::time::timeout(Duration::from_secs(5), self.requests.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn event(&mut self) -> Event {
        tokio::time::timeout(Duration::from_secs(5), self.events.recv())
            .await
            .unwrap()
            .unwrap()
    }

    async fn idle(&mut self) -> TurnExitReason {
        loop {
            if let Event::Idle(reason) = self.event().await {
                return reason;
            }
        }
    }

    async fn finished(&mut self, id: &str) -> Option<String> {
        loop {
            if let Event::SessionTitle {
                session_id,
                title,
                generating: false,
            } = self.event().await
            {
                assert_eq!(session_id, id);
                return title;
            }
        }
    }

    async fn complete(&mut self, prompt: &str) {
        self.rt.send_prompt(prompt.into(), vec![]).unwrap();
        let (_, tx) = self.request().await;
        tx.send(answer("plain reply")).unwrap();
        assert_eq!(self.idle().await, TurnExitReason::Completed);
    }
}

fn assert_private_context(req: ModelRequest, prompt: &str) {
    assert_eq!(req.model, "mock::selected");
    assert!(req.tools.is_empty());
    assert!(!req.options.supports_images);
    assert!(!req.system.unwrap().contains("workspace"));
    let [Message::User(user)] = req.messages.as_slice() else {
        panic!("unexpected context")
    };
    assert_eq!(
        user.text_body(),
        format!("User: {prompt}\nAssistant: plain reply")
    );
}

#[tokio::test]
async fn titles_use_utility_limits_and_follow_the_target_session_after_reset() {
    let root = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(root.path());
    let id = f.rt.session_id();
    f.rt.save_model_detail(
        "mock",
        None,
        "fast",
        ModelConfig {
            max_output_tokens: Some(48),
            input_modalities: Some(vec![Modality::Image]),
            ..Default::default()
        },
    )
    .unwrap();
    let low = Some(ReasoningEffort::Low);
    let high = Some(ReasoningEffort::High);
    f.rt.switch_model_role(ModelRole::Utility, "mock::fast", low)
        .unwrap();
    f.complete("first").await;
    let (title, tx) = f.request().await;
    assert_eq!(title.model, "mock::fast");
    assert_eq!(title.options.reasoning_effort, low);
    assert_eq!(title.options.max_output_tokens, Some(48));
    assert!(!title.options.supports_images);
    tx.send(answer("First")).unwrap();
    f.finished(&id).await;
    f.rt.new_session().unwrap();
    f.rt.switch_model("mock::other", high).unwrap();
    for (model, effort, cap) in [("mock::fast", low, 48), ("mock::selected", high, 96)] {
        assert!(f.rt.generate_session_title(&id, true).unwrap());
        let (title, tx) = f.request().await;
        assert_eq!(title.model, model);
        assert_eq!(title.options.reasoning_effort, effort);
        assert_eq!(title.options.max_output_tokens, Some(cap));
        tx.send(answer("Changed")).unwrap();
        f.finished(&id).await;
        f.rt.reset_model_role(ModelRole::Utility).unwrap();
    }
    f.rt.resume_session(&id).unwrap();
    let roles = f.rt.model().roles;
    assert_eq!(roles.utility.spec, "mock::selected");
    assert_eq!(roles.utility.effort, high);
}

#[tokio::test]
async fn conversation_side_chat_and_both_compaction_paths_use_main() {
    let root = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(root.path());
    let high = Some(ReasoningEffort::High);
    f.rt.switch_model("mock::main", high).unwrap();
    f.rt.switch_model_role(ModelRole::Utility, "mock::other", None)
        .unwrap();
    f.rt.set_subagent_model("mock", "other", true).unwrap();
    let assert_main = |req: &ModelRequest| {
        assert_eq!(req.model, "mock::main");
        assert_eq!(req.options.reasoning_effort, high);
    };
    f.rt.send_prompt("first".into(), vec![]).unwrap();
    let (request, tx) = f.request().await;
    assert_main(&request);
    tx.send(answer("reply")).unwrap();
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    f.request().await.1.send(answer("Title")).unwrap();
    let id = f.rt.session_id();
    f.finished(&id).await;
    f.rt.open_btw().unwrap();
    f.rt.send_btw_message("side".into(), vec![]).unwrap();
    let (side, tx) = f.request().await;
    assert_main(&side);
    tx.send(answer("side reply")).unwrap();
    let compact = f.rt.compact(None).unwrap();
    let (summary, tx) = f.request().await;
    assert_eq!(summary.model, "mock::main");
    assert_eq!(summary.options.reasoning_effort, None);
    tx.send(answer("summary")).unwrap();
    compact.await.unwrap().unwrap();
    f.rt.save_model_detail(
        "mock",
        None,
        "main",
        ModelConfig {
            context_window: Some(256),
            ..Default::default()
        },
    )
    .unwrap();
    f.rt.send_prompt("more ".repeat(512), vec![]).unwrap();
    let (summary, tx) = f.request().await;
    assert_eq!(summary.model, "mock::main");
    assert_eq!(summary.options.reasoning_effort, None);
    assert!(summary.system.unwrap().contains("compacting"));
    tx.send(answer("auto summary")).unwrap();
    let (next, tx) = f.request().await;
    assert_main(&next);
    tx.send(answer("done")).unwrap();
    assert_eq!(f.idle().await, TurnExitReason::Completed);
}

#[tokio::test]
async fn waits_for_completed_turn_then_survives_other_turns_fork_and_archive() {
    let root = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(root.path());
    let id = f.rt.session_id();
    let turn = f.rt.send_prompt("cancel me".into(), vec![]).unwrap();
    let (_, cancelled) = f.request().await;
    assert!(f.rt.interrupt(turn));
    assert_eq!(f.idle().await, TurnExitReason::Cancelled);
    assert!(cancelled.is_closed());
    f.rt.send_prompt("failed".into(), vec![]).unwrap();
    f.request()
        .await
        .1
        .send(Err(ModelError::permanent("failed")))
        .unwrap();
    assert!(matches!(f.idle().await, TurnExitReason::Failed(_)));
    assert!(f.rt.generating_session_ids().is_empty());
    f.rt.send_prompt("real question".into(), vec![]).unwrap();
    f.request()
        .await
        .1
        .send(Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "call".into(),
                name: "secret".into(),
                arguments: serde_json::json!({"x":"private"}),
            })],
        })))
        .unwrap();
    let (step, reply) = f.request().await;
    assert!(matches!(step.messages.last(), Some(Message::ToolResult(_))));
    assert!(f.rt.generating_session_ids().is_empty());
    reply.send(answer("plain reply")).unwrap();
    assert_eq!(f.idle().await, TurnExitReason::Completed);
    let (request, parent_title) = f.request().await;
    assert_private_context(request, "real question");
    assert!(f.rt.list_sessions().unwrap()[0].title_generating);
    assert!(f.rt.subagents().is_empty());
    assert!(!f.rt.generate_session_title(&id, true).unwrap());
    f.complete("next").await;
    let fork = f.rt.fork_session(None).unwrap().session_id;
    assert_eq!(f.rt.generating_session_ids(), vec![id.clone()]);
    assert!(f.rt.state().session.meta().title.is_none());
    assert!(!f.rt.generate_session_title(&fork, false).unwrap());
    f.rt.archive_session(&id).unwrap();
    parent_title.send(answer("**Parent title**")).unwrap();
    assert_eq!(f.finished(&id).await.as_deref(), Some("Parent title"));
    assert_eq!(
        f.rt.list_archived_sessions().unwrap()[0].title.as_deref(),
        Some("Parent title")
    );
    assert!(f.rt.state().session.meta().title.is_none());
    f.rt.restore_session(&id).unwrap();
    f.rt.resume_session(&id).unwrap();
    f.rt.resume_session(&fork).unwrap();
    f.complete("fork only").await;
    let (request, title) = f.request().await;
    assert_private_context(request, "fork only");
    title.send(answer("Fork title")).unwrap();
    assert_eq!(f.finished(&fork).await.as_deref(), Some("Fork title"));
    assert_eq!(
        f.rt.state().session.meta().title.as_deref(),
        Some("Fork title")
    );
    f.complete("later").await;
    assert!(f.rt.generating_session_ids().is_empty());
}

#[tokio::test]
async fn failed_or_empty_titles_keep_preview_and_manual_runs_respect_priority() {
    let root = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(root.path());
    let id = f.rt.session_id();
    f.complete("first prompt").await;
    f.request()
        .await
        .1
        .send(Err(ModelError::permanent("no title")))
        .unwrap();
    assert_eq!(f.finished(&id).await, None);
    f.rt.new_session().unwrap();
    f.rt.resume_session(&id).unwrap();
    f.complete("second prompt").await;
    assert!(f.rt.generating_session_ids().is_empty());
    let summary = f.rt.list_sessions().unwrap().pop().unwrap();
    assert_eq!(summary.preview, "first prompt");
    assert!(!summary.title_generating);
    assert!(f.rt.generate_session_title(&id, false).unwrap());
    let (req, tx) = f.request().await;
    assert_private_context(req, "first prompt");
    let path = root.path().join("sessions").join(format!("{id}.jsonl"));
    let file = std::fs::read_to_string(&path).unwrap();
    let (_, body) = file.split_once('\n').unwrap();
    let mut meta = f.rt.state().session.meta();
    meta.title = Some("Manual".into());
    meta.title_source = Some(TitleSource::Manual);
    std::fs::write(
        &path,
        format!("{}\n{body}", serde_json::to_string(&meta).unwrap()),
    )
    .unwrap();
    tx.send(answer("Late auto")).unwrap();
    assert_eq!(f.finished(&id).await.as_deref(), Some("Manual"));
    assert!(!f.rt.generate_session_title(&id, false).unwrap());
    for (response, expected) in [(" ** ** ", "Manual"), ("Regenerated", "Regenerated")] {
        assert!(f.rt.generate_session_title(&id, true).unwrap());
        f.request().await.1.send(answer(response)).unwrap();
        assert_eq!(f.finished(&id).await.as_deref(), Some(expected));
    }
    assert_eq!(
        f.rt.state().session.meta().title_source,
        Some(TitleSource::Auto)
    );
}

#[tokio::test]
async fn empty_context_cannot_start_a_forced_title_run() {
    let root = tempfile::tempdir().unwrap();
    let f = Fixture::new(root.path());
    let mut state = f.rt.state();
    let session = state.session.clone();
    assert!(
        !f.rt
            .start_title(&mut state, &session, Default::default(), true)
    );
    assert!(state.title_runs.is_empty());
}

#[tokio::test]
async fn dropping_runtime_stops_a_pending_title_request() {
    let root = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(root.path());
    f.complete("first prompt").await;
    let (_, mut tx) = f.request().await;
    drop(f.rt);
    tokio::time::timeout(Duration::from_secs(3), tx.closed())
        .await
        .unwrap();
}

#[tokio::test]
async fn deletion_and_shutdown_stop_in_flight_requests() {
    let root = tempfile::tempdir().unwrap();
    let mut f = Fixture::new(root.path());
    for delete in [true, false] {
        f.complete("first prompt").await;
        let (_, mut tx) = f.request().await;
        if delete {
            f.rt.delete_session(&f.rt.session_id()).unwrap();
            assert!(f.rt.list_sessions().unwrap().is_empty());
        } else {
            f.rt.interrupt_all();
        }
        tokio::time::timeout(Duration::from_secs(5), tx.closed())
            .await
            .unwrap();
        assert!(f.rt.generating_session_ids().is_empty());
    }
}

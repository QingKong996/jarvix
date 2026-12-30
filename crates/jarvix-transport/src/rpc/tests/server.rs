use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use jarvix_core::{Core, ModelAdapter, ModelRequest, ModelStream};
use jarvix_runtime::{
    Runtime, RuntimeState,
    agents::{AgentsDirs, AgentsTracker},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    skills::{SkillsDirs, SkillsTracker},
};
use tempfile::tempdir;

use super::super::*;
use crate::{Message, UserMessage};

struct PendingAdapter;

impl ModelAdapter for PendingAdapter {
    fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::pending())
    }
}

fn client(dir: &Path) -> Client {
    client_with_adapter(dir, PendingAdapter)
}

fn client_with_adapter(dir: &Path, adapter: impl ModelAdapter + 'static) -> Client {
    let cwd = dir.join("workspace");
    std::fs::create_dir(&cwd).unwrap();
    let store = SessionStore::new(dir.join("sessions"), dir.join("archive"));
    let session = Arc::new(store.create(
        &store.registry().resolve(&cwd).unwrap().project.id,
        "mock::m1",
    ));
    session
        .push(Message::User(UserMessage::text("first question")))
        .unwrap();
    let workspace = RuntimeState::new(
        store,
        cwd.clone(),
        session.clone(),
        AgentsTracker::new(cwd.clone(), AgentsDirs::default()),
        SkillsTracker::new(cwd.clone(), SkillsDirs::default()),
        ModelManager::load(
            &cwd,
            ConfigPaths {
                jarvix_home: Some(dir.join("cfg")),
                models_dev_url: None,
            },
        ),
        Arc::new(Mutex::new(CheckpointManager::with_roots(
            cwd,
            dir.join("checkpoints"),
        ))),
    );
    let core = Core::new(adapter).with_session(session);
    Client::connect(Runtime::interactive(core, workspace))
}

#[tokio::test]
async fn archive_restore_and_delete_preserve_session_identity_and_side_chat_ownership() {
    let dir = tempdir().unwrap();
    let client = client(dir.path());
    let id = client.session_id();
    let rows = client
        .directory()
        .sessions(&client.project_id(), false, 10, 0)
        .unwrap();
    assert_eq!(rows[0].summary.id, id);
    assert!(!client.generate_session_title(&id, false).unwrap());
    assert!(client.generate_session_title("missing", false).is_err());
    let side = dir.path().join("btw").join(format!("{id}.json"));
    assert_eq!(client.cwd(), dir.path().join("workspace"));
    assert_eq!(client.list_sessions().unwrap()[0].id, id);
    assert!(client.context_tokens() > 1);
    assert_eq!(client.list_fork_points().len(), 1);
    client.open_btw().unwrap();
    assert!(client.delete_archived_session(&id).is_err());
    assert!(side.exists());
    assert!(client.btw_snapshot().is_some());
    assert!(client.archive_session(&format!(" {id} ")).unwrap());
    let next = client.session_id();
    assert_ne!(id, next);
    assert!(client.btw_snapshot().is_none());
    assert_eq!(client.list_archived_sessions().unwrap()[0].id, id);
    assert!(client.delete_session(&id).is_err());
    assert!(side.exists());
    client.restore_session(&id).unwrap();
    assert!(client.resume_session(&id.to_uppercase()).is_err());
    client.resume_session(&format!(" {id} ")).unwrap();
    assert_eq!(client.session_id(), id);
    assert_eq!(
        client.history(),
        [Message::User(UserMessage::text("first question"))]
    );
    assert!(client.btw_snapshot().is_some());
    client.new_session().unwrap();
    let fresh = client.session_id();
    assert_ne!(fresh, id);
    assert!(!client.archive_session(&id).unwrap());
    assert_eq!(client.session_id(), fresh);
    client.delete_archived_session(&format!(" {id} ")).unwrap();
    assert!(client.list_archived_sessions().unwrap().is_empty());
    assert!(!side.exists());
    client.open_btw().unwrap();
    client.new_session().unwrap();
    assert!(!client.delete_session(&fresh).unwrap());
    let last = client.session_id();
    client.open_btw().unwrap();
    assert!(client.delete_session(&last).unwrap());
    assert_ne!(client.session_id(), last);
    assert!(client.list_sessions().unwrap().is_empty());
}

#[tokio::test]
async fn child_listing_requires_matching_header_and_rejects_direct_resume() {
    let dir = tempdir().unwrap();
    let client = client(dir.path());
    let store = SessionStore::new(dir.path().join("sessions"), dir.path().join("archive"));
    let parent = client.session_id();
    let child = store
        .create_subagent(
            &store.registry().resolve(&client.cwd()).unwrap().project.id,
            "mock::m1",
            &parent,
            "sa-1",
            Some("review".into()),
        )
        .unwrap();
    let question = Message::User(UserMessage::text("review this"));
    child.push(question.clone()).unwrap();
    let path = |id: &str| dir.path().join("sessions").join(format!("{id}.jsonl"));
    std::fs::copy(path(child.id()), path(&format!("{parent}--sa-2"))).unwrap();
    let children = client.children().unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].child(), Some(("sa-1", Some("review"))));
    assert_eq!(children[0].messages(), [question]);
    assert!(client.resume_session(child.id()).is_err());
    assert_eq!(client.session_id(), parent);
    assert!(
        client
            .send_to_subagent("sa-9", UserMessage::text("missing"))
            .is_err()
    );
}

#[tokio::test]
async fn goal_rpc_validates_text_and_returns_session_scoped_state_and_notifications() {
    let dir = tempdir().unwrap();
    let client = client(dir.path());
    let mut events = client.subscribe();
    let mut server = Server {
        selected_model: methods::selected(&client),
        btw_state: None,
        client,
        background: mpsc::channel(4).0,
        pending: PendingJobs::default(),
        initialized: true,
        stopping: false,
        seq: 0,
        notices: VecDeque::new(),
    };
    assert!(
        server
            .dispatch("goal/set", json!({"text":" "}), None)
            .is_err()
    );
    let mut call = |method: &str, params| {
        server
            .dispatch(method, params, None)
            .ok()
            .flatten()
            .unwrap()
    };
    let active = call("goal/set", json!({"text":"check it"}));
    assert_eq!(active["goal"]["status"], "active");
    assert_eq!(call("goal/get", json!({})), active);
    assert_eq!(call("state/snapshot", json!({}))["goal"], active["goal"]);
    let frame = Notice::from_event(events.recv().await.unwrap())
        .unwrap()
        .frame(1);
    assert_eq!(frame["method"], "goal/changed");
    assert_eq!(frame["params"]["data"], active);
    let paused = call("goal/pause", json!({}));
    assert_eq!(paused["goal"]["status"], "paused");
    assert!(paused["goal"]["reason"].is_string());
    assert!(call("goal/clear", json!({}))["goal"].is_null());
    assert!(server.client.interrupt_all());
}

#[tokio::test]
async fn interactive_client_answers_a_live_question_only_once_and_interrupts_the_goal() {
    struct Question;
    impl ModelAdapter for Question {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            if matches!(request.messages.last(), Some(Message::ToolResult(_))) {
                return Box::pin(futures_util::stream::pending());
            }
            let call = jarvix_core::ToolCallContent {
                call_id: "ask".into(),
                name: crate::ask_user::ASK_USER_TOOL.into(),
                arguments: json!({"questions":[{"question":"Which?", "options":[{"label":"A"},{"label":"B"}]}]}),
            };
            let reply = jarvix_core::AssistantMessage {
                content: vec![crate::AssistantContent::ToolCall(call)],
            };
            Box::pin(futures_util::stream::iter([Ok(
                jarvix_core::ModelEvent::Completed(reply),
            )]))
        }
    }
    let dir = tempdir().unwrap();
    let client = client_with_adapter(dir.path(), Question);
    let mut events = client.subscribe();
    client.set_goal("choose".into()).unwrap();
    let prompt = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let crate::Event::Turn(crate::TurnEvent {
                kind: crate::TurnEventKind::AskUserChanged(Some(prompt)),
                ..
            }) = events.recv().await.unwrap()
            {
                break prompt;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(client.pending_ask_user(), Some(prompt.clone()));
    client.respond_ask_user(prompt.request_id, None).unwrap();
    assert!(client.respond_ask_user(prompt.request_id, None).is_err());
    assert!(client.pending_ask_user().is_none());
    client.interrupt_goal();
    assert_eq!(
        client.goal().goal.unwrap().status,
        crate::GoalStatus::Paused
    );
}

#[tokio::test]
async fn turn_controls_reject_stale_ids_and_busy_session_changes() {
    let dir = tempdir().unwrap();
    let client = client(dir.path());
    let mut events = client.subscribe();
    let turn = client.send_prompt("hold".into(), vec![]).unwrap();
    assert_eq!(client.runtime.active_turn(), Some(turn));
    assert!(!client.list_checkpoints().is_empty());
    assert!(client.new_session().is_err());
    assert!(client.archive_session(&client.session_id()).is_err());
    assert!(client.interrupt(turn));
    tokio::time::timeout(Duration::from_secs(3), async {
        while !matches!(events.recv().await.unwrap(), crate::Event::Idle(_)) {}
    })
    .await
    .unwrap();
    assert!(!client.interrupt(turn));
    assert!(
        client
            .steer(turn, "late", UserMessage::text("late"))
            .is_err()
    );
    assert!(!client.interrupt_all());
    client.send_prompt("hold again".into(), vec![]).unwrap();
    assert!(client.interrupt_all());
}

#[tokio::test]
async fn server_sequences_gaps_and_session_changes_and_stops_at_shutdown() {
    let dir = tempdir().unwrap();
    let client = client(dir.path());
    let (background, results) = mpsc::channel(4);
    let mut server = Server {
        selected_model: methods::selected(&client),
        btw_state: None,
        client,
        background,
        pending: PendingJobs::default(),
        initialized: false,
        stopping: false,
        seq: 0,
        notices: VecDeque::new(),
    };
    let request = |id, method: &str, params: Value| {
        serde_json::to_vec(&json!({
            "jsonrpc":"2.0","id":id,"method":method,"params":params
        }))
        .unwrap()
    };
    let early = server
        .request(&request(0, "state/snapshot", json!({})))
        .unwrap();
    assert_eq!(early["error"]["message"], "Initialize first");
    let init = server
        .request(&request(
            1,
            "initialize",
            json!({"protocolVersion":VERSION}),
        ))
        .unwrap();
    assert_eq!(init["result"]["sessionId"], server.client.session_id());
    let skill_dir = server.client.cwd().join(".agents/skills/review");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: review\ndescription: Review changes\n---\nCheck edits.\n",
    )
    .unwrap();
    let toggle = json!({"name":"review","enabled":false});
    let duplicate = server
        .request(&request(
            2,
            "skill/apply",
            json!({"entries":[toggle,toggle]}),
        ))
        .unwrap();
    assert_eq!(duplicate["error"]["code"], -32602);
    assert!(server.client.list_skills()[0].enabled);
    let applied = server
        .request(&request(3, "skill/apply", json!({"entries":[toggle]})))
        .unwrap();
    assert!(applied.get("result").is_some());
    assert!(!server.client.list_skills()[0].enabled);
    let switched = server
        .request(&request(2, "model/switch", json!({"spec":"mock::other"})))
        .unwrap();
    assert!(switched.get("result").is_some());
    assert_eq!(server.selected_model.main.spec, "mock::other");
    assert!(matches!(server.notices.pop_front(), Some(Notice::Model(_))));
    server.background_event(Background::CheckModel);
    assert!(server.notices.is_empty());
    server.client.switch_model("mock::m1", None).unwrap();
    server.background_event(Background::CheckModel);
    assert!(matches!(server.notices.pop_front(), Some(Notice::Model(_))));
    for (method, input, effort, inherited) in [
        (
            "model/switch",
            json!({"role":"utility","spec":"mock::m1","effort":"low"}),
            json!("low"),
            false,
        ),
        (
            "model/setEffort",
            json!({"role":"utility","effort":"high"}),
            json!("high"),
            false,
        ),
        ("model/reset", json!({"role":"utility"}), Value::Null, true),
    ] {
        let result = server.request(&request(4, method, input)).unwrap();
        assert!(result.get("result").is_some(), "{result}");
        let notice = server.notices.pop_front().unwrap().frame(1);
        assert_eq!(notice["method"], "model/changed");
        let snapshot = server
            .request(&request(5, "state/snapshot", json!({})))
            .unwrap();
        let model = &snapshot["result"]["model"];
        assert_eq!(notice["params"]["data"], *model);
        assert_eq!(
            model["roles"]["utility"],
            json!({"spec":"mock::m1","effort":effort,"inherited":inherited})
        );
    }
    let worker = json!({"providerId":"another","modelId":"worker","subagent":true});
    let saved = server
        .request(&request(6, "model/saveDetail", worker.clone()))
        .unwrap();
    assert_eq!(saved["result"], false);
    let duplicate = server
        .request(&request(7, "model/saveDetail", worker.clone()))
        .unwrap();
    assert_eq!(
        duplicate["error"]["message"],
        crate::config::DUPLICATE_MODEL_ID
    );
    let mut disabled = worker;
    disabled["originalModelId"] = json!("worker");
    disabled["subagent"] = json!(false);
    let rejected = server
        .request(&request(8, "model/saveDetail", disabled))
        .unwrap();
    assert_eq!(
        rejected["error"]["message"],
        crate::config::LAST_SUBAGENT_MODEL
    );
    assert!(server.client.provider_models("another")[0].subagent);
    server.received(Err(RecvError::Lagged(7)));
    server.background_event(Background::Notice(Notice::BtwChanged(types::Empty {})));
    let (tx, input) = mpsc::channel(8);
    for (id, method) in [
        "state/snapshot",
        "btw/open",
        "session/new",
        "shutdown",
        "session/new",
    ]
    .into_iter()
    .enumerate()
    {
        tx.try_send(Ok(request(id, method, json!({})))).unwrap();
    }
    drop(tx);
    let mut output = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(3),
        server.run(input, results, &mut output),
    )
    .await
    .unwrap()
    .unwrap();
    let frames: Vec<Value> = output
        .as_slice()
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    assert_eq!(
        frames[0]["result"]["history"][0]["content"][0]["text"],
        "first question"
    );
    let notices: Vec<_> = frames
        .iter()
        .filter(|f| f.get("method").is_some())
        .map(|f| {
            (
                f["method"].as_str().unwrap(),
                f["params"]["seq"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        notices,
        [
            ("state/lagged", "8"),
            ("btw/changed", "9"),
            ("btw/changed", "10"),
            ("session/changed", "11"),
            ("btw/changed", "12")
        ]
    );
    assert_eq!(frames.last().unwrap()["id"], 3);
}

#[tokio::test]
async fn saving_and_renaming_models_updates_only_the_selected_model() {
    let dir = tempdir().unwrap();
    let client = client(dir.path());
    let provider = client
        .save_provider(crate::models::ProviderDraft {
            original_id: None,
            id: " Mock ".into(),
            name: "Mock".into(),
            protocol: crate::ProviderProtocol::OpenAi,
            base_url: String::new(),
            api_key: String::new(),
            api_key_env: String::new(),
        })
        .unwrap();
    assert_eq!(provider, "mock");
    assert!(
        client
            .save_model_detail(&provider, None, "m1", Default::default())
            .unwrap()
    );
    assert!(
        !client
            .save_model_detail(&provider, None, "m2", Default::default())
            .unwrap()
    );
    assert_eq!(client.provider_models(&provider).len(), 2);
    assert!(
        client
            .save_model_detail(&provider, Some("m1"), "m2", Default::default())
            .is_err()
    );
    assert_eq!(client.model().spec, "mock::m1");
    assert!(
        client
            .save_model_detail(&provider, Some("m1"), "next", Default::default())
            .unwrap()
    );
    assert_eq!(client.model().spec, "mock::next");
    client.switch_model(" mock::m2 ", None).unwrap();
    assert_eq!(client.model().spec, "mock::m2");
    assert!(client.sync_provider("unknown-provider").await.is_err());
}

#[tokio::test]
async fn catalog_refresh_is_exclusive_but_provider_jobs_can_overlap() {
    let mut pending = PendingJobs::default();
    let refresh = "model/refreshCatalog";
    assert!(pending.start(refresh, None, std::future::pending()).is_ok());
    assert!(
        pending
            .start(refresh, None, std::future::pending())
            .is_err()
    );
    for _ in 0..2 {
        assert!(
            pending
                .start("provider/sync", None, std::future::pending())
                .is_ok()
        );
    }
}

#[test]
fn image_content_survives_conversion_to_chat_history_and_zero_costs_are_valid() {
    let image = json!({"mediaType":"image/png","data":"YWJj"});
    let images = types::images(vec![serde_json::from_value(image).unwrap()]);
    let message = UserMessage::with_images("describe", images);
    let history = json!(types::history(vec![Message::User(message)]));
    assert_eq!(history[0]["content"].as_array().unwrap().len(), 2);
    assert!(history.to_string().contains("YWJj"));
    assert!(
        crate::config::ModelCost::try_from(types::ModelCost {
            input: Some(0.0),
            output: Some(0.01),
            cache_read: None
        })
        .is_ok()
    );
    assert!(Notice::from_event(crate::Event::SubagentsChanged).is_some());
    assert!(matches!(
        parse(br#"{"jsonrpc":"1.0","method":"hello","id":1}"#),
        Err(RpcError { code: -32600, .. })
    ));
    assert!(matches!(
        parse(br#"{"jsonrpc":"2.0","method":"hello","id":true}"#),
        Err(RpcError { code: -32600, .. })
    ));
}

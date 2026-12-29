use super::*;
use crate::{
    Message, Runtime, TurnEventKind, UserMessage, config::PermissionMode, models::ModelRole,
    shell::EXEC_COMMAND_TOOL,
};
use jarvix_core::TurnRequest;

#[derive(Default)]
struct Reviewer(Mutex<Vec<(String, String)>>);

impl ModelAdapter for Reviewer {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let [Message::User(user)] = request.messages.as_slice() else {
            panic!("expected one shell action");
        };
        let action: serde_json::Value = serde_json::from_str(&user.text_body()).unwrap();
        let command = action["command"].as_str().unwrap().to_owned();
        self.0
            .lock()
            .unwrap()
            .push((request.model.clone(), command));
        reply_step(r#"{"allow":false}"#)(request)
    }
}

fn shell_turns(agent: &str, rounds: usize) -> Vec<ScriptStep> {
    (0..rounds)
        .flat_map(|round| {
            let call_id = format!("{agent}-{round}");
            let args = json!({
                "command": format!("echo {call_id}"),
                "working_dir": ".",
                "timeout_ms": 10000
            });
            [
                tool_call_step(&call_id, EXEC_COMMAND_TOOL, args),
                reply_step("done"),
            ]
        })
        .collect()
}

fn assert_shell_result(messages: &[Message], call_id: &str, reviewed: bool) {
    let result = messages
        .iter()
        .find_map(|message| match message {
            Message::ToolResult(result) if result.call_id == call_id => Some(result),
            _ => None,
        })
        .expect("shell tool did not finish");
    assert_eq!(result.is_error, reviewed, "{result:?}");
    let expected = if reviewed {
        "Shell review denied"
    } else {
        call_id
    };
    assert!(result.text_body().contains(expected), "{result:?}");
}

#[tokio::test]
async fn existing_main_and_worker_share_live_utility_and_permission_changes() {
    let home = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().join("local"), dir.path().join("archive"));
    let project = store.registry().resolve(dir.path()).unwrap();
    let parent = Arc::new(store.create(&project.project.id, "test::model"));
    let expected_models = [
        Some("test::model"),
        Some("test::utility"),
        None,
        Some("test::utility"),
    ];
    let adapter = RoutedAdapter::shared(vec![
        (MAIN_AGENT_ID, shell_turns("main", expected_models.len())),
        ("sa-1", shell_turns("worker", expected_models.len())),
    ]);
    let reviewer = Arc::new(Reviewer::default());
    let policy = ShellPolicy::new(reviewer.clone(), None);
    let (workers, events) = open_subagents_with_policy(
        adapter.clone(),
        &project,
        Arc::new(open_whiteboard(
            None,
            parent.id(),
            WhiteboardLimits::default(),
        )),
        default_model_context(),
        store,
        parent.id(),
        Some(policy.clone()),
    );
    let tools = project_tools(&project.live_paths(), Some(policy.clone()));
    let core = Core::new(adapter)
        .with_session(parent.clone())
        .with_tools(tools.tools);
    let mut workspace = worker_workspace(
        dir.path(),
        home.path(),
        workers.clone(),
        events,
        Some(parent),
    );
    policy.update(workspace.shell_review_model());
    workspace.shell_policy = Some(policy);
    let mut worker_events = workspace.take_subagent_events().unwrap();
    let runtime = Runtime::new(Arc::new(core), workspace);
    let mut turns = runtime.core().subscribe();

    for (round, model) in expected_models.into_iter().enumerate() {
        match round {
            0 => {
                workers
                    .spawn("check".into(), None, "test::model", None)
                    .unwrap();
            }
            1 => runtime
                .switch_model_role(ModelRole::Utility, "test::utility", None)
                .unwrap(),
            2 => runtime.set_permission_mode(PermissionMode::FullAccess),
            _ => runtime
                .save_permission_mode(PermissionMode::AutoReview)
                .unwrap(),
        }
        if round > 0 {
            runtime
                .send_to_subagent("sa-1", UserMessage::text("continue"))
                .unwrap();
        }
        runtime
            .core()
            .take_turn(TurnRequest::new("test::model", "check"))
            .unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let TurnEventKind::Exited(reason) = turns.recv().await.unwrap().kind {
                    assert_eq!(reason, TurnExitReason::Completed);
                    break;
                }
            }
            while workers.has_running() {
                worker_events.recv().await.unwrap();
            }
        })
        .await
        .unwrap();

        let main = format!("main-{round}");
        let worker = format!("worker-{round}");
        assert_shell_result(&runtime.history(), &main, model.is_some());
        let children = runtime.subagents();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].0.id, "sa-1");
        assert_shell_result(&children[0].1.messages(), &worker, model.is_some());
        let mut reviews = std::mem::take(&mut *reviewer.0.lock().unwrap());
        reviews.sort();
        if let Some(model) = model {
            assert_eq!(
                reviews,
                [
                    (model.to_owned(), format!("echo {main}")),
                    (model.to_owned(), format!("echo {worker}")),
                ]
            );
        } else {
            assert!(reviews.is_empty());
        }
    }
    workers.kill_all();
}

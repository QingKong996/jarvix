use super::*;
use crate::{EventSender, ReasoningEffort, ToolContext, TurnId};

#[tokio::test]
async fn list_and_spawn_use_only_current_models_and_supported_efforts() {
    let adapter = RoutedAdapter::shared(vec![(
        "sa-1",
        vec![Box::new(|request| {
            assert_eq!(request.model, "other::reasoner");
            assert_eq!(
                request.options.reasoning_effort,
                Some(ReasoningEffort::High)
            );
            reply_step("done")(request)
        })],
    )]);
    let manager = test_manager(adapter);
    for model in ["::reasoner", "other:: "] {
        let error = manager
            .spawn("review".into(), None, model, None)
            .err()
            .unwrap();
        assert!(error.contains("provider::model"));
    }
    let tools = manager.main_tools();
    let find = |name: &str| {
        tools
            .iter()
            .find(|tool| tool.definition().name == name)
            .unwrap()
    };
    let list = find(LIST_AGENT_MODELS_TOOL);
    let spawn = find(SPAWN_SUBAGENT_TOOL);
    let context = || {
        ToolContext::new(
            TurnId(1),
            "call".into(),
            Default::default(),
            EventSender {
                broadcast: tokio::sync::broadcast::channel(1).0,
                observer: None,
            },
        )
    };
    assert!(list.supports_parallel(&json!({})));
    assert_eq!(
        spawn.definition().parameters["required"],
        json!(["task", "model"])
    );
    assert!(
        list.execute(json!({"extra":true}), context())
            .await
            .is_error
    );
    let plain = json!({"display_name":"Test", "model":"test::model", "reasoning_efforts":[]});
    let initial = list.execute(json!({}), context()).await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&initial.output).unwrap(),
        json!([plain])
    );
    let mut models = default_model_context().models;
    models.push(SubagentModel {
        model: "other::reasoner".into(),
        display_name: "Reasoner".into(),
        reasoning_efforts: vec![ReasoningEffort::High],
        ..Default::default()
    });
    manager.update_models(models);
    let refreshed = list.execute(json!({}), context()).await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&refreshed.output).unwrap(),
        json!([
            plain, {"display_name":"Reasoner", "model":"other::reasoner", "reasoning_efforts":["high"]}
        ])
    );
    for (args, reason) in [
        (json!({"task":"job"}), "model"),
        (json!({"task":"job","model":"model"}), "provider::model"),
        (json!({"task":"job","model":"other::model"}), "not allowed"),
        (
            json!({"task":"job","model":"test::model","reasoning_effort":"off"}),
            "Unsupported",
        ),
        (json!({"task":"job","model":"other::reasoner"}), "required"),
        (
            json!({"task":"job","model":"other::reasoner","reasoning_effort":"unknown"}),
            "Unsupported",
        ),
        (
            json!({"task":"job","model":"other::reasoner","reasoning_effort":"low"}),
            "Unsupported",
        ),
    ] {
        let result = spawn.execute(args, context()).await;
        assert!(
            result.is_error && result.output.contains(reason),
            "{}",
            result.output
        );
    }
    assert!(manager.list(MAIN_AGENT_ID).is_empty());
    let spawned = spawn
        .execute(
            json!({
                "task":"job","model":"other::reasoner","reasoning_effort":"high"
            }),
            context(),
        )
        .await;
    assert!(!spawned.is_error && spawned.output.contains("model: other::reasoner"));
    assert!(spawned.output.contains("reasoning_effort: high"));
    wait_until(Duration::from_secs(2), || !manager.has_running()).await;
    assert_eq!(manager.list(MAIN_AGENT_ID)[0].status, SubagentStatus::Idle);
}

#[tokio::test]
async fn dropping_last_manager_cancels_a_worker_with_a_pending_model_stream() {
    let started = Arc::new(Notify::new());
    let ready = started.clone();
    let adapter = RoutedAdapter::shared(vec![(
        "sa-1",
        vec![Box::new(move |request| {
            assert_eq!(request.model, "test::updated");
            assert!(request.system.unwrap().contains("updated rules"));
            ready.notify_one();
            Box::pin(stream::pending())
        })],
    )]);
    let weak = Arc::downgrade(&adapter);
    let manager = test_manager(adapter);
    manager.update_models(vec![SubagentModel {
        model: "test::updated".into(),
        ..Default::default()
    }]);
    manager.update_agents_prompt(Some("updated rules".into()));
    manager
        .spawn("hold".into(), None, "test::updated", None)
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    drop(manager);
    wait_until(Duration::from_secs(2), || weak.upgrade().is_none()).await;
}

use super::*;

#[derive(Default)]
struct Adapter {
    requests: Mutex<Vec<ModelRequest>>,
    replies: Mutex<Vec<AssistantMessage>>,
}

impl ModelAdapter for Adapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.requests.lock().unwrap().push(request);
        let Some(reply) = self.replies.lock().unwrap().pop() else {
            return Box::pin(futures_util::stream::pending());
        };
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::Usage(TokenUsage {
                input_tokens: 1100,
                output_tokens: 4,
                total_tokens: 1104,
                cached_tokens: Some(1024),
            })),
            Ok(ModelEvent::Completed(reply)),
        ]))
    }
}

fn reply(text: &str) -> AssistantMessage {
    AssistantMessage {
        content: vec![AssistantContent::Text(TextContent { text: text.into() })],
    }
}

fn conversation(adapter: Arc<Adapter>) -> Core {
    let session = MemorySession::with_id(
        Some("session-42".into()),
        vec![
            Message::User(UserMessage::text("修复一下")),
            Message::Assistant(reply("已修复")),
        ],
    );
    Core::new(adapter)
        .with_session(Arc::new(session))
        .with_system("main system")
        .with_tool(EchoTool)
}

#[tokio::test]
async fn prediction_and_next_turn_share_the_same_prefix_and_cache_identity() {
    let adapter = Arc::new(Adapter::default());
    adapter
        .replies
        .lock()
        .unwrap()
        .extend([reply("done"), reply(" 测试一下 ")]);
    let core = conversation(adapter.clone());
    core.inject_system("workspace instructions").unwrap();
    let history = core.history();
    let mut events = core.subscribe();
    let options = ModelOptions {
        reasoning_effort: Some(ReasoningEffort::High),
        supports_images: true,
        ..Default::default()
    };
    let prediction = core.predict_prompt("main".into(), options.clone()).await;
    assert_eq!(prediction.text.as_deref(), Some("测试一下"));
    assert_eq!(prediction.usage.unwrap().cached_tokens, Some(1024));
    assert_eq!(core.history(), history);
    assert_eq!(core.last_usage(), None);
    assert!(events.is_empty());

    core.take_turn(TurnRequest::new("main", "actual message").with_options(options))
        .unwrap();
    while !matches!(next_event(&mut events).await.kind, TurnEventKind::Exited(_)) {}
    let requests = adapter.requests.lock().unwrap();
    let [prediction, next] = requests.as_slice() else {
        panic!("expected two requests")
    };
    assert_eq!(prediction.model, next.model);
    assert_eq!(prediction.system, next.system);
    assert_eq!(
        prediction.options.prompt_cache_key.as_deref(),
        Some("session-42")
    );
    assert_eq!(prediction.options, next.options);
    assert_eq!(prediction.tools, next.tools);
    assert_eq!(prediction.tools.len(), 1);
    assert_eq!(prediction.messages.len(), history.len() + 1);
    assert_eq!(&prediction.messages[..history.len()], history);
    assert!(matches!(
        prediction.messages.last(),
        Some(Message::System(_))
    ));
    assert_eq!(&next.messages[..history.len()], history);
    assert_eq!(
        next.messages.last(),
        Some(&Message::User(UserMessage::text("actual message")))
    );
}

#[tokio::test]
async fn prediction_ignores_tool_calls_and_empty_or_invalid_replies() {
    let adapter = Arc::new(Adapter::default());
    let core = conversation(adapter.clone());
    let mut call = reply("ignore this");
    call.content
        .push(AssistantContent::ToolCall(ToolCallContent {
            name: "echo".into(),
            call_id: "call".into(),
            arguments: json!({"text": "tool"}),
        }));
    let history = core.history();
    for response in [
        call,
        reply("<EMPTY>"),
        reply("  "),
        reply("/exit"),
        reply("line\ntwo"),
    ] {
        adapter.replies.lock().unwrap().push(response);
        let result = core
            .predict_prompt("main".into(), ModelOptions::default())
            .await;
        assert_eq!(result.text, None);
        assert!(result.usage.is_some());
    }
    assert_eq!(core.history(), history);
    assert_eq!(adapter.requests.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn reopened_history_stops_at_a_cancelled_turn_even_with_new_instructions() {
    let adapter = Arc::new(Adapter::default());
    adapter.replies.lock().unwrap().push(reply("stale"));
    let core = conversation(adapter.clone());
    core.inject_system(TURN_CANCELLED_NOTICE).unwrap();
    core.inject_system("updated workspace instructions")
        .unwrap();

    let result = core
        .predict_prompt("main".into(), ModelOptions::default())
        .await;
    assert_eq!(result, PromptPrediction::default());
    assert!(adapter.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_new_turn_preempts_an_in_flight_prediction() {
    let adapter = Arc::new(Adapter::default());
    let core = conversation(adapter.clone());
    let mut prediction =
        std::pin::pin!(core.predict_prompt("main".into(), ModelOptions::default()));
    assert!(futures_util::poll!(&mut prediction).is_pending());
    let turn = core.take_turn(TurnRequest::new("main", "next")).unwrap();
    assert_eq!(
        futures_util::poll!(&mut prediction),
        std::task::Poll::Ready(PromptPrediction::default())
    );
    assert_eq!(
        futures_util::poll!(std::pin::pin!(
            core.predict_prompt("main".into(), ModelOptions::default())
        )),
        std::task::Poll::Ready(PromptPrediction::default())
    );
    assert!(core.cancel_turn(turn));
}

#[tokio::test]
async fn prediction_checks_the_model_and_counts_unicode_characters() {
    let adapter = Arc::new(Adapter::default());
    let core = conversation(adapter.clone());
    assert_eq!(adapter.as_ref().token_estimate_revision(), None);
    assert_eq!(adapter.token_estimate_revision(), None);
    assert_eq!(
        futures_util::poll!(std::pin::pin!(
            core.predict_prompt("  ".into(), ModelOptions::default())
        )),
        std::task::Poll::Ready(PromptPrediction::default())
    );
    assert!(adapter.requests.lock().unwrap().is_empty());
    for len in [160, 161] {
        let text = "文".repeat(len);
        adapter.replies.lock().unwrap().push(reply(&text));
        let prediction = core
            .predict_prompt("main".into(), ModelOptions::default())
            .await;
        assert_eq!(prediction.text, (len == 160).then_some(text));
    }
}

#[tokio::test]
async fn a_prediction_is_discarded_when_history_changes_during_generation() {
    struct Delayed;
    impl ModelAdapter for Delayed {
        fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
            Box::pin(futures_util::stream::once(async {
                tokio::task::yield_now().await;
                Ok(ModelEvent::Completed(reply("stale")))
            }))
        }
    }
    let core = Core::new(Delayed).with_history(vec![Message::Assistant(reply("ready"))]);
    let mut prediction =
        std::pin::pin!(core.predict_prompt("main".into(), ModelOptions::default()));
    assert!(futures_util::poll!(&mut prediction).is_pending());
    core.inject_system("new instructions").unwrap();
    assert_eq!(prediction.await.text, None);
}

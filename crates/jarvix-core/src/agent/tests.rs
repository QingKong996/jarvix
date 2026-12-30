use super::*;
use crate::{ModelAdapter, ModelEvent, ModelRequest, ModelStream, TextContent, ToolCallContent};
use std::sync::Mutex;

#[derive(Default)]
struct Adapter(Mutex<Vec<ModelRequest>>);

impl ModelAdapter for Adapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.0.lock().unwrap().push(request);
        Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
            AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: " **“修复\n登录”** ".into(),
                })],
            },
        ))]))
    }
}

#[tokio::test]
async fn only_persistent_agents_accept_followup_turns() {
    for lifecycle in [AgentLifecycle::OneShot, AgentLifecycle::Persistent] {
        let core = Arc::new(Core::new(Adapter::default()));
        let mut agent = AgentRunner::new("test", core, lifecycle);
        let request = TurnRequest::new("m", "hello");
        let (_, mut events) = agent.start(request.clone()).unwrap();
        while !matches!(events.recv().await.unwrap().kind, TurnEventKind::Exited(_)) {}
        assert_eq!(
            agent.start(request).is_ok(),
            lifecycle == AgentLifecycle::Persistent
        );
    }
}

#[tokio::test]
async fn title_uses_a_bounded_private_context_and_single_line_output() {
    let adapter = Arc::new(Adapter::default());
    let parent = Core::new(adapter.clone())
        .with_system("workspace")
        .with_history(vec![Message::User(UserMessage::text("other turn"))]);
    let context = TitleContext::new(
        &UserMessage::text("字".repeat(2000)),
        &AssistantMessage {
            content: vec![
                AssistantContent::ToolCall(ToolCallContent {
                    call_id: "secret".into(),
                    name: "secret".into(),
                    arguments: serde_json::json!({}),
                }),
                AssistantContent::Text(TextContent {
                    text: "答".repeat(2000),
                }),
            ],
        },
    );
    let title = TitleAgent::new(&parent)
        .generate_with_options(
            "custom".into(),
            ModelOptions {
                reasoning_effort: Some(crate::ReasoningEffort::Low),
                supports_images: true,
                ..Default::default()
            },
            context,
        )
        .await
        .unwrap();
    assert_eq!(title.as_deref(), Some("修复 登录"));
    let requests = adapter.0.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.model, "custom");
    assert!(request.tools.is_empty());
    assert_eq!(
        request.options.reasoning_effort,
        Some(crate::ReasoningEffort::Low)
    );
    assert_eq!(request.options.max_output_tokens, Some(96));
    assert!(!request.options.supports_images);
    assert_eq!(request.options.prompt_cache_key, None);
    assert_eq!(request.system.as_deref(), Some(TITLE_PROMPT));
    assert_eq!(
        request.messages,
        vec![Message::User(UserMessage::text(format!(
            "User: {}\nAssistant: {}",
            "字".repeat(1024),
            "答".repeat(1024)
        )))]
    );
    assert_eq!(sanitize(" **  ** "), None);
    assert_eq!(sanitize(&"字".repeat(90)).unwrap().chars().count(), 80);
}

#[test]
fn images_are_numbered_without_sending_pixels() {
    let image = crate::ImageContent {
        media_type: "image/png".into(),
        data: "private".into(),
        width: None,
        height: None,
    };
    let user = UserMessage::with_images("look", vec![image.clone(), image]);
    let context = TitleContext::new(&user, &AssistantMessage::default());
    assert_eq!(context.user, "look [Image #1] [Image #2]");
}

#[test]
fn title_uses_first_user_and_skips_internal_wakeups_and_unfinished_responses() {
    let mut context = TitleContext::default();
    assert!(!context.has_user_input());
    let prompt = Message::User(UserMessage::text("question"));
    let answer = Message::Assistant(AssistantMessage {
        content: vec![AssistantContent::Text(TextContent {
            text: "answer".into(),
        })],
    });
    let call = Message::Assistant(AssistantMessage {
        content: vec![
            AssistantContent::Text(TextContent {
                text: "checking".into(),
            }),
            AssistantContent::ToolCall(ToolCallContent {
                call_id: "id".into(),
                name: "read".into(),
                arguments: serde_json::json!({}),
            }),
        ],
    });
    context.observe(&[
        prompt.clone(),
        Message::User(UserMessage::text("followup")),
        call.clone(),
    ]);
    assert!(context.has_user_input());
    assert_eq!(context.user, "question");
    assert!(context.reply.is_empty());
    context.observe(std::slice::from_ref(&answer));
    assert_eq!(context.reply, "answer");

    let mut history = vec![
        Message::User(UserMessage::text(crate::goal_prompt(None))),
        answer.clone(),
        prompt,
        call,
        Message::Assistant(AssistantMessage::default()),
    ];
    assert!(TitleContext::from_history(&history).is_none());
    history.push(answer);
    let restored = TitleContext::from_history(&history).unwrap();
    assert_eq!(restored.user, context.user);
    assert_eq!(restored.reply, context.reply);
}

#[tokio::test]
async fn shell_review_requires_one_explicit_boolean_and_rejects_tool_calls() {
    struct Reviewer(AssistantMessage);
    impl ModelAdapter for Reviewer {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            assert_eq!(request.model, "reviewer");
            assert_eq!(request.system.as_deref(), Some(SHELL_REVIEW_PROMPT));
            assert_eq!(request.messages, [Message::User(UserMessage::text("pwd"))]);
            assert!(request.tools.is_empty());
            assert_eq!(
                request.options.reasoning_effort,
                Some(crate::ReasoningEffort::Low)
            );
            assert_eq!(request.options.max_output_tokens, Some(64));
            assert!(!request.options.supports_images);
            let format = request.options.response_format.unwrap();
            assert_eq!(format.name, "shell_review");
            assert_eq!(format.schema["required"], serde_json::json!(["allow"]));
            assert_eq!(format.schema["additionalProperties"], false);
            Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
                self.0.clone(),
            ))]))
        }
    }
    let review = |content| {
        review_shell(
            Arc::new(Reviewer(AssistantMessage { content })),
            "reviewer".into(),
            ModelOptions {
                reasoning_effort: Some(crate::ReasoningEffort::Low),
                max_output_tokens: Some(64),
                supports_images: true,
                ..Default::default()
            },
            "pwd".into(),
        )
    };
    let text = |s: &str| AssistantContent::Text(TextContent { text: s.to_owned() });
    for (raw, expected) in [(r#" {"allow":true}"#, true), (r#"{"allow":false}"#, false)] {
        assert_eq!(review(vec![text(raw)]).await, Ok(expected));
    }
    for raw in [
        "[true]",
        "true",
        "{}",
        r#"{"allow":true,"extra":1}"#,
        r#"{"allow":"true"}"#,
    ] {
        assert_eq!(
            review(vec![text(raw)]).await,
            Err("Invalid shell review".into())
        );
    }
    let call = AssistantContent::ToolCall(ToolCallContent {
        call_id: "id".into(),
        name: "echo".into(),
        arguments: serde_json::json!({}),
    });
    assert_eq!(
        review(vec![text(r#"{"allow":true}"#), call]).await,
        Err("Unexpected tool call".into())
    );
}

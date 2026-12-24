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
        .generate("custom".into(), context)
        .await
        .unwrap();
    assert_eq!(title.as_deref(), Some("修复 登录"));
    let requests = adapter.0.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.model, "custom");
    assert!(request.tools.is_empty());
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

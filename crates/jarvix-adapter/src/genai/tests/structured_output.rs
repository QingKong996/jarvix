use std::{net::TcpListener, thread};

use futures_util::StreamExt;
use jarvix_core::{JsonSchema, Message, ModelAdapter, ModelOptions, ModelRequest, UserMessage};
use serde_json::{Value, json};

use super::serve_status_and_capture;
use crate::{GenaiAdapter, ProviderProtocol, ProviderRoute, ProviderRouter};

async fn capture(
    protocol: ProviderProtocol,
    model: &str,
    response_format: Option<JsonSchema>,
) -> Value {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = ProviderRouter::new([ProviderRoute {
        id: "mock".into(),
        protocol,
        base_url: Some(format!("http://{}/v1", listener.local_addr().unwrap())),
        api_key: Some("key".into()),
        api_key_env: None,
        env_fallbacks: Vec::new(),
        headers: Vec::new(),
    }]);
    let server = thread::spawn(move || serve_status_and_capture(&listener, "400 Bad Request"));
    let adapter = GenaiAdapter::with_router(router).unwrap();
    let request = ModelRequest {
        model: format!("mock::{model}"),
        options: ModelOptions {
            response_format,
            ..Default::default()
        },
        system: None,
        messages: vec![Message::User(UserMessage::text("Reply in JSON"))],
        tools: Vec::new(),
    };
    assert!(adapter.stream(request).next().await.unwrap().is_err());
    server.join().unwrap().unwrap()
}

#[tokio::test]
async fn sends_json_schema_in_each_providers_structured_output_format() {
    let format = JsonSchema {
        name: "answer".into(),
        description: Some("A binary answer".into()),
        schema: json!({
            "type": "object",
            "properties": { "yes": { "type": "boolean" } },
            "required": ["yes"],
            "additionalProperties": false
        }),
    };
    let chat = capture(ProviderProtocol::OpenAi, "gpt-4o", Some(format.clone())).await;
    let responses = capture(
        ProviderProtocol::OpenAiResponses,
        "gpt-5",
        Some(format.clone()),
    )
    .await;
    let anthropic = capture(
        ProviderProtocol::Anthropic,
        "claude-sonnet-4-5",
        Some(format.clone()),
    )
    .await;
    let gemini = capture(
        ProviderProtocol::Gemini,
        "gemini-2.5-flash",
        Some(format.clone()),
    )
    .await;

    assert_eq!(chat["response_format"]["type"], "json_schema");
    assert_eq!(responses["text"]["format"]["type"], "json_schema");
    for spec in [
        &chat["response_format"]["json_schema"],
        &responses["text"]["format"],
    ] {
        assert_eq!(spec["strict"], true);
        assert_eq!(spec["name"], format.name);
        assert_eq!(spec["schema"], format.schema);
    }
    assert_eq!(anthropic["output_config"]["format"]["type"], "json_schema");
    assert_eq!(
        anthropic["output_config"]["format"]["schema"],
        format.schema
    );
    assert_eq!(
        gemini["generationConfig"]["responseMimeType"],
        "application/json"
    );
    assert_eq!(
        gemini["generationConfig"]["responseJsonSchema"],
        format.schema
    );
}

#[tokio::test]
async fn default_options_omit_structured_output() {
    let chat = capture(ProviderProtocol::OpenAi, "gpt-4o", None).await;
    assert!(chat.get("response_format").is_none());
}

use std::hint::black_box;

use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use futures_util::future::BoxFuture;
use jarvix_core::{
    AssistantContent, AssistantMessage, CompactionConfig, Core, Message, ModelAdapter, ModelEvent,
    ModelOptions, ModelRequest, ModelStream, TextContent, TokenUsage, Tool, ToolCallContent,
    ToolContext, ToolDefinition, ToolExecution, TurnEventKind, TurnExitReason, TurnRequest,
    UserMessage,
};
use serde_json::{Value, json};

struct FixedReply;

fn reply(text: &str) -> AssistantMessage {
    AssistantMessage {
        content: vec![AssistantContent::Text(TextContent { text: text.into() })],
    }
}

impl ModelAdapter for FixedReply {
    fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::TextDelta("Done.".into())),
            Ok(ModelEvent::Usage(TokenUsage {
                input_tokens: 100,
                output_tokens: 2,
                total_tokens: 102,
                cached_tokens: None,
            })),
            Ok(ModelEvent::Completed(reply("Done."))),
        ]))
    }
}

fn history(count: usize) -> Vec<Message> {
    let pair = [
        Message::User(UserMessage::text("Summarize the recent changes.")),
        Message::Assistant(reply("The project now supports **streaming** replies.")),
    ];
    pair.into_iter().cycle().take(count).collect()
}

fn context_tokens(c: &mut Criterion) {
    let mut group = c.benchmark_group("context_tokens");
    let options = ModelOptions::default();
    for count in [10, 1_000, 10_000] {
        let messages = history(count);
        let expected = jarvix_core::estimate_tokens(None, &messages);
        let core = Core::new(FixedReply).with_history(messages);
        assert_eq!(core.estimated_context_tokens("bench", &options), expected);
        group.bench_function(BenchmarkId::from_parameter(count), |b| {
            b.iter(|| black_box(&core).estimated_context_tokens("bench", &options));
        });
    }
    group.finish();
}

async fn complete_turn(core: &Core, request: TurnRequest) {
    let mut events = core.subscribe();
    core.take_turn(request).unwrap();
    loop {
        if let TurnEventKind::Exited(reason) = events.recv().await.unwrap().kind {
            assert_eq!(reason, TurnExitReason::Completed);
            return;
        }
    }
}

fn single_turn(c: &mut Criterion) {
    let mut group = c.benchmark_group("single_turn");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let request = || TurnRequest::new("bench", "Continue.");
    for count in [10, 10_000] {
        let messages = history(count);
        let setup = || Core::new(FixedReply).with_history(messages.clone());
        let core = setup();
        runtime.block_on(complete_turn(&core, request()));
        assert_eq!(core.history().len(), count + 2);
        assert!(core.last_usage().is_some());
        group.bench_function(BenchmarkId::from_parameter(count), |b| {
            b.iter_batched_ref(
                setup,
                |core| runtime.block_on(complete_turn(core, request())),
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

struct ReadManifest;

impl Tool for ReadManifest {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "read_manifest".into(),
            description: "Read the workspace manifest".into(),
            parameters: json!({"type": "object"}),
        }
    }

    fn execute(&self, _: Value, _: ToolContext) -> BoxFuture<'static, ToolExecution> {
        Box::pin(async {
            ToolExecution {
                output: include_str!("../../../Cargo.toml").into(),
                summary: "Read Cargo.toml".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

struct ToolReply;

impl ModelAdapter for ToolReply {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        if matches!(request.messages.last(), Some(Message::ToolResult(_))) {
            return FixedReply.stream(request);
        }
        let call = ToolCallContent {
            call_id: "read".into(),
            name: "read_manifest".into(),
            arguments: json!({}),
        };
        let message = AssistantMessage {
            content: vec![AssistantContent::ToolCall(call)],
        };
        Box::pin(futures_util::stream::iter([Ok(ModelEvent::Completed(
            message,
        ))]))
    }
}

fn interaction(c: &mut Criterion) {
    let mut group = c.benchmark_group("interaction");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let request = |prompt| {
        TurnRequest::new("bench", prompt).with_compaction(CompactionConfig {
            context_window: Some(32_000),
            max_output_tokens: None,
        })
    };
    let first = || Core::new(FixedReply);
    let follow_up = || {
        let core = first();
        runtime.block_on(complete_turn(&core, request("What changed?")));
        core
    };
    let tool = || Core::new(ToolReply).with_tool(ReadManifest);
    let mut measure = |name: &str, setup: &dyn Fn() -> Core, prompt: &'static str| {
        let run = |core: &Core| runtime.block_on(complete_turn(core, request(prompt)));
        let core = setup();
        run(&core);
        assert_eq!(core.last_usage().unwrap().total_tokens, 102);
        group.bench_function(name, |b| {
            b.iter_batched_ref(setup, |core| run(core), BatchSize::PerIteration);
        });
    };
    measure("first_turn", &first, "What changed?");
    measure("follow_up", &follow_up, "Which crate changed?");
    measure("tool_round_trip", &tool, "Read Cargo.toml");
    let core = follow_up();
    let usage = || core.estimated_context_tokens("bench", &ModelOptions::default());
    assert_eq!(usage(), 102);
    group.bench_function("usage_refresh", |b| b.iter(usage));
    group.finish();
}

criterion_group!(benches, context_tokens, single_turn, interaction);
criterion_main!(benches);

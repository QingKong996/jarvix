use std::hint::black_box;

use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, Message, ModelAdapter, ModelEvent, ModelOptions,
    ModelRequest, ModelStream, TextContent, TokenUsage, TurnEventKind, TurnExitReason, TurnRequest,
    UserMessage,
};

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

async fn complete_turn(core: &Core) {
    let mut events = core.subscribe();
    core.take_turn(TurnRequest::new("bench", "Continue."))
        .unwrap();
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
    for count in [10, 10_000] {
        let messages = history(count);
        let setup = || Core::new(FixedReply).with_history(messages.clone());
        let core = setup();
        runtime.block_on(complete_turn(&core));
        assert_eq!(core.history().len(), count + 2);
        assert!(core.last_usage().is_some());
        group.bench_function(BenchmarkId::from_parameter(count), |b| {
            b.iter_batched_ref(
                setup,
                |core| runtime.block_on(complete_turn(core)),
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, context_tokens, single_turn);
criterion_main!(benches);

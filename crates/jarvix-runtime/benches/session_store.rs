use std::cell::LazyCell;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{
    AssistantContent, AssistantMessage, Core, TextContent, ToolCallContent, ToolResultMessage,
    estimate_tokens,
};
use jarvix_runtime::{
    Message, ModelOptions, Runtime, Session, SessionStart, UserMessage, session_store::SessionStore,
};
use tempfile::tempdir;

fn message_line(text_bytes: usize) -> String {
    let message = Message::User(UserMessage::text("x".repeat(text_bytes)));
    let mut line = serde_json::to_string(&message).unwrap();
    line.push('\n');
    line
}

fn write_history(dir: &Path, store: &SessionStore, bytes: usize) -> String {
    let project = store.registry().create(dir, None).unwrap().project;
    let meta = store.create(&project.id, "bench").meta();
    let file = File::create(dir.join(format!("{}.jsonl", meta.id))).unwrap();
    let mut writer = BufWriter::new(file);
    let header = serde_json::to_string(&meta).unwrap();
    writeln!(writer, "{header}").unwrap();

    let line = message_line(4096);
    let remaining = bytes - header.len() - 1;
    let count = remaining / line.len();
    for _ in 1..count {
        writer.write_all(line.as_bytes()).unwrap();
    }
    let last = message_line(4096 + remaining % line.len());
    writer.write_all(last.as_bytes()).unwrap();
    let file = writer.into_inner().unwrap();
    assert_eq!(file.metadata().unwrap().len(), bytes as u64);
    assert_eq!(store.open(&meta.id).unwrap().message_count(), count);
    meta.id
}

fn session_restore(c: &mut Criterion) {
    let mut group = c.benchmark_group("session_restore");
    for mb in [1, 10, 100] {
        let bytes = mb * 1_000_000;
        let fixture = LazyCell::new(|| {
            let dir = tempdir().unwrap();
            let store = SessionStore::new(dir.path().to_owned(), dir.path().join("archive"));
            let id = write_history(dir.path(), &store, bytes);
            (dir, store, id)
        });
        group.throughput(Throughput::Bytes(bytes as u64));
        group.bench_function(BenchmarkId::from_parameter(format!("{mb}MB")), |b| {
            let (_, store, id) = &*fixture;
            b.iter_batched(|| (), |()| store.open(id).unwrap(), BatchSize::PerIteration);
        });
    }
    group.finish();
}

fn session_list(c: &mut Criterion) {
    let mut group = c.benchmark_group("session_list");
    for count in [100, 1_000] {
        let fixture = LazyCell::new(|| {
            let dir = tempdir().unwrap();
            let store = SessionStore::new(dir.path().to_owned(), dir.path().join("archive"));
            let project = store.registry().create(dir.path(), None).unwrap().project;
            for index in 0..count {
                let session = store.create(&project.id, "bench");
                let prompt = format!("Summarize session {index}.");
                session
                    .push(Message::User(UserMessage::text(prompt)))
                    .unwrap();
            }
            assert_eq!(store.list_project(&project.id).unwrap().len(), count);
            (dir, store, project.id)
        });
        group.bench_function(BenchmarkId::from_parameter(count), |b| {
            let (_, store, project) = &*fixture;
            b.iter_batched(
                || (),
                |()| store.list_project(project).unwrap(),
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

fn manifest_exchange() -> Vec<Message> {
    vec![
        Message::User(UserMessage::text(
            "Which Rust edition does this workspace use?",
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "read".into(),
                name: "read_manifest".into(),
                arguments: serde_json::json!({}),
            })],
        }),
        Message::ToolResult(ToolResultMessage::text(
            "read",
            "read_manifest",
            include_str!("../../../Cargo.toml"),
            false,
        )),
        Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: "Rust 2024.".into(),
            })],
        }),
    ]
}

fn session_context(c: &mut Criterion) {
    let mut group = c.benchmark_group("session_context");
    let adapter = Arc::new(GenaiAdapter::new().unwrap());
    let session = Arc::new(Session::in_memory());
    let messages = manifest_exchange();
    let expected = estimate_tokens(None, &messages);
    session.replace(messages).unwrap();
    let options = ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    };
    let setup = || Core::new(Arc::clone(&adapter)).with_session(Arc::clone(&session));
    let estimate = |core: &Core| core.estimated_context_tokens("gpt-4o", &options);
    let core = setup();
    assert_eq!(estimate(&core), expected);
    group.bench_function("first_after_tool", |b| {
        b.iter_batched_ref(setup, |core| estimate(core), BatchSize::PerIteration);
    });
    group.bench_function("refresh_after_tool", |b| b.iter(|| estimate(&core)));
    group.finish();
}

fn runtime_context(c: &mut Criterion) {
    let fixture = LazyCell::new(|| {
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = executor.enter();
        let home = tempdir().unwrap();
        let cwd = tempdir().unwrap();
        let store = SessionStore::new(home.path().join("sessions"), home.path().join("archive"));
        let project = store.registry().resolve(cwd.path()).unwrap().project;
        let session = store.create(&project.id, "openai::gpt-4o");
        let exchange = manifest_exchange();
        session.append(&exchange).unwrap();
        let id = session.id().to_owned();
        drop(session);
        let runtime = Runtime::open_store(
            store,
            cwd.path().to_owned(),
            SessionStart::Resume(Some(id)),
            None,
            None,
        )
        .unwrap();
        assert_eq!(runtime.history(), exchange);
        assert!(runtime.context_tokens() >= estimate_tokens(None, &exchange));
        drop(_guard);
        (runtime, executor, home, cwd)
    });
    c.bench_function("runtime_context/resumed_after_tool", |b| {
        let (runtime, ..) = &*fixture;
        b.iter(|| runtime.context_tokens());
    });
}

criterion_group!(
    benches,
    session_restore,
    session_list,
    session_context,
    runtime_context
);
criterion_main!(benches);

use std::cell::LazyCell;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use jarvix_runtime::{Message, UserMessage, session_store::SessionStore};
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

criterion_group!(benches, session_restore, session_list);
criterion_main!(benches);

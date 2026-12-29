use std::hint::black_box;

use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use jarvix_core::{Message, UserMessage};
use jarvix_session::Session;

fn session_with_history(count: usize) -> Session {
    let session = Session::in_memory();
    let message = Message::User(UserMessage::text("x".repeat(256)));
    session.replace(vec![message; count]).unwrap();
    session
}

fn history_read(c: &mut Criterion) {
    let mut group = c.benchmark_group("history_read");
    for count in [10, 1_000, 10_000] {
        let session = session_with_history(count);
        assert_eq!(session.messages().len(), count);
        group.bench_function(BenchmarkId::from_parameter(count), |b| {
            b.iter_batched(
                || (),
                |()| black_box(&session).messages(),
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

fn history_append(c: &mut Criterion) {
    let mut group = c.benchmark_group("history_append");
    let batch = [Message::User(UserMessage::text("Continue."))];
    for count in [10, 10_000] {
        let session = session_with_history(count);
        session.append(&batch).unwrap();
        assert_eq!(session.message_count(), count + 1);
        group.bench_function(BenchmarkId::from_parameter(count), |b| {
            b.iter_batched_ref(
                || session_with_history(count),
                |session| session.append(&batch).unwrap(),
                BatchSize::PerIteration,
            );
        });
    }
    group.finish();
}

criterion_group!(benches, history_read, history_append);
criterion_main!(benches);

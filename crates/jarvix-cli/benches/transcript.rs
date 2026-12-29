use criterion::{criterion_group, criterion_main};

// The binary keeps its transcript renderer private. Compile the same modules in the benchmark.
#[path = "../src/tui"]
mod tui {
    #[expect(dead_code, reason = "only reply items are exercised")]
    #[path = "state/items.rs"]
    mod state;
    #[expect(dead_code, reason = "only transcript styles are exercised")]
    mod theme;
    #[expect(dead_code, reason = "only transcript rendering is exercised")]
    mod transcript;

    use criterion::{BatchSize, Criterion};
    use ratatui::{Terminal, backend::TestBackend};
    use state::Exchange;
    use transcript::TranscriptViewport;

    const PARAGRAPH: &str = "A session contains the conversation history and its tool results.\n\n";
    const DELTA: &str = "Update complete.";

    struct Reply {
        exchange: Exchange,
        viewport: TranscriptViewport,
        terminal: Terminal<TestBackend>,
    }

    impl Reply {
        fn new(text: &str) -> Self {
            let mut exchange = Exchange::default();
            exchange.append_reply(text);
            Self {
                exchange,
                viewport: TranscriptViewport::default(),
                terminal: Terminal::new(TestBackend::new(100, 30)).unwrap(),
            }
        }

        fn render(&mut self) {
            self.terminal
                .draw(|frame| {
                    self.viewport
                        .render(frame, frame.area(), [&self.exchange], None);
                })
                .unwrap();
            std::hint::black_box(self.terminal.backend().buffer());
        }

        fn update(&mut self) {
            self.exchange.append_reply(DELTA);
            self.render();
        }

        fn assert_visible(&self, text: &str) {
            let screen: String = self
                .terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(screen.contains(text));
        }
    }

    pub(super) fn markdown_render(c: &mut Criterion) {
        let mut group = c.benchmark_group("markdown_render");
        let long = PARAGRAPH.repeat(256);
        for (name, text, expected) in [
            ("plain", PARAGRAPH, "conversation history"),
            ("code", "~~~rust\nfn main() {}\n~~~", "fn main() {}"),
            ("long", long.as_str(), "conversation history"),
        ] {
            let mut reply = Reply::new(text);
            reply.render();
            reply.assert_visible(expected);
            group.bench_function(name, |b| {
                b.iter_batched_ref(|| Reply::new(text), Reply::render, BatchSize::PerIteration);
            });
        }
        group.finish();
    }

    pub(super) fn stream_update(c: &mut Criterion) {
        let mut group = c.benchmark_group("stream_update");
        let guide = include_str!("../../../CONTRIBUTING.zh-CN.md");
        let mut current = Reply::new(guide);
        current.render();
        group.bench_function("redraw_guide", |b| b.iter(|| current.render()));
        let long = PARAGRAPH.repeat(256);
        for (name, prefix) in [
            ("short", PARAGRAPH),
            ("guide", guide),
            ("long", long.as_str()),
        ] {
            let setup = || {
                let mut reply = Reply::new(prefix);
                reply.render();
                reply
            };
            let mut reply = setup();
            reply.update();
            reply.assert_visible(DELTA);
            group.bench_function(name, |b| {
                b.iter_batched_ref(setup, Reply::update, BatchSize::PerIteration);
            });
        }
        group.finish();
    }
}

criterion_group!(benches, tui::markdown_render, tui::stream_update);
criterion_main!(benches);

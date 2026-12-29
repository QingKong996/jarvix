use super::*;
use std::time::Instant;

fn conversation(turns: usize) -> Chat {
    let mut chat = Chat::new("test-model".into());
    for index in 0..turns {
        chat.view.exchanges.push(Exchange {
            prompt: format!("Prompt {index}"),
            items: vec![ExchangeItem::Reply(format!(
                "Reply **{index}** with `inline` text.\n\n- first item\n- second item\n\n```rust\nlet x = {index};\n```"
            ))],
            exit: Some(TurnExitReason::Completed),
            ..Exchange::default()
        });
    }
    chat
}

fn draw_transcript(
    viewport: &mut transcript::TranscriptViewport,
    exchanges: &[Exchange],
    width: u16,
    error: Option<&str>,
) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, 9)).unwrap();
    terminal
        .draw(|frame| viewport.render(frame, frame.area(), exchanges, error))
        .unwrap();
    terminal.backend().buffer().clone()
}

#[test]
fn redraw_tracks_same_length_edits_above_and_inside_the_viewport() {
    let mut chat = conversation(8);
    let exchanges = &mut chat.view.exchanges;
    let viewport = &mut chat.view.transcript;
    draw_transcript(viewport, exchanges, 40, None);
    let origin = Position::new(0, 0);
    viewport.scroll_at(origin, -1000);
    viewport.scroll_at(origin, 13);
    let before = draw_transcript(viewport, exchanges, 40, None);

    exchanges[0].prompt.replace_range(6..7, "\n");
    let after = draw_transcript(viewport, exchanges, 40, None);
    assert_ne!(before, after);
    let mut fresh = transcript::TranscriptViewport::default();
    draw_transcript(&mut fresh, exchanges, 40, None);
    fresh.scroll_at(origin, -1000);
    fresh.scroll_at(origin, 13);
    assert_eq!(after, draw_transcript(&mut fresh, exchanges, 40, None));

    viewport.follow_latest();
    draw_transcript(viewport, exchanges, 40, Some("timeout"));
    let ExchangeItem::Reply(reply) = &mut exchanges.last_mut().unwrap().items[0] else {
        unreachable!();
    };
    let variable = reply.find("x = 7").unwrap();
    reply.replace_range(variable..variable + 1, "y");
    let after = draw_transcript(viewport, exchanges, 40, Some("offline"));
    assert!(find_row(&after, "y = 7").is_some());
    assert!(find_row(&after, "offline").is_some());
    assert_eq!(
        after,
        draw_transcript(&mut Default::default(), exchanges, 40, Some("offline"))
    );

    exchanges.truncate(2);
    for width in [40, 12, 80] {
        assert_eq!(
            draw_transcript(viewport, exchanges, width, None),
            draw_transcript(&mut Default::default(), exchanges, width, None),
        );
    }
}

#[test]
#[ignore = "manual release timing"]
fn measure_transcript_redraw() {
    let _ = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .try_init();
    for turns in [10, 100, 1000] {
        let mut chat = conversation(turns);
        chat.view.exchanges.push(Exchange {
            prompt: "Streaming".into(),
            ..Exchange::default()
        });
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let mut draw = |chat: &mut Chat| {
            let start = Instant::now();
            terminal
                .draw(|frame| view::render(frame, chat, SETTLE))
                .unwrap();
            start.elapsed().as_micros()
        };
        let open_us = draw(&mut chat);
        let mut redraw = Vec::new();
        let mut stream = Vec::new();
        let mut scroll = Vec::new();
        for _ in 0..31 {
            redraw.push(draw(&mut chat));
            chat.view
                .exchanges
                .last_mut()
                .unwrap()
                .append_reply(" more");
            stream.push(draw(&mut chat));
        }
        for _ in 0..31 {
            let area = chat.view.transcript.area;
            chat.view
                .transcript
                .scroll_at(Position::new(area.x, area.y), -3);
            scroll.push(draw(&mut chat));
        }
        for times in [&mut redraw, &mut stream, &mut scroll] {
            times.sort_unstable();
        }
        tracing::info!(
            turns,
            open_us,
            redraw_us = redraw[15],
            stream_us = stream[15],
            scroll_us = scroll[15]
        );
    }
}

use super::*;

struct InterruptedAdapter;

impl ModelAdapter for InterruptedAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        Box::pin(futures_util::stream::iter([
            Ok(ModelEvent::ThinkingDelta(request.model)),
            Ok(ModelEvent::TextDelta(request.prompt)),
            Err(ModelError("stream interrupted".into())),
        ]))
    }
}

#[tokio::test]
async fn publishes_model_deltas_before_stream_failure() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    let id = core
        .take_turn(ModelRequest {
            prompt: "hello".into(),
            model: "test-model".into(),
        })
        .unwrap();

    let expected = [
        TurnEventKind::Started,
        TurnEventKind::ThinkingDelta("test-model".into()),
        TurnEventKind::TextDelta("hello".into()),
        TurnEventKind::Exited(TurnExitReason::Failed("stream interrupted".into())),
    ];
    for expected in expected {
        let event = events.recv().await.unwrap();
        assert_eq!(event.turn_id, id);
        assert_eq!(event.kind, expected);
    }
}

#[tokio::test]
async fn owns_the_active_turn_until_cancellation_finishes() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    let request = ModelRequest {
        prompt: "hello".into(),
        model: "test-model".into(),
    };

    let id = core.take_turn(request.clone()).unwrap();
    assert!(matches!(core.take_turn(request), Err(TakeTurnError::Busy)));
    assert!(core.cancel_turn(id));

    let started = events.try_recv().unwrap();
    assert_eq!(started.kind, TurnEventKind::Started);
    let exited = events.recv().await.unwrap();
    assert_eq!(exited.turn_id, id);
    assert_eq!(
        exited.kind,
        TurnEventKind::Exited(TurnExitReason::Cancelled)
    );
    assert!(!core.cancel_turn(id));
}

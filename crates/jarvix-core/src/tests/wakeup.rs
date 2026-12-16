use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use tokio::sync::Notify;

use super::*;

struct WakeupAdapter {
    calls: AtomicUsize,
    first_started: Arc<Notify>,
    release_first: Arc<Notify>,
}

impl ModelAdapter for WakeupAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        let step = self.calls.fetch_add(1, Ordering::SeqCst);
        let first_started = Arc::clone(&self.first_started);
        let release_first = Arc::clone(&self.release_first);
        Box::pin(async_stream_once(async move {
            if step == 0 {
                first_started.notify_one();
                release_first.notified().await;
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "initial reply".into(),
                    })],
                }))
            } else {
                let last_text = request
                    .messages
                    .last()
                    .and_then(|msg| match msg {
                        Message::User(user) => Some(user.text_body()),
                        _ => None,
                    })
                    .unwrap_or_default();
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: format!("handled: {last_text}"),
                    })],
                }))
            }
        }))
    }
}

fn async_stream_once<F>(
    future: F,
) -> impl futures_util::Stream<Item = Result<ModelEvent, ModelError>>
where
    F: std::future::Future<Output = Result<ModelEvent, ModelError>> + Send + 'static,
{
    futures_util::stream::once(future)
}

#[tokio::test]
async fn shared_arc_adapter_and_deliver_wakeup_keeps_turn_alive() {
    let first_started = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let adapter: Arc<dyn ModelAdapter> = Arc::new(WakeupAdapter {
        calls: AtomicUsize::new(0),
        first_started: Arc::clone(&first_started),
        release_first: Arc::clone(&release_first),
    });

    let core = Core::new(Arc::clone(&adapter));
    assert_eq!(
        core.deliver_wakeup(UserMessage::text("too early")),
        Err(DeliverWakeupError::NotRunning)
    );

    let mut events = core.subscribe();
    let turn_id = core.take_turn(TurnRequest::new("m", "start")).unwrap();

    first_started.notified().await;
    core.deliver_wakeup(UserMessage::text("from subagent"))
        .unwrap();
    release_first.notify_one();

    let mut delivered = Vec::new();
    let mut exit = None;
    while let Ok(event) = events.recv().await {
        if event.turn_id != turn_id {
            continue;
        }
        match event.kind {
            TurnEventKind::WakeupDelivered(msg) => delivered.push(msg.text_body()),
            TurnEventKind::Exited(reason) => {
                exit = Some(reason);
                break;
            }
            _ => {}
        }
    }

    assert_eq!(exit, Some(TurnExitReason::Completed));
    assert_eq!(delivered, vec!["from subagent"]);
    let history = core.history();
    assert!(matches!(
        history.last(),
        Some(Message::Assistant(msg))
            if matches!(
                msg.content.as_slice(),
                [AssistantContent::Text(TextContent { text })] if text == "handled: from subagent"
            )
    ));
}

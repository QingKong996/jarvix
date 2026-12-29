use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::{
    AssistantContent, AssistantMessage, Core, DEFAULT_BASE_DELAY, DEFAULT_MAX_DELAY,
    DEFAULT_MAX_RETRIES, DEFAULT_MAX_RETRY_AFTER, Message, ModelAdapter, ModelError, ModelEvent,
    ModelRequest, ModelStream, RetryPolicy, TextContent, Tool, ToolCallContent, ToolContext,
    ToolDefinition, ToolExecution, TurnEventKind, TurnExitReason, TurnRequest,
    retry::{apply_jitter, mix_jitter_seed, next_jitter_seed, sleep_with_cancel},
};

type ScriptStep = Vec<Result<ModelEvent, ModelError>>;

#[tokio::test]
async fn retry_uses_the_original_snapshot_even_if_history_changes() {
    use crate::{ConversationSession, MemorySession, SystemMessage, UserMessage};

    struct ChangingHistory(Arc<MemorySession>, Mutex<Vec<Vec<Message>>>);

    impl ModelAdapter for ChangingHistory {
        fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
            let mut requests = self.1.lock().unwrap();
            requests.push(request.messages);
            let events = if requests.len() == 1 {
                self.0.replace(Vec::new());
                vec![Err(ModelError::retryable("transient"))]
            } else {
                text_complete("ok")
            };
            Box::pin(futures_util::stream::iter(events))
        }
    }

    let session = Arc::new(MemorySession::default());
    let seed = Message::User(UserMessage::text("seed"));
    session.append(std::slice::from_ref(&seed));
    let adapter = Arc::new(ChangingHistory(Arc::clone(&session), Mutex::default()));
    let core = Core::new(Arc::clone(&adapter))
        .with_session(session)
        .with_retry_policy(fast_policy(1));
    core.inject_system("note").unwrap();
    let mut events = core.subscribe();
    core.take_turn(TurnRequest::new("model", "question"))
        .unwrap();
    loop {
        if let TurnEventKind::Exited(reason) = events.recv().await.unwrap().kind {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
    let expected = vec![
        seed,
        Message::System(SystemMessage::text("note")),
        Message::User(UserMessage::text("question")),
    ];
    assert_eq!(*adapter.1.lock().unwrap(), [expected.clone(), expected]);
}

struct RetryScriptAdapter {
    calls: Arc<AtomicUsize>,
    steps: Mutex<VecDeque<ScriptStep>>,
}

impl RetryScriptAdapter {
    fn new(steps: impl IntoIterator<Item = ScriptStep>) -> (Self, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Self {
                calls: Arc::clone(&calls),
                steps: Mutex::new(steps.into_iter().collect()),
            },
            calls,
        )
    }
}

#[tokio::test]
async fn step_limit_counts_inferences_after_retries_and_keeps_unknown_tool_results() {
    for (limit, expected) in [(Some(0), 0), (Some(1), 2), (None, 3)] {
        let (adapter, calls) = RetryScriptAdapter::new([
            vec![Err(ModelError::retryable("transient"))],
            vec![Ok(ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::ToolCall(ToolCallContent {
                    call_id: "c1".into(),
                    name: "missing".into(),
                    arguments: json!({}),
                })],
            }))],
            text_complete("recovered"),
        ]);
        let core = Core::new(adapter).with_retry_policy(fast_policy(1));
        let mut events = core.subscribe();
        let mut request = TurnRequest::new("model", "question");
        request.max_steps = limit;
        core.take_turn(request).unwrap();
        loop {
            if let TurnEventKind::Exited(reason) = events.recv().await.unwrap().kind {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), expected);
        let history = core.history();
        if expected == 0 {
            assert!(history.is_empty());
        } else {
            assert!(matches!(&history[2], Message::ToolResult(result)
                if result.is_error && result.text_body().contains("unknown tool: missing")));
            assert_eq!(history.len(), expected + 1);
        }
    }
}

impl ModelAdapter for RetryScriptAdapter {
    fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let events = self.steps.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(futures_util::stream::iter(events))
    }
}

struct CountingTool {
    runs: Arc<AtomicUsize>,
}

impl Tool for CountingTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "ping".into(),
            description: "ping".into(),
            parameters: json!({ "type": "object" }),
        }
    }

    fn execute<'a>(
        &'a self,
        _arguments: Value,
        _context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            ToolExecution {
                output: "pong".into(),
                summary: "pong".into(),
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

fn fast_policy(max_retries: u32) -> RetryPolicy {
    RetryPolicy {
        max_retries,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(10),
        max_retry_after: Duration::from_millis(20),
        jitter_percent: 0,
    }
}

fn text_complete(text: &str) -> ScriptStep {
    vec![
        Ok(ModelEvent::TextDelta(text.into())),
        Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: text.into() })],
        })),
    ]
}

#[test]
fn default_retry_policy_uses_2_4_8_16_32_schedule_and_clamps_jitter_and_retry_after() {
    let policy = RetryPolicy::default();
    assert_eq!(policy.max_retries, DEFAULT_MAX_RETRIES);
    assert_eq!(policy.max_retries, 5);
    assert_eq!(policy.base_delay, DEFAULT_BASE_DELAY);
    assert_eq!(policy.base_delay, Duration::from_secs(2));
    assert_eq!(policy.max_delay, DEFAULT_MAX_DELAY);
    assert_eq!(policy.max_retry_after, DEFAULT_MAX_RETRY_AFTER);
    assert_eq!(policy.jitter_percent, 25);

    assert_eq!(policy.base_delay_for(1), Duration::from_secs(2));
    assert_eq!(policy.base_delay_for(2), Duration::from_secs(4));
    assert_eq!(policy.base_delay_for(3), Duration::from_secs(8));
    assert_eq!(policy.base_delay_for(4), Duration::from_secs(16));
    assert_eq!(policy.base_delay_for(5), Duration::from_secs(32));
    assert_eq!(policy.base_delay_for(6), Duration::from_secs(60));
    assert_eq!(policy.base_delay_for(99), Duration::from_secs(60));

    assert_eq!(
        apply_jitter(Duration::from_secs(2), 0, 123),
        Duration::from_secs(2)
    );
    assert_eq!(apply_jitter(Duration::ZERO, 25, 123), Duration::ZERO);
    assert_eq!(
        apply_jitter(Duration::from_secs(2), 25, 0),
        Duration::from_millis(1_500)
    );
    assert_eq!(
        apply_jitter(Duration::from_secs(2), 25, 1_000_000_000),
        Duration::from_millis(2_500)
    );
    let capped_jitter = apply_jitter(Duration::from_secs(2), 90, 0);
    assert_eq!(capped_jitter, Duration::from_secs(1));

    assert_eq!(
        policy.delay_for(1, Some(Duration::from_secs(7))),
        Duration::from_secs(7)
    );
    assert_eq!(
        policy.delay_for(1, Some(Duration::from_secs(300))),
        Duration::from_secs(60)
    );
    let fallback = policy.delay_for(1, Some(Duration::ZERO));
    assert!((Duration::from_millis(1_500)..=Duration::from_millis(2_500)).contains(&fallback));
    assert_eq!(
        mix_jitter_seed(0x1234_5678_9abc_def0, 42),
        0x7959_4816_afb9_ef99
    );
    let seeds: Vec<u64> = (0..4).map(|_| next_jitter_seed()).collect();
    assert!(seeds.iter().any(|&s| s != 0 && s != 1));
    assert!(seeds.windows(2).any(|w| w[0] != w[1]));
}

#[tokio::test]
async fn retries_transient_errors_up_to_five_times_then_recovers_or_fails() {
    let (adapter, calls) = RetryScriptAdapter::new([
        vec![Err(
            ModelError::retryable("HTTP 429").with_retry_after(Some(Duration::from_millis(2)))
        )],
        vec![
            Ok(ModelEvent::TextDelta("partial ".into())),
            Err(ModelError::retryable("model connection was interrupted")),
        ],
        vec![],
        vec![Err(ModelError::retryable("HTTP 502"))],
        vec![Err(ModelError::retryable("HTTP 503"))],
        text_complete("recovered cleanly"),
    ]);
    let core = Core::new(adapter).with_retry_policy(fast_policy(5));
    let mut events = core.subscribe();
    let turn_id = core.take_turn(TurnRequest::new("m", "hello")).unwrap();

    let mut retries = Vec::new();
    let exit = loop {
        let ev = events.recv().await.unwrap();
        if ev.turn_id != turn_id {
            continue;
        }
        match ev.kind {
            TurnEventKind::Retrying {
                attempt,
                max_attempts,
                delay,
                reason,
            } => retries.push((attempt, max_attempts, delay, reason)),
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };

    assert_eq!(exit, TurnExitReason::Completed);
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert_eq!(retries.len(), 5);
    assert_eq!(
        retries
            .iter()
            .map(|(a, m, _, _)| (*a, *m))
            .collect::<Vec<_>>(),
        vec![(1, 5), (2, 5), (3, 5), (4, 5), (5, 5)]
    );
    assert_eq!(retries[0].2, Duration::from_millis(2));
    assert_eq!(retries[1].2, Duration::from_millis(2));
    assert_eq!(retries[2].2, Duration::from_millis(4));
    assert_eq!(retries[2].3, "model stream closed unexpectedly");
    assert_eq!(retries[3].2, Duration::from_millis(8));
    assert_eq!(retries[4].2, Duration::from_millis(10));

    let history = core.history();
    assert_eq!(history.len(), 2);
    let Message::Assistant(assistant) = &history[1] else {
        panic!("expected assistant message");
    };
    assert!(matches!(
        assistant.content.as_slice(),
        [AssistantContent::Text(TextContent { text })] if text == "recovered cleanly"
    ));

    let (exhaust_adapter, exhaust_calls) = RetryScriptAdapter::new(
        (0..7).map(|idx| vec![Err(ModelError::retryable(format!("HTTP 503 #{idx}")))]),
    );
    let exhaust_core = Core::new(exhaust_adapter).with_retry_policy(fast_policy(5));
    let mut exhaust_events = exhaust_core.subscribe();
    let t2 = exhaust_core
        .take_turn(TurnRequest::new("m", "fail"))
        .unwrap();
    let mut exhaust_retries = 0;
    let exit2 = loop {
        let ev = exhaust_events.recv().await.unwrap();
        if ev.turn_id != t2 {
            continue;
        }
        match ev.kind {
            TurnEventKind::Retrying { .. } => exhaust_retries += 1,
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };
    assert_eq!(exhaust_calls.load(Ordering::SeqCst), 6);
    assert_eq!(exhaust_retries, 5);
    assert_eq!(exit2, TurnExitReason::Failed("HTTP 503 #5".into()));

    let (perm_adapter, perm_calls) =
        RetryScriptAdapter::new([vec![Err(ModelError::permanent("HTTP 400: bad input"))]]);
    let perm_core = Core::new(perm_adapter).with_retry_policy(fast_policy(5));
    let mut perm_events = perm_core.subscribe();
    let t3 = perm_core.take_turn(TurnRequest::new("m", "bad")).unwrap();
    let mut perm_retries = 0;
    let exit3 = loop {
        let ev = perm_events.recv().await.unwrap();
        if ev.turn_id != t3 {
            continue;
        }
        match ev.kind {
            TurnEventKind::Retrying { .. } => perm_retries += 1,
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };
    assert_eq!(perm_calls.load(Ordering::SeqCst), 1);
    assert_eq!(perm_retries, 0);
    assert_eq!(exit3, TurnExitReason::Failed("HTTP 400: bad input".into()));
}

#[tokio::test]
async fn cancelling_during_backoff_exits_immediately_and_tool_steps_get_fresh_retry_budgets() {
    let (cancel_adapter, cancel_calls) = RetryScriptAdapter::new([
        vec![Err(
            ModelError::retryable("HTTP 429").with_retry_after(Some(Duration::from_secs(30)))
        )],
        text_complete("should never run"),
    ]);
    let cancel_core = Core::new(cancel_adapter).with_retry_policy(RetryPolicy {
        max_retries: 5,
        base_delay: Duration::from_secs(30),
        max_delay: Duration::from_secs(60),
        max_retry_after: Duration::from_secs(60),
        jitter_percent: 0,
    });
    let mut events = cancel_core.subscribe();
    let started = Instant::now();
    let turn_id = cancel_core
        .take_turn(TurnRequest::new("m", "cancel me"))
        .unwrap();
    let exit = loop {
        let ev = super::next_event(&mut events).await;
        if ev.turn_id != turn_id {
            continue;
        }
        match ev.kind {
            TurnEventKind::Retrying { .. } => {
                assert!(cancel_core.cancel_turn(turn_id));
            }
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };
    assert_eq!(exit, TurnExitReason::Cancelled);
    assert_eq!(cancel_calls.load(Ordering::SeqCst), 1);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation during backoff should exit immediately"
    );

    let tool_runs = Arc::new(AtomicUsize::new(0));
    let (step_adapter, step_calls) = RetryScriptAdapter::new([
        vec![Err(ModelError::retryable("step 1 blip"))],
        vec![Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "c1".into(),
                name: "ping".into(),
                arguments: json!({}),
            })],
        }))],
        vec![Err(ModelError::retryable("step 2 blip"))],
        text_complete("all done"),
    ]);
    let step_core = Core::new(step_adapter)
        .with_tool(CountingTool {
            runs: Arc::clone(&tool_runs),
        })
        .with_retry_policy(fast_policy(1));
    let mut step_events = step_core.subscribe();
    let t2 = step_core.take_turn(TurnRequest::new("m", "go")).unwrap();
    let mut step_retries = Vec::new();
    let exit2 = loop {
        let ev = step_events.recv().await.unwrap();
        if ev.turn_id != t2 {
            continue;
        }
        match ev.kind {
            TurnEventKind::Retrying { attempt, .. } => step_retries.push(attempt),
            TurnEventKind::Exited(reason) => break reason,
            _ => {}
        }
    };
    assert_eq!(exit2, TurnExitReason::Completed);
    assert_eq!(tool_runs.load(Ordering::SeqCst), 1);
    assert_eq!(step_calls.load(Ordering::SeqCst), 4);
    assert_eq!(step_retries, vec![1, 1]);

    let token = tokio_util::sync::CancellationToken::new();
    assert!(sleep_with_cancel(Duration::ZERO, Some(&token)).await);
    token.cancel();
    assert!(!sleep_with_cancel(Duration::ZERO, Some(&token)).await);

    let (empty_delta_adapter, _) = RetryScriptAdapter::new([vec![
        Ok(ModelEvent::ThinkingDelta(String::new())),
        Ok(ModelEvent::TextDelta(String::new())),
        Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent { text: "ok".into() })],
        })),
    ]]);
    let empty_core = Core::new(empty_delta_adapter);
    let mut empty_events = empty_core.subscribe();
    let empty_id = empty_core
        .take_turn(TurnRequest::new("m", "check"))
        .unwrap();
    let mut saw_delta = false;
    loop {
        let ev = empty_events.recv().await.unwrap();
        if ev.turn_id != empty_id {
            continue;
        }
        match ev.kind {
            TurnEventKind::ThinkingDelta(_) | TurnEventKind::TextDelta(_) => saw_delta = true,
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert!(!saw_delta);

    struct PanicOnceAdapter(AtomicUsize);
    impl ModelAdapter for PanicOnceAdapter {
        fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("boom");
            }
            Box::pin(futures_util::stream::iter(text_complete("after panic")))
        }
    }
    let panic_core = Core::new(PanicOnceAdapter(AtomicUsize::new(0)));
    let mut panic_events = panic_core.subscribe();
    let p1 = panic_core.take_turn(TurnRequest::new("m", "p1")).unwrap();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(2), panic_events.recv())
            .await
            .unwrap()
            .unwrap();
        if ev.turn_id == p1
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert!(matches!(reason, TurnExitReason::Failed(_)));
            break;
        }
    }
    let p2 = panic_core.take_turn(TurnRequest::new("m", "p2")).unwrap();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(2), panic_events.recv())
            .await
            .unwrap()
            .unwrap();
        if ev.turn_id == p2
            && let TurnEventKind::Exited(reason) = ev.kind
        {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
}

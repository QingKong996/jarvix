use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::*;

#[derive(Default)]
pub(crate) struct GoalSession {
    goal: Mutex<Option<GoalState>>,
    messages: Arc<Vec<Message>>,
}

impl ConversationSession for GoalSession {
    fn messages(&self) -> Vec<Message> {
        self.messages.as_ref().clone()
    }

    fn message_snapshot(&self) -> Arc<Vec<Message>> {
        Arc::clone(&self.messages)
    }

    fn append(&self, _: &[Message]) {}

    fn replace(&self, _: Vec<Message>) {}

    fn goal(&self) -> Option<GoalState> {
        self.goal.lock().unwrap().clone()
    }

    fn set_goal(&self, goal: Option<GoalState>) -> Result<(), String> {
        *self.goal.lock().unwrap() = goal;
        Ok(())
    }
}

#[test]
fn context_estimates_follow_snapshot_model_options_and_goal_changes() {
    #[derive(Default)]
    struct Estimator(Mutex<usize>);

    impl ModelAdapter for Estimator {
        fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
            unreachable!()
        }

        fn token_estimate_revision(&self) -> Option<u64> {
            Some(0)
        }

        fn estimate_tokens(
            &self,
            model: &str,
            options: &ModelOptions,
            system: Option<&str>,
            messages: &[Message],
        ) -> u64 {
            *self.0.lock().unwrap() += 1;
            estimate_tokens(system, messages)
                + model.len() as u64
                + u64::from(options.supports_images)
        }
    }

    let adapter = Arc::new(Estimator::default());
    let session = Arc::new(MemorySession::default());
    let core = Core::new(Arc::clone(&adapter)).with_session(Arc::clone(&session));
    let options = ModelOptions::default();
    let estimate = || core.estimated_context_tokens("a", &options);
    let first = Message::User(UserMessage::text("abcd"));
    session.append(std::slice::from_ref(&first));
    assert_eq!(estimate(), 6);
    assert_eq!(estimate(), 6);
    assert_eq!(*adapter.0.lock().unwrap(), 1);
    session.append(std::slice::from_ref(&first));
    assert_eq!(estimate(), 11);
    let snapshot = session.message_snapshot();
    session.append(std::slice::from_ref(&first));
    assert_eq!(snapshot.len(), 2);
    assert_eq!(estimate(), 16);
    session.replace(vec![Message::User(UserMessage::text("longer")); 3]);
    assert_eq!(estimate(), 19);
    assert_eq!(core.estimated_context_tokens("ab", &options), 20);
    let vision = ModelOptions {
        supports_images: true,
        ..ModelOptions::default()
    };
    assert_eq!(core.estimated_context_tokens("ab", &vision), 21);

    let goals = Arc::new(GoalSession::default());
    core.set_session(Arc::clone(&goals)).unwrap();
    assert_eq!(estimate(), 1);
    goals
        .set_goal(Some(GoalState::active("verify".into())))
        .unwrap();
    assert_eq!(
        estimate(),
        1 + estimate_tokens(Some("Active user goal:\nverify"), &[])
    );
    goals.set_goal(None).unwrap();
    assert_eq!(estimate(), 1);
    let core = core.with_system("system");
    assert_eq!(core.estimated_context_tokens("a", &options), 7);
}

#[tokio::test]
async fn owns_the_active_turn_until_cancellation_finishes() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    let request = TurnRequest::new("test-model", "hello");

    let id = core.take_turn(request.clone()).unwrap();
    assert!(matches!(core.take_turn(request), Err(TakeTurnError::Busy)));
    assert!(!core.cancel_turn(TurnId(id.0 + 1)));
    assert!(core.cancel_turn(id));

    let started = events.try_recv().unwrap();
    assert_eq!(started.kind, TurnEventKind::Started);
    let exited = next_event(&mut events).await;
    assert_eq!(exited.turn_id, id);
    assert_eq!(
        exited.kind,
        TurnEventKind::Exited(TurnExitReason::Cancelled)
    );
    assert!(!core.cancel_turn(id));
    assert_eq!(
        core.history(),
        vec![
            Message::User(UserMessage::text("hello")),
            Message::System(SystemMessage::text(TURN_CANCELLED_NOTICE)),
        ],
    );
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionOp {
    Append(usize),
    Replace(usize),
    StepCompleted(String, usize, Option<String>),
}

struct RecordingSession {
    id: String,
    messages: Mutex<Vec<Message>>,
    ops: Mutex<Vec<SessionOp>>,
}

impl RecordingSession {
    fn new(id: &str, seed: Vec<Message>) -> Self {
        Self {
            id: id.to_owned(),
            messages: Mutex::new(seed),
            ops: Mutex::new(Vec::new()),
        }
    }

    fn ops(&self) -> Vec<SessionOp> {
        self.ops.lock().unwrap().clone()
    }
}

impl ConversationSession for RecordingSession {
    fn id(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn messages(&self) -> Vec<Message> {
        self.messages.lock().unwrap().clone()
    }

    fn append(&self, messages: &[Message]) {
        if messages.is_empty() {
            return;
        }
        self.ops
            .lock()
            .unwrap()
            .push(SessionOp::Append(messages.len()));
        self.messages.lock().unwrap().extend_from_slice(messages);
    }

    fn replace(&self, messages: Vec<Message>) {
        self.ops
            .lock()
            .unwrap()
            .push(SessionOp::Replace(messages.len()));
        *self.messages.lock().unwrap() = messages;
    }

    fn on_step_completed(
        &self,
        summary: &str,
        history_len: usize,
        snapshot: Option<&crate::StepSnapshot>,
    ) {
        self.ops.lock().unwrap().push(SessionOp::StepCompleted(
            summary.to_owned(),
            history_len,
            snapshot.map(|s| s.tree_hash.clone()),
        ));
    }
}

struct GateTool {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl Tool for GateTool {
    fn supports_parallel(&self, arguments: &Value) -> bool {
        arguments["parallel"] == true
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "gate".into(),
            description: "blocks until released".into(),
            parameters: json!({ "type": "object" }),
        }
    }

    fn execute(&self, arguments: Value, _context: ToolContext) -> BoxFuture<'_, ToolExecution> {
        Box::pin(async move {
            self.started.notify_one();
            if arguments["immediate"] != true {
                self.release.notified().await;
            }
            ToolExecution {
                summary: arguments["label"].as_str().unwrap_or("gate ok").into(),
                output: "done".into(),
                images: Vec::new(),
                is_error: false,
            }
        })
    }
}

fn parallel_turn(release: Arc<Notify>) -> Core {
    let content = ["slow", "fast", "exclusive", "last"]
        .into_iter()
        .map(|label| {
            AssistantContent::ToolCall(ToolCallContent {
                call_id: label.into(),
                name: "gate".into(),
                arguments: json!({
                    "label": label,
                    "parallel": label != "exclusive",
                    "immediate": label != "slow",
                }),
            })
        })
        .collect();
    Core::new(ScriptedAdapter {
        responses: Mutex::new(vec![
            vec![Ok(ModelEvent::Completed(AssistantMessage { content }))],
            text_reply("done"),
        ]),
        seen_cache_keys: Arc::default(),
    })
    .with_tool(GateTool {
        started: Arc::default(),
        release,
    })
}

#[tokio::test]
async fn parallel_calls_overlap_but_preserve_barriers_and_history_order() {
    let release = Arc::new(Notify::new());
    let core = parallel_turn(release.clone());
    let mut events = core.subscribe();
    core.take_turn(TurnRequest::new("test", "run")).unwrap();
    let mut sequence = Vec::new();
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event.kind {
            TurnEventKind::ToolCallStarted { call_id, .. } => sequence.push(format!("+{call_id}")),
            TurnEventKind::ToolCallFinished { call_id, .. } => {
                sequence.push(format!("-{call_id}"));
                if call_id == "fast" {
                    release.notify_one();
                }
            }
            TurnEventKind::StepCompleted { summary, .. } => {
                assert_eq!(summary, "slow; fast; exclusive; last");
            }
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(
        sequence,
        [
            "+slow",
            "+fast",
            "-fast",
            "-slow",
            "+exclusive",
            "-exclusive",
            "+last",
            "-last"
        ]
    );
    let ids = core
        .history()
        .into_iter()
        .filter_map(|message| match message {
            Message::ToolResult(result) => Some(result.call_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["slow", "fast", "exclusive", "last"]);
}

#[tokio::test]
async fn cancelling_parallel_calls_discards_partial_results_and_skips_later_calls() {
    let core = parallel_turn(Arc::default());
    let mut events = core.subscribe();
    let id = core.take_turn(TurnRequest::new("test", "run")).unwrap();
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event.kind {
            TurnEventKind::ToolCallStarted { call_id, .. } => {
                assert!(matches!(call_id.as_str(), "slow" | "fast"));
            }
            TurnEventKind::ToolCallFinished { .. } => assert!(core.cancel_turn(id)),
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Cancelled);
                break;
            }
            _ => {}
        }
    }
    assert!(matches!(
        core.history().as_slice(),
        [Message::User(_), Message::System(_)]
    ));
}

struct ScriptedAdapter {
    responses: Mutex<Vec<Vec<Result<ModelEvent, ModelError>>>>,
    seen_cache_keys: Arc<Mutex<Vec<Option<String>>>>,
}

fn text_reply(text: &str) -> Vec<Result<ModelEvent, ModelError>> {
    vec![
        Ok(ModelEvent::TextDelta(text.to_owned())),
        Ok(ModelEvent::Completed(AssistantMessage {
            content: vec![AssistantContent::Text(TextContent {
                text: text.to_owned(),
            })],
        })),
    ]
}

impl ModelAdapter for ScriptedAdapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.seen_cache_keys
            .lock()
            .unwrap()
            .push(request.options.prompt_cache_key);
        let mut queue = self.responses.lock().unwrap();
        assert!(
            !queue.is_empty(),
            "unexpected extra model call in ScriptedAdapter"
        );
        let events = queue.remove(0);
        Box::pin(futures_util::stream::iter(events))
    }
}

#[tokio::test]
async fn below_threshold_turns_only_estimate_history_without_valid_usage() {
    #[derive(Default)]
    struct Estimates(Mutex<Vec<Vec<Message>>>);

    impl ModelAdapter for Estimates {
        fn estimate_tokens(
            &self,
            _: &str,
            _: &ModelOptions,
            _: Option<&str>,
            messages: &[Message],
        ) -> u64 {
            self.0.lock().unwrap().push(messages.to_vec());
            estimate_tokens(None, messages)
        }

        fn stream(&self, _: ModelRequest) -> ModelStream<'_> {
            let mut events = text_reply("ok");
            events.insert(
                0,
                Ok(ModelEvent::Usage(TokenUsage {
                    input_tokens: 20,
                    output_tokens: 1,
                    total_tokens: 21,
                    cached_tokens: None,
                })),
            );
            Box::pin(futures_util::stream::iter(events))
        }
    }

    let estimates = Arc::new(Estimates::default());
    let session = Arc::new(RecordingSession::new("test", Vec::new()));
    let core = Core::new(Arc::clone(&estimates)).with_session(Arc::clone(&session));
    let mut events = core.subscribe();
    for prompt in ["first", "second", "third"] {
        if prompt == "third" {
            // The pending prompt brings the request back to the old baseline length.
            session.messages.lock().unwrap().truncate(3);
        }
        core.take_turn(
            TurnRequest::new("model", prompt).with_compaction(CompactionConfig {
                context_window: Some(32_000),
                max_output_tokens: None,
            }),
        )
        .unwrap();
        loop {
            if let TurnEventKind::Exited(reason) = next_event(&mut events).await.kind {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
        }
    }
    let history = core.history();
    let full = estimates.0.lock().unwrap();
    assert_eq!(full.len(), 2);
    assert_eq!(full[0], history[..1]);
    assert_eq!(full[1], history[..4]);
}

#[tokio::test]
async fn core_delegates_incremental_storage_compaction_rewind_cache_key_and_switch() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let seen_cache_keys = Arc::new(Mutex::new(Vec::new()));
    let session_a = Arc::new(RecordingSession::new("sess-a", Vec::new()));
    let session_b = Arc::new(RecordingSession::new(
        "sess-b",
        vec![Message::User(UserMessage::text("seed b"))],
    ));

    let step1_usage = TokenUsage {
        input_tokens: 100,
        output_tokens: 20,
        total_tokens: 120,
        cached_tokens: None,
    };
    let adapter = ScriptedAdapter {
        responses: Mutex::new(vec![
            vec![
                Ok(ModelEvent::Usage(step1_usage)),
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::ToolCall(ToolCallContent {
                        call_id: "c1".into(),
                        name: "gate".into(),
                        arguments: json!({}),
                    })],
                })),
            ],
            text_reply("after steer"),
            text_reply("concise summary"),
            text_reply("session b reply"),
            text_reply("explicit key reply"),
        ]),
        seen_cache_keys: Arc::clone(&seen_cache_keys),
    };

    let core = Core::new(adapter)
        .with_retry_policy(RetryPolicy {
            max_retries: 0,
            ..RetryPolicy::default()
        })
        .with_tool(GateTool {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        })
        .with_step_hook(|| {
            Some(crate::StepSnapshot {
                tree_hash: "tree-1".into(),
                project_id: String::from("test").try_into().unwrap(),
                roots: Default::default(),
            })
        })
        .with_session(Arc::clone(&session_a));

    core.inject_system("workspace rule").unwrap();
    assert_eq!(session_a.ops(), vec![SessionOp::Append(1)]);

    let mut events = core.subscribe();
    let turn_id = core
        .take_turn(
            TurnRequest::new("test-model", "run gate").with_compaction(CompactionConfig {
                context_window: Some(32_000),
                max_output_tokens: Some(4_000),
            }),
        )
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
        .await
        .expect("gate tool should start");

    assert_eq!(
        core.set_session(Arc::clone(&session_b)),
        Err(ReplaceHistoryError::Busy)
    );
    assert_eq!(
        core.rewind_history(vec![], None),
        Err(ReplaceHistoryError::Busy)
    );

    core.steer_turn(turn_id, UserMessage::text("extra direction"))
        .unwrap();
    release.notify_one();

    loop {
        let event = events.recv().await.unwrap();
        if let TurnEventKind::Exited(reason) = event.kind {
            assert_eq!(reason, TurnExitReason::Completed);
            break;
        }
    }
    assert_eq!(core.history().len(), 6);
    assert_eq!(core.last_usage(), Some(step1_usage));
    assert!(core.estimated_context_tokens("test-model", &ModelOptions::default()) > 120);
    assert_eq!(
        session_a.ops(),
        vec![
            SessionOp::Append(1),
            SessionOp::Append(3),
            SessionOp::StepCompleted("gate ok".into(), 4, Some("tree-1".into())),
            SessionOp::Append(1),
            SessionOp::Append(1),
        ]
    );

    let outcome = core
        .compact(CompactRequest::new("test-model"))
        .await
        .unwrap();
    assert_eq!(outcome.kind, CompactionKind::Summary);
    assert_eq!(core.last_usage(), None);
    assert!(matches!(
        session_a.ops().last(),
        Some(SessionOp::Replace(len)) if *len > 0
    ));

    let rewound = core
        .rewind_history(
            vec![Message::User(UserMessage::text("kept"))],
            Some("rewound notice".into()),
        )
        .unwrap();
    assert_eq!(rewound.len(), 2);
    assert_eq!(core.history(), rewound);
    assert_eq!(session_a.ops().last(), Some(&SessionOp::Replace(2)));

    let ops_a_before_switch = session_a.ops().len();
    core.set_session(Arc::clone(&session_b)).unwrap();
    assert_eq!(core.history().len(), 1);
    assert_eq!(core.last_usage(), None);
    assert_eq!(session_a.ops().len(), ops_a_before_switch);
    assert!(session_b.ops().is_empty());

    let turn_b = core
        .take_turn(TurnRequest::new("test-model", "hello b"))
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == turn_b && matches!(event.kind, TurnEventKind::Exited(_)) {
            break;
        }
    }
    assert_eq!(session_a.ops().len(), ops_a_before_switch);
    assert_eq!(session_b.ops(), vec![SessionOp::Append(2)]);

    let turn_override = core
        .take_turn(
            TurnRequest::new("test-model", "custom key").with_options(ModelOptions {
                prompt_cache_key: Some("explicit-key".into()),
                ..ModelOptions::default()
            }),
        )
        .unwrap();
    loop {
        let event = events.recv().await.unwrap();
        if event.turn_id == turn_override && matches!(event.kind, TurnEventKind::Exited(_)) {
            break;
        }
    }

    assert_eq!(
        *seen_cache_keys.lock().unwrap(),
        vec![
            Some("sess-a".into()),
            Some("sess-a".into()),
            None,
            Some("sess-b".into()),
            Some("explicit-key".into()),
        ]
    );
}

#[test]
fn thresholds_apply_output_reserve_and_caps_across_window_scales() {
    assert_eq!(CompactionConfig::default().thresholds(), None);
    assert_eq!(
        CompactionConfig {
            context_window: Some(0),
            max_output_tokens: Some(1_024),
        }
        .thresholds(),
        None
    );

    let clamped_reserve = CompactionConfig {
        context_window: Some(32_000),
        max_output_tokens: Some(40_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(clamped_reserve.usable, 24_000);

    let small = CompactionConfig {
        context_window: Some(32_000),
        max_output_tokens: Some(8_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(small.usable, 24_000);
    assert_eq!(small.prune_at, 16_000);
    assert_eq!(small.summary_at, 20_000);
    assert_eq!(small.tail_budget, 4_800);

    assert!(is_compaction_summary(&format_compaction_summary("note")));
    assert!(!is_compaction_summary("<compaction_summary>\nunclosed"));
    assert_eq!(estimate_text_tokens("abcd"), 1);
    assert_eq!(estimate_text_tokens("你好世界测试"), 4);
    assert_eq!(estimate_tokens(Some("abcd"), &[]), 5);
    assert_eq!(
        estimate_message_tokens(&Message::Assistant(AssistantMessage {
            content: vec![AssistantContent::ToolCall(ToolCallContent {
                call_id: "c".into(),
                name: "abcd".into(),
                arguments: json!({"a": 1}),
            })],
        })),
        1 + estimate_text_tokens(&json!({"a": 1}).to_string()) + 8 + 4
    );

    let mid = CompactionConfig {
        context_window: Some(128_000),
        max_output_tokens: Some(16_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(mid.usable, 112_000);
    assert_eq!(mid.prune_at, 78_400);
    assert_eq!(mid.summary_at, 95_200);
    assert_eq!(mid.tail_budget, 20_000);

    let million = CompactionConfig {
        context_window: Some(1_000_000),
        max_output_tokens: Some(64_000),
    }
    .thresholds()
    .unwrap();
    assert_eq!(million.usable, 967_232);
    assert_eq!(million.prune_at, 839_232);
    assert_eq!(million.summary_at, 903_232);
    assert_eq!(million.tail_budget, 20_000);
    assert_eq!(
        ConversationSession::id(&crate::session::MemorySession::default()),
        None
    );
}

#[tokio::test]
async fn manual_compact_appends_system_messages_injected_during_compaction() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    struct GatedSummaryAdapter {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }
    impl ModelAdapter for GatedSummaryAdapter {
        fn stream(&self, _request: ModelRequest) -> ModelStream<'_> {
            let started = Arc::clone(&self.started);
            let release = Arc::clone(&self.release);
            Box::pin(futures_util::stream::once(async move {
                started.notify_one();
                release.notified().await;
                Ok(ModelEvent::Completed(AssistantMessage {
                    content: vec![AssistantContent::Text(TextContent {
                        text: "summary text".into(),
                    })],
                }))
            }))
        }
    }
    let core = Arc::new(
        Core::new(GatedSummaryAdapter {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        })
        .with_history(vec![
            Message::User(UserMessage::text("turn 1")),
            Message::Assistant(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent {
                    text: "reply 1".into(),
                })],
            }),
        ]),
    );
    let compact_core = Arc::clone(&core);
    let handle = tokio::spawn(async move { compact_core.compact(CompactRequest::new("m")).await });
    tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
        .await
        .expect("summary stream should start");
    core.inject_system("queued during compact").unwrap();
    release.notify_one();
    handle.await.unwrap().unwrap();
    assert!(matches!(
        core.history().last(),
        Some(Message::System(sys)) if sys.text == "queued during compact"
    ));
}

#[test]
fn message_counts_follow_replacements_for_default_and_in_memory_sessions() {
    let memory = crate::session::MemorySession::default();
    let recording = RecordingSession::new("test", vec![]);
    for session in [&memory as &dyn ConversationSession, &recording] {
        session.append(&[
            Message::User(UserMessage::text("one")),
            Message::User(UserMessage::text("two")),
        ]);
        assert_eq!(session.message_count(), 2);
        session.replace(vec![]);
        assert_eq!(session.message_count(), 0);
    }
}

#[test]
fn shared_adapter_delegates_both_token_estimates() {
    let adapter = Arc::new(InterruptedAdapter);
    let message = Message::User(UserMessage::text("some text"));
    let options = ModelOptions::default();
    let single = adapter
        .as_ref()
        .estimate_message_tokens("model", &options, &message);
    assert!(single > 1);
    assert_eq!(
        adapter.estimate_message_tokens("model", &options, &message),
        single
    );
    assert_eq!(
        adapter.estimate_tokens("model", &options, None, &[message.clone(), message]),
        2 * single
    );
}

#[tokio::test]
async fn observer_and_subscriber_receive_the_same_cancelled_turn_and_release_ownership() {
    let core = Core::new(InterruptedAdapter);
    let mut events = core.subscribe();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let sink = observed.clone();
    let request = TurnRequest::new("model", "question");
    let id = core
        .take_turn_observed(request.clone(), move |event| {
            sink.lock().unwrap().push(event.kind)
        })
        .unwrap();
    assert_eq!(id.to_string(), "1");
    assert!(core.cancel_active_turn());
    let mut received = Vec::new();
    for _ in 0..2 {
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(event.turn_id, id);
        received.push(event.kind);
    }
    assert_eq!(
        received,
        [
            TurnEventKind::Started,
            TurnEventKind::Exited(TurnExitReason::Cancelled)
        ]
    );
    assert_eq!(*observed.lock().unwrap(), received);
    assert!(!core.cancel_active_turn());
    assert_ne!(core.take_turn(request).unwrap(), id);
}

#[test]
fn truncation_gives_the_odd_byte_to_the_tail_and_respects_utf8() {
    assert_eq!(
        crate::truncate_middle_out("123456789", 5),
        "12\n... [4 bytes truncated] ...\n789"
    );
    assert_eq!(
        crate::truncate_middle_out("a中间b", 4),
        "a\n... [6 bytes truncated] ...\nb"
    );
}

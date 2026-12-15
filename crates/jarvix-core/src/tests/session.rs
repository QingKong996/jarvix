use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SessionOp {
    Append(usize),
    Rewind(usize),
    RecordUsage(TokenUsage, usize),
    CompactForStep(bool, usize),
    CompactManual(Option<String>),
    StepCompleted(String, usize, Option<String>),
}

struct RecordingSession {
    id: String,
    messages: Mutex<Vec<Message>>,
    usage: Mutex<Option<(TokenUsage, usize)>>,
    ops: Mutex<Vec<SessionOp>>,
    emit_step_compaction: Mutex<Option<CompactionOutcome>>,
}

impl RecordingSession {
    fn new(id: &str, seed: Vec<Message>) -> Self {
        Self {
            id: id.to_owned(),
            messages: Mutex::new(seed),
            usage: Mutex::new(None),
            ops: Mutex::new(Vec::new()),
            emit_step_compaction: Mutex::new(None),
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
        *self.messages.lock().unwrap() = messages;
        *self.usage.lock().unwrap() = None;
    }

    fn rewind(&self, messages: Vec<Message>) {
        self.ops
            .lock()
            .unwrap()
            .push(SessionOp::Rewind(messages.len()));
        *self.messages.lock().unwrap() = messages;
        *self.usage.lock().unwrap() = None;
    }

    fn record_usage(&self, usage: TokenUsage, unmeasured_tail: usize) {
        self.ops
            .lock()
            .unwrap()
            .push(SessionOp::RecordUsage(usage, unmeasured_tail));
        let len = self.messages.lock().unwrap().len();
        *self.usage.lock().unwrap() = Some((usage, len.saturating_sub(unmeasured_tail)));
    }

    fn last_usage(&self) -> Option<TokenUsage> {
        self.usage.lock().unwrap().map(|(u, _)| u)
    }

    fn estimated_tokens(
        &self,
        adapter: &dyn ModelAdapter,
        model: &str,
        options: &ModelOptions,
        system: Option<&str>,
    ) -> u64 {
        let msgs = self.messages.lock().unwrap();
        if let Some((usage, covered)) = *self.usage.lock().unwrap() {
            let extra: u64 = msgs
                .get(covered..)
                .unwrap_or(&[])
                .iter()
                .map(|m| adapter.estimate_message_tokens(model, options, m))
                .sum();
            usage.input_tokens + usage.output_tokens + extra
        } else {
            adapter.estimate_tokens(model, options, system, &msgs)
        }
    }

    fn compact_for_step<'a>(
        &'a self,
        ctx: StepCompactionContext<'a>,
    ) -> BoxFuture<'a, StepCompactionExit> {
        self.ops.lock().unwrap().push(SessionOp::CompactForStep(
            ctx.user_committed,
            ctx.pending_messages.len(),
        ));
        let outcome = self.emit_step_compaction.lock().unwrap().take();
        Box::pin(async move { StepCompactionExit::Done(outcome.into_iter().collect()) })
    }

    fn compact_manual<'a>(
        &'a self,
        ctx: ManualCompactionContext<'a>,
    ) -> BoxFuture<'a, Result<CompactionOutcome, CompactError>> {
        self.ops.lock().unwrap().push(SessionOp::CompactManual(
            ctx.request.options.prompt_cache_key,
        ));
        let mut msgs = self.messages.lock().unwrap();
        *msgs = vec![Message::System(SystemMessage::text(
            format_compaction_summary("delegated summary"),
        ))];
        *self.usage.lock().unwrap() = None;
        Box::pin(async {
            Ok(CompactionOutcome {
                kind: CompactionKind::Summary,
                before_tokens: 500,
                after_tokens: 50,
            })
        })
    }

    fn on_step_completed(&self, summary: &str, history_len: usize, snapshot: Option<&str>) {
        self.ops.lock().unwrap().push(SessionOp::StepCompleted(
            summary.to_owned(),
            history_len,
            snapshot.map(str::to_owned),
        ));
    }
}

struct GateTool {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

impl Tool for GateTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: "gate".into(),
            description: "blocks until released".into(),
            parameters: json!({ "type": "object" }),
        }
    }

    fn execute(&self, _arguments: Value, _context: ToolContext) -> BoxFuture<'_, ToolExecution> {
        Box::pin(async {
            self.started.notify_one();
            self.release.notified().await;
            ToolExecution {
                summary: "gate ok".into(),
                output: "done".into(),
                images: Vec::new(),
                is_error: false,
            }
        })
    }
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
        let events = if queue.is_empty() {
            text_reply("fallback")
        } else {
            queue.remove(0)
        };
        Box::pin(futures_util::stream::iter(events))
    }
}

#[tokio::test]
async fn core_delegates_incremental_injection_usage_cache_key_compaction_rewind_and_switch() {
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
            text_reply("session b reply"),
            text_reply("explicit key reply"),
        ]),
        seen_cache_keys: Arc::clone(&seen_cache_keys),
    };

    *session_a.emit_step_compaction.lock().unwrap() = Some(CompactionOutcome {
        kind: CompactionKind::Prune,
        before_tokens: 1_000,
        after_tokens: 400,
    });

    let core = Core::new(adapter)
        .with_retry_policy(RetryPolicy {
            max_retries: 0,
            ..RetryPolicy::default()
        })
        .with_tool(GateTool {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        })
        .with_step_hook(|| Some("tree-1".into()))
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
    started.notified().await;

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

    let mut saw_compacted = false;
    loop {
        let event = events.recv().await.unwrap();
        match event.kind {
            TurnEventKind::Compacted(outcome) => {
                assert_eq!(outcome.kind, CompactionKind::Prune);
                saw_compacted = true;
            }
            TurnEventKind::Exited(reason) => {
                assert_eq!(reason, TurnExitReason::Completed);
                break;
            }
            _ => {}
        }
    }
    assert!(saw_compacted);
    assert_eq!(core.history().len(), 6);
    assert_eq!(core.last_usage(), Some(step1_usage));
    assert!(core.estimated_context_tokens("test-model", &ModelOptions::default()) > 120);
    assert_eq!(
        session_a.ops(),
        vec![
            SessionOp::Append(1),
            SessionOp::CompactForStep(false, 1),
            SessionOp::Append(3),
            SessionOp::RecordUsage(step1_usage, 1),
            SessionOp::StepCompleted("gate ok".into(), 4, Some("tree-1".into())),
            SessionOp::Append(1),
            SessionOp::CompactForStep(true, 0),
            SessionOp::Append(1),
        ]
    );

    let outcome = core
        .compact(CompactRequest::new("test-model"))
        .await
        .unwrap();
    assert_eq!(outcome.kind, CompactionKind::Summary);
    assert_eq!(core.last_usage(), None);
    assert_eq!(
        session_a.ops().last(),
        Some(&SessionOp::CompactManual(Some("sess-a".into())))
    );

    let rewound = core
        .rewind_history(
            vec![Message::User(UserMessage::text("kept"))],
            Some("rewound notice".into()),
        )
        .unwrap();
    assert_eq!(rewound.len(), 2);
    assert_eq!(core.history(), rewound);
    assert_eq!(session_a.ops().last(), Some(&SessionOp::Rewind(2)));

    let ops_a_before_switch = session_a.ops().len();
    core.set_session(Arc::clone(&session_b)).unwrap();
    assert_eq!(core.history().len(), 1);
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
}

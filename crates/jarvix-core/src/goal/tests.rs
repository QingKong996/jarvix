use std::{collections::VecDeque, sync::Mutex, time::Duration};

use tokio::sync::{mpsc, oneshot};

use super::*;
use crate::tests::GoalSession;
use crate::{
    AssistantMessage, ConversationSession, ModelError, ModelEvent, ModelRequest, ModelStream,
    TextContent, ToolResultMessage, UserMessage,
};

#[test]
fn goal_instructions_and_wakeups_only_apply_to_active_goals() {
    let active = GoalState::active("build".into());
    assert_eq!(
        anchored_system(Some("system"), Some(active.clone())).as_deref(),
        Some("system\n\nActive user goal:\nbuild")
    );
    let paused = active.paused("blocked".into());
    assert_eq!(paused.status, GoalStatus::Paused);
    assert_eq!(paused.reason.as_deref(), Some("blocked"));
    assert_eq!(
        anchored_system(Some("system"), Some(paused)).as_deref(),
        Some("system")
    );
    let label = crate::subagent::summarize_main_wakeup_notice;
    assert_eq!(label(&goal_prompt(None)).as_deref(), Some("· Goal started"));
    assert_eq!(
        label(&goal_prompt(Some("try again"))).as_deref(),
        Some("· Continuing goal")
    );
    assert_eq!(label("<goal_continuation>\nunfinished"), None);
    assert_eq!(bounded("甲乙丙丁戊己".into(), 4), "甲…戊己");
    let summary = crate::format_compaction_summary("previous work");
    let messages = [summary.clone(), "instructions".into()]
        .map(|text| Message::System(crate::SystemMessage::text(text)));
    assert_eq!(transcript(&messages), format!("Summary: {summary}"));
}

#[test]
fn transcript_keeps_twelve_turns_in_order_and_bounds_unicode_and_tool_evidence() {
    let mut messages: Vec<_> = (0..14)
        .map(|n| Message::User(UserMessage::text(format!("request-{n}."))))
        .collect();
    let history = transcript(&messages);
    assert_eq!(history.lines().count(), 12);
    assert!(history.starts_with("User: request-2."));
    assert!(history.ends_with("request-13."));
    for n in 0..10 {
        messages.push(Message::ToolResult(ToolResultMessage::text(
            n.to_string(),
            "check",
            format!("start-{n} {} result-{n}", "例".repeat(28_000)),
            n == 9,
        )));
    }
    let history = transcript(&messages);
    assert!(history.chars().count() <= 24_000);
    assert!(history.contains("Tool check (error): start-9"));
    assert!(history.contains('…'));
    assert!(history.ends_with("result-9"));
    assert!(!history.contains("result-0"));
}

#[test]
fn verdict_transitions_continue_twice_then_pause_and_fail_closed() {
    let goal = GoalState::active("build".into());
    let mut rejects = 0;
    let verdict = Ok(GoalVerdict {
        met: false,
        reason: "missing tests".into(),
    });
    for _ in 0..2 {
        let (next, decision) = decide(goal.clone(), &mut rejects, &verdict);
        assert_eq!(next.as_ref(), Some(&goal));
        assert!(
            matches!(decision, GoalDecision::Continue(prompt) if prompt.contains("missing tests"))
        );
    }
    let paused = goal.clone().paused("missing tests".into());
    assert_eq!(
        decide(goal.clone(), &mut rejects, &verdict),
        (Some(paused), GoalDecision::Idle)
    );
    let met = Ok(GoalVerdict {
        met: true,
        reason: "tests passed".into(),
    });
    assert_eq!(
        decide(goal.clone(), &mut rejects, &met),
        (None, GoalDecision::Idle)
    );
    let error = Err("failed".to_owned());
    assert_eq!(
        decide(goal.clone(), &mut rejects, &error),
        (Some(goal.paused("failed".into())), GoalDecision::Idle)
    );
}

#[test]
fn strict_verdict() {
    for met in [true, false] {
        let json = serde_json::json!({"met":met,"reason":"evidence"});
        for text in [
            json.to_string(),
            format!("  ```json\r\n{json}\r\n```\n"),
            format!("```\n{json}\n```"),
        ] {
            let verdict = parse_verdict(&text).unwrap();
            assert_eq!(verdict.met, met);
            assert_eq!(verdict.reason, "evidence");
        }
    }
    for invalid in [
        "",
        "yes",
        r#"```json {"met":true,"reason":"ok"}"#,
        r#"```json {"met":true,"reason":"ok"} ``` extra"#,
        r#"```json {"met":false,"reason":""} ```"#,
        r#"``` {"met":true,"reason":"ok","extra":1} ```"#,
        r#"[true,"reason"]"#,
        r#"{"met":"true","reason":"ok"}"#,
        r#"{"met":true}"#,
        r#"{"met":false,"reason":" "}"#,
        r#"{"met":true,"reason":"ok","blocked":false}"#,
        r#"{"met":true,"reason":"ok"} trailing"#,
    ] {
        assert!(parse_verdict(invalid).is_err());
    }
}

const YES: &str = r#"{"met":true,"reason":"verified"}"#;

struct Adapter {
    replies: Mutex<VecDeque<Result<&'static str, ModelError>>>,
    requests: mpsc::UnboundedSender<ModelRequest>,
}

impl ModelAdapter for Adapter {
    fn stream(&self, request: ModelRequest) -> ModelStream<'_> {
        self.requests.send(request).unwrap();
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("extra request");
        let event = reply.map(|text| {
            ModelEvent::Completed(AssistantMessage {
                content: vec![AssistantContent::Text(TextContent { text: text.into() })],
            })
        });
        Box::pin(futures_util::stream::iter([event]))
    }
}

fn scripted(
    replies: impl IntoIterator<Item = Result<&'static str, ModelError>>,
) -> (Core, mpsc::UnboundedReceiver<ModelRequest>) {
    let (requests, rx) = mpsc::unbounded_channel();
    let core = Core::new(Adapter {
        replies: Mutex::new(replies.into_iter().collect()),
        requests,
    });
    (core, rx)
}

async fn review(core: &Core) -> Result<GoalVerdict, String> {
    let options = ModelOptions {
        supports_images: true,
        prompt_cache_key: Some("main".into()),
        ..Default::default()
    };
    GoalReviewer::new(core)
        .review("main".into(), options, "build", &[])
        .await
}

#[tokio::test]
async fn format_retries_use_the_same_isolated_schema_and_can_recover() {
    let (core, mut calls) = scripted([Ok(""), Ok("not JSON"), Ok(YES)]);
    assert!(review(&core).await.unwrap().met);
    assert_eq!(calls.len(), 3);
    let first = calls.try_recv().unwrap();
    assert!(first.tools.is_empty());
    assert!(!first.options.supports_images);
    assert_eq!(first.options.prompt_cache_key, None);
    assert_eq!(first.messages.len(), 1);
    let format = first.options.response_format.as_ref().unwrap();
    assert_eq!(format.name, "goal_verdict");
    assert_eq!(
        format.schema,
        serde_json::json!({
            "type": "object",
            "properties": {"met": {"type":"boolean"}, "reason": {"type":"string"}},
            "required": ["met", "reason"],
            "additionalProperties": false
        })
    );
    while let Ok(call) = calls.try_recv() {
        assert_eq!(call.options, first.options);
        assert_eq!(call.messages, first.messages);
        assert!(call.tools.is_empty());
    }
}

#[tokio::test]
async fn exhausted_format_retries_pause_without_counting_a_rejection() {
    for text in ["", " ", "invalid", r#"{"met":true}"#] {
        let (core, calls) = scripted([Ok(text), Ok(text), Ok(text), Ok(YES)]);
        let result = review(&core).await;
        assert_eq!(calls.len(), 3);
        let mut rejects = 1;
        let goal = GoalState::active("build".into());
        let (next, decision) = decide(goal.clone(), &mut rejects, &result);
        assert_eq!(decision, GoalDecision::Idle);
        assert_eq!(next, Some(goal.paused(result.unwrap_err())));
        assert_eq!(rejects, 1);
    }
}

#[tokio::test]
async fn transport_errors_obey_the_parent_retry_budget_only() {
    for max_retries in [0, 1, 2] {
        let (core, calls) = scripted([
            Err(ModelError::retryable("429")),
            Err(ModelError::retryable("503")),
            Ok(YES),
        ]);
        let core = core.with_retry_policy(RetryPolicy {
            max_retries,
            base_delay: Duration::ZERO,
            ..Default::default()
        });
        let result = review(&core).await;
        assert_eq!(result.is_ok(), max_retries == 2);
        assert_eq!(calls.len(), max_retries as usize + 1);
    }
    let (core, calls) = scripted([Err(ModelError::permanent("unauthorized")), Ok(YES)]);
    assert!(review(&core).await.is_err());
    assert_eq!(calls.len(), 1);
}

#[tokio::test]
async fn only_completed_active_turns_are_reviewed_and_the_verdict_commits_once() {
    let (core, _calls) = scripted([
        Err(ModelError::permanent("failed")),
        Ok("done"),
        Ok("done"),
        Ok(YES),
    ]);
    let session = Arc::new(GoalSession::default());
    let core = core.with_session(session.clone());
    let mut events = core.subscribe();
    let active = GoalState::active("build".into());
    for (goal, ready) in [
        (active.clone(), false),
        (active.clone().paused("pause".into()), false),
        (active, true),
    ] {
        core.set_goal(Some(goal.clone())).unwrap();
        assert_eq!(session.goal(), Some(goal));
        core.take_turn(TurnRequest::new("main", "work")).unwrap();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
                .await
                .unwrap()
                .unwrap();
            if matches!(event.kind, crate::TurnEventKind::Exited(_)) {
                break;
            }
        }
        assert_eq!(core.state.lock().unwrap().goal.completed.is_some(), ready);
    }
    let (sender, receiver) = oneshot::channel();
    assert!(
        core.review_goal(None, "main".into(), Default::default(), move |review| {
            let _ = sender.send(review);
        })
    );
    assert_eq!(core.reviewing_turn(), Some(TurnId(3)));
    assert!(
        core.review_goal(None, "main".into(), Default::default(), |_| panic!(
            "duplicate review"
        ))
    );
    let review = tokio::time::timeout(Duration::from_secs(2), receiver)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        core.finish_goal_review(None, &review),
        Ok(GoalDecision::Idle)
    );
    assert_eq!(session.goal(), None);
    assert_eq!(
        core.finish_goal_review(None, &review),
        Ok(GoalDecision::Stale)
    );
}

#[test]
fn replacing_a_goal_cancels_its_review_and_keeps_other_wakeups() {
    let (core, _) = scripted([]);
    let core = core.with_session(Arc::new(GoalSession::default()));
    let token = CancellationToken::new();
    let other = UserMessage::text("agent message");
    {
        let mut state = core.state.lock().unwrap();
        state.pending_wakeups = vec![UserMessage::text(goal_prompt(None)), other.clone()];
        state.goal.completed = Some(token.clone());
        state.goal.reviewing = true;
    }
    core.set_goal(Some(GoalState::active("new".into())))
        .unwrap();
    assert!(token.is_cancelled());
    assert_eq!(core.state.lock().unwrap().pending_wakeups, [other]);
    let stale = GoalReview {
        token: CancellationToken::new(),
        verdict: Err("old".into()),
    };
    assert_eq!(
        core.finish_goal_review(None, &stale),
        Ok(GoalDecision::Stale)
    );
}

#[tokio::test]
async fn cancellation_during_retry_backoff_discards_the_review() {
    let (core, mut calls) = scripted([
        Ok("invalid"),
        Err(ModelError::retryable("network")),
        Ok(YES),
    ]);
    let core = core
        .with_session(Arc::new(GoalSession::default()))
        .with_retry_policy(RetryPolicy {
            base_delay: Duration::from_secs(60),
            ..Default::default()
        });
    core.set_goal(Some(GoalState::active("build".into())))
        .unwrap();
    core.state.lock().unwrap().goal.completed = Some(CancellationToken::new());
    let (done, result) = oneshot::channel();
    assert!(core.review_goal(
        None,
        "main".into(),
        ModelOptions::default(),
        move |review| {
            let _ = done.send(review);
        }
    ));
    tokio::time::timeout(Duration::from_secs(5), async {
        calls.recv().await.unwrap();
        calls.recv().await.unwrap();
        assert!(core.cancel_active_turn());
        assert!(result.await.is_err());
        assert_eq!(core.reviewing_turn(), None);
        drop(core);
        assert!(calls.recv().await.is_none());
    })
    .await
    .unwrap();
}

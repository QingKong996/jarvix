use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::{
    model::{AssistantMessage, ModelAdapter, ModelError, ModelEvent, ModelRequest, TokenUsage},
    turn::{TurnEventKind, TurnExitReason},
};

pub const DEFAULT_MAX_RETRIES: u32 = 5;
pub const DEFAULT_BASE_DELAY: Duration = Duration::from_secs(2);
pub const DEFAULT_MAX_DELAY: Duration = Duration::from_secs(60);
pub const DEFAULT_MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
const DEFAULT_JITTER_PERCENT: u8 = 25;
const MAX_JITTER_PERCENT: u8 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub max_retry_after: Duration,
    pub jitter_percent: u8,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: DEFAULT_MAX_RETRIES,
            base_delay: DEFAULT_BASE_DELAY,
            max_delay: DEFAULT_MAX_DELAY,
            max_retry_after: DEFAULT_MAX_RETRY_AFTER,
            jitter_percent: DEFAULT_JITTER_PERCENT,
        }
    }
}

impl RetryPolicy {
    pub fn base_delay_for(&self, attempt: u32) -> Duration {
        let shift = attempt.saturating_sub(1).min(30);
        let factor = 1_u32 << shift;
        self.base_delay.saturating_mul(factor).min(self.max_delay)
    }

    pub fn delay_for(&self, attempt: u32, retry_after: Option<Duration>) -> Duration {
        if let Some(server_delay) = retry_after
            && !server_delay.is_zero()
        {
            return server_delay.min(self.max_retry_after);
        }
        let base = self.base_delay_for(attempt);
        apply_jitter(base, self.jitter_percent, next_jitter_seed())
    }
}

pub(crate) fn apply_jitter(base: Duration, jitter_percent: u8, seed: u64) -> Duration {
    if jitter_percent == 0 || base.is_zero() {
        return base;
    }
    let base_nanos = base.as_nanos();
    let pct = u128::from(jitter_percent.min(MAX_JITTER_PERCENT));
    let span = base_nanos.saturating_mul(pct) / 100;
    if span == 0 {
        return base;
    }
    let width = span.saturating_mul(2).saturating_add(1);
    let offset = u128::from(seed) % width;
    let jittered = base_nanos.saturating_sub(span).saturating_add(offset);
    Duration::from_nanos(jittered.min(u128::from(u64::MAX)) as u64)
}

fn next_jitter_seed() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let mut x = nanos ^ count.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

pub(crate) async fn sleep_with_cancel(delay: Duration, cancel: Option<&CancellationToken>) -> bool {
    if delay.is_zero() {
        return cancel.is_none_or(|token| !token.is_cancelled());
    }
    match cancel {
        Some(token) => tokio::select! {
            biased;
            _ = token.cancelled() => false,
            _ = tokio::time::sleep(delay) => true,
        },
        None => {
            tokio::time::sleep(delay).await;
            true
        }
    }
}

enum StepStreamOutcome {
    Completed(AssistantMessage, Option<TokenUsage>),
    Cancelled(Option<TokenUsage>),
    Failed(ModelError, Option<TokenUsage>),
}

pub(crate) async fn stream_step_with_retry(
    adapter: &dyn ModelAdapter,
    request: ModelRequest,
    retry_policy: RetryPolicy,
    cancellation: &CancellationToken,
    emit: impl Fn(TurnEventKind),
) -> (TurnExitReason, Option<AssistantMessage>, Option<TokenUsage>) {
    let mut attempt = 0_u32;
    loop {
        let outcome = tokio::select! {
            biased;
            _ = cancellation.cancelled() => StepStreamOutcome::Cancelled(None),
            outcome = consume_model_stream(adapter, request.clone(), cancellation, &emit) => outcome,
        };
        match outcome {
            StepStreamOutcome::Completed(assistant, usage) => {
                return (TurnExitReason::Completed, Some(assistant), usage);
            }
            StepStreamOutcome::Cancelled(usage) => {
                return (TurnExitReason::Cancelled, None, usage);
            }
            StepStreamOutcome::Failed(error, usage) => {
                if !error.retryable || attempt >= retry_policy.max_retries {
                    return (TurnExitReason::Failed(error.message), None, usage);
                }
                attempt += 1;
                let delay = retry_policy.delay_for(attempt, error.retry_after);
                emit(TurnEventKind::Retrying {
                    attempt,
                    max_attempts: retry_policy.max_retries,
                    delay,
                    reason: error.message,
                });
                if !sleep_with_cancel(delay, Some(cancellation)).await {
                    return (TurnExitReason::Cancelled, None, usage);
                }
            }
        }
    }
}

async fn consume_model_stream(
    adapter: &dyn ModelAdapter,
    request: ModelRequest,
    cancellation: &CancellationToken,
    emit: &impl Fn(TurnEventKind),
) -> StepStreamOutcome {
    let mut events = adapter.stream(request);
    let mut usage = None;
    while let Some(event) = events.next().await {
        if cancellation.is_cancelled() {
            return StepStreamOutcome::Cancelled(usage);
        }
        match event {
            Ok(ModelEvent::ThinkingDelta(delta)) if !delta.is_empty() => {
                emit(TurnEventKind::ThinkingDelta(delta));
            }
            Ok(ModelEvent::TextDelta(delta)) if !delta.is_empty() => {
                emit(TurnEventKind::TextDelta(delta));
            }
            Ok(ModelEvent::ThinkingDelta(_) | ModelEvent::TextDelta(_)) => {}
            Ok(ModelEvent::Usage(reported)) => {
                usage = Some(reported);
                emit(TurnEventKind::Usage(reported));
            }
            Ok(ModelEvent::Completed(message)) => {
                return StepStreamOutcome::Completed(message, usage);
            }
            Err(error) => return StepStreamOutcome::Failed(error, usage),
        }
    }

    StepStreamOutcome::Failed(
        ModelError::retryable("model stream closed unexpectedly"),
        usage,
    )
}

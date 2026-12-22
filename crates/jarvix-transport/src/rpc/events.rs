use super::types::*;
use crate::{CompactionKind, CompactionOutcome, Event, TurnEventKind, TurnExitReason};
use serde_json::{Value, json};

macro_rules! notifications {
    ($($variant:ident($ty:ty) => $name:literal),* $(,)?) => {
        pub(super) enum Notice {
            $($variant($ty)),*
        }
        impl Notice {
            pub fn frame(self, seq: u64) -> Value {
                let (method, data) = match self {
                    $(Self::$variant(data) => ($name, json!(data))),*
                };
                json!({"jsonrpc":"2.0","method":method,"params":{"seq":seq.to_string(),"data":data}})
            }
        }
        #[cfg(feature="codegen")]
        pub(super) fn events(cfg: &ts_rs::Config, schemas: &mut schemars::SchemaGenerator) -> Vec<Value> {
            use ts_rs::TS;
            vec![$(json!({"method":$name,"data":<$ty>::name(cfg),"schema":schemas.subschema_for::<$ty>()})),*]
        }
    }
}

notifications! {
    Started(Turn) => "turn/started",
    Text(Delta) => "turn/textDelta",
    Thinking(Delta) => "turn/thinkingDelta",
    Steered(Delivered) => "turn/steered",
    Wakeup(Wakeup) => "turn/wakeup",
    Delivered(Delivered) => "turn/wakeupDelivered",
    Retry(Retry) => "turn/retrying",
    Step(Step) => "turn/stepCompleted",
    Completed(Completion) => "turn/completed",
    ToolStarted(ToolStart) => "tool/started",
    ToolOutput(ToolOutput) => "tool/output",
    ToolCompleted(ToolEnd) => "tool/completed",
    Usage(Usage) => "usage/updated",
    Session(SessionId) => "session/changed",
    Model(SelectedModel) => "model/changed",
    Agents(Empty) => "subagent/changed",
    Compacted(Compacted) => "context/compacted",
    CompactFailed(RpcError) => "context/failed",
    Idle(Exit) => "state/idle",
    Gap(Gap) => "state/lagged",
}

impl From<TurnExitReason> for Exit {
    fn from(reason: TurnExitReason) -> Self {
        match reason {
            TurnExitReason::Completed => Self::Completed,
            TurnExitReason::Cancelled => Self::Cancelled,
            TurnExitReason::Failed(message) => Self::Failed { message },
        }
    }
}
impl Notice {
    pub fn compacted(turn_id: Option<String>, outcome: CompactionOutcome) -> Self {
        let kind = match outcome.kind {
            CompactionKind::Prune => "prune",
            CompactionKind::Summary => "summary",
            CompactionKind::Drop => "drop",
        };
        Self::Compacted(Compacted {
            turn_id,
            kind: kind.into(),
            before_tokens: outcome.before_tokens.to_string(),
            after_tokens: outcome.after_tokens.to_string(),
        })
    }
}

impl Notice {
    pub(super) fn from_event(event: Event) -> Option<Self> {
        let turn = match event {
            Event::Idle(reason) => return Some(Self::Idle(reason.into())),
            Event::SubagentsChanged => return Some(Self::Agents(Empty {})),
            Event::BtwTurn { .. } => return None,
            Event::Wakeup { id, prompt } => {
                return Some(Self::Wakeup(Wakeup {
                    turn_id: id.to_string(),
                    prompt,
                }));
            }
            Event::Turn(turn) => turn,
        };
        let turn_id = turn.turn_id.to_string();
        Some(match turn.kind {
            TurnEventKind::Started => Self::Started(Turn { turn_id }),
            TurnEventKind::ThinkingDelta(delta) => Self::Thinking(Delta { turn_id, delta }),
            TurnEventKind::TextDelta(delta) => Self::Text(Delta { turn_id, delta }),
            TurnEventKind::ToolCallStarted {
                call_id,
                name,
                arguments,
            } => Self::ToolStarted(ToolStart {
                turn_id,
                call_id,
                name,
                arguments,
            }),
            TurnEventKind::ToolCallOutput { call_id, delta } => Self::ToolOutput(ToolOutput {
                turn_id,
                call_id,
                delta,
            }),
            TurnEventKind::ToolCallFinished {
                call_id,
                summary,
                is_error,
            } => Self::ToolCompleted(ToolEnd {
                turn_id,
                call_id,
                summary,
                is_error,
            }),
            TurnEventKind::StepCompleted {
                summary,
                history_len,
                snapshot,
            } => Self::Step(Step {
                turn_id,
                summary,
                history_len,
                snapshot,
            }),
            TurnEventKind::StepRolledBack => return None,
            TurnEventKind::UserSteered(m) => Self::Steered(Delivered {
                turn_id,
                content: user_parts(m),
            }),
            TurnEventKind::WakeupDelivered(m) => Self::Delivered(Delivered {
                turn_id,
                content: user_parts(m),
            }),
            TurnEventKind::Exited(reason) => Self::Completed(Completion {
                turn_id,
                reason: reason.into(),
            }),
            TurnEventKind::Compacted(outcome) => Self::compacted(Some(turn_id), outcome),
            TurnEventKind::Retrying {
                attempt,
                max_attempts,
                delay,
                reason,
            } => Self::Retry(Retry {
                turn_id,
                attempt,
                max_attempts,
                delay_ms: delay.as_millis().to_string(),
                reason,
            }),
            TurnEventKind::Usage(u) => Self::Usage(Usage {
                turn_id,
                input_tokens: u.input_tokens.to_string(),
                output_tokens: u.output_tokens.to_string(),
                total_tokens: u.total_tokens.to_string(),
                cached_tokens: u.cached_tokens.map(|n| n.to_string()),
            }),
        })
    }
}

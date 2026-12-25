use super::types::*;
use crate::{CompactionKind, CompactionOutcome, Event, TurnEvent, TurnEventKind, TurnExitReason};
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
    AskUserChanged(AskUserChanged) => "askUser/changed",
    Usage(Usage) => "usage/updated",
    Session(SessionSnapshot) => "session/changed",
    Goal(GoalSnapshot) => "goal/changed",
    Reviewed(GoalReview) => "goal/reviewed",
    Title(SessionTitle) => "session/titleChanged",
    BtwChanged(Empty) => "btw/changed",
    Btw(BtwEvent) => "btw/turn",
    Model(ModelState) => "model/changed",
    Agents(Empty) => "subagent/changed",
    Compacted(Compacted) => "context/compacted",
    CompactFailed(RpcError) => "context/failed",
    Idle(Exit) => "state/idle",
    Gap(Gap) => "state/lagged",
}

impl From<crate::GoalSnapshot> for GoalSnapshot {
    fn from(snapshot: crate::GoalSnapshot) -> Self {
        Self {
            session_id: snapshot.session_id,
            goal: snapshot.goal.map(|goal| GoalState {
                text: goal.text,
                status: match goal.status {
                    crate::GoalStatus::Active => GoalStatus::Active,
                    crate::GoalStatus::Paused => GoalStatus::Paused,
                },
                reason: goal.reason,
            }),
            reviewing_turn_id: snapshot.reviewing_turn.map(|id| id.to_string()),
        }
    }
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
impl Compacted {
    pub fn new(turn_id: Option<String>, outcome: CompactionOutcome) -> Self {
        let kind = match outcome.kind {
            CompactionKind::Prune => "prune",
            CompactionKind::Summary => "summary",
            CompactionKind::Drop => "drop",
        };
        Self {
            turn_id,
            kind: kind.into(),
            before_tokens: outcome.before_tokens.to_string(),
            after_tokens: outcome.after_tokens.to_string(),
        }
    }
}

impl Notice {
    pub(super) fn from_btw(event: crate::BtwEvent) -> Self {
        Self::Btw(BtwEvent {
            btw_id: event.btw_id.to_string(),
            event: event.event.into(),
        })
    }

    pub(super) fn from_event(event: Event) -> Option<Self> {
        let turn = match event {
            Event::GoalChanged(snapshot) => return Some(Self::Goal(snapshot.into())),
            Event::GoalReviewed {
                session_id,
                verdict,
            } => {
                return Some(Self::Reviewed(GoalReview {
                    session_id,
                    met: verdict.met,
                    reason: verdict.reason,
                }));
            }
            Event::SessionTitle {
                session_id,
                title,
                generating,
            } => {
                return Some(Self::Title(SessionTitle {
                    session_id,
                    title,
                    title_generating: generating,
                }));
            }
            Event::Idle(reason) => return Some(Self::Idle(reason.into())),
            Event::SubagentsChanged => return Some(Self::Agents(Empty {})),
            Event::BtwTurn { btw_id, event } => {
                return Some(Self::from_btw(crate::BtwEvent { btw_id, event }));
            }
            Event::Wakeup { id, prompt } => {
                return Some(Self::Wakeup(Wakeup {
                    turn_id: id.to_string(),
                    prompt,
                }));
            }
            Event::Turn(turn) => turn,
        };
        Some(match TurnPayload::from(turn) {
            TurnPayload::Started(data) => Self::Started(data),
            TurnPayload::ThinkingDelta(data) => Self::Thinking(data),
            TurnPayload::TextDelta(data) => Self::Text(data),
            TurnPayload::ToolStarted(data) => Self::ToolStarted(data),
            TurnPayload::ToolOutput(data) => Self::ToolOutput(data),
            TurnPayload::ToolCompleted(data) => Self::ToolCompleted(data),
            TurnPayload::AskUserChanged(data) => Self::AskUserChanged(data),
            TurnPayload::StepCompleted(data) => Self::Step(data),
            TurnPayload::Steered(data) => Self::Steered(data),
            TurnPayload::WakeupDelivered(data) => Self::Delivered(data),
            TurnPayload::Completed(data) => Self::Completed(data),
            TurnPayload::Compacted(data) => Self::Compacted(data),
            TurnPayload::Retrying(data) => Self::Retry(data),
            TurnPayload::Usage(data) => Self::Usage(data),
        })
    }
}

impl From<TurnEvent> for TurnPayload {
    fn from(turn: TurnEvent) -> Self {
        let turn_id = turn.turn_id.to_string();
        match turn.kind {
            TurnEventKind::Started => Self::Started(Turn { turn_id }),
            TurnEventKind::AskUserChanged(prompt) => Self::AskUserChanged(AskUserChanged {
                turn_id,
                prompt: prompt.map(Into::into),
            }),
            TurnEventKind::ThinkingDelta(delta) => Self::ThinkingDelta(Delta { turn_id, delta }),
            TurnEventKind::TextDelta(delta) => Self::TextDelta(Delta { turn_id, delta }),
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
            } => Self::StepCompleted(Step {
                turn_id,
                summary,
                history_len,
                snapshot,
            }),
            TurnEventKind::UserSteered(m) => Self::Steered(Delivered {
                turn_id,
                content: user_parts(m),
            }),
            TurnEventKind::WakeupDelivered(m) => Self::WakeupDelivered(Delivered {
                turn_id,
                content: user_parts(m),
            }),
            TurnEventKind::Exited(reason) => Self::Completed(Completion {
                turn_id,
                reason: reason.into(),
            }),
            TurnEventKind::Compacted(outcome) => {
                Self::Compacted(Compacted::new(Some(turn_id), outcome))
            }
            TurnEventKind::Retrying {
                attempt,
                max_attempts,
                delay,
                reason,
            } => Self::Retrying(Retry {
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
        }
    }
}

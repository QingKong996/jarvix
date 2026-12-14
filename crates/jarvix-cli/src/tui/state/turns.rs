use std::time::Instant;

use jarvix_core::{
    CompactionKind, CompactionOutcome, Core, TurnEvent, TurnEventKind, TurnId, TurnRequest,
};
use statig::{
    Outcome::{self, Handled, Transition},
    state_machine,
};

use super::{Exchange, ExchangeItem, Status, ToolCard, ToolCardStatus, ViewState};
use crate::models::format_token_count;

pub(super) fn format_compaction_notice(outcome: &CompactionOutcome) -> String {
    let label = match outcome.kind {
        CompactionKind::Prune => "Compacted tool outputs",
        CompactionKind::Summary => "Compacted context",
        CompactionKind::Drop => "Trimmed oldest messages",
    };
    format!(
        "· {label} ({} → {})",
        format_token_count(outcome.before_tokens),
        format_token_count(outcome.after_tokens),
    )
}

pub(super) struct Turns;

pub(super) enum TurnInput<'a> {
    Submit {
        core: &'a Core,
        request: TurnRequest,
        display_prompt: String,
        history_text: String,
        image_count: usize,
    },
    Cancel(&'a Core),
    Event(TurnEvent),
    Lagged,
}

#[state_machine(initial = "TurnState::idle()", state(name = "TurnState"))]
impl Turns {
    #[state]
    fn idle(&self, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        let TurnInput::Submit {
            core,
            request,
            display_prompt,
            history_text,
            image_count,
        } = event
        else {
            return Handled;
        };
        if display_prompt.trim().is_empty() {
            return Handled;
        }
        let id = match core.take_turn(request.clone()) {
            Ok(id) => id,
            Err(error) => {
                context.transcript.clear_selection();
                context.submit_error = Some(error.to_string());
                return Handled;
            }
        };
        context.exchanges.push(Exchange {
            prompt: display_prompt.clone(),
            image_count: *image_count,
            started_at: Some(Instant::now()),
            ..Exchange::default()
        });
        context.submit_error = None;
        context.transcript.follow_latest();
        context.record_input_history(history_text);
        context.clear_input();
        context.clear_attachments();
        Transition(TurnState::running(id))
    }

    #[state(entry_action = "start_activity", exit_action = "stop_activity")]
    fn running(id: &TurnId, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        match event {
            TurnInput::Event(event) if event.turn_id == *id => match &event.kind {
                TurnEventKind::Started | TurnEventKind::StepCompleted { .. } => {
                    context.retrying = None;
                    current_exchange(context).mark_step_boundary();
                }
                TurnEventKind::ThinkingDelta(delta) => {
                    context.retrying = None;
                    current_exchange(context).append_thinking(delta);
                }
                TurnEventKind::TextDelta(delta) => {
                    context.retrying = None;
                    current_exchange(context).append_reply(delta);
                }
                TurnEventKind::ToolCallStarted {
                    call_id,
                    name,
                    arguments,
                } => {
                    context.retrying = None;
                    let mut card = ToolCard::from_call(call_id.clone(), name, arguments);
                    card.link_shell_command(&context.exchanges);
                    current_exchange(context)
                        .items
                        .push(ExchangeItem::ToolCall(card));
                }
                TurnEventKind::ToolCallOutput { call_id, delta } => {
                    if let Some(card) = current_exchange(context).tool_card_mut(call_id) {
                        card.output.push_str(delta);
                    }
                }
                TurnEventKind::ToolCallFinished {
                    call_id,
                    summary,
                    is_error,
                } => {
                    if let Some(card) = current_exchange(context).tool_card_mut(call_id) {
                        card.record_running_summary(summary);
                        card.status = ToolCardStatus::Finished {
                            summary: summary.clone(),
                            is_error: *is_error,
                        };
                    }
                }
                TurnEventKind::Usage(usage) => {
                    context.context_tokens = usage.input_tokens.saturating_add(usage.output_tokens);
                }
                TurnEventKind::Compacted(outcome) => {
                    context.retrying = None;
                    context.context_tokens = outcome.after_tokens;
                    let exchange = current_exchange(context);
                    exchange
                        .items
                        .push(ExchangeItem::Notice(format_compaction_notice(outcome)));
                    exchange.mark_step_boundary();
                }
                TurnEventKind::Retrying {
                    attempt,
                    max_attempts,
                    delay,
                    ..
                } => {
                    let delay_secs = delay
                        .as_secs()
                        .saturating_add(u64::from(delay.subsec_millis() >= 500))
                        .max(1);
                    context.retrying = Some((*attempt, *max_attempts, delay_secs));
                    current_exchange(context).rollback_step_output();
                }
                TurnEventKind::Exited(reason) => {
                    context.retrying = None;
                    let exchange = current_exchange(context);
                    exchange.exit = Some(reason.clone());
                    exchange.worked = exchange.started_at.map(|start| start.elapsed());
                    return Transition(TurnState::idle());
                }
            },
            TurnInput::Cancel(core) => {
                core.cancel_turn(*id);
            }
            TurnInput::Lagged => current_exchange(context).skipped_output = true,
            _ => {}
        }
        Handled
    }

    #[action]
    fn start_activity(context: &mut ViewState) {
        context.motion.start_activity();
    }

    #[action]
    fn stop_activity(context: &mut ViewState) {
        context.retrying = None;
        context.motion.stop_activity();
        if context.status() == Some(Status::Stop) {
            context.clear_status();
        }
    }
}

fn current_exchange(context: &mut ViewState) -> &mut Exchange {
    context
        .exchanges
        .last_mut()
        .expect("running turn has a transcript entry")
}

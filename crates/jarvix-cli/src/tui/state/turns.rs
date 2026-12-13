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
    Submit(&'a Core, TurnRequest),
    Cancel(&'a Core),
    Event(TurnEvent),
    Lagged,
}

#[state_machine(initial = "TurnState::idle()", state(name = "TurnState"))]
impl Turns {
    #[state]
    fn idle(&self, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        let TurnInput::Submit(core, request) = event else {
            return Handled;
        };
        if request.prompt.trim().is_empty() {
            return Handled;
        }
        let prompt = request.prompt.clone();
        let id = match core.take_turn(request.clone()) {
            Ok(id) => id,
            Err(error) => {
                context.transcript.clear_selection();
                context.submit_error = Some(error.to_string());
                return Handled;
            }
        };
        context.exchanges.push(Exchange {
            prompt: prompt.clone(),
            ..Exchange::default()
        });
        context.submit_error = None;
        context.transcript.follow_latest();
        context.clear_input();
        Transition(TurnState::running(id))
    }

    #[state(entry_action = "start_activity", exit_action = "stop_activity")]
    fn running(id: &TurnId, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        let exchange = context
            .exchanges
            .last_mut()
            .expect("running turn has a transcript entry");
        match event {
            TurnInput::Event(event) if event.turn_id == *id => match &event.kind {
                TurnEventKind::Started | TurnEventKind::StepCompleted { .. } => {}
                TurnEventKind::ThinkingDelta(delta) => exchange.append_thinking(delta),
                TurnEventKind::TextDelta(delta) => exchange.append_reply(delta),
                TurnEventKind::ToolCallStarted {
                    call_id,
                    name,
                    arguments,
                } => {
                    exchange
                        .items
                        .push(ExchangeItem::ToolCall(ToolCard::from_call(
                            call_id.clone(),
                            name,
                            arguments,
                        )));
                }
                TurnEventKind::ToolCallOutput { call_id, delta } => {
                    if let Some(card) = exchange.tool_card_mut(call_id) {
                        card.output.push_str(delta);
                    }
                }
                TurnEventKind::ToolCallFinished {
                    call_id,
                    summary,
                    is_error,
                } => {
                    if let Some(card) = exchange.tool_card_mut(call_id) {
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
                    context.context_tokens = outcome.after_tokens;
                    exchange
                        .items
                        .push(ExchangeItem::Notice(format_compaction_notice(outcome)));
                }
                TurnEventKind::Exited(reason) => {
                    exchange.exit = Some(reason.clone());
                    return Transition(TurnState::idle());
                }
            },
            TurnInput::Cancel(core) => {
                core.cancel_turn(*id);
            }
            TurnInput::Lagged => exchange.skipped_output = true,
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
        context.motion.stop_activity();
        if context.status() == Some(Status::Stop) {
            context.clear_status();
        }
    }
}

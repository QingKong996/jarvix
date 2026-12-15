use std::time::Instant;

use jarvix_core::{
    CompactionKind, CompactionOutcome, Core, TurnEvent, TurnEventKind, TurnExitReason, TurnId,
    TurnRequest, UserMessage,
};
use statig::{
    Outcome::{self, Handled, Transition},
    state_machine,
};
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::{
    Chat, Exchange, KeyAction, Status, ToolCard, ToolCardStatus, ViewState,
    attachments::image_placeholder,
    overlays::{resolve_slash_command, should_record_slash_action},
};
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
    Steer {
        core: &'a Core,
        message: UserMessage,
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
                    current_exchange(context).push_tool_call(card);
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
                    exchange.push_notice(format_compaction_notice(outcome));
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
                TurnEventKind::UserSteered(user) => {
                    context.retrying = None;
                    let image_count = user.images().count();
                    let prompt = if image_count != 0 {
                        user.inline_text(image_placeholder)
                    } else {
                        user.text_body()
                    };
                    let exchange = current_exchange(context);
                    exchange.consume_steered_prompt(prompt, image_count);
                    exchange.mark_step_boundary();
                    context.transcript.follow_latest();
                }
                TurnEventKind::Exited(reason) => {
                    context.retrying = None;
                    let exchange = current_exchange(context);
                    let leftover = exchange.take_unconsumed_steers();
                    exchange.exit = Some(reason.clone());
                    exchange.worked = exchange.started_at.map(|start| start.elapsed());
                    if *reason != TurnExitReason::Completed
                        && !leftover.is_empty()
                        && context.input.lines().iter().all(String::is_empty)
                    {
                        context.input.insert_str(leftover.join("\n"));
                    }
                    return Transition(TurnState::idle());
                }
            },
            TurnInput::Steer {
                core,
                message,
                display_prompt,
                history_text,
                image_count,
            } => {
                if display_prompt.trim().is_empty() {
                    return Handled;
                }
                match core.steer_turn(*id, message.clone()) {
                    Ok(()) => {
                        context.submit_error = None;
                        current_exchange(context)
                            .push_steered_prompt(display_prompt.clone(), *image_count);
                        context.record_input_history(history_text);
                        context.clear_input();
                        context.clear_attachments();
                        context.transcript.follow_latest();
                    }
                    Err(error) => {
                        context.transcript.clear_selection();
                        context.submit_error = Some(error.to_string());
                    }
                }
            }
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

fn is_submit_key(key: KeyEvent) -> bool {
    matches!(
        (key.code, key.modifiers),
        (KeyCode::Enter, Modifiers::NONE) | (KeyCode::Char('s' | 'S'), Modifiers::CONTROL)
    )
}

impl Chat {
    pub(crate) fn pending_submit(&self, key: KeyEvent) -> Option<(String, Option<String>)> {
        if self.is_busy()
            || self.view.has_overlay()
            || !is_submit_key(key)
            || self.view.completion(false).is_some()
        {
            return None;
        }
        let raw = self.view.input.lines().join("\n");
        if resolve_slash_command(&raw).is_some() {
            return None;
        }
        let prepared = self.view.build_submission();
        if prepared.display_prompt.trim().is_empty()
            || (prepared.image_count > 0 && !self.model_options.supports_images)
        {
            return None;
        }
        let prefill = (!prepared.history_text.trim().is_empty()).then_some(prepared.history_text);
        Some((prepared.display_prompt, prefill))
    }

    pub(crate) fn pending_steer(&self, key: KeyEvent) -> Option<String> {
        if !self.is_running() || self.compacting || self.view.has_overlay() || !is_submit_key(key) {
            return None;
        }
        let raw = self.view.input.lines().join("\n");
        if resolve_slash_command(&raw).is_some() {
            return None;
        }
        let prepared = self.view.build_submission();
        if prepared.display_prompt.trim().is_empty()
            || (prepared.image_count > 0 && !self.model_options.supports_images)
        {
            return None;
        }
        Some(prepared.display_prompt)
    }

    pub(super) fn submit_or_steer(&mut self, core: &Core) -> Option<KeyAction> {
        if !self.is_busy() {
            let prompt = self.view.input.lines().join("\n");
            if let Some(action) = resolve_slash_command(&prompt) {
                if should_record_slash_action(&action) {
                    self.view.record_input_history(&prompt);
                }
                self.view.clear_input();
                self.view.submit_error = None;
                return Some(action);
            }
            let prepared = self.view.build_submission();
            let request = TurnRequest {
                model: self.model.clone(),
                prompt: prepared.display_prompt.clone(),
                content: prepared.content,
                options: self.model_options.clone(),
                compaction: Some(self.compaction_config),
            };
            self.turns.handle_with_context(
                &TurnInput::Submit {
                    core,
                    request,
                    display_prompt: prepared.display_prompt,
                    history_text: prepared.history_text,
                    image_count: prepared.image_count,
                },
                &mut self.view,
            );
        } else if self.is_running() && !self.compacting {
            let raw = self.view.input.lines().join("\n");
            if resolve_slash_command(&raw).is_none() {
                let prepared = self.view.build_submission();
                let message = if prepared.content.is_empty() {
                    UserMessage::text(prepared.display_prompt.clone())
                } else {
                    UserMessage {
                        content: prepared.content,
                    }
                };
                self.turns.handle_with_context(
                    &TurnInput::Steer {
                        core,
                        message,
                        display_prompt: prepared.display_prompt,
                        history_text: prepared.history_text,
                        image_count: prepared.image_count,
                    },
                    &mut self.view,
                );
            }
        }
        None
    }
}

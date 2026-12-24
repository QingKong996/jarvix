use std::time::Instant;

use jarvix_transport::{
    CompactionKind, CompactionOutcome, SteerError, TurnEvent, TurnEventKind, TurnExitReason,
    TurnId, UserContent, UserMessage,
};
use statig::{
    Outcome::{self, Handled, Transition},
    state_machine,
};
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::{
    Chat, Exchange, ExchangeItem, KeyAction, Status, ToolCard, ToolCardKind, ViewState,
    attachments::{image_placeholder, parse_inline_submission},
    overlays::{resolve_slash_command, should_record_slash_action, wakeup_items},
};
use jarvix_transport::models::format_token_count;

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

pub(crate) trait TurnClient {
    fn send_message(
        &self,
        prompt: String,
        content: Vec<UserContent>,
        prefill: Option<String>,
    ) -> Result<TurnId, String>;
    fn steer(&self, id: TurnId, prompt: &str, message: UserMessage) -> Result<(), SteerError>;
    fn interrupt(&self, id: TurnId) -> bool;
}
impl TurnClient for jarvix_transport::Client {
    fn send_message(
        &self,
        prompt: String,
        content: Vec<UserContent>,
        prefill: Option<String>,
    ) -> Result<TurnId, String> {
        self.send_message(prompt, content, prefill)
    }
    fn steer(&self, id: TurnId, prompt: &str, message: UserMessage) -> Result<(), SteerError> {
        self.steer(id, prompt, message)
    }
    fn interrupt(&self, id: TurnId) -> bool {
        self.interrupt(id)
    }
}
pub(super) struct Turns;

pub(super) enum TurnInput<'a> {
    Submit {
        client: &'a dyn TurnClient,
        content: Vec<UserContent>,
        display_prompt: String,
        history_text: String,
        image_count: usize,
    },
    Wakeup {
        id: TurnId,
        prompt: String,
    },
    Steer {
        client: &'a dyn TurnClient,
        message: UserMessage,
        display_prompt: String,
        history_text: String,
        image_count: usize,
    },
    Cancel(&'a dyn TurnClient),
    Event(TurnEvent),
    Lagged,
}

#[state_machine(initial = "TurnState::idle()", state(name = "TurnState"))]
impl Turns {
    #[state]
    fn idle(&self, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        match event {
            TurnInput::Submit {
                client,
                content,
                display_prompt,
                history_text,
                image_count,
            } => {
                if display_prompt.trim().is_empty() {
                    return Handled;
                }
                let id = match client.send_message(
                    display_prompt.clone(),
                    content.clone(),
                    (!history_text.trim().is_empty()).then(|| history_text.clone()),
                ) {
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
            TurnInput::Wakeup { id, prompt } => {
                let id = *id;
                context.fork = None;
                context.exchanges.push(Exchange {
                    items: wakeup_items(prompt).unwrap_or_else(|| {
                        vec![ExchangeItem::UserPrompt {
                            text: prompt.clone(),
                            image_count: 0,
                        }]
                    }),
                    started_at: Some(Instant::now()),
                    ..Exchange::default()
                });
                context.submit_error = None;
                context.transcript.follow_latest();
                Transition(TurnState::running(id))
            }
            _ => Handled,
        }
    }

    #[state(entry_action = "start_activity", exit_action = "stop_activity")]
    fn running(id: &TurnId, event: &TurnInput<'_>, context: &mut ViewState) -> Outcome<TurnState> {
        match event {
            TurnInput::Event(event) if event.turn_id == *id => match &event.kind {
                TurnEventKind::Started | TurnEventKind::StepCompleted { .. } => {
                    context.retrying = None;
                    current_exchange(context).mark_step_boundary();
                }
                TurnEventKind::StepRolledBack => {
                    current_exchange(context).rollback_step_output();
                }
                TurnEventKind::AskUserChanged(prompt) => context.set_ask_user(prompt.clone()),
                TurnEventKind::ThinkingDelta(delta) => {
                    context.retrying = None;
                    current_exchange(context).append_thinking(delta);
                }
                TurnEventKind::TextDelta(delta) => {
                    context.retrying = None;
                    current_exchange(context).append_reply(delta);
                }
                TurnEventKind::ToolCallStarted { .. }
                | TurnEventKind::ToolCallOutput { .. }
                | TurnEventKind::ToolCallFinished { .. } => {
                    context.retrying = None;
                    apply_tool_event(&mut context.exchanges, &event.kind);
                }
                TurnEventKind::Usage(usage) => {
                    context.context_tokens = usage.input_tokens.saturating_add(usage.output_tokens);
                }
                TurnEventKind::Compacted(outcome) => {
                    context.retrying = None;
                    context.fork = None;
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
                TurnEventKind::WakeupDelivered(user) => {
                    context.retrying = None;
                    let text = user.text_body();
                    let items = wakeup_items(&text).unwrap_or_else(|| {
                        vec![ExchangeItem::UserPrompt {
                            text,
                            image_count: 0,
                        }]
                    });
                    let exchange = current_exchange(context);
                    let at = exchange.active_len();
                    exchange.items.splice(at..at, items);
                    exchange.mark_step_boundary();
                    context.transcript.follow_latest();
                }
                TurnEventKind::Exited(reason) => {
                    context.set_ask_user(None);
                    context.retrying = None;
                    let exchange = current_exchange(context);
                    let leftover = exchange.take_unconsumed_steers();
                    for item in &mut exchange.items {
                        if let ExchangeItem::ToolCall(card) = item
                            && matches!(card.kind, ToolCardKind::AskUser { .. })
                            && card.is_running()
                        {
                            card.finish("interrupted", false);
                        }
                    }
                    exchange.exit = Some(reason.clone());
                    exchange.worked = exchange.started_at.map(|start| start.elapsed());
                    if *reason != TurnExitReason::Completed {
                        context.queued_commands.clear();
                        if !leftover.is_empty()
                            && context.input.lines().iter().all(String::is_empty)
                        {
                            context.input.insert_str(leftover.join("\n"));
                        }
                    }
                    return Transition(TurnState::idle());
                }
            },
            TurnInput::Steer {
                client,
                message,
                display_prompt,
                history_text,
                image_count,
            } => {
                if display_prompt.trim().is_empty() {
                    return Handled;
                }
                match client.steer(*id, display_prompt, message.clone()) {
                    Ok(()) => {
                        context.submit_error = None;
                        current_exchange(context)
                            .push_steered_prompt(display_prompt.clone(), *image_count);
                        context.record_input_history(history_text);
                        context.clear_input();
                        context.clear_attachments();
                        context.transcript.follow_latest();
                    }
                    Err(SteerError::TurnEnded) => {
                        // The runtime can finish before the TUI consumes the exit event.
                        context.deferred_submit = Some((*id, context.build_submission()));
                    }
                    Err(SteerError::Rejected(error)) => {
                        context.transcript.clear_selection();
                        context.submit_error = Some(error);
                    }
                }
            }
            TurnInput::Cancel(client) => {
                client.interrupt(*id);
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
        if context.status() == Some(Status::Stop) && !context.btw_focused() {
            context.clear_status();
        }
    }
}

pub(super) fn apply_tool_event(exchanges: &mut [Exchange], event: &TurnEventKind) {
    match event {
        TurnEventKind::ToolCallStarted {
            call_id,
            name,
            arguments,
        } => {
            let mut card = ToolCard::from_call(call_id.clone(), name, arguments);
            card.link_shell_command(exchanges);
            if let Some(exchange) = exchanges.last_mut() {
                exchange.push_tool_call(card);
            }
        }
        TurnEventKind::ToolCallOutput { call_id, delta } => {
            if let Some(card) = exchanges
                .last_mut()
                .and_then(|exchange| exchange.tool_card_mut(call_id))
            {
                card.output.push_str(delta);
            }
        }
        TurnEventKind::ToolCallFinished {
            call_id,
            summary,
            is_error,
        } => {
            if let Some(card) = exchanges
                .last_mut()
                .and_then(|exchange| exchange.tool_card_mut(call_id))
            {
                card.record_running_summary(summary);
                card.finish(summary, *is_error);
            }
        }
        _ => {}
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
    pub(crate) fn handle_client_turn(&mut self, event: TurnEvent, client: &dyn TurnClient) {
        let retry = matches!(event.kind, TurnEventKind::Exited(_))
            && self
                .view
                .deferred_submit
                .as_ref()
                .is_some_and(|(id, _)| *id == event.turn_id);
        let completed = matches!(event.kind, TurnEventKind::Exited(TurnExitReason::Completed));
        self.handle_turn_event(event);
        if retry
            && let Some((_, draft)) = self.view.deferred_submit.take()
            && completed
            && !self.is_busy()
            && self.pending_message(KeyCode::Enter.into()).as_ref() == Some(&draft)
        {
            self.submit_or_steer(KeyCode::Enter.into(), client);
        }
    }

    pub(crate) fn show_wakeup(&mut self, id: TurnId, prompt: String) {
        self.turns
            .handle_with_context(&TurnInput::Wakeup { id, prompt }, &mut self.view);
    }

    pub(crate) fn pending_message(
        &self,
        key: KeyEvent,
    ) -> Option<super::attachments::PreparedSubmission> {
        if self.compacting
            || self.view.has_overlay()
            || self.view.subagents.focused()
            || self.view.btw_focused()
            || self.view.subagents.recipient().is_some()
            || !is_submit_key(key)
            || self.view.completion(self.compacting).is_some()
        {
            return None;
        }
        let raw = self.view.input.lines().join("\n");
        if resolve_slash_command(&raw).is_some() {
            return None;
        }
        let prepared = self.view.build_submission();
        if prepared.display_prompt.trim().is_empty()
            || (prepared.image_count > 0 && !self.active_model_options().supports_images)
        {
            return None;
        }
        Some(prepared)
    }
    pub(super) fn submit_or_steer(
        &mut self,
        key: KeyEvent,
        client: &dyn TurnClient,
    ) -> Option<KeyAction> {
        let prompt = self.view.input.lines().join("\n");
        if let Some(mut action) = resolve_slash_command(&prompt) {
            if let KeyAction::OpenBtw(Some(_)) = &action
                && !self.view.attachments.is_empty()
                && let Some(rest) = prompt.trim().strip_prefix("/btw ").map(str::trim)
                && !rest.is_empty()
            {
                action =
                    KeyAction::OpenBtw(Some(parse_inline_submission(rest, &self.view.attachments)));
            }
            if should_record_slash_action(&action) {
                self.view.record_input_history(&prompt);
            }
            let label = prompt.trim().to_owned();
            self.view.clear_input();
            self.view.submit_error = None;
            return Some(self.dispatch_slash_action(label, action));
        }
        if let Some(id) = self.view.subagents.recipient() {
            return Some(if prompt.trim().is_empty() {
                KeyAction::Continue
            } else {
                KeyAction::SendToSubagent(id.to_owned())
            });
        }
        let Some(prepared) = self.pending_message(key) else {
            if !self.view.attachments.is_empty() && !self.model_options.supports_images {
                self.view.submit_error = Some(format!(
                    "{} does not support image input",
                    self.active_model()
                ));
            }
            return None;
        };
        if !self.is_busy() {
            self.turns.handle_with_context(
                &TurnInput::Submit {
                    client,
                    content: prepared.content,
                    display_prompt: prepared.display_prompt,
                    history_text: prepared.history_text,
                    image_count: prepared.image_count,
                },
                &mut self.view,
            );
        } else if self.is_running() && !self.compacting {
            let message = if prepared.content.is_empty() {
                UserMessage::text(prepared.display_prompt.clone())
            } else {
                UserMessage {
                    content: prepared.content,
                }
            };
            self.turns.handle_with_context(
                &TurnInput::Steer {
                    client,
                    message,
                    display_prompt: prepared.display_prompt,
                    history_text: prepared.history_text,
                    image_count: prepared.image_count,
                },
                &mut self.view,
            );
        }
        None
    }
}

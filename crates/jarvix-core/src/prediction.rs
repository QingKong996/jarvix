use std::{sync::Arc, time::Duration};

use tokio_util::sync::CancellationToken;

use crate::{
    AssistantMessage, Core, Message, ModelOptions, ModelRequest, SystemMessage,
    TURN_CANCELLED_NOTICE, TokenUsage,
    agent::plain_text,
    goal::anchored_system,
    retry::{StepStreamOutcome, consume_model_stream},
    turn::turn_tools,
};

const PREDICTION_PROMPT: &str = "Predict the next message the user is most likely to type. \
Write one short line from the user's perspective, matching their language and style. \
Use only the conversation so far. Do not answer, call tools, suggest commands, invent tasks, \
or grant permission on the user's behalf. Return only the message, without quotes or explanation. \
If there is no clear continuation, return <EMPTY>.";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PromptPrediction {
    pub text: Option<String>,
    pub usage: Option<TokenUsage>,
}

impl Core {
    pub async fn predict_prompt(
        &self,
        model: String,
        mut options: ModelOptions,
    ) -> PromptPrediction {
        let mut turns = self.subscribe();
        let (session, turn_id) = {
            let state = self.state.lock().expect("core state lock poisoned");
            if state.active_turn.is_some() || state.compacting || model.trim().is_empty() {
                return PromptPrediction::default();
            }
            (Arc::clone(&state.session), state.last_turn_id)
        };
        let history = session.message_snapshot();
        let last = history.iter().rfind(|message| {
            !matches!(message, Message::System(system) if system.text != TURN_CANCELLED_NOTICE)
        });
        if !matches!(last, Some(Message::Assistant(reply)) if reply.has_text() && !reply.has_tool_calls())
        {
            return PromptPrediction::default();
        }
        let history_len = history.len();
        let mut messages = Vec::with_capacity(history_len + 1);
        messages.extend_from_slice(&history);
        drop(history);
        messages.push(Message::System(SystemMessage::text(PREDICTION_PROMPT)));
        options.use_session_cache(session.as_ref());
        let (_, tools) = turn_tools(&self.tools, &options);
        let system = anchored_system(self.system.as_deref(), session.goal().as_ref());
        let request = ModelRequest {
            model,
            options,
            system: system.map(|text| text.into_owned()),
            messages,
            tools,
        };

        let cancel = CancellationToken::new();
        let mut ignore = |_| {};
        let result = tokio::select! {
            biased;
            _ = turns.recv() => return PromptPrediction::default(),
            _ = tokio::time::sleep(Duration::from_secs(30)) => return PromptPrediction::default(),
            result = consume_model_stream(self.adapter.as_ref(), request, &cancel, &mut ignore) => result,
        };
        let StepStreamOutcome::Completed(reply, usage) = result else {
            return PromptPrediction::default();
        };
        let state = self.state.lock().expect("core state lock poisoned");
        let current = state.last_turn_id == turn_id
            && !state.compacting
            && Arc::ptr_eq(&session, &state.session)
            && session.message_count() == history_len;
        PromptPrediction {
            text: if current {
                predicted_text(&reply)
            } else {
                None
            },
            usage,
        }
    }
}

fn predicted_text(reply: &AssistantMessage) -> Option<String> {
    if reply.has_tool_calls() {
        return None;
    }
    let text = plain_text(reply).collect::<String>();
    let text = text.trim();
    if text.is_empty()
        || text == "<EMPTY>"
        || text.starts_with('/')
        || text.contains(char::is_control)
        || text.chars().count() > 160
    {
        return None;
    }
    Some(text.to_owned())
}

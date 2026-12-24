use super::{Tool, ToolContext, ToolDefinition, ToolExecution, TurnEvent, TurnEventKind, TurnId};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::sync::oneshot;

pub const ASK_USER_TOOL: &str = "ask_user";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Choice {
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Question {
    pub question: String,
    pub header: Option<String>,
    #[serde(default)]
    pub multi_select: bool,
    pub options: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub request_id: u64,
    pub turn_id: TurnId,
    pub call_id: String,
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub selected: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Response {
    pub cancelled: bool,
    pub answers: Vec<Answer>,
}

#[derive(Deserialize)]
struct Arguments {
    questions: Vec<Question>,
}

fn questions(arguments: Value) -> Result<Vec<Question>, String> {
    let Arguments { questions } = serde_json::from_value(arguments)
        .map_err(|error| format!("Invalid ask_user arguments: {error}"))?;
    if questions.is_empty() {
        return Err("ask_user requires at least one question".into());
    }
    for (index, item) in questions.iter().enumerate() {
        let number = index + 1;
        if item.question.trim().is_empty() {
            return Err(format!("Question {number} requires text"));
        }
        if item.options.len() < 2 {
            return Err(format!(
                "Question {number} requires at least two preset options"
            ));
        }
        let mut labels = HashSet::new();
        for option in &item.options {
            let label = option.label.trim();
            if label.eq_ignore_ascii_case("other") {
                return Err(format!(
                    "Question {number} already includes automatic Other input"
                ));
            }
            if label.is_empty() || !labels.insert(label) {
                return Err(format!(
                    "Question {number} requires distinct, non-empty option labels"
                ));
            }
        }
    }
    Ok(questions)
}

fn validate(questions: &[Question], answers: &[Answer]) -> Result<(), String> {
    if answers.len() != questions.len() {
        return Err("Provide one answer per question in order".into());
    }
    for (index, (question, answer)) in questions.iter().zip(answers).enumerate() {
        let number = index + 1;
        let count = answer.selected.len() + usize::from(answer.custom.is_some());
        if count == 0
            || (!question.multi_select && count > 1)
            || answer
                .custom
                .as_ref()
                .is_some_and(|value| value.trim().is_empty())
        {
            return Err(format!(
                "Invalid selection count or empty text for question {number}"
            ));
        }
        let mut seen = HashSet::new();
        for label in &answer.selected {
            if !seen.insert(label) || !question.options.iter().any(|option| option.label == *label)
            {
                return Err(format!("Unknown or duplicate option for question {number}"));
            }
        }
    }
    Ok(())
}

struct Pending {
    prompt: Prompt,
    reply: Option<oneshot::Sender<Response>>,
    cancellation: tokio_util::sync::CancellationToken,
}

#[derive(Default)]
pub struct AskUser {
    next_id: AtomicU64,
    pending: Mutex<Option<Pending>>,
}

impl AskUser {
    pub fn pending(&self) -> Option<Prompt> {
        self.pending
            .lock()
            .expect("prompt lock poisoned")
            .as_ref()
            .filter(|request| request.reply.is_some() && !request.cancellation.is_cancelled())
            .map(|request| request.prompt.clone())
    }

    pub fn respond(&self, request_id: u64, answers: Option<Vec<Answer>>) -> Result<(), String> {
        let mut slot = self.pending.lock().expect("prompt lock poisoned");
        let pending = slot
            .as_mut()
            .filter(|p| {
                p.prompt.request_id == request_id
                    && p.reply.is_some()
                    && !p.cancellation.is_cancelled()
            })
            .ok_or("Question request is no longer pending")?;
        if let Some(answers) = &answers {
            validate(&pending.prompt.questions, answers)?;
        }
        let response = Response {
            cancelled: answers.is_none(),
            answers: answers.unwrap_or_default(),
        };
        pending
            .reply
            .take()
            .expect("validated pending request")
            .send(response)
            .map_err(|_| "Question request ended".into())
    }

    async fn ask(&self, arguments: Value, context: &ToolContext) -> Result<Response, String> {
        let prompt = Prompt {
            questions: questions(arguments)?,
            request_id: self.next_id.fetch_add(1, Ordering::Relaxed) + 1,
            turn_id: context.turn_id,
            call_id: context.call_id.clone(),
        };
        let (reply, receiver) = oneshot::channel();
        {
            let mut slot = self.pending.lock().expect("prompt lock poisoned");
            if slot.is_some() {
                return Err("A question request is already pending".into());
            }
            *slot = Some(Pending {
                prompt: prompt.clone(),
                reply: Some(reply),
                cancellation: context.cancellation.clone(),
            });
        }
        let _guard = PromptGuard {
            tool: self,
            context,
        };
        context.events.send(TurnEvent {
            turn_id: context.turn_id,
            kind: TurnEventKind::AskUserChanged(Some(prompt)),
        });
        receiver.await.map_err(|_| "Question request ended".into())
    }
}

// Turn interruption drops the tool future before it can return a result.
struct PromptGuard<'a> {
    tool: &'a AskUser,
    context: &'a ToolContext,
}

impl Drop for PromptGuard<'_> {
    fn drop(&mut self) {
        self.tool
            .pending
            .lock()
            .expect("prompt lock poisoned")
            .take();
        self.context.events.send(TurnEvent {
            turn_id: self.context.turn_id,
            kind: TurnEventKind::AskUserChanged(None),
        });
    }
}

impl Tool for AskUser {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: ASK_USER_TOOL.into(),
            description: "Ask the user one or more questions. Provide distinct preset choices for each. The UI adds custom input automatically, so omit Other. Answers follow question order.".into(),
            parameters: json!({
                "type": "object", "required": ["questions"], "additionalProperties": false,
                "properties": {
                    "questions": {
                        "type": "array", "minItems": 1,
                        "items": {
                            "type": "object", "required": ["question", "options"], "additionalProperties": false,
                            "properties": {
                                "question": {"type": "string", "minLength": 1},
                                "header": {"type": "string", "description": "Short tab label"},
                                "multi_select": {"type": "boolean", "description": "Allow multiple choices and supplementary text"},
                                "options": {
                                    "type": "array", "minItems": 2,
                                    "items": {
                                        "type": "object", "required": ["label"], "additionalProperties": false,
                                        "properties": {
                                            "label": {"type": "string", "minLength": 1},
                                            "description": {"type": "string"}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let (output, summary, is_error) = match self.ask(arguments, &context).await {
                Ok(response) => {
                    let summary = if response.cancelled {
                        "cancelled"
                    } else {
                        "answered"
                    };
                    (json!(response).to_string(), summary, false)
                }
                Err(message) => (message, "error", true),
            };
            context.emit_output(&output);
            ToolExecution {
                output,
                summary: summary.into(),
                is_error,
                images: Vec::new(),
            }
        })
    }
}

#[cfg(test)]
mod tests;

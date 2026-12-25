use super::types::*;
use crate::{AssistantContent, ImageContent, Message, UserContent};
use jarvix_runtime::ToolResultContent;
macro_rules! mapping {
    ($wire:ident, $native:path, $($case:ident),+) => {
        impl From<$native> for $wire {
            fn from(value: $native) -> Self {
                use $native as Native;
                match value { $(Native::$case => Self::$case),+ }
            }
        }
        impl From<$wire> for $native {
            fn from(value: $wire) -> Self {
                match value { $($wire::$case => Self::$case),+ }
            }
        }
    };
}
mapping!(
    Effort,
    crate::ReasoningEffort,
    Off,
    Low,
    Medium,
    High,
    XHigh,
    Max
);
mapping!(ModelRole, crate::models::ModelRole, Main, Utility);

impl From<crate::models::RoleSelection> for RoleSelection {
    fn from(selection: crate::models::RoleSelection) -> Self {
        Self {
            spec: selection.spec,
            effort: selection.effort.map(Into::into),
            inherited: selection.inherited,
        }
    }
}

mapping!(Mode, crate::RewindMode, ChatAndCode, ChatOnly, CodeOnly);
mapping!(
    Modality,
    crate::config::Modality,
    Text,
    Image,
    Pdf,
    Audio,
    Video
);
mapping!(
    Protocol,
    crate::ProviderProtocol,
    Auto,
    OpenAi,
    OpenAiResponses,
    Anthropic,
    Gemini
);

impl From<crate::ask_user::Prompt> for AskUserPrompt {
    fn from(prompt: crate::ask_user::Prompt) -> Self {
        Self {
            request_id: prompt.request_id.to_string(),
            turn_id: prompt.turn_id.to_string(),
            call_id: prompt.call_id,
            questions: prompt
                .questions
                .into_iter()
                .map(|question| AskUserQuestion {
                    question: question.question,
                    header: question.header,
                    multi_select: question.multi_select,
                    options: question
                        .options
                        .into_iter()
                        .map(|choice| AskUserOption {
                            label: choice.label,
                            description: choice.description,
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

impl From<crate::BtwSnapshot> for BtwSnapshot {
    fn from(snapshot: crate::BtwSnapshot) -> Self {
        Self {
            btw_id: snapshot.id.to_string(),
            model: SelectedModel {
                spec: snapshot.model,
                label: snapshot.model_label,
                effort: snapshot.options.reasoning_effort.map(Into::into),
                supports_images: snapshot.options.supports_images,
            },
            active_turn_id: snapshot.active_turn.map(|id| id.to_string()),
            history: history(snapshot.messages),
        }
    }
}

impl From<crate::models::ModelChoice> for ModelDetail {
    fn from(model: crate::models::ModelChoice) -> Self {
        Self {
            model_id: model.model_id,
            subagent: model.subagent,
            display_name: model.display_name,
            spec: model.spec,
            context_window: model.context_window.map(|n| n.to_string()),
            max_output_tokens: model.max_output_tokens.map(|n| n.to_string()),
            reasoning: model.reasoning,
            reasoning_efforts: model
                .reasoning_efforts
                .into_iter()
                .map(Into::into)
                .collect(),
            input_modalities: model.input_modalities.into_iter().map(Into::into).collect(),
            cost: model.cost.map(|cost| ModelCost {
                input: cost.input.filter(|n| n.is_finite()),
                output: cost.output.filter(|n| n.is_finite()),
                cache_read: cost.cache_read.filter(|n| n.is_finite()),
            }),
        }
    }
}

impl From<ImageContent> for Image {
    fn from(image: ImageContent) -> Self {
        Self {
            media_type: image.media_type,
            data: image.data,
        }
    }
}
pub(super) fn images(items: Vec<Image>) -> Vec<ImageContent> {
    items
        .into_iter()
        .map(|image| ImageContent {
            media_type: image.media_type,
            data: image.data,
            width: None,
            height: None,
        })
        .collect()
}

pub(super) fn user_parts(message: crate::UserMessage) -> Vec<Part> {
    message
        .content
        .into_iter()
        .map(|part| match part {
            UserContent::Text(t) => Part::Text { text: t.text },
            UserContent::Image(i) => Part::Image(i.into()),
        })
        .collect()
}

pub(super) fn history(messages: Vec<Message>) -> Vec<ChatMessage> {
    messages
        .into_iter()
        .map(|message| match message {
            Message::System(m) => ChatMessage::System { text: m.text },
            Message::User(m) => ChatMessage::User {
                content: user_parts(m),
            },
            Message::Assistant(m) => ChatMessage::Assistant {
                content: m
                    .content
                    .into_iter()
                    .filter_map(|part| match part {
                        AssistantContent::Text(t) => Some(Part::Text { text: t.text }),
                        AssistantContent::Thinking(t) => t.text.map(|text| Part::Thinking { text }),
                        AssistantContent::ToolCall(t) => Some(Part::ToolCall {
                            call_id: t.call_id,
                            name: t.name,
                            arguments: t.arguments,
                        }),
                    })
                    .collect(),
            },
            Message::ToolResult(m) => ChatMessage::ToolResult {
                call_id: m.call_id,
                name: m.tool_name,
                is_error: m.is_error,
                content: m
                    .content
                    .into_iter()
                    .map(|part| match part {
                        ToolResultContent::Text(t) => Part::Text { text: t.text },
                        ToolResultContent::Image(i) => Part::Image(i.into()),
                    })
                    .collect(),
            },
        })
        .collect()
}

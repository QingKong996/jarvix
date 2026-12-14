use crate::model::{
    AssistantContent, AssistantMessage, Message, TextContent, ToolResultMessage, UserMessage,
};

const SUMMARIZER_MAX_TOOL_RESULT_CHARS: usize = 24_000;

pub(super) fn sanitize_for_summarizer(messages: &[Message]) -> Vec<Message> {
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        match message {
            Message::Assistant(assistant) => {
                let stripped = strip_thinking(assistant);
                if !stripped.content.is_empty() {
                    out.push(Message::Assistant(stripped));
                }
            }
            Message::ToolResult(result) => {
                out.push(Message::ToolResult(truncate_tool_result_for_summary(
                    result,
                )));
            }
            Message::User(user) => {
                out.push(Message::User(sanitize_user_for_summary(user)));
            }
            Message::System(_) => out.push(message.clone()),
        }
    }
    out
}

pub(super) fn strip_thinking(assistant: &AssistantMessage) -> AssistantMessage {
    let content = assistant
        .content
        .iter()
        .filter(|part| !matches!(part, AssistantContent::Thinking(_)))
        .cloned()
        .collect();
    AssistantMessage { content }
}

pub(super) fn extract_assistant_text(assistant: &AssistantMessage) -> String {
    let mut parts = Vec::new();
    for content in &assistant.content {
        if let AssistantContent::Text(TextContent { text }) = content {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    parts.join("\n")
}

fn sanitize_user_for_summary(user: &UserMessage) -> UserMessage {
    if !user.has_images() {
        return user.clone();
    }
    UserMessage::text(user.inline_text(|idx| format!("[Image #{idx}]")))
}

fn truncate_tool_result_for_summary(result: &ToolResultMessage) -> ToolResultMessage {
    let body = result.text_body();
    let chars: Vec<char> = body.chars().collect();
    if chars.len() <= SUMMARIZER_MAX_TOOL_RESULT_CHARS {
        return ToolResultMessage::text(
            result.call_id.clone(),
            result.tool_name.clone(),
            body,
            result.is_error,
        );
    }
    let keep = SUMMARIZER_MAX_TOOL_RESULT_CHARS / 2;
    let omitted = chars.len() - keep * 2;
    let head: String = chars[..keep].iter().collect();
    let tail: String = chars[chars.len() - keep..].iter().collect();
    ToolResultMessage::text(
        result.call_id.clone(),
        result.tool_name.clone(),
        format!("{head}\n… [{omitted} chars omitted] …\n{tail}"),
        result.is_error,
    )
}

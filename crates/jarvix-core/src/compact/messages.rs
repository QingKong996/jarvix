use crate::{
    AssistantContent, AssistantMessage, Message, TextContent, ToolCallContent, ToolResultMessage,
    UserMessage,
};

const SUMMARIZER_MAX_TOOL_RESULT_CHARS: usize = 24_000;
const SUMMARIZER_MAX_TOOL_ARGS_CHARS: usize = 4_000;

pub(super) fn sanitize_for_summarizer(messages: &[Message]) -> Vec<Message> {
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        match message {
            Message::Assistant(assistant) => {
                let sanitized = sanitize_assistant_for_summary(assistant);
                if !sanitized.content.is_empty() {
                    out.push(Message::Assistant(sanitized));
                }
            }
            Message::ToolResult(result) => {
                out.push(Message::User(UserMessage::text(
                    format_tool_result_for_summary(result),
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

fn sanitize_assistant_for_summary(assistant: &AssistantMessage) -> AssistantMessage {
    let mut content = Vec::with_capacity(assistant.content.len());
    for part in &assistant.content {
        match part {
            AssistantContent::Text(text) => content.push(AssistantContent::Text(text.clone())),
            AssistantContent::ToolCall(call) => {
                content.push(AssistantContent::Text(TextContent {
                    text: format_tool_call_for_summary(call),
                }));
            }
            AssistantContent::Thinking(_) => {}
        }
    }
    AssistantMessage { content }
}

fn format_tool_call_for_summary(call: &ToolCallContent) -> String {
    let args = serde_json::to_string(&call.arguments).unwrap_or_default();
    let args = truncate_chars(&args, SUMMARIZER_MAX_TOOL_ARGS_CHARS);
    format!("[Tool call: {}({})]", call.name, args)
}

fn sanitize_user_for_summary(user: &UserMessage) -> UserMessage {
    if !user.has_images() {
        return user.clone();
    }
    UserMessage::text(user.inline_text(|idx| format!("[Image #{idx}]")))
}

fn format_tool_result_for_summary(result: &ToolResultMessage) -> String {
    let label = if result.is_error {
        "Tool error"
    } else {
        "Tool result"
    };
    let body = truncate_chars(&result.text_body(), SUMMARIZER_MAX_TOOL_RESULT_CHARS);
    format!("[{label} ({}):\n{body}]", result.tool_name)
}

fn truncate_chars(body: &str, max_chars: usize) -> String {
    let chars: Vec<char> = body.chars().collect();
    if chars.len() <= max_chars {
        return body.to_owned();
    }
    let keep = max_chars / 2;
    let omitted = chars.len() - keep * 2;
    let head: String = chars[..keep].iter().collect();
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("{head}\n… [{omitted} chars omitted] …\n{tail}")
}

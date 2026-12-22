#[cfg(test)]
mod tests;

use jarvix_core::{
    AssistantContent, Core, Message, SystemMessage, TextContent, UserMessage,
    is_compaction_summary, subagent::wakeup_parts,
};

use super::Workspace;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkPoint {
    pub message_index: Option<usize>,
    pub turn_number: Option<usize>,
    pub preview: String,
    pub is_latest: bool,
}

#[derive(Debug)]
pub struct ForkResult {
    pub session_id: String,
    pub parent_session_id: String,
    pub history: Vec<Message>,
    pub notice: String,
}

fn real_user(message: &Message) -> Option<&UserMessage> {
    let Message::User(user) = message else {
        return None;
    };
    (user.has_images() || wakeup_parts(&user.text_body()).is_none()).then_some(user)
}

fn assistant_reply_preview(message: &Message) -> Option<String> {
    let Message::Assistant(assistant) = message else {
        return None;
    };
    if assistant.has_tool_calls() {
        return None;
    }
    let preview = assistant
        .content
        .iter()
        .filter_map(|part| match part {
            AssistantContent::Text(TextContent { text }) => Some(text.as_str()),
            _ => None,
        })
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    (!preview.is_empty()).then_some(preview)
}

fn is_final_turn_reply(history: &[Message], index: usize) -> bool {
    if history
        .get(index)
        .and_then(assistant_reply_preview)
        .is_none()
    {
        return false;
    }
    for message in &history[index + 1..] {
        match message {
            Message::User(_) => break,
            Message::Assistant(_) | Message::ToolResult(_) => return false,
            Message::System(_) => {}
        }
    }
    true
}

fn has_forkable_history(history: &[Message]) -> bool {
    history.iter().enumerate().any(|(index, message)| {
        is_final_turn_reply(history, index)
            || real_user(message).is_some()
            || matches!(message, Message::System(system) if is_compaction_summary(&system.text))
    })
}

fn has_trailing_conversation(history: &[Message], index: usize) -> bool {
    history.get(index + 1..).is_some_and(|tail| {
        tail.iter()
            .any(|message| !matches!(message, Message::System(_)))
    })
}

pub(crate) fn list_fork_points(history: &[Message]) -> Vec<ForkPoint> {
    let mut points = Vec::new();
    for (message_index, message) in history.iter().enumerate() {
        if is_final_turn_reply(history, message_index)
            && let Some(preview) = assistant_reply_preview(message)
        {
            points.push(ForkPoint {
                message_index: Some(message_index),
                turn_number: Some(points.len() + 1),
                preview,
                is_latest: false,
            });
        }
    }
    if let Some(last) = points.last_mut() {
        if last
            .message_index
            .is_some_and(|index| !has_trailing_conversation(history, index))
        {
            last.is_latest = true;
        } else {
            points.push(ForkPoint {
                message_index: None,
                turn_number: None,
                preview: "Current conversation".into(),
                is_latest: true,
            });
        }
    } else if has_forkable_history(history) {
        points.push(ForkPoint {
            message_index: None,
            turn_number: None,
            preview: "Current conversation".into(),
            is_latest: true,
        });
    }
    points
}

pub(crate) fn execute_fork(
    workspace: &mut Workspace,
    core: &Core,
    message_index: Option<usize>,
) -> Result<ForkResult, String> {
    let mut history = core.history();
    if !has_forkable_history(&history) {
        return Err("Cannot fork an empty session".into());
    }
    if let Some(index) = message_index {
        if !is_final_turn_reply(&history, index) {
            return Err(format!("Invalid fork point at message index {index}"));
        }
        if has_trailing_conversation(&history, index) {
            history.truncate(index + 1);
            history.push(Message::System(SystemMessage::text(
                "This conversation was forked from an earlier point. Workspace files may contain later edits. Re-read files before making assumptions.",
            )));
        }
    }
    let parent_session_id = workspace.session.id().to_owned();
    let forked = workspace
        .store
        .create_fork(
            &workspace.cwd,
            workspace.session.model(),
            history.clone(),
            parent_session_id.clone(),
        )
        .map_err(|error| error.to_string())?;
    let forked_id = forked.id().to_owned();
    if let Err(error) = workspace.activate(core, forked) {
        let _ = workspace.store.delete_active(&forked_id);
        return Err(error);
    }
    Ok(ForkResult {
        session_id: workspace.session.id().to_owned(),
        notice: format!("· Forked from {:.8}", parent_session_id),
        parent_session_id,
        history,
    })
}

use crate::{ConversationSession, Core, InteractionMode, Tool, UserMessage};
use std::sync::Arc;

mod manager;
mod runner;
mod tools;
mod wait;
mod whiteboard;

#[cfg(test)]
mod tests;
pub use wait::wait_label;

pub use self::{
    manager::{
        LiveStep, LiveStepItem, MainSubagentEvent, SubagentListItem, SubagentManager,
        SubagentModel, SubagentModelContext, SubagentStatus,
    },
    whiteboard::{Whiteboard, WhiteboardBackend, WhiteboardError, WhiteboardLimits},
};

pub const MAIN_AGENT_ID: &str = "main";
pub const MAX_AGENT_DEPTH: usize = 5;
pub const LIST_AGENT_MODELS_TOOL: &str = "list_agent_models";
pub const SPAWN_SUBAGENT_TOOL: &str = "spawn_subagent";
pub const SEND_MESSAGE_TOOL: &str = "send_message";
pub const KILL_SUBAGENT_TOOL: &str = "kill_subagent";
pub const LIST_SUBAGENTS_TOOL: &str = "list_subagents";
pub const WAIT_SUBAGENT_TOOL: &str = "wait_subagent";
pub const WHITEBOARD_READ_TOOL: &str = "whiteboard_read";
pub const WHITEBOARD_APPEND_TOOL: &str = "whiteboard_append";
pub const WHITEBOARD_PATCH_TOOL: &str = "whiteboard_patch";

const AGENT_MESSAGE_PREFIX: &str = "<agent_message ";
const SUBAGENT_EVENT_PREFIX: &str = "<subagent_event ";
const WORKER_CLEANUP: &str = "You may terminate any descendant. Clean up workers that report to you, including those whose parent was terminated. \
    After accepting a result, call `kill_subagent` to free the idle worker's slot before you finish. \
    Keep it only for concrete follow-up via `send_message`, ongoing work such as a live child or a needed background process, or a user request. \
    Check `list_subagents` if new work may have arrived.";
const CLEANUP_HINT: &str = "After review, call `kill_subagent` if still idle and no longer needed.";

pub fn main_agent_system_prompt(base: &str) -> String {
    format!(
        "{base}\n\nCollaboration:\n\
         - Persistent session whiteboard: use `whiteboard_read` (supports optional `start_line`/`end_line`), `whiteboard_append`, and `whiteboard_patch` at any time, even without subagents. If `whiteboard_append` hits the append limit, compact or reorganize entries with `whiteboard_patch`. If `whiteboard_patch` reports a conflict, re-read the whiteboard and retry.\n\
         - You are `main` at depth 1 of {MAX_AGENT_DEPTH}. Use `list_agent_models` and `spawn_subagent` to delegate work. Workers can delegate up to the depth limit. Use `list_subagents` to see the tree and `send_message` to contact any worker.\n\
         - Workers automatically report results to their nearest living ancestor. When only waiting for workers, end your turn with a brief progress update. Incoming messages and results resume you automatically. Use `wait_subagent` for a bounded wait on descendants. Review the results before reporting completion.\n\
         - {WORKER_CLEANUP}\n\
         - Messages wrapped in `<agent_message source=\"subagent\" id=\"...\">` come from subagents rather than the human user."
    )
}

pub fn main_agent_prompt_for_mode(base: &str, mode: InteractionMode) -> String {
    if mode == InteractionMode::Normal {
        return main_agent_system_prompt(base);
    }
    main_agent_system_prompt(&format!(
        "Delegation mode:\n\
         - You coordinate the work. Answer questions directly when the conversation gives you enough information.\n\
         - For workspace inspection, implementation, shell commands or verification, delegate the work even if it is a single task. Only workers can run shell commands and edit project files.\n\
         - Reuse a suitable worker with `send_message`, or call `list_agent_models` and then `spawn_subagent` with an allowed model, the required reasoning effort if listed, and a self-contained task. Give the worker the user's constraints and expected result.\n\
         - Decide which workers to run in parallel. Coordinate edits, account for direct user interventions, wait for results and review the evidence before reporting completion.\n\n{base}"
    ))
}

pub(super) fn subagent_system_prompt(
    base: &str,
    meta: &crate::SubagentSessionMeta,
    agents_prompt: Option<&str>,
) -> String {
    let id = &meta.agent_id;
    let identity = match &meta.name {
        Some(label) => format!("{id} ({label})"),
        None => id.clone(),
    };
    let parent = meta.parent_agent_id();
    let depth = meta.depth();
    let mut out = format!(
        "{base}\n\nSubagent role:\n\
         - You are subagent `{identity}` at depth {depth} of {MAX_AGENT_DEPTH}. Your original parent is `{parent}`.\n\
         - Messages wrapped in `<agent_message source=\"{MAIN_AGENT_ID}\">` come from the main agent, messages wrapped in `<agent_message source=\"subagent\" id=\"...\">` come from another subagent, and unwrapped user messages come directly from the human user.\n\
         - Use `list_subagents` to see the tree, `send_message` to contact `{MAIN_AGENT_ID}` or any other worker across branches and levels, and `whiteboard_read` / `whiteboard_append` / `whiteboard_patch` to share durable findings.\n\
         - State your final result clearly. It is automatically reported to your parent, skipping terminated ancestors up to `main`.\n\
         - To wait for an incoming message or result, call `wait_subagent` with {{}} as your last tool. This pauses your work without reporting completion. A user or agent message wakes you."
    );
    if depth < MAX_AGENT_DEPTH {
        out.push_str("\n- Use `list_agent_models` and `spawn_subagent` to delegate and `wait_subagent` with IDs or a mode for a bounded wait on descendants.\n- ");
        out.push_str(WORKER_CLEANUP);
    }
    if let Some(instructions) = agents_prompt
        && !instructions.trim().is_empty()
    {
        out.push_str("\n\n");
        out.push_str(instructions.trim());
    }
    out
}

pub(super) fn format_agent_message(
    from_id: &str,
    from_name: Option<&str>,
    content: &str,
) -> String {
    if from_id == MAIN_AGENT_ID {
        return format!(
            "{AGENT_MESSAGE_PREFIX}source={}>\n{content}\n</agent_message>",
            encode_attr(MAIN_AGENT_ID)
        );
    }
    let name_attr = match from_name {
        Some(name) => format!(" name={}", encode_attr(name)),
        None => String::new(),
    };
    format!(
        "{AGENT_MESSAGE_PREFIX}source=\"subagent\" id={}{name_attr}>\n{content}\n</agent_message>",
        encode_attr(from_id)
    )
}

pub(super) fn format_subagent_event(
    from_id: &str,
    from_name: Option<&str>,
    event: &str,
    body: &str,
    hint: Option<&str>,
) -> String {
    let name_attr = match from_name {
        Some(name) => format!(" name={}", encode_attr(name)),
        None => String::new(),
    };
    let hint_attr = hint.map_or_else(String::new, |hint| format!(" hint={}", encode_attr(hint)));
    format!(
        "{SUBAGENT_EVENT_PREFIX}from={}{name_attr} event={}{hint_attr}>\n{body}\n</subagent_event>",
        encode_attr(from_id),
        encode_attr(event)
    )
}

pub fn wakeup_parts(text: &str) -> Option<Vec<(String, Option<&str>)>> {
    if text.starts_with("<goal_continuation>\n") {
        return Some(vec![(summarize_main_wakeup_notice(text)?, None)]);
    }
    let mut rest = text.trim();
    let mut parts = Vec::new();
    while !rest.is_empty() {
        let (header, tail) = rest.split_once('\n')?;
        let message = header.starts_with(AGENT_MESSAGE_PREFIX);
        let end = if message {
            "\n</agent_message>"
        } else if header.starts_with(SUBAGENT_EVENT_PREFIX) {
            "\n</subagent_event>"
        } else {
            return None;
        };
        let (body, next) = tail.split_once(end)?;
        parts.push((
            summarize_main_wakeup_notice(header)?,
            message.then_some(body),
        ));
        rest = next.trim_start();
    }
    (!parts.is_empty()).then_some(parts)
}

pub fn summarize_main_wakeup_notice(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.starts_with("<goal_continuation>\n") && trimmed.ends_with("\n</goal_continuation>") {
        return Some(
            if trimmed == crate::goal_prompt(None) {
                "· Goal started"
            } else {
                "· Continuing goal"
            }
            .into(),
        );
    }
    if !trimmed.starts_with(AGENT_MESSAGE_PREFIX) && !trimmed.starts_with(SUBAGENT_EVENT_PREFIX) {
        return None;
    }
    let mut entries = Vec::new();
    for line in trimmed.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(AGENT_MESSAGE_PREFIX) {
            if let Some(header) = rest.strip_suffix('>') {
                let name = extract_attr(header, "name");
                let sender = match extract_attr(header, "source").as_deref() {
                    Some(MAIN_AGENT_ID) => MAIN_AGENT_ID.to_owned(),
                    Some("subagent") => {
                        let id = extract_attr(header, "id")
                            .or_else(|| extract_attr(header, "from"))
                            .unwrap_or_else(|| "subagent".into());
                        format_actor(&id, name.as_deref())
                    }
                    _ => {
                        let from =
                            extract_attr(header, "from").unwrap_or_else(|| "subagent".into());
                        format_actor(&from, name.as_deref())
                    }
                };
                entries.push(format!("Message from {sender}"));
            }
        } else if let Some(rest) = line.strip_prefix(SUBAGENT_EVENT_PREFIX)
            && let Some(header) = rest.strip_suffix('>')
        {
            let from = extract_attr(header, "from").unwrap_or_else(|| "subagent".into());
            let name = extract_attr(header, "name");
            let event = extract_attr(header, "event").unwrap_or_else(|| "updated".into());
            entries.push(format!(
                "Subagent {} {event}",
                format_actor(&from, name.as_deref())
            ));
        }
    }
    match entries.as_slice() {
        [] => None,
        [single] => Some(format!("· {single}")),
        many => Some(format!("· {} updates from subagents", many.len())),
    }
}

fn format_actor(id: &str, name: Option<&str>) -> String {
    match name {
        Some(name) if !name.trim().is_empty() => format!("{id} ({name})"),
        _ => id.to_owned(),
    }
}

fn encode_attr(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("{value:?}"))
}

fn extract_attr(header: &str, key: &str) -> Option<String> {
    let needle = format!("{key}=\"");
    let start = header.find(&needle)? + needle.len() - 1;
    let slice = &header[start..];
    let mut stream = serde_json::Deserializer::from_str(slice).into_iter::<String>();
    stream.next()?.ok()
}

pub struct AgentTools {
    pub system_prompt: String,
    pub tools: Vec<Arc<dyn Tool>>,
}

pub struct SavedSubagent {
    pub model: String,
    pub session: Arc<dyn ConversationSession>,
}

pub trait SubagentHost: Send + Sync {
    fn tools(&self) -> AgentTools;
    fn create_session(
        &self,
        model: &SubagentModel,
        meta: crate::SubagentSessionMeta,
    ) -> Result<Arc<dyn ConversationSession>, CreateSessionError>;
    fn load_session(&self, parent: &str, id: &str) -> Result<Option<SavedSubagent>, String>;
}

pub enum CreateSessionError {
    AlreadyExists,
    Failed(String),
}

pub enum MainAgentState {
    Busy,
    Idle,
}

impl Core {
    pub fn dispatch_inbox(
        &self,
        manager: &SubagentManager,
        active: bool,
        start: impl FnOnce(String) -> Result<(), String>,
    ) -> Result<MainAgentState, String> {
        let items = manager.take_main_inbox();
        if items.is_empty() {
            return Ok(
                if active || manager.has_running() || manager.has_pending_main_inbox() {
                    MainAgentState::Busy
                } else {
                    MainAgentState::Idle
                },
            );
        }
        let body = items
            .iter()
            .map(|item| item.body.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if active {
            if self.deliver_wakeup(UserMessage::text(body)).is_err() {
                manager.requeue_main_inbox_front(items);
            }
        } else if let Err(error) = start(body) {
            manager.requeue_main_inbox_front(items);
            return Err(error);
        }
        Ok(MainAgentState::Busy)
    }
}

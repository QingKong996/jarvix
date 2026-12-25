use std::{
    fmt::Write as _,
    sync::{Arc, Weak},
};

use crate::{ReasoningEffort, Tool, ToolContext, ToolDefinition, ToolExecution};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    KILL_SUBAGENT_TOOL, LIST_AGENT_MODELS_TOOL, LIST_SUBAGENTS_TOOL, MAIN_AGENT_ID,
    SEND_MESSAGE_TOOL, SPAWN_SUBAGENT_TOOL, WHITEBOARD_APPEND_TOOL, WHITEBOARD_PATCH_TOOL,
    WHITEBOARD_READ_TOOL,
    manager::{SubagentManager, SubagentManagerInner, SubagentStatus},
    wait::wait_subagent_tool,
    whiteboard::{Whiteboard, WhiteboardError},
};

// A worker's core is owned by its manager, so its tools must not keep the manager alive.
enum ManagerRef {
    Main(SubagentManager),
    Worker(Weak<SubagentManagerInner>),
}

impl ManagerRef {
    fn get(&self) -> Option<SubagentManager> {
        match self {
            Self::Main(manager) => Some(manager.clone()),
            Self::Worker(manager) => manager.upgrade().map(|inner| SubagentManager { inner }),
        }
    }
}

pub(super) fn main_tools(manager: SubagentManager) -> Vec<Arc<dyn Tool>> {
    let whiteboard = manager.whiteboard();
    vec![
        Arc::new(ListAgentModelsTool(manager.clone())),
        Arc::new(SpawnSubagentTool {
            manager: manager.clone(),
        }),
        Arc::new(SendMessageTool {
            manager: ManagerRef::Main(manager.clone()),
            sender_id: MAIN_AGENT_ID.to_owned(),
        }),
        Arc::new(KillSubagentTool {
            manager: manager.clone(),
        }),
        Arc::new(ListSubagentsTool {
            manager: ManagerRef::Main(manager.clone()),
            requester_id: MAIN_AGENT_ID.to_owned(),
        }),
        wait_subagent_tool(manager),
        Arc::new(WhiteboardReadTool {
            whiteboard: Arc::clone(&whiteboard),
        }),
        Arc::new(WhiteboardAppendTool {
            whiteboard: Arc::clone(&whiteboard),
            author_id: MAIN_AGENT_ID.to_owned(),
        }),
        Arc::new(WhiteboardPatchTool {
            whiteboard,
            author_id: MAIN_AGENT_ID.to_owned(),
        }),
    ]
}

pub(super) fn subagent_tools(manager: &SubagentManager, self_id: String) -> Vec<Arc<dyn Tool>> {
    let whiteboard = manager.whiteboard();
    vec![
        Arc::new(SendMessageTool {
            manager: ManagerRef::Worker(Arc::downgrade(&manager.inner)),
            sender_id: self_id.clone(),
        }),
        Arc::new(ListSubagentsTool {
            manager: ManagerRef::Worker(Arc::downgrade(&manager.inner)),
            requester_id: self_id.clone(),
        }),
        Arc::new(WhiteboardReadTool {
            whiteboard: Arc::clone(&whiteboard),
        }),
        Arc::new(WhiteboardAppendTool {
            whiteboard: Arc::clone(&whiteboard),
            author_id: self_id.clone(),
        }),
        Arc::new(WhiteboardPatchTool {
            whiteboard,
            author_id: self_id,
        }),
    ]
}

struct ListAgentModelsTool(SubagentManager);

impl Tool for ListAgentModelsTool {
    fn supports_parallel(&self, _: &Value) -> bool {
        true
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: LIST_AGENT_MODELS_TOOL.into(),
            description: "List allowed subagent models and supported reasoning efforts.".into(),
            parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            if let Err(error) = serde_json::from_value::<EmptyArgs>(arguments) {
                return tool_error("invalid arguments", error.to_string(), &context);
            }
            let models: Vec<_> = self
                .0
                .models()
                .into_iter()
                .map(|entry| {
                    json!({
                        "display_name": entry.display_name,
                        "model": entry.model,
                        "reasoning_efforts": entry.reasoning_efforts,
                    })
                })
                .collect();
            let summary = format!("{} models", models.len());
            let output = Value::Array(models).to_string();
            context.emit_output(format!("{output}\n"));
            ToolExecution {
                output,
                summary,
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpawnSubagentArgs {
    model: String,
    #[serde(default, deserialize_with = "spawn_effort")]
    reasoning_effort: Option<ReasoningEffort>,
    task: String,
    #[serde(default)]
    name: Option<String>,
}

fn spawn_effort<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<ReasoningEffort>, D::Error> {
    let value = String::deserialize(input)?;
    ReasoningEffort::ALL
        .into_iter()
        .find(|effort| effort.as_str() == value)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom(format!("Unsupported reasoning_effort `{value}`")))
}

struct SpawnSubagentTool {
    manager: SubagentManager,
}

impl Tool for SpawnSubagentTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: SPAWN_SUBAGENT_TOOL.into(),
            description: "Spawn a background subagent to work on a delegated task. Returns its ID immediately without blocking. Subagents cannot spawn further subagents.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "model": {
                        "type": "string",
                        "description": "Allowed provider::model ID from list_agent_models"
                    },
                    "reasoning_effort": {
                        "type": "string",
                        "enum": ReasoningEffort::ALL,
                        "description": "Required when the model lists supported efforts. Omit otherwise."
                    },
                    "task": {
                        "type": "string",
                        "description": "Complete prompt, including task instructions and constraints"
                    },
                    "name": {
                        "type": "string",
                        "description": "Optional short role or label (e.g. 'researcher', 'tester')"
                    }
                },
                "required": ["task", "model"],
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: SpawnSubagentArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string(), &context),
            };
            match self
                .manager
                .spawn(args.task, args.name, &args.model, args.reasoning_effort)
            {
                Ok(spawned) => {
                    let mut output = format!("id: {}\n", spawned.id);
                    let _ = writeln!(output, "model: {}", spawned.model);
                    if let Some(effort) = spawned.reasoning_effort {
                        let _ = writeln!(output, "reasoning_effort: {effort}");
                    }
                    if let Some(name) = &spawned.name {
                        let _ = writeln!(output, "name: {name}");
                    }
                    let _ = write!(output, "status: {}", spawned.status.as_str());
                    context.emit_output(format!("{output}\n"));
                    let summary = match spawned.name {
                        Some(name) => format!("{} ({name})", spawned.id),
                        None => spawned.id,
                    };
                    ToolExecution {
                        output,
                        summary,
                        is_error: false,
                        images: Vec::new(),
                    }
                }
                Err(error) => tool_error("spawn failed", error, &context),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendMessageArgs {
    to: String,
    content: String,
}

struct SendMessageTool {
    manager: ManagerRef,
    sender_id: String,
}

impl Tool for SendMessageTool {
    fn definition(&self) -> ToolDefinition {
        let to_desc = if self.sender_id == MAIN_AGENT_ID {
            "Target subagent ID (e.g. 'sa-1')"
        } else {
            "Recipient ID: 'main' for the parent agent, or another subagent ID (e.g. 'sa-2')"
        };
        ToolDefinition {
            name: SEND_MESSAGE_TOOL.into(),
            description: "Send an asynchronous message to another agent. Delivers into a running turn or wakes an idle/waiting/interrupted/failed recipient.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "to": {
                        "type": "string",
                        "description": to_desc
                    },
                    "content": {
                        "type": "string",
                        "description": "Message body"
                    }
                },
                "required": ["to", "content"],
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: SendMessageArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string(), &context),
            };
            let Some(manager) = self.manager.get() else {
                return tool_error("send failed", "subagent manager closed", &context);
            };
            match manager.send_message(&self.sender_id, &args.to, args.content) {
                Ok(outcome) => {
                    let output = format!(
                        "delivered: true\nfrom: {}\nto: {}\nrecipient_status: {}",
                        outcome.from, outcome.to, outcome.recipient_status
                    );
                    context.emit_output(format!("{output}\n"));
                    ToolExecution {
                        output,
                        summary: format!("→ {}", outcome.to),
                        is_error: false,
                        images: Vec::new(),
                    }
                }
                Err(error) => tool_error("send failed", error, &context),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KillSubagentArgs {
    id: String,
}

struct KillSubagentTool {
    manager: SubagentManager,
}

impl Tool for KillSubagentTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: KILL_SUBAGENT_TOOL.into(),
            description: "Permanently terminate a subagent and stop any background shell processes it started.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": {
                        "type": "string",
                        "description": "Subagent ID to terminate"
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: KillSubagentArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string(), &context),
            };
            match self.manager.kill(&args.id) {
                Ok(outcome) => {
                    let output = format!(
                        "id: {}\nprevious_status: {}\nstatus: killed",
                        outcome.id,
                        outcome.previous_status.as_str()
                    );
                    context.emit_output(format!("{output}\n"));
                    ToolExecution {
                        output,
                        summary: format!("killed {}", outcome.id),
                        is_error: false,
                        images: Vec::new(),
                    }
                }
                Err(error) => tool_error("kill failed", error, &context),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

struct ListSubagentsTool {
    manager: ManagerRef,
    requester_id: String,
}

impl Tool for ListSubagentsTool {
    fn supports_parallel(&self, _arguments: &Value) -> bool {
        true
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: LIST_SUBAGENTS_TOOL.into(),
            description:
                "List subagents in the current session along with their current status and summary."
                    .into(),
            parameters: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            if let Err(error) = serde_json::from_value::<EmptyArgs>(arguments) {
                return tool_error("invalid arguments", error.to_string(), &context);
            }
            let Some(manager) = self.manager.get() else {
                return tool_error("list failed", "subagent manager closed", &context);
            };
            let items = manager.list(&self.requester_id);
            if items.is_empty() {
                let output = "(no subagents)".to_owned();
                context.emit_output(format!("{output}\n"));
                return ToolExecution {
                    output,
                    summary: "0 subagents".into(),
                    is_error: false,
                    images: Vec::new(),
                };
            }

            let running = items
                .iter()
                .filter(|item| item.status == SubagentStatus::Running)
                .count();
            let mut output = String::new();
            for item in &items {
                let _ = write!(output, "- {}", item.id);
                if let Some(name) = &item.name {
                    let _ = write!(output, " ({name})");
                }
                if item.is_self {
                    output.push_str(" [self]");
                }
                let _ = write!(
                    output,
                    " · status: {} · turns: {}",
                    item.status.as_str(),
                    item.turns_completed
                );
                if let Some(activity) = &item.current_activity {
                    let _ = write!(output, " · activity: {activity}");
                }
                output.push('\n');
                if !item.task_preview.is_empty() {
                    let _ = writeln!(output, "  task: {}", item.task_preview);
                }
                if let Some(error) = &item.last_error {
                    let _ = writeln!(output, "  error: {error}");
                } else if item.status != SubagentStatus::Running
                    && let Some(reply) = &item.last_reply_preview
                    && !reply.is_empty()
                {
                    let _ = writeln!(output, "  last_reply: {reply}");
                }
            }
            if output.ends_with('\n') {
                output.pop();
            }
            context.emit_output(format!("{output}\n"));
            let summary = if running > 0 {
                format!("{} total · {running} running", items.len())
            } else if items.len() == 1 {
                "1 subagent".into()
            } else {
                format!("{} subagents", items.len())
            };
            ToolExecution {
                output,
                summary,
                is_error: false,
                images: Vec::new(),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WhiteboardReadArgs {
    #[serde(default)]
    start_line: Option<usize>,
    #[serde(default)]
    end_line: Option<usize>,
}

struct WhiteboardReadTool {
    whiteboard: Arc<Whiteboard>,
}

impl Tool for WhiteboardReadTool {
    fn supports_parallel(&self, _arguments: &Value) -> bool {
        true
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: WHITEBOARD_READ_TOOL.into(),
            description: "Read the persistent session whiteboard. Optionally specify 1-based inclusive start_line and/or end_line to inspect only part of the whiteboard.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "start_line": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional 1-based inclusive start line"
                    },
                    "end_line": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional 1-based inclusive end line"
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: WhiteboardReadArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string(), &context),
            };
            match self.whiteboard.read(args.start_line, args.end_line) {
                Ok(result) => {
                    let range = if result.start_line == 0 {
                        format!("0 / {}", result.total_lines)
                    } else {
                        format!(
                            "{}-{} / {}",
                            result.start_line, result.end_line, result.total_lines
                        )
                    };
                    let mut output = format!(
                        "version: {}\nbytes: {} / {} (hard_limit: {})\nlines: {range}",
                        result.version,
                        result.bytes,
                        result.append_limit_bytes,
                        result.hard_limit_bytes,
                    );
                    if let Some(author) = &result.last_updated_by {
                        let _ = write!(output, "\nlast_updated_by: {author}");
                    }
                    if result.content.is_empty() {
                        output.push_str("\ncontent:\n(empty)");
                    } else {
                        let _ = write!(output, "\ncontent:\n{}", result.content);
                    }
                    context.emit_output(format!("{output}\n"));
                    let summary = if result.total_lines == 0 {
                        format!("v{} · empty", result.version)
                    } else if result.start_line == 0 {
                        format!(
                            "v{} · out of range ({} lines)",
                            result.version, result.total_lines
                        )
                    } else if result.start_line == 1 && result.end_line == result.total_lines {
                        format!("v{} · {} lines", result.version, result.total_lines)
                    } else {
                        format!(
                            "v{} · L{}-L{} / {}",
                            result.version, result.start_line, result.end_line, result.total_lines
                        )
                    };
                    ToolExecution {
                        output,
                        summary,
                        is_error: false,
                        images: Vec::new(),
                    }
                }
                Err(error) => whiteboard_error(error, &context),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WhiteboardAppendArgs {
    content: String,
}

struct WhiteboardAppendTool {
    whiteboard: Arc<Whiteboard>,
    author_id: String,
}

impl Tool for WhiteboardAppendTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: WHITEBOARD_APPEND_TOOL.into(),
            description: "Atomically append text to the end of the persistent session whiteboard. Fails if appending would exceed the append size limit (compact via whiteboard_patch instead).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "content": {
                        "type": "string",
                        "description": "Text to append to the whiteboard"
                    }
                },
                "required": ["content"],
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: WhiteboardAppendArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string(), &context),
            };
            match self.whiteboard.append(&self.author_id, &args.content) {
                Ok(result) => {
                    let output = format!(
                        "version: {}\nbytes: {} / {} (hard_limit: {})\ntotal_lines: {}",
                        result.version,
                        result.bytes,
                        result.append_limit_bytes,
                        result.hard_limit_bytes,
                        result.total_lines
                    );
                    context.emit_output(format!("{output}\n"));
                    ToolExecution {
                        output,
                        summary: format!("v{} · {} lines", result.version, result.total_lines),
                        is_error: false,
                        images: Vec::new(),
                    }
                }
                Err(error) => whiteboard_error(error, &context),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WhiteboardPatchArgs {
    patch: String,
    #[serde(default)]
    expected_version: Option<u64>,
}

struct WhiteboardPatchTool {
    whiteboard: Arc<Whiteboard>,
    author_id: String,
}

impl Tool for WhiteboardPatchTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: WHITEBOARD_PATCH_TOOL.into(),
            description: "Apply an apply_patch-style diff to edit or compact the persistent session whiteboard in place. Accepts bare `@@` hunks (` ` context, `-` removed, `+` added) or a single-target `*** Begin Patch` / `*** Update File: whiteboard` / `*** End Patch` block. Fails with a conflict error if expected_version or context lines do not match.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "patch": {
                        "type": "string",
                        "description": "apply_patch-style hunk diff to apply to the whiteboard"
                    },
                    "expected_version": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional whiteboard version from whiteboard_read for conflict detection"
                    }
                },
                "required": ["patch"],
                "additionalProperties": false
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: WhiteboardPatchArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string(), &context),
            };
            match self
                .whiteboard
                .patch(&self.author_id, &args.patch, args.expected_version)
            {
                Ok(result) => {
                    let output = format!(
                        "version: {}\nbytes: {} / {} (hard_limit: {})\ntotal_lines: {}",
                        result.version,
                        result.bytes,
                        result.append_limit_bytes,
                        result.hard_limit_bytes,
                        result.total_lines
                    );
                    context.emit_output(format!("{output}\n"));
                    ToolExecution {
                        output,
                        summary: format!("v{} · {} lines", result.version, result.total_lines),
                        is_error: false,
                        images: Vec::new(),
                    }
                }
                Err(error) => whiteboard_error(error, &context),
            }
        })
    }
}

fn whiteboard_error(error: WhiteboardError, context: &ToolContext) -> ToolExecution {
    let summary = match &error {
        WhiteboardError::VersionConflict { .. } | WhiteboardError::PatchConflict { .. } => {
            "conflict"
        }
        WhiteboardError::AppendLimitExceeded { .. } => "append limit",
        WhiteboardError::HardLimitExceeded { .. } => "hard limit",
        WhiteboardError::InvalidPatch(_) => "invalid patch",
        WhiteboardError::InvalidLineRange(_) | WhiteboardError::EmptyContent => "invalid arguments",
        WhiteboardError::Persistence(_) => "save failed",
    };
    tool_error(summary, error.to_string(), context)
}

pub(super) fn tool_error(
    summary: impl Into<String>,
    message: impl Into<String>,
    context: &ToolContext,
) -> ToolExecution {
    let output = format!("error: {}", message.into());
    context.emit_output(format!("{output}\n"));
    ToolExecution {
        output,
        summary: summary.into(),
        is_error: true,
        images: Vec::new(),
    }
}

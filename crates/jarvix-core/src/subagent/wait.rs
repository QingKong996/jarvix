use std::{fmt::Write as _, sync::Arc, time::Duration};

use crate::{Tool, ToolContext, ToolDefinition, ToolExecution};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{self, Instant};

use super::{
    CLEANUP_HINT, MAIN_AGENT_ID, MAX_AGENT_DEPTH, WAIT_SUBAGENT_TOOL,
    manager::{
        MAX_STORED_REPLY_BYTES, SubagentManager, SubagentManagerInner, SubagentStatus,
        SubagentTable,
    },
    tools::{ManagerRef, tool_error},
};
use crate::truncate_middle_out;

pub fn wait_label(arguments: &Value) -> String {
    let mode = arguments["mode"].as_str().unwrap_or("all");
    match arguments["ids"].as_array() {
        Some(ids) => {
            let targets = ids
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            if ids.len() == 1 {
                targets
            } else {
                format!("{mode} · {targets}")
            }
        }
        None => mode.to_owned(),
    }
}

const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;
const MAX_WAIT_TIMEOUT_MS: u64 = 600_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitMode {
    #[default]
    All,
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitSubagentSnapshot {
    pub id: String,
    pub name: Option<String>,
    pub status: SubagentStatus,
    pub suggest_cleanup: bool,
    pub current_activity: Option<String>,
    pub turns_completed: u64,
    pub last_reply: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitOutcome {
    pub timed_out: bool,
    pub entries: Vec<WaitSubagentSnapshot>,
}

struct WaitGuard {
    inner: Arc<SubagentManagerInner>,
    ids: Vec<String>,
    caller: String,
    delivered: bool,
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        if !self.delivered {
            let mut table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            self.inner
                .finish_wait(&mut table, &self.caller, &self.ids, false);
        }
    }
}

impl SubagentManager {
    pub(super) async fn wait(
        &self,
        caller: &str,
        ids: Option<Vec<String>>,
        mode: WaitMode,
        timeout: Duration,
    ) -> Result<WaitOutcome, String> {
        let deadline = Instant::now() + timeout;
        let mut guard = {
            let mut table = self
                .inner
                .table
                .lock()
                .expect("subagent table lock poisoned");
            table.caller(caller)?;
            let ids = resolve_target_ids(&table, caller, ids)?;
            for slot in &mut table.slots {
                if ids.contains(&slot.meta.agent_id) {
                    slot.waiters.push(caller.to_owned());
                }
            }
            WaitGuard {
                inner: Arc::clone(&self.inner),
                ids,
                caller: caller.to_owned(),
                delivered: false,
            }
        };
        loop {
            let notified = self.inner.state_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut table = self
                    .inner
                    .table
                    .lock()
                    .expect("subagent table lock poisoned");
                table.caller(caller)?;
                let satisfied = is_satisfied(&table, caller, &guard.ids, mode);
                if satisfied || Instant::now() >= deadline {
                    let entries = snapshot_targets(&table, caller, &guard.ids);
                    self.inner.finish_wait(&mut table, caller, &guard.ids, true);
                    guard.delivered = true;
                    return Ok(WaitOutcome {
                        timed_out: !satisfied,
                        entries,
                    });
                }
            }
            let _ = time::timeout_at(deadline, notified).await;
        }
    }
}

fn resolve_target_ids(
    table: &SubagentTable,
    caller: &str,
    ids: Option<Vec<String>>,
) -> Result<Vec<String>, String> {
    let Some(raw_ids) = ids else {
        let active: Vec<String> = table
            .slots
            .iter()
            .filter(|slot| {
                slot.is_descendant_of(caller)
                    && matches!(
                        slot.status,
                        SubagentStatus::Running | SubagentStatus::Waiting
                    )
            })
            .map(|slot| slot.meta.agent_id.clone())
            .collect();
        if !active.is_empty() {
            return Ok(active);
        }
        return Ok(table
            .slots
            .iter()
            .filter(|slot| slot.is_descendant_of(caller) && slot.status != SubagentStatus::Killed)
            .map(|slot| slot.meta.agent_id.clone())
            .collect());
    };

    if raw_ids.is_empty() {
        return Err("ids must not be empty when specified".into());
    }

    let mut resolved = Vec::with_capacity(raw_ids.len());
    for raw in raw_ids {
        let id = raw.trim();
        if id.is_empty() {
            return Err("subagent id must not be empty".into());
        }
        let slot = table
            .slots
            .iter()
            .find(|slot| slot.meta.agent_id == id)
            .ok_or_else(|| format!("unknown subagent `{id}`"))?;
        slot.ensure_descendant(caller)?;
        if !resolved.iter().any(|seen| seen == id) {
            resolved.push(id.to_owned());
        }
    }
    Ok(resolved)
}

fn is_target_settled(table: &SubagentTable, caller: &str, id: &str) -> bool {
    let Some(slot) = table.slots.iter().find(|slot| slot.meta.agent_id == id) else {
        return true;
    };
    match slot.status {
        SubagentStatus::Running => false,
        SubagentStatus::Waiting => !table
            .slots
            .iter()
            .any(|other| other.is_descendant_of(caller) && other.status == SubagentStatus::Running),
        SubagentStatus::Idle
        | SubagentStatus::Failed
        | SubagentStatus::Interrupted
        | SubagentStatus::Killed => true,
    }
}

fn is_satisfied(table: &SubagentTable, caller: &str, ids: &[String], mode: WaitMode) -> bool {
    if ids.is_empty() {
        return true;
    }
    match mode {
        WaitMode::All => ids.iter().all(|id| is_target_settled(table, caller, id)),
        WaitMode::Any => ids.iter().any(|id| is_target_settled(table, caller, id)),
    }
}

fn snapshot_targets(
    table: &SubagentTable,
    caller: &str,
    ids: &[String],
) -> Vec<WaitSubagentSnapshot> {
    ids.iter()
        .map(|id| {
            let Some(index) = table
                .slots
                .iter()
                .position(|slot| slot.meta.agent_id == *id)
            else {
                return WaitSubagentSnapshot {
                    id: id.clone(),
                    name: None,
                    status: SubagentStatus::Killed,
                    suggest_cleanup: false,
                    current_activity: None,
                    turns_completed: 0,
                    last_reply: None,
                    last_error: None,
                };
            };
            let slot = &table.slots[index];
            WaitSubagentSnapshot {
                id: slot.meta.agent_id.clone(),
                name: slot.meta.name.clone(),
                status: slot.status,
                suggest_cleanup: table.is_idle_leaf(slot)
                    && table.report_recipient(index) == caller,
                current_activity: slot.current_activity.clone(),
                turns_completed: slot.turns_completed,
                last_reply: slot.last_reply.clone(),
                last_error: slot.last_error.clone(),
            }
        })
        .collect()
}

pub(super) fn wait_subagent_tool(
    manager: ManagerRef,
    caller: String,
    depth: usize,
) -> Arc<dyn Tool> {
    Arc::new(WaitSubagentTool {
        manager,
        caller,
        depth,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitSubagentArgs {
    #[serde(default)]
    ids: Option<Vec<String>>,
    #[serde(default)]
    mode: WaitMode,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

struct WaitSubagentTool {
    manager: ManagerRef,
    caller: String,
    depth: usize,
}

const WAIT_FOR_MESSAGE: &str = "Call with {} as your last tool to pause until the next user message, agent message or result. No completion report is sent.";
const WAIT_FOR_DESCENDANTS: &str = "Wait for descendants to finish, fail, be interrupted or be killed. Returns statuses and results, waiting if all remaining descendants need input, or timed_out if the timeout elapses.";

impl Tool for WaitSubagentTool {
    fn waits_for_input(&self, arguments: &Value) -> bool {
        self.caller != MAIN_AGENT_ID && arguments.as_object().is_some_and(|args| args.is_empty())
    }

    fn definition(&self) -> ToolDefinition {
        if self.depth >= MAX_AGENT_DEPTH {
            return ToolDefinition {
                name: WAIT_SUBAGENT_TOOL.into(),
                description: WAIT_FOR_MESSAGE.into(),
                parameters: json!({"type": "object", "properties": {}, "additionalProperties": false}),
            };
        }
        let description = if self.caller == MAIN_AGENT_ID {
            WAIT_FOR_DESCENDANTS.to_owned()
        } else {
            format!("{WAIT_FOR_MESSAGE} With arguments: {WAIT_FOR_DESCENDANTS}")
        };
        ToolDefinition {
            name: WAIT_SUBAGENT_TOOL.into(),
            description,
            parameters: json!({
                "type": "object",
                "properties": {
                    "ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "description": "Optional list of subagent IDs to wait for; defaults to your active descendants"
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["all", "any"],
                        "description": "Wait until 'all' target subagents settle (default) or return as soon as 'any' target settles"
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_WAIT_TIMEOUT_MS,
                        "description": "Optional timeout in milliseconds (default 30000, max 600000)"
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
            if self.waits_for_input(&arguments) {
                return ToolExecution {
                    output: "Waiting for a message.".into(),
                    summary: "Waiting for a message".into(),
                    is_error: false,
                    images: Vec::new(),
                };
            }
            if self.depth >= MAX_AGENT_DEPTH {
                return tool_error(
                    "invalid arguments",
                    "Only an empty object is allowed at the depth limit",
                    &context,
                );
            }
            let args: WaitSubagentArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => {
                    return tool_error("invalid arguments", error.to_string(), &context);
                }
            };
            let timeout_ms = args.timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS);
            if !(1..=MAX_WAIT_TIMEOUT_MS).contains(&timeout_ms) {
                return tool_error(
                    "invalid arguments",
                    format!("timeout_ms must be between 1 and {MAX_WAIT_TIMEOUT_MS}"),
                    &context,
                );
            }
            let Some(manager) = self.manager.get() else {
                return tool_error("wait failed", "subagent manager closed", &context);
            };
            tokio::select! {
                biased;
                _ = context.cancellation().cancelled() => tool_error("cancelled", "subagent wait cancelled", &context),
                result = manager.wait(&self.caller, args.ids, args.mode, Duration::from_millis(timeout_ms)) => match result {
                    Ok(outcome) => format_wait_outcome(&outcome, &context),
                    Err(message) => tool_error("wait failed", message, &context),
                }
            }
        })
    }
}

fn format_wait_outcome(outcome: &WaitOutcome, context: &ToolContext) -> ToolExecution {
    let mut output = format!("timed_out: {}", outcome.timed_out);
    if outcome.entries.is_empty() {
        output.push_str("\n(no subagents)");
        context.emit_output(format!("{output}\n"));
        return ToolExecution {
            output,
            summary: "0 subagents".into(),
            is_error: false,
            images: Vec::new(),
        };
    }

    let per_reply_budget =
        (MAX_STORED_REPLY_BYTES / outcome.entries.len().max(1)).clamp(2048, MAX_STORED_REPLY_BYTES);
    let mut cleanup_ids = Vec::new();
    for item in &outcome.entries {
        if item.suggest_cleanup {
            cleanup_ids.push(item.id.as_str());
        }
        let _ = write!(output, "\n- {}", item.id);
        if let Some(name) = &item.name {
            let _ = write!(output, " ({name})");
        }
        let _ = write!(
            output,
            " · status: {} · turns: {}",
            item.status.as_str(),
            item.turns_completed
        );
        if item.status == SubagentStatus::Running
            && let Some(activity) = &item.current_activity
        {
            let _ = write!(output, " · activity: {activity}");
        }
        if let Some(error) = &item.last_error {
            let _ = write!(output, "\n  error: {error}");
        } else if item.status != SubagentStatus::Running
            && let Some(reply) = &item.last_reply
            && !reply.trim().is_empty()
        {
            let body = truncate_middle_out(reply, per_reply_budget);
            output.push_str("\n  reply:");
            for line in body.lines() {
                let _ = write!(output, "\n    {line}");
            }
        }
    }

    if !cleanup_ids.is_empty() {
        let _ = write!(output, "\n{} · {CLEANUP_HINT}", cleanup_ids.join(", "));
    }
    context.emit_output(format!("{output}\n"));
    let any_failed = outcome
        .entries
        .iter()
        .any(|item| item.status == SubagentStatus::Failed);
    let summary = format_wait_summary(outcome);
    ToolExecution {
        output,
        summary,
        is_error: any_failed,
        images: Vec::new(),
    }
}

fn format_wait_summary(outcome: &WaitOutcome) -> String {
    if let [single] = outcome.entries.as_slice() {
        let status = format!("{} {}", single.id, single.status.as_str());
        return if outcome.timed_out {
            format!("timed out · {status}")
        } else {
            status
        };
    }

    let order = [
        SubagentStatus::Failed,
        SubagentStatus::Idle,
        SubagentStatus::Running,
        SubagentStatus::Waiting,
        SubagentStatus::Interrupted,
        SubagentStatus::Killed,
    ];
    let mut parts = Vec::new();
    for status in order {
        let count = outcome
            .entries
            .iter()
            .filter(|item| item.status == status)
            .count();
        if count > 0 {
            parts.push(format!("{count} {}", status.as_str()));
        }
    }
    let body = parts.join(" · ");
    if outcome.timed_out {
        if body.is_empty() {
            "timed out".into()
        } else {
            format!("timed out · {body}")
        }
    } else {
        body
    }
}

use std::{fmt::Write as _, sync::Arc, time::Duration};

use futures_util::future::BoxFuture;
use jarvix_core::{Tool, ToolContext, ToolDefinition, ToolExecution};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{self, Instant};

use super::{
    WAIT_SUBAGENT_TOOL,
    manager::{
        MAX_STORED_REPLY_BYTES, SubagentManager, SubagentManagerInner, SubagentStatus,
        SubagentTable,
    },
    tools::tool_error,
};
use crate::shell::truncate_middle_out;

pub(crate) fn wait_label(arguments: &Value) -> String {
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
pub(crate) enum WaitMode {
    #[default]
    All,
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitSubagentSnapshot {
    pub(crate) id: String,
    pub(crate) name: Option<String>,
    pub(crate) status: SubagentStatus,
    pub(crate) current_activity: Option<String>,
    pub(crate) turns_completed: u64,
    pub(crate) last_reply: Option<String>,
    pub(crate) last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WaitOutcome {
    pub(crate) timed_out: bool,
    pub(crate) entries: Vec<WaitSubagentSnapshot>,
}

struct WaitGuard {
    inner: Arc<SubagentManagerInner>,
    ids: Vec<String>,
    delivered: bool,
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        if !self.delivered {
            self.inner.cancel_wait(&self.ids);
        }
    }
}

impl SubagentManager {
    pub(super) async fn wait(
        &self,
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
            let ids = resolve_target_ids(&table, ids)?;
            for slot in &mut table.slots {
                if ids.contains(&slot.id) {
                    slot.waiters += 1;
                }
            }
            WaitGuard {
                inner: Arc::clone(&self.inner),
                ids,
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
                let satisfied = is_satisfied(&table, &guard.ids, mode);
                if satisfied || Instant::now() >= deadline {
                    let entries = snapshot_targets(&table, &guard.ids);
                    for slot in &mut table.slots {
                        if guard.ids.contains(&slot.id) {
                            slot.deferred_notice = None;
                            slot.waiters = slot.waiters.saturating_sub(1);
                        }
                    }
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
    ids: Option<Vec<String>>,
) -> Result<Vec<String>, String> {
    let Some(raw_ids) = ids else {
        let active: Vec<String> = table
            .slots
            .iter()
            .filter(|slot| {
                matches!(
                    slot.status,
                    SubagentStatus::Running | SubagentStatus::Waiting
                )
            })
            .map(|slot| slot.id.clone())
            .collect();
        if !active.is_empty() {
            return Ok(active);
        }
        return Ok(table
            .slots
            .iter()
            .filter(|slot| slot.status != SubagentStatus::Killed)
            .map(|slot| slot.id.clone())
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
        if !table.slots.iter().any(|slot| slot.id == id) {
            return Err(format!("unknown subagent `{id}`"));
        }
        if !resolved.iter().any(|seen| seen == id) {
            resolved.push(id.to_owned());
        }
    }
    Ok(resolved)
}

fn is_target_settled(table: &SubagentTable, id: &str) -> bool {
    let Some(slot) = table.slots.iter().find(|slot| slot.id == id) else {
        return true;
    };
    match slot.status {
        SubagentStatus::Running => false,
        SubagentStatus::Waiting => !table
            .slots
            .iter()
            .any(|other| other.status == SubagentStatus::Running),
        SubagentStatus::Idle
        | SubagentStatus::Failed
        | SubagentStatus::Interrupted
        | SubagentStatus::Killed => true,
    }
}

fn is_satisfied(table: &SubagentTable, ids: &[String], mode: WaitMode) -> bool {
    if ids.is_empty() {
        return true;
    }
    match mode {
        WaitMode::All => ids.iter().all(|id| is_target_settled(table, id)),
        WaitMode::Any => ids.iter().any(|id| is_target_settled(table, id)),
    }
}

fn snapshot_targets(table: &SubagentTable, ids: &[String]) -> Vec<WaitSubagentSnapshot> {
    ids.iter()
        .map(|id| match table.slots.iter().find(|slot| slot.id == *id) {
            Some(slot) => WaitSubagentSnapshot {
                id: slot.id.clone(),
                name: slot.name.clone(),
                status: slot.status,
                current_activity: slot.current_activity.clone(),
                turns_completed: slot.turns_completed,
                last_reply: slot.last_reply.clone(),
                last_error: slot.last_error.clone(),
            },
            None => WaitSubagentSnapshot {
                id: id.clone(),
                name: None,
                status: SubagentStatus::Killed,
                current_activity: None,
                turns_completed: 0,
                last_reply: None,
                last_error: None,
            },
        })
        .collect()
}

pub(super) fn wait_subagent_tool(manager: SubagentManager) -> Arc<dyn Tool> {
    Arc::new(WaitSubagentTool { manager })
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
    manager: SubagentManager,
}

impl Tool for WaitSubagentTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: WAIT_SUBAGENT_TOOL.into(),
            description: "Wait for one or more subagents to finish (idle), fail, be interrupted, or be killed. If all remaining agents are waiting on peers, returns waiting so you can intervene. Returns their statuses and final replies or errors, or reports timed_out: true if timeout_ms elapses while still running.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "description": "Optional list of subagent IDs to wait for; defaults to all currently active subagents"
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
            tokio::select! {
                biased;
                _ = context.cancellation().cancelled() => tool_error("cancelled", "subagent wait cancelled", &context),
                result = self.manager.wait(args.ids, args.mode, Duration::from_millis(timeout_ms)) => match result {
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
    for item in &outcome.entries {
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

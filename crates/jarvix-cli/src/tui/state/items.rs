use std::time::{Duration, Instant};

use jarvix_core::TurnExitReason;
use serde_json::Value;

use crate::{
    apply_patch::{APPLY_PATCH_TOOL, preview_patch_diff},
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
    view_image::VIEW_IMAGE_TOOL,
};

#[derive(Default)]
pub(crate) struct Exchange {
    pub(crate) prompt: String,
    pub(crate) image_count: usize,
    pub(crate) items: Vec<ExchangeItem>,
    pub(crate) step_items_mark: usize,
    pub(crate) exit: Option<TurnExitReason>,
    pub(crate) skipped_output: bool,
    pub(crate) started_at: Option<Instant>,
    pub(crate) worked: Option<Duration>,
}

pub(crate) enum ExchangeItem {
    Thinking(String),
    Reply(String),
    ToolCall(ToolCard),
    Notice(String),
}

pub(crate) struct ToolCard {
    pub(crate) call_id: String,
    pub(crate) kind: ToolCardKind,
    pub(crate) output: String,
    pub(crate) status: ToolCardStatus,
}

pub(crate) enum ToolCardKind {
    ExecCommand {
        command: String,
        working_dir: String,
        session_id: Option<u64>,
    },
    WriteStdin {
        session_id: u64,
        command: Option<String>,
        input: String,
    },
    ApplyPatch {
        diff: String,
    },
    ViewImage {
        path: String,
    },
    Other {
        name: String,
        arguments: String,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum ToolCardStatus {
    Running,
    Finished { summary: String, is_error: bool },
}

impl ToolCard {
    pub(crate) fn from_call(call_id: String, name: &str, arguments: &Value) -> Self {
        let kind = match name {
            EXEC_COMMAND_TOOL => ToolCardKind::ExecCommand {
                command: arguments
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                working_dir: arguments
                    .get("working_dir")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                session_id: None,
            },
            WRITE_STDIN_TOOL => ToolCardKind::WriteStdin {
                session_id: arguments
                    .get("session_id")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
                command: None,
                input: arguments
                    .get("input")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            APPLY_PATCH_TOOL => {
                let input = arguments
                    .get("input")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                ToolCardKind::ApplyPatch {
                    diff: preview_patch_diff(input),
                }
            }
            VIEW_IMAGE_TOOL => ToolCardKind::ViewImage {
                path: arguments
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            _ => ToolCardKind::Other {
                name: name.to_owned(),
                arguments: arguments.to_string(),
            },
        };
        Self {
            call_id,
            kind,
            output: String::new(),
            status: ToolCardStatus::Running,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        matches!(self.status, ToolCardStatus::Running)
    }

    pub(crate) fn is_error(&self) -> bool {
        matches!(self.status, ToolCardStatus::Finished { is_error: true, .. })
    }

    pub(crate) fn body_text(&self) -> (&str, bool) {
        match &self.kind {
            ToolCardKind::ApplyPatch { diff } if !self.is_error() && !diff.is_empty() => {
                (diff, true)
            }
            _ => (&self.output, false),
        }
    }

    pub(super) fn record_running_summary(&mut self, summary: &str) {
        if let ToolCardKind::ExecCommand {
            session_id: slot, ..
        } = &mut self.kind
            && let Some(id) = parse_running_session_id(summary)
        {
            *slot = Some(id);
        }
    }

    pub(super) fn record_running_output(&mut self, output: &str) {
        if let ToolCardKind::ExecCommand {
            session_id: slot, ..
        } = &mut self.kind
            && let Some(id) = parse_output_session_id(output)
        {
            *slot = Some(id);
        }
    }

    pub(super) fn link_shell_command(&mut self, exchanges: &[Exchange]) {
        if let ToolCardKind::WriteStdin {
            session_id,
            command,
            ..
        } = &mut self.kind
        {
            *command = find_shell_command(exchanges, *session_id);
        }
    }
}

fn parse_running_session_id(summary: &str) -> Option<u64> {
    summary.strip_prefix("running · session ")?.parse().ok()
}

fn parse_output_session_id(output: &str) -> Option<u64> {
    let mut lines = output.lines();
    if lines.next()? != "status: running" {
        return None;
    }
    lines.next()?.strip_prefix("session_id: ")?.parse().ok()
}

fn find_shell_command(exchanges: &[Exchange], target_session_id: u64) -> Option<String> {
    exchanges.iter().rev().find_map(|exchange| {
        exchange.items.iter().rev().find_map(|item| match item {
            ExchangeItem::ToolCall(card) => match &card.kind {
                ToolCardKind::ExecCommand {
                    command,
                    session_id: Some(id),
                    ..
                } if *id == target_session_id && !command.is_empty() => Some(command.clone()),
                _ => None,
            },
            _ => None,
        })
    })
}

impl Exchange {
    pub(crate) fn append_thinking(&mut self, delta: &str) {
        if let Some(ExchangeItem::Thinking(text)) = self.items.last_mut() {
            text.push_str(delta);
        } else {
            self.items.push(ExchangeItem::Thinking(delta.to_owned()));
        }
    }

    pub(crate) fn append_reply(&mut self, delta: &str) {
        if let Some(ExchangeItem::Reply(text)) = self.items.last_mut() {
            text.push_str(delta);
        } else {
            self.items.push(ExchangeItem::Reply(delta.to_owned()));
        }
    }

    pub(crate) fn mark_step_boundary(&mut self) {
        self.step_items_mark = self.items.len();
    }

    pub(crate) fn rollback_step_output(&mut self) {
        self.items.truncate(self.step_items_mark);
    }

    pub(crate) fn tool_card_mut(&mut self, call_id: &str) -> Option<&mut ToolCard> {
        self.items.iter_mut().rev().find_map(|item| match item {
            ExchangeItem::ToolCall(card) if card.call_id == call_id => Some(card),
            _ => None,
        })
    }
}

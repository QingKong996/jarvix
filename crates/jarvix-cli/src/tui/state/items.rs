use jarvix_core::TurnExitReason;
use serde_json::Value;

use crate::{
    apply_patch::{APPLY_PATCH_TOOL, preview_patch_operations},
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
    view_image::VIEW_IMAGE_TOOL,
};

#[derive(Default)]
pub(crate) struct Exchange {
    pub(crate) prompt: String,
    pub(crate) items: Vec<ExchangeItem>,
    pub(crate) exit: Option<TurnExitReason>,
    pub(crate) skipped_output: bool,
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
    },
    WriteStdin {
        session_id: u64,
        input: String,
    },
    ApplyPatch {
        operations: Vec<String>,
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
            },
            WRITE_STDIN_TOOL => ToolCardKind::WriteStdin {
                session_id: arguments
                    .get("session_id")
                    .and_then(Value::as_u64)
                    .unwrap_or_default(),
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
                    operations: preview_patch_operations(input),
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

    pub(crate) fn tool_card_mut(&mut self, call_id: &str) -> Option<&mut ToolCard> {
        self.items.iter_mut().rev().find_map(|item| match item {
            ExchangeItem::ToolCall(card) if card.call_id == call_id => Some(card),
            _ => None,
        })
    }
}

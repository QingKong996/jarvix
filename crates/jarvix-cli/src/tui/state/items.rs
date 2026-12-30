use std::time::{Duration, Instant};

use jarvix_transport::TurnExitReason;
use serde_json::Value;

use jarvix_transport::{
    apply_patch::{APPLY_PATCH_TOOL, preview_patch_diff, preview_text_patch_diff},
    ask_user::{ASK_USER_TOOL, Response},
    shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL},
    subagent::{
        KILL_SUBAGENT_TOOL, LIST_SUBAGENTS_TOOL, SEND_MESSAGE_TOOL, SPAWN_SUBAGENT_TOOL,
        WAIT_SUBAGENT_TOOL, WHITEBOARD_APPEND_TOOL, WHITEBOARD_PATCH_TOOL, WHITEBOARD_READ_TOOL,
        wait_label,
    },
    view_image::VIEW_IMAGE_TOOL,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExchangeSection {
    Header { id: String, label: String },
    Member,
}

#[derive(Default)]
pub(crate) struct Exchange {
    pub(crate) section: Option<ExchangeSection>,
    pub(crate) prompt: String,
    pub(crate) image_count: usize,
    pub(crate) items: Vec<ExchangeItem>,
    pub(crate) unconsumed_steers: usize,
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
    UserPrompt { text: String, image_count: usize },
}

#[derive(Hash)]
pub(crate) struct ToolCard {
    pub(crate) call_id: String,
    pub(crate) kind: ToolCardKind,
    pub(crate) output: String,
    pub(crate) status: ToolCardStatus,
}

#[derive(Hash)]
pub(crate) enum ToolCardKind {
    AskUser {
        questions: Vec<String>,
    },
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
    SpawnSubagent {
        name: Option<String>,
        task: String,
    },
    SendMessage {
        to: String,
        content: String,
    },
    KillSubagent {
        id: String,
    },
    WaitSubagent {
        targets: String,
    },
    ListSubagents,
    WhiteboardRead {
        start_line: Option<u64>,
        end_line: Option<u64>,
    },
    WhiteboardAppend {
        content: String,
    },
    WhiteboardPatch {
        diff: String,
    },
    Other {
        name: String,
        arguments: String,
    },
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum ToolCardStatus {
    Running,
    Finished { summary: String, is_error: bool },
}

impl ToolCard {
    pub(crate) fn from_call(call_id: String, name: &str, arguments: &Value) -> Self {
        let kind = match name {
            ASK_USER_TOOL => ToolCardKind::AskUser {
                questions: arguments["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item["question"].as_str().map(str::to_owned))
                    .collect(),
            },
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
            SPAWN_SUBAGENT_TOOL => ToolCardKind::SpawnSubagent {
                name: arguments
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(ToOwned::to_owned),
                task: arguments
                    .get("task")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            SEND_MESSAGE_TOOL => ToolCardKind::SendMessage {
                to: arguments
                    .get("to")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                content: arguments
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            KILL_SUBAGENT_TOOL => ToolCardKind::KillSubagent {
                id: arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            WAIT_SUBAGENT_TOOL => ToolCardKind::WaitSubagent {
                targets: if arguments.as_object().is_some_and(|args| args.is_empty()) {
                    String::new()
                } else {
                    wait_label(arguments)
                },
            },
            LIST_SUBAGENTS_TOOL => ToolCardKind::ListSubagents,
            WHITEBOARD_READ_TOOL => ToolCardKind::WhiteboardRead {
                start_line: arguments.get("start_line").and_then(Value::as_u64),
                end_line: arguments.get("end_line").and_then(Value::as_u64),
            },
            WHITEBOARD_APPEND_TOOL => ToolCardKind::WhiteboardAppend {
                content: arguments
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            WHITEBOARD_PATCH_TOOL => {
                let patch = arguments
                    .get("patch")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                ToolCardKind::WhiteboardPatch {
                    diff: preview_text_patch_diff(patch),
                }
            }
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

    pub(super) fn finish(&mut self, summary: &str, is_error: bool) {
        let mut summary = summary.to_owned();
        if let ToolCardKind::AskUser { questions } = &self.kind
            && !is_error
            && let Ok(response) = serde_json::from_str::<Response>(&self.output)
        {
            summary = if response.cancelled {
                "cancelled"
            } else {
                "answered"
            }
            .into();
            self.output = response
                .answers
                .into_iter()
                .zip(questions)
                .map(|(answer, question)| {
                    let mut values = answer.selected;
                    values.extend(answer.custom);
                    format!("{question}  →  {}", values.join(", "))
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        self.status = ToolCardStatus::Finished { summary, is_error };
    }

    pub(crate) fn is_error(&self) -> bool {
        matches!(self.status, ToolCardStatus::Finished { is_error: true, .. })
    }

    pub(crate) fn body_text(&self) -> (&str, bool) {
        match &self.kind {
            ToolCardKind::ApplyPatch { diff } | ToolCardKind::WhiteboardPatch { diff }
                if !self.is_error() && !diff.is_empty() =>
            {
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
    pub(crate) fn active_len(&self) -> usize {
        self.items.len().saturating_sub(self.unconsumed_steers)
    }

    pub(crate) fn active_items(&self) -> &[ExchangeItem] {
        &self.items[..self.active_len()]
    }

    pub(crate) fn append_thinking(&mut self, delta: &str) {
        let insert_at = self.active_len();
        if insert_at > 0
            && let ExchangeItem::Thinking(text) = &mut self.items[insert_at - 1]
        {
            text.push_str(delta);
        } else {
            self.items
                .insert(insert_at, ExchangeItem::Thinking(delta.to_owned()));
        }
    }

    pub(crate) fn append_reply(&mut self, delta: &str) {
        let insert_at = self.active_len();
        if insert_at > 0
            && let ExchangeItem::Reply(text) = &mut self.items[insert_at - 1]
        {
            text.push_str(delta);
        } else {
            self.items
                .insert(insert_at, ExchangeItem::Reply(delta.to_owned()));
        }
    }

    pub(crate) fn push_tool_call(&mut self, card: ToolCard) {
        let insert_at = self.active_len();
        self.items.insert(insert_at, ExchangeItem::ToolCall(card));
    }

    pub(crate) fn push_notice(&mut self, text: String) {
        let insert_at = self.active_len();
        self.items.insert(insert_at, ExchangeItem::Notice(text));
    }

    pub(crate) fn push_steered_prompt(&mut self, text: String, image_count: usize) {
        self.items
            .push(ExchangeItem::UserPrompt { text, image_count });
        self.unconsumed_steers += 1;
    }

    pub(crate) fn consume_steered_prompt(&mut self, text: String, image_count: usize) {
        if self.unconsumed_steers > 0 {
            let idx = self.active_len();
            self.items[idx] = ExchangeItem::UserPrompt { text, image_count };
            self.unconsumed_steers -= 1;
        } else {
            self.items
                .push(ExchangeItem::UserPrompt { text, image_count });
        }
    }

    pub(crate) fn take_unconsumed_steers(&mut self) -> Vec<String> {
        let start = self.active_len();
        self.unconsumed_steers = 0;
        self.items
            .drain(start..)
            .filter_map(|item| match item {
                ExchangeItem::UserPrompt { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn mark_step_boundary(&mut self) {
        self.step_items_mark = self.active_len();
    }

    pub(crate) fn rollback_step_output(&mut self) {
        let active_end = self.active_len();
        let start = self.step_items_mark.min(active_end);
        self.items.drain(start..active_end);
    }

    pub(crate) fn tool_card_mut(&mut self, call_id: &str) -> Option<&mut ToolCard> {
        self.items.iter_mut().rev().find_map(|item| match item {
            ExchangeItem::ToolCall(card) if card.call_id == call_id => Some(card),
            _ => None,
        })
    }
}

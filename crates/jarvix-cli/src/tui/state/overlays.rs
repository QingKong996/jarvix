use jarvix_transport::{
    AssistantContent, Message, TURN_CANCELLED_NOTICE, TextContent, TurnExitReason,
    is_compaction_summary,
};

use termina::event::{KeyCode, Modifiers};

use super::{
    Exchange, ExchangeItem, KeyAction, ToolCard,
    attachments::{image_placeholder, parse_inline_submission},
};
use jarvix_transport::{
    skills::{SkillEntry, is_dollar_blocker, is_skill_name_char},
    subagent::wakeup_parts,
};

impl super::ViewState {
    pub(crate) fn has_overlay(&self) -> bool {
        self.sessions.is_some()
            || self.archive.is_some()
            || self.fork.is_some()
            || self.rewind.is_some()
            || self.skills.is_some()
            || self.model_popup.is_some()
            || self.providers.is_some()
    }
}

struct SlashCommand {
    name: &'static str,
    aliases: &'static [&'static str],
    summary: &'static str,
}

const BUILTIN_SLASH_COMMANDS: [SlashCommand; 12] = [
    SlashCommand {
        name: "/archive",
        aliases: &[],
        summary: "Manage archived sessions",
    },
    SlashCommand {
        name: "/btw",
        aliases: &[],
        summary: "Open a side chat without tools",
    },
    SlashCommand {
        name: "/compact",
        aliases: &[],
        summary: "Compact conversation history",
    },
    SlashCommand {
        name: "/exit",
        aliases: &["/quit"],
        summary: "Exit Jarvix",
    },
    SlashCommand {
        name: "/fork",
        aliases: &[],
        summary: "Fork conversation into a new session",
    },
    SlashCommand {
        name: "/models",
        aliases: &[],
        summary: "Switch model and reasoning effort",
    },
    SlashCommand {
        name: "/new",
        aliases: &["/clear"],
        summary: "Start a new session",
    },
    SlashCommand {
        name: "/provider",
        aliases: &[],
        summary: "Configure providers and sync models",
    },
    SlashCommand {
        name: "/rewind",
        aliases: &[],
        summary: "Rewind conversation or files to a checkpoint",
    },
    SlashCommand {
        name: "/sessions",
        aliases: &["/resume"],
        summary: "Manage workspace sessions",
    },
    SlashCommand {
        name: "/skills",
        aliases: &[],
        summary: "Enable or disable skills",
    },
    SlashCommand {
        name: "/subagents",
        aliases: &[],
        summary: "Toggle subagents sidebar",
    },
];

pub(crate) struct SkillsPicker {
    pub(crate) entries: Vec<SkillEntry>,
    pub(crate) selected: usize,
    pub(super) dirty: bool,
}

impl SkillsPicker {
    pub(super) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => {
                let action = if self.dirty {
                    KeyAction::ApplySkills(self.entries.clone())
                } else {
                    KeyAction::Continue
                };
                (true, action)
            }
            (KeyCode::Up, Modifiers::NONE) | (KeyCode::Char('k' | 'K'), Modifiers::NONE) => {
                self.selected = self.selected.saturating_sub(1);
                (false, KeyAction::Continue)
            }
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Char('j' | 'J'), Modifiers::NONE) => {
                if self.selected + 1 < self.entries.len() {
                    self.selected += 1;
                }
                (false, KeyAction::Continue)
            }
            (KeyCode::Char(' '), Modifiers::NONE) | (KeyCode::Enter, Modifiers::NONE) => {
                if let Some(entry) = self.entries.get_mut(self.selected) {
                    entry.enabled = !entry.enabled;
                    self.dirty = true;
                }
                (false, KeyAction::Continue)
            }
            _ => (false, KeyAction::Continue),
        }
    }
}

pub(crate) enum CompletionKind {
    Slash,
    Skill {
        replace_chars: usize,
        trailing_space: bool,
    },
}

pub(crate) struct CompletionItem {
    pub(crate) name: String,
    pub(crate) tag: Option<&'static str>,
    pub(crate) summary: String,
}

pub(crate) struct CompletionMenu {
    pub(crate) kind: CompletionKind,
    pub(crate) items: Vec<CompletionItem>,
    pub(crate) selected: usize,
}

pub(super) fn detect_completion(
    lines: &[String],
    cursor: (usize, usize),
    skills: &[SkillEntry],
    selected: usize,
) -> Option<CompletionMenu> {
    if lines.len() == 1 {
        let line = lines[0].as_str();
        if line.starts_with('/') && !line.chars().any(char::is_whitespace) {
            let query = line.to_ascii_lowercase();
            let items: Vec<CompletionItem> = BUILTIN_SLASH_COMMANDS
                .iter()
                .filter_map(|cmd| {
                    let matched = if cmd.name.starts_with(&query) {
                        Some(cmd.name)
                    } else {
                        cmd.aliases
                            .iter()
                            .copied()
                            .find(|alias| alias.starts_with(&query))
                    }?;
                    Some(CompletionItem {
                        name: matched.to_owned(),
                        tag: None,
                        summary: cmd.summary.to_owned(),
                    })
                })
                .collect();
            if !items.is_empty() {
                let selected = selected.min(items.len() - 1);
                return Some(CompletionMenu {
                    kind: CompletionKind::Slash,
                    items,
                    selected,
                });
            }
        }
    }

    let (row, col) = cursor;
    let line = lines.get(row)?;
    let chars: Vec<char> = line.chars().collect();
    if col > chars.len() || (col < chars.len() && is_skill_name_char(chars[col])) {
        return None;
    }
    let mut token_start = col;
    while token_start > 0 && is_skill_name_char(chars[token_start - 1]) {
        token_start -= 1;
    }
    if token_start == 0 || chars[token_start - 1] != '$' {
        return None;
    }
    let dollar_col = token_start - 1;
    if dollar_col > 0 && is_dollar_blocker(chars[dollar_col - 1]) {
        return None;
    }

    let query: String = chars[token_start..col]
        .iter()
        .collect::<String>()
        .to_ascii_lowercase();
    let items: Vec<CompletionItem> = skills
        .iter()
        .filter(|skill| {
            skill.enabled
                && skill.invocation.allows_user()
                && skill.name.to_ascii_lowercase().starts_with(&query)
        })
        .map(|skill| CompletionItem {
            name: format!("${}", skill.name),
            tag: Some(skill.invocation.tag()),
            summary: match &skill.argument_hint {
                Some(hint) => format!("{} · {hint}", skill.description),
                None => skill.description.clone(),
            },
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    let selected = selected.min(items.len() - 1);
    let trailing_space = !(col < chars.len() && chars[col].is_whitespace());
    Some(CompletionMenu {
        kind: CompletionKind::Skill {
            replace_chars: col - dollar_col,
            trailing_space,
        },
        items,
        selected,
    })
}

pub(super) fn resolve_slash_command(prompt: &str) -> Option<KeyAction> {
    let trimmed = prompt.trim();
    if trimmed == "/archive" {
        return Some(KeyAction::OpenArchive);
    }
    if trimmed == "/btw" {
        return Some(KeyAction::OpenBtw(None));
    }
    if let Some(question) = trimmed.strip_prefix("/btw ").map(str::trim) {
        return Some(KeyAction::OpenBtw(
            (!question.is_empty()).then(|| parse_inline_submission(question, &[])),
        ));
    }
    if trimmed == "/clear" || trimmed == "/new" {
        return Some(KeyAction::NewSession);
    }
    if trimmed == "/exit" || trimmed == "/quit" {
        return Some(KeyAction::Quit);
    }
    if trimmed == "/compact" {
        return Some(KeyAction::Compact(None));
    }
    if let Some(focus) = trimmed.strip_prefix("/compact ").map(str::trim) {
        return Some(KeyAction::Compact(
            (!focus.is_empty()).then(|| focus.to_owned()),
        ));
    }
    if trimmed == "/models" {
        return Some(KeyAction::OpenModels);
    }
    if trimmed == "/provider" {
        return Some(KeyAction::OpenProvider);
    }
    if trimmed == "/fork" {
        return Some(KeyAction::OpenFork);
    }
    if trimmed == "/rewind" {
        return Some(KeyAction::OpenRewind);
    }
    if trimmed == "/sessions" || trimmed == "/resume" {
        return Some(KeyAction::OpenSessions);
    }
    if let Some(id) = trimmed
        .strip_prefix("/sessions ")
        .or_else(|| trimmed.strip_prefix("/resume "))
        .map(str::trim)
        && !id.is_empty()
    {
        return Some(KeyAction::ResumeSession(id.to_owned()));
    }
    if trimmed == "/skills" {
        return Some(KeyAction::OpenSkills);
    }
    if trimmed == "/subagents" {
        return Some(KeyAction::ToggleSubagentsSidebar);
    }
    None
}

pub(super) fn should_record_slash_action(action: &KeyAction) -> bool {
    matches!(
        action,
        KeyAction::Compact(Some(_)) | KeyAction::ResumeSession(_)
    )
}

pub(super) fn wakeup_items(text: &str) -> Option<Vec<ExchangeItem>> {
    let mut items = Vec::new();
    for (notice, body) in wakeup_parts(text)? {
        items.push(ExchangeItem::Notice(notice));
        if let Some(text) = body {
            items.push(ExchangeItem::UserPrompt {
                text: text.into(),
                image_count: 0,
            });
        }
    }
    Some(items)
}

pub(super) fn exchanges_from_history(history: &[Message]) -> Vec<Exchange> {
    let mut exchanges: Vec<Exchange> = Vec::new();
    for message in history {
        match message {
            Message::System(system) => {
                if system.text == TURN_CANCELLED_NOTICE
                    && let Some(exchange) = exchanges.last_mut()
                {
                    exchange.exit = Some(TurnExitReason::Cancelled);
                } else if is_compaction_summary(&system.text) {
                    let note = ExchangeItem::Notice("· Earlier context compacted".into());
                    if let Some(exchange) = exchanges.last_mut() {
                        exchange.items.push(note);
                    } else {
                        exchanges.push(Exchange {
                            items: vec![note],
                            ..Exchange::default()
                        });
                    }
                }
            }
            Message::User(user) => {
                let image_count = user.images().count();
                let prompt = if image_count != 0 {
                    user.inline_text(image_placeholder)
                } else {
                    user.text_body()
                };
                if image_count == 0
                    && let Some(items) = wakeup_items(&prompt)
                {
                    exchanges.push(Exchange {
                        items,
                        exit: Some(TurnExitReason::Completed),
                        ..Exchange::default()
                    });
                } else {
                    exchanges.push(Exchange {
                        prompt,
                        image_count,
                        exit: Some(TurnExitReason::Completed),
                        ..Exchange::default()
                    });
                }
            }
            Message::Assistant(assistant) => {
                let Some(last_idx) = exchanges.len().checked_sub(1) else {
                    continue;
                };
                for part in &assistant.content {
                    match part {
                        AssistantContent::Thinking(thinking) => {
                            if let Some(text) = thinking.text.as_deref()
                                && !text.is_empty()
                            {
                                exchanges[last_idx].append_thinking(text);
                            }
                        }
                        AssistantContent::Text(TextContent { text }) if !text.is_empty() => {
                            exchanges[last_idx].append_reply(text);
                        }
                        AssistantContent::Text(_) => {}
                        AssistantContent::ToolCall(call) => {
                            let mut card = ToolCard::from_call(
                                call.call_id.clone(),
                                &call.name,
                                &call.arguments,
                            );
                            card.link_shell_command(&exchanges);
                            exchanges[last_idx].items.push(ExchangeItem::ToolCall(card));
                        }
                    }
                }
            }
            Message::ToolResult(result) => {
                let Some(exchange) = exchanges.last_mut() else {
                    continue;
                };
                if let Some(card) = exchange.tool_card_mut(&result.call_id) {
                    let output = result.text_body();
                    card.record_running_output(&output);
                    card.output = output;
                    card.finish(
                        if result.is_error { "error" } else { "done" },
                        result.is_error,
                    );
                }
            }
        }
    }
    exchanges
}

use jarvix_core::{
    AssistantContent, Message, TURN_CANCELLED_NOTICE, TextContent, TurnExitReason, UserContent,
    is_compaction_summary,
};

use termina::event::{KeyCode, Modifiers};

use super::{Exchange, ExchangeItem, KeyAction, ToolCard, ToolCardStatus};
use crate::{
    session::SessionSummary,
    skills::{SkillEntry, is_dollar_blocker, is_skill_name_char},
};

const BUILTIN_SLASH_COMMANDS: [(&str, &str); 6] = [
    ("/compact", "Compact conversation history"),
    ("/models", "Switch model and reasoning effort"),
    ("/provider", "Configure providers and sync models"),
    ("/rewind", "Rewind conversation or files to a checkpoint"),
    ("/sessions", "Resume workspace sessions"),
    ("/skills", "Enable or disable skills"),
];

pub(crate) struct SessionPicker {
    pub(crate) entries: Vec<SessionSummary>,
    pub(crate) selected: usize,
    pub(crate) current_id: String,
}

impl SessionPicker {
    pub(super) fn handle_key(&mut self, shortcut: (KeyCode, Modifiers)) -> (bool, KeyAction) {
        match shortcut {
            (KeyCode::Escape, Modifiers::NONE) => (true, KeyAction::Continue),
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
            (KeyCode::Enter, Modifiers::NONE) => {
                if let Some(entry) = self.entries.get(self.selected) {
                    return (true, KeyAction::ResumeSession(entry.id.clone()));
                }
                (true, KeyAction::Continue)
            }
            _ => (false, KeyAction::Continue),
        }
    }
}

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
                .into_iter()
                .filter(|(name, _)| name.starts_with(&query))
                .map(|(name, summary)| CompletionItem {
                    name: name.to_owned(),
                    tag: None,
                    summary: summary.to_owned(),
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
    if trimmed == "/rewind" {
        return Some(KeyAction::OpenRewind);
    }
    if trimmed == "/sessions" {
        return Some(KeyAction::OpenSessions);
    }
    if let Some(id) = trimmed.strip_prefix("/sessions ").map(str::trim)
        && !id.is_empty()
    {
        return Some(KeyAction::ResumeSession(id.to_owned()));
    }
    if trimmed == "/skills" {
        return Some(KeyAction::OpenSkills);
    }
    None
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
                            prompt: String::new(),
                            items: vec![note],
                            exit: None,
                            skipped_output: false,
                        });
                    }
                }
            }
            Message::User(user) => {
                let mut prompt = String::new();
                for part in &user.content {
                    match part {
                        UserContent::Text(TextContent { text }) => {
                            if !prompt.is_empty() && !text.is_empty() {
                                prompt.push('\n');
                            }
                            prompt.push_str(text);
                        }
                    }
                }
                exchanges.push(Exchange {
                    prompt,
                    items: Vec::new(),
                    exit: Some(TurnExitReason::Completed),
                    skipped_output: false,
                });
            }
            Message::Assistant(assistant) => {
                let Some(exchange) = exchanges.last_mut() else {
                    continue;
                };
                for part in &assistant.content {
                    match part {
                        AssistantContent::Thinking(thinking) => {
                            if let Some(text) = thinking.text.as_deref()
                                && !text.is_empty()
                            {
                                exchange.append_thinking(text);
                            }
                        }
                        AssistantContent::Text(TextContent { text }) if !text.is_empty() => {
                            exchange.append_reply(text);
                        }
                        AssistantContent::Text(_) => {}
                        AssistantContent::ToolCall(call) => {
                            exchange
                                .items
                                .push(ExchangeItem::ToolCall(ToolCard::from_call(
                                    call.call_id.clone(),
                                    &call.name,
                                    &call.arguments,
                                )));
                        }
                    }
                }
            }
            Message::ToolResult(result) => {
                let Some(exchange) = exchanges.last_mut() else {
                    continue;
                };
                if let Some(card) = exchange.tool_card_mut(&result.call_id) {
                    card.output = result.text_body();
                    card.status = ToolCardStatus::Finished {
                        summary: if result.is_error {
                            "error".into()
                        } else {
                            "done".into()
                        },
                        is_error: result.is_error,
                    };
                }
            }
        }
    }
    exchanges
}

use jarvix_transport::{
    AssistantContent, Message, TURN_CANCELLED_NOTICE, TextContent, TurnExitReason,
    is_compaction_summary,
};

use ratatui_textarea::{CursorMove, TextArea};
use termina::event::{KeyCode, KeyEvent, Modifiers};

use super::{
    Chat, Exchange, ExchangeItem, KeyAction, ToolCard, ViewState,
    attachments::{image_placeholder, parse_inline_submission},
    files::mention,
};
use jarvix_transport::{
    skills::{SkillEntry, is_dollar_blocker, is_skill_name_char},
    subagent::wakeup_parts,
};

impl super::ViewState {
    pub(crate) fn animating(&self) -> bool {
        self.motion.is_running()
            || self
                .sessions
                .as_ref()
                .is_some_and(|picker| picker.animating())
    }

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

const BUILTIN_SLASH_COMMANDS: [SlashCommand; 14] = [
    SlashCommand {
        name: "/archive",
        aliases: &[],
        summary: "Manage archived sessions",
    },
    SlashCommand {
        name: "/btw",
        aliases: &[],
        summary: "Open a side chat with image viewing",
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
        name: "/goal",
        aliases: &[],
        summary: "View or set a goal",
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
        name: "/permissions",
        aliases: &[],
        summary: "Set shell permissions",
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

#[derive(Default)]
pub(super) struct CompletionState {
    pub(super) selected: usize,
    pub(super) dismissed: bool,
    pending: Option<KeyEvent>,
}

pub(crate) enum CompletionKind {
    File {
        replace_chars: usize,
        closing_quote: bool,
        trailing_space: bool,
    },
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

impl ViewState {
    pub(crate) fn take_pending_completion(&mut self) -> Option<KeyEvent> {
        if self.ask_user.is_some() || self.has_overlay() || self.subagents.focused() {
            return None;
        }
        if let Some(btw) = self.btw.as_mut().filter(|btw| btw.focused) {
            return btw.completion.pending.take();
        }
        self.completion_state.pending.take()
    }

    pub(crate) fn btw_completion(&self) -> Option<CompletionMenu> {
        let btw = self.btw.as_ref()?;
        if !btw.focused || btw.confirm_close.is_some() || self.has_overlay() {
            return None;
        }
        self.file_completion(&btw.input, &btw.completion)
    }

    pub(super) fn file_completion(
        &self,
        input: &TextArea<'_>,
        state: &CompletionState,
    ) -> Option<CompletionMenu> {
        let cwd = self.cwd.as_deref()?;
        if state.dismissed {
            return None;
        }
        let cursor = input.cursor();
        let (row, col) = (cursor.0, cursor.1);
        let line = &input.lines()[row];
        let byte_col = line
            .char_indices()
            .nth(col)
            .map_or(line.len(), |(pos, _)| pos);
        let (before, after) = line.split_at(byte_col);
        let Some((start, query)) = file_query(before) else {
            self.file_search.clear();
            return None;
        };
        let closing_quote = before[start..].starts_with("@\"") && after.starts_with('"');
        let suffix = if closing_quote { &after[1..] } else { after };
        if !suffix.is_empty() && !suffix.starts_with(char::is_whitespace) {
            return None;
        }
        let paths = self.file_search.search(cwd, query);
        if paths.as_ref().is_some_and(Vec::is_empty) {
            return None;
        }
        let items: Vec<_> = paths
            .unwrap_or_default()
            .into_iter()
            .map(|name| CompletionItem {
                name,
                tag: None,
                summary: String::new(),
            })
            .collect();
        Some(CompletionMenu {
            kind: CompletionKind::File {
                replace_chars: before[start..].chars().count(),
                closing_quote,
                trailing_space: suffix.is_empty(),
            },
            selected: state.selected.min(items.len().saturating_sub(1)),
            items,
        })
    }
}

impl Chat {
    pub(super) fn handle_completion_key(&mut self, event: KeyEvent) -> Option<KeyAction> {
        let shortcut = (event.code, event.modifiers);
        let view = &mut self.view;
        let (key, modifiers) = shortcut;
        let submit = shortcut == (KeyCode::Enter, Modifiers::NONE)
            || matches!(shortcut, (KeyCode::Char('s' | 'S'), Modifiers::CONTROL));
        if !submit
            && (modifiers != Modifiers::NONE
                || !matches!(
                    key,
                    KeyCode::Up
                        | KeyCode::Down
                        | KeyCode::Escape
                        | KeyCode::Tab
                        | KeyCode::Char(' ')
                ))
        {
            return None;
        }
        let side = view.btw_focused();
        let menu = if side {
            view.btw_completion()?
        } else {
            view.completion(self.compacting)?
        };
        view.clear_status();
        let (input, state) = if side {
            let btw = view.btw.as_mut()?;
            (&mut btw.input, &mut btw.completion)
        } else {
            (&mut view.input, &mut view.completion_state)
        };
        state.pending = None;
        let count = menu.items.len();
        match key {
            KeyCode::Escape => {
                state.dismissed = true;
                view.file_search.clear();
            }
            _ if count == 0 => state.pending = Some(event),
            KeyCode::Down => state.selected = (menu.selected + 1) % count,
            KeyCode::Up => state.selected = (menu.selected + count - 1) % count,
            _ => {
                let name = &menu.items[menu.selected].name;
                *state = CompletionState::default();
                if !side {
                    view.input_history.reset_navigation();
                }
                match menu.kind {
                    CompletionKind::Slash if submit => {
                        view.clear_input();
                        view.submit_error = None;
                        let action = resolve_slash_command(name)?;
                        return Some(self.dispatch_slash_action(name.clone(), action));
                    }
                    CompletionKind::Slash => view.set_input(&format!("{name} ")),
                    CompletionKind::Skill {
                        replace_chars,
                        trailing_space,
                    } => {
                        replace_token(input, replace_chars, name, trailing_space, false);
                    }
                    CompletionKind::File {
                        replace_chars,
                        closing_quote,
                        trailing_space,
                    } => {
                        if closing_quote {
                            input.delete_next_char();
                        }
                        let drill = key == KeyCode::Tab && name.ends_with(std::path::is_separator);
                        replace_token(input, replace_chars, &mention(name), trailing_space, drill);
                        if !drill {
                            view.file_search.clear();
                        }
                    }
                }
            }
        }
        Some(KeyAction::Continue)
    }
}

fn file_query(before: &str) -> Option<(usize, &str)> {
    for (pos, _) in before.rmatch_indices('@') {
        if before[..pos].ends_with(is_dollar_blocker) {
            continue;
        }
        let raw = &before[pos + 1..];
        if let Some(quoted) = raw.strip_prefix('"') {
            if !quoted.contains('"') {
                return Some((pos, quoted));
            }
        } else if !raw.contains(char::is_whitespace) && !raw.contains('"') {
            return Some((pos, raw));
        }
    }
    None
}

#[cfg(test)]
mod tests;

fn replace_token(
    input: &mut TextArea<'static>,
    count: usize,
    token: &str,
    trailing_space: bool,
    drill: bool,
) {
    for _ in 0..count {
        input.delete_char();
    }
    if drill {
        input.insert_str(token);
        if token.ends_with('"') {
            input.move_cursor(CursorMove::Back);
        }
    } else if trailing_space {
        input.insert_str(format!("{token} "));
    } else {
        input.insert_str(token);
        input.move_cursor(CursorMove::Forward);
    }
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
    if let Some(args) = trimmed.strip_prefix("/goal")
        && (args.is_empty() || args.starts_with(char::is_whitespace))
    {
        return Some(KeyAction::Goal(args.trim().to_owned()));
    }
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
    if let Some(args) = trimmed.strip_prefix("/permissions")
        && (args.is_empty() || args.starts_with(char::is_whitespace))
    {
        return Some(KeyAction::Permissions(args.trim().to_owned()));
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
        KeyAction::Compact(Some(_)) | KeyAction::ResumeSession(_) | KeyAction::Goal(_)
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

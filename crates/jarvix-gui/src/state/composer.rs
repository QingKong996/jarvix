use super::{Pane, SettingsTab};
use jarvix_transport::{
    ImageContent, UserMessage,
    skills::{SkillEntry, is_dollar_blocker, is_skill_name_char},
};
use std::{ops::Range, sync::Arc};

pub const COMPLETION_LIMIT: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Composer {
    pub text: String,
    pub prediction: Option<String>,
    pub attachments: Arc<Vec<ImageContent>>,
    pub completion: Option<Completion>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub range: Range<usize>,
    pub prefix: char,
    pub query: String,
    pub items: Vec<String>,
    pub searching: bool,
}

impl Composer {
    pub(crate) fn message(&self) -> UserMessage {
        UserMessage::with_images(self.text.clone(), self.attachments.as_ref().clone())
    }
    pub fn edit(&mut self, text: String, cursor: usize, pane: Pane, skills: &[SkillEntry]) {
        self.prediction = None;
        self.text = text;
        self.completion = Completion::parse(&self.text, cursor, pane, skills);
    }
    pub fn accept(&mut self, index: usize) {
        if self.text.is_empty()
            && self.attachments.is_empty()
            && let Some(prediction) = self.prediction.take()
        {
            self.text = prediction;
            return;
        }
        if let Some(menu) = self.completion.take()
            && let Some(item) = menu.items.get(index)
        {
            let space = !self.text[menu.range.end..].starts_with(char::is_whitespace);
            let suffix = if space { " " } else { "" };
            self.text
                .replace_range(menu.range, &format!("{item}{suffix}"));
        }
    }
    pub fn dismiss_completion(&mut self) {
        self.prediction = None;
        self.completion = None;
    }
}

impl Completion {
    fn parse(text: &str, cursor: usize, pane: Pane, skills: &[SkillEntry]) -> Option<Self> {
        let before = text.get(..cursor)?;
        let start = before.rfind(['/', '@', '$'])?;
        let start = if before[start..].starts_with('/') && start > 0 {
            before.rfind('@')?
        } else {
            start
        };
        let prefix = before[start..].chars().next()?;
        let previous = before[..start].chars().next_back();
        let query = &before[start + 1..];
        if query.contains(char::is_whitespace) {
            return None;
        }
        let items = match prefix {
            '@' if previous.is_none_or(char::is_whitespace) => Vec::new(),
            '/' if start == 0 && pane == Pane::Main => COMMANDS
                .iter()
                .copied()
                .filter(|name| name.starts_with(before))
                .take(COMPLETION_LIMIT)
                .map(String::from)
                .collect(),
            '$' if pane == Pane::Main
                && !previous.is_some_and(is_dollar_blocker)
                && query.chars().all(is_skill_name_char) =>
            {
                skills
                    .iter()
                    .filter(|s| {
                        s.enabled && s.invocation.allows_user() && s.name.starts_with(query)
                    })
                    .take(COMPLETION_LIMIT)
                    .map(|s| format!("${}", s.name))
                    .collect()
            }
            _ => return None,
        };
        Some(Self {
            range: start..cursor,
            query: query.into(),
            prefix,
            searching: prefix == '@',
            items,
        })
    }
}

const COMMANDS: &[&str] = &[
    "/archive",
    "/btw",
    "/compact",
    "/exit",
    "/fork",
    "/goal",
    "/models",
    "/new",
    "/provider",
    "/rewind",
    "/sessions",
    "/skills",
    "/subagents",
    "/quit",
    "/clear",
    "/resume",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slash {
    Archive,
    Btw(Option<String>),
    Compact(Option<String>),
    Exit,
    Fork,
    Goal(String),
    Settings(SettingsTab),
    New,
    Rewind,
    Sessions(Option<String>),
    Subagents,
}

impl Slash {
    pub fn parse(text: &str) -> Option<Self> {
        let mut split = text.trim().splitn(2, char::is_whitespace);
        let command = split.next()?;
        let argument = split.next().map(str::trim).map(str::to_owned);
        Some(match command {
            "/btw" => Self::Btw(argument),
            "/compact" => Self::Compact(argument),
            "/goal" => Self::Goal(argument.unwrap_or_default()),
            "/sessions" | "/resume" => Self::Sessions(argument),
            _ if argument.is_some() => return None,
            "/archive" => Self::Archive,
            "/exit" | "/quit" => Self::Exit,
            "/fork" => Self::Fork,
            "/models" => Self::Settings(SettingsTab::Models),
            "/new" | "/clear" => Self::New,
            "/provider" => Self::Settings(SettingsTab::Providers),
            "/rewind" => Self::Rewind,
            "/skills" => Self::Settings(SettingsTab::Skills),
            "/subagents" => Self::Subagents,
            _ => return None,
        })
    }
    pub(crate) fn needs_idle(&self) -> bool {
        matches!(
            self,
            Self::Archive
                | Self::Compact(_)
                | Self::New
                | Self::Fork
                | Self::Rewind
                | Self::Sessions(_)
        )
    }
}

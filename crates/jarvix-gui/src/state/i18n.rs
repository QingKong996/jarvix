mod strings;
use jarvix_transport::{
    GoalState, GoalStatus, InteractionMode, ReasoningEffort, RewindMode,
    checkpoint::{CheckpointKind, DiffSummary},
    subagent::SubagentStatus,
};
use std::borrow::Cow;
pub use strings::Strings;
use strings::{EN, ZH_CN};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalePreference {
    #[default]
    System,
    ZhCn,
    En,
}

impl LocalePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::ZhCn, Self::En];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::ZhCn => "zh_cn",
            Self::En => "en",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "system" | "auto" => Some(Self::System),
            "zh" | "zh_cn" | "zh_hans" => Some(Self::ZhCn),
            "en" | "en_us" | "en_gb" => Some(Self::En),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    En,
    ZhCn,
}

impl Locale {
    pub fn detect_from_tag(tag: &str) -> Self {
        let normalized = tag.trim().to_ascii_lowercase();
        let lang = normalized.split(['.', '@', '_', '-']).next().unwrap_or("");
        if lang == "zh" { Self::ZhCn } else { Self::En }
    }

    pub fn resolve(pref: LocalePreference, system: Self) -> Self {
        match pref {
            LocalePreference::System => system,
            LocalePreference::ZhCn => Self::ZhCn,
            LocalePreference::En => Self::En,
        }
    }

    pub fn strings(self) -> &'static Strings {
        match self {
            Self::En => &EN,
            Self::ZhCn => &ZH_CN,
        }
    }

    pub fn mode_label(self, mode: InteractionMode) -> &'static str {
        match mode {
            InteractionMode::Delegation => self.strings().delegation_mode,
            InteractionMode::Normal => self.strings().normal_mode,
        }
    }

    pub fn locale_preference_label(self, pref: LocalePreference) -> &'static str {
        let s = self.strings();
        match pref {
            LocalePreference::System => s.lang_system,
            LocalePreference::ZhCn => s.lang_zh_cn,
            LocalePreference::En => s.lang_en,
        }
    }

    pub fn theme_preference_label(self, pref: ThemePreference) -> &'static str {
        let s = self.strings();
        match pref {
            ThemePreference::System => s.theme_system,
            ThemePreference::Light => s.theme_light,
            ThemePreference::Dark => s.theme_dark,
        }
    }

    pub fn rewind_mode_label(self, mode: RewindMode) -> &'static str {
        let s = self.strings();
        match mode {
            RewindMode::ChatAndCode => s.rewind_chat_and_code,
            RewindMode::CodeOnly => s.rewind_code_only,
            RewindMode::ChatOnly => s.rewind_chat_only,
        }
    }

    pub fn checkpoint_kind_tag(self, kind: CheckpointKind) -> &'static str {
        let s = self.strings();
        match kind {
            CheckpointKind::Turn => s.checkpoint_turn,
            CheckpointKind::Step => s.checkpoint_step,
            CheckpointKind::Backup => s.checkpoint_backup,
        }
    }

    pub fn subagent_status_label(self, status: SubagentStatus) -> &'static str {
        let s = self.strings();
        match status {
            SubagentStatus::Running => s.status_running,
            SubagentStatus::Waiting => s.status_waiting,
            SubagentStatus::Idle => s.status_idle,
            SubagentStatus::Interrupted => s.status_interrupted,
            SubagentStatus::Failed => s.status_failed,
            SubagentStatus::Killed => s.status_killed,
        }
    }

    pub fn effort_label(self, effort: Option<ReasoningEffort>) -> &'static str {
        let s = self.strings();
        match effort {
            None => s.effort_default,
            Some(ReasoningEffort::Off) => s.effort_off,
            Some(ReasoningEffort::Low) => s.effort_low,
            Some(ReasoningEffort::Medium) => s.effort_medium,
            Some(ReasoningEffort::High) => s.effort_high,
            Some(ReasoningEffort::XHigh) => s.effort_xhigh,
            Some(ReasoningEffort::Max) => s.effort_max,
        }
    }

    pub fn diff_compact(self, diff: Option<DiffSummary>) -> String {
        let s = self.strings();
        match diff {
            None => s.chat_only.to_owned(),
            Some(d) if d.is_empty() => s.no_file_changes.to_owned(),
            Some(d) => match self {
                Self::En => d.format_compact(),
                Self::ZhCn => {
                    let mut parts = Vec::new();
                    if d.added > 0 {
                        parts.push(format!("+{}", d.added));
                    }
                    if d.modified > 0 {
                        parts.push(format!("~{}", d.modified));
                    }
                    if d.deleted > 0 {
                        parts.push(format!("-{}", d.deleted));
                    }
                    format!("{} 个文件 ({})", d.total(), parts.join(" "))
                }
            },
        }
    }

    pub fn queued_slash(self, label: &str, extra: usize) -> String {
        match (self, extra) {
            (Self::En, 0) => format!("Queued {label}"),
            (Self::En, n) => format!("Queued {label} +{n}"),
            (Self::ZhCn, 0) => format!("排队中 {label}"),
            (Self::ZhCn, n) => format!("排队中 {label} +{n}"),
        }
    }

    pub fn delete_session_heading(self, title: &str, archived: bool) -> String {
        match (self, archived) {
            (Self::En, true) => format!("Delete \"{title}\" permanently?"),
            (Self::En, false) => format!("Delete \"{title}\"?"),
            (Self::ZhCn, true) => format!("永久删除「{title}」？"),
            (Self::ZhCn, false) => format!("删除「{title}」？"),
        }
    }

    pub fn delete_project_heading(self, name: &str) -> String {
        match self {
            Self::En => format!("Delete project \"{name}\"?"),
            Self::ZhCn => format!("删除项目「{name}」？"),
        }
    }

    pub fn message_agent_placeholder(self, agent: &str) -> String {
        match self {
            Self::En => format!("Message {agent}"),
            Self::ZhCn => format!("发消息给 {agent}"),
        }
    }

    pub fn image_chip(self, index: usize) -> String {
        match self {
            Self::En => format!("Image #{index}"),
            Self::ZhCn => format!("图片 #{index}"),
        }
    }

    pub fn failed_with_error(self, err: &str) -> String {
        format!("{} · {err}", self.strings().status_failed)
    }

    pub fn turns_meta(self, status: SubagentStatus, turns: u64) -> String {
        let label = self.subagent_status_label(status);
        match self {
            Self::En => format!("{label} · {turns}t"),
            Self::ZhCn => format!("{label} · {turns}轮"),
        }
    }

    pub fn skipped_meta(self, diff_str: &str, skipped: &[String], ts: &str) -> String {
        if skipped.is_empty() {
            format!("{diff_str} · {ts}")
        } else {
            let joined = skipped.join(", ");
            match self {
                Self::En => format!("{diff_str} · Skipped {joined} · {ts}"),
                Self::ZhCn => format!("{diff_str} · 已跳过 {joined} · {ts}"),
            }
        }
    }

    pub fn window_title(self, session_title: Option<&str>) -> String {
        match session_title.filter(|t| !t.trim().is_empty()) {
            Some(title) => format!("{title} — Jarvix"),
            None => "Jarvix".into(),
        }
    }

    pub fn invalid_field(self, field: &str) -> String {
        match self {
            Self::En => format!("Invalid {field}"),
            Self::ZhCn => format!("{field}格式无效"),
        }
    }

    pub fn localize_goal_reason<'a>(self, reason: &'a str) -> Cow<'a, str> {
        let trimmed = reason.trim();
        if self != Self::ZhCn {
            return Cow::Borrowed(trimmed);
        }
        let mapped = match trimmed {
            "Interrupted" => "已中断",
            "Paused by user" => "手动暂停",
            "Session rewound" => "会话已回溯",
            "Session switched" => "会话已切换",
            "Could not start goal turn" => "无法启动目标轮次",
            "Could not continue goal" => "无法继续执行目标",
            "Goal review failed" => "目标评审失败",
            "Invalid goal review response" => "目标评审响应无效",
            "Empty goal review response" => "目标评审响应为空",
            _ => return Cow::Borrowed(trimmed),
        };
        Cow::Borrowed(mapped)
    }

    pub fn localize_notice<'a>(self, raw: &'a str) -> Cow<'a, str> {
        let s = self.strings();
        let trimmed = raw.trim();
        let stripped = trimmed.strip_prefix("· ").unwrap_or(trimmed);
        match stripped {
            "Goal started" => return Cow::Borrowed(s.goal_started),
            "Continuing goal" => return Cow::Borrowed(s.goal_continuing),
            "Goal met" => return Cow::Borrowed(s.goal_met),
            "No goal" => return Cow::Borrowed(s.no_goal),
            "Interrupted" => return Cow::Borrowed(s.status_interrupted),
            "Conversation compacted" => return Cow::Borrowed(s.compacted_notice),
            _ => {}
        }
        if self == Self::ZhCn {
            if let Some(rest) = stripped.strip_prefix("Compacted · ") {
                return Cow::Owned(format!("已压缩 · {}", rest.replace(" tokens", " token")));
            }
            if let Some(parent) = stripped.strip_prefix("Forked from ") {
                return Cow::Owned(format!("从 {parent} 分支"));
            }
            if let Some(sender) = stripped.strip_prefix("Message from ") {
                return Cow::Owned(format!("来自 {sender} 的消息"));
            }
            if let Some(count) = stripped.strip_suffix(" updates from subagents") {
                return Cow::Owned(format!("来自子代理的 {count} 条更新"));
            }
            if let Some(rest) = stripped.strip_prefix("Subagent ") {
                return Cow::Owned(format!("子代理 {rest}"));
            }
        }
        Cow::Borrowed(stripped)
    }

    pub fn goal_paused_label(self, reason: Option<&str>) -> String {
        let base = self.strings().goal_paused;
        match reason.map(str::trim).filter(|r| !r.is_empty()) {
            Some(reason) => format!("{base} · {}", self.localize_goal_reason(reason)),
            None => base.to_owned(),
        }
    }

    pub fn goal_status_notice(self, goal: Option<&GoalState>) -> String {
        let s = self.strings();
        match goal {
            None => s.no_goal.to_owned(),
            Some(goal) => {
                let prefix = match goal.status {
                    GoalStatus::Active => s.goal_active.to_owned(),
                    GoalStatus::Paused => self.goal_paused_label(goal.reason.as_deref()),
                };
                format!("{prefix} · {}", goal.text)
            }
        }
    }

    pub fn notify_ask_user_body(self, question: Option<&str>) -> String {
        let base = self.strings().notify_ask_user;
        match question.map(str::trim).filter(|q| !q.is_empty()) {
            Some(question) => format!("{base} · {question}"),
            None => base.to_owned(),
        }
    }
}

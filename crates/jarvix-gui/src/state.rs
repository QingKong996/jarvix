mod composer;
mod forks;
mod i18n;
#[cfg(test)]
mod i18n_tests;
mod transcript;

pub use composer::*;
pub use i18n::*;
pub use transcript::*;

pub use jarvix_transport::InteractionMode;
use jarvix_transport::{
    BtwSnapshot, Event, ForkPoint, GoalSnapshot, GoalState, IdentifiedEvent, ReasoningEffort,
    RewindEntry, TurnExitReason, TurnId, ask_user,
    directory::{IndexedSession, ProjectInfo},
    models::{ModelChoice, ModelsSnapshot},
    skills::SkillEntry,
    subagent::{SubagentListItem, SubagentStatus},
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopNotification {
    pub id: String,
    pub session_id: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationEffect {
    Show(DesktopNotification),
    Close(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidebarWidths {
    pub left: u16,
    pub right: u16,
}

impl SidebarWidths {
    pub const MIN_LEFT: u16 = 220;
    pub const MIN_RIGHT: u16 = 320;
}

impl Default for SidebarWidths {
    fn default() -> Self {
        Self {
            left: 284,
            right: 444,
        }
    }
}

#[derive(Clone)]
pub struct State {
    pub action_sequence: u64,
    pub projects: Arc<Vec<ProjectRow>>,
    pub archived_projects: Arc<Vec<ProjectRow>>,
    pub sessions: BTreeMap<String, Session>,
    pub(crate) drafts: BTreeMap<String, Arc<Draft>>,
    pub focused: Option<String>,
    pub opening: Option<String>,
    pub removing: Option<String>,
    pub(crate) archived: bool,
    pub overlay: Option<Overlay>,
    pub settings: Settings,
    pub error: Option<String>,
    pub locale_preference: LocalePreference,
    pub locale: Locale,
    pub theme_preference: ThemePreference,
    pub desktop_notifications: bool,
    pub sidebar_widths: SidebarWidths,
    pub quitting: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            action_sequence: 0,
            projects: Default::default(),
            archived_projects: Default::default(),
            sessions: BTreeMap::new(),
            drafts: BTreeMap::new(),
            focused: None,
            opening: None,
            removing: None,
            archived: false,
            overlay: None,
            settings: Settings::default(),
            error: None,
            locale_preference: LocalePreference::default(),
            locale: Locale::default(),
            theme_preference: ThemePreference::default(),
            desktop_notifications: true,
            sidebar_widths: SidebarWidths::default(),
            quitting: false,
        }
    }
}

pub const MODES: [InteractionMode; 2] = [InteractionMode::Delegation, InteractionMode::Normal];

// A slash cannot occur in a stored project or session ID.
const DELEGATION_PREFIX: &str = "delegation/";

pub fn scoped_id(mode: InteractionMode, id: &str) -> String {
    match mode {
        InteractionMode::Normal => id.to_owned(),
        InteractionMode::Delegation => format!("{DELEGATION_PREFIX}{id}"),
    }
}

pub fn id_mode(id: &str) -> InteractionMode {
    if id.starts_with(DELEGATION_PREFIX) {
        InteractionMode::Delegation
    } else {
        InteractionMode::Normal
    }
}

pub(crate) fn local_id(id: &str) -> &str {
    id.strip_prefix(DELEGATION_PREFIX).unwrap_or(id)
}

#[derive(Clone)]
pub struct ProjectRow {
    pub id: String,
    pub info: ProjectInfo,
    pub read_only_reason: Option<String>,
    pub rows: Arc<Vec<IndexedSession>>,
    pub has_more: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Draft {
    pub session: Session,
    pub model_selected: bool,
    pub settings_request: Arc<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Models,
    Providers,
    Skills,
    Archived,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Overlay {
    Project(String),
    Fork {
        session: String,
        points: Arc<Vec<ForkPoint>>,
    },
    Rewind {
        session: String,
        entries: Arc<Vec<RewindEntry>>,
    },
    Settings {
        tab: SettingsTab,
    },
    Compact(String),
}

#[derive(Clone, Default)]
pub struct Settings {
    pub loading: bool,
    pub prompt_prediction: bool,
    pub permission_mode: jarvix_transport::config::PermissionMode,
    pub models: Option<Arc<ModelsSnapshot>>,
    pub skills: Arc<Vec<SkillEntry>>,
    pub provider: Option<String>,
    pub choices: Arc<Vec<ModelChoice>>,
    pub syncing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Main,
    Child(String),
}

#[derive(Clone)]
pub struct Agent {
    pub parent_agent_id: String,
    pub name: String,
    pub live: Option<SubagentListItem>,
    pub transcript: Transcript,
}

#[derive(Clone, Default)]
pub struct Session {
    pub project: String,
    pub id: String,
    pub title: Option<String>,
    pub generating: bool,
    pub model: String,
    pub model_spec: String,
    pub effort: Option<ReasoningEffort>,
    pub context_window: Option<u64>,
    pub read_only_reason: Option<String>,
    pub(crate) roots: Vec<PathBuf>,
    pub unread: bool,
    pub main: Chat,
    pub fork_indices: Arc<BTreeMap<usize, usize>>,
    pub goal: Option<GoalState>,
    pub reviewing_turn: Option<TurnId>,
    pub starting: bool,
    pub(crate) waiting: bool,
    pub compacting: bool,
    pub agents: Arc<BTreeMap<String, Agent>>,
    pub whiteboard: Arc<str>,
    pub agent_drafts: Arc<BTreeMap<String, String>>,
    pub filter: Filter,
    pub cluster_toggle: bool,
    pub btw_open_seq: u64,
    pub drawer: Option<Drawer>,
    pub models: Option<Arc<ModelsSnapshot>>,
    pub skills: Arc<Vec<SkillEntry>>,
    pub syncing: bool,
    pub queued: VecDeque<Slash>,
}

#[derive(Clone)]
pub struct Drawer {
    pub id: u64,
    pub model: String,
    pub chat: Chat,
    pub confirm_close: bool,
}

impl Drawer {
    pub(crate) const DRAFT_ID: u64 = 0;
}

impl From<BtwSnapshot> for Drawer {
    fn from(snapshot: BtwSnapshot) -> Self {
        Self {
            id: snapshot.id,
            model: snapshot.model_label,
            confirm_close: false,
            chat: Chat {
                turn: snapshot.active_turn,
                transcript: Transcript::history(&snapshot.messages),
                ..Default::default()
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pane {
    Main,
    Btw,
}

impl Session {
    pub(crate) fn set_skills(&mut self, skills: Arc<Vec<SkillEntry>>) {
        self.skills = skills;
        let composer = &mut self.main.composer;
        if let Some(menu) = &composer.completion
            && menu.prefix == '$'
        {
            composer.edit(
                composer.text.clone(),
                menu.range.end,
                Pane::Main,
                &self.skills,
            );
        }
    }

    pub(crate) fn can_predict(&self) -> bool {
        !self.running()
            && self.read_only_reason.is_none()
            && self.recipient().is_none()
            && self.queued.is_empty()
            && self.main.ask.is_none()
            && !self.main.transcript.0.is_empty()
            && self.main.composer.text.is_empty()
            && self.main.composer.attachments.is_empty()
    }

    pub(crate) fn rollback(&mut self, draft: Composer, optimistic: std::ops::Range<usize>) {
        self.starting = false;
        self.main.stopping = false;
        self.queued.clear();
        let log = &mut self.main.transcript.0;
        if optimistic.end <= log.len() {
            Arc::make_mut(log).drain(optimistic);
        }
        if self.main.composer.text.is_empty() && self.main.composer.attachments.is_empty() {
            self.main.composer = draft;
        }
    }

    pub(crate) fn chat_mut(&mut self, pane: Pane) -> Result<&mut Chat, String> {
        match pane {
            Pane::Main => Ok(&mut self.main),
            Pane::Btw => self
                .drawer
                .as_mut()
                .map(|d| &mut d.chat)
                .ok_or_else(|| "Side chat closed".into()),
        }
    }
    pub fn has_running_subagents(&self) -> bool {
        self.agents.values().any(|a| {
            a.live
                .as_ref()
                .is_some_and(|x| x.status == SubagentStatus::Running)
        })
    }
    pub fn display_title_for(&self, locale: Locale) -> &str {
        self.title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| {
                self.main
                    .transcript
                    .0
                    .iter()
                    .find_map(|block| match block.as_ref() {
                        Block::User(body) => {
                            let trimmed = body.trim();
                            (!trimmed.is_empty()).then_some(trimmed)
                        }
                        _ => None,
                    })
            })
            .unwrap_or(locale.strings().new_session)
    }
    pub fn running(&self) -> bool {
        self.starting
            || self.main.turn.is_some()
            || self.reviewing_turn.is_some()
            || self.waiting
            || self.compacting
            || self.has_running_subagents()
    }
    pub(crate) fn apply_goal(&mut self, snapshot: GoalSnapshot) {
        if snapshot.session_id == local_id(&self.id) {
            self.goal = snapshot.goal;
            self.reviewing_turn = snapshot.reviewing_turn;
        }
    }
    pub fn busy(&self) -> bool {
        self.running() || self.drawer.as_ref().is_some_and(|d| d.chat.turn.is_some())
    }
    pub fn recipient(&self) -> Option<&str> {
        match &self.filter {
            Filter::Child(id) => Some(id),
            _ => None,
        }
    }
    pub fn transcript(&self, filter: &Filter) -> Option<&Transcript> {
        match filter {
            Filter::All | Filter::Main => Some(&self.main.transcript),
            Filter::Child(id) => self.agents.get(id).map(|agent| &agent.transcript),
        }
    }
    pub fn ask(&self) -> Option<&ask_user::Prompt> {
        self.main.ask.as_ref()
    }
}

impl State {
    pub fn strings(&self) -> &'static Strings {
        self.locale.strings()
    }
    pub fn active(&self) -> Option<&Session> {
        if self.opening.is_some() {
            return None;
        }
        self.session(self.focused.as_ref()?)
    }
    pub fn session(&self, id: &str) -> Option<&Session> {
        self.sessions
            .get(id)
            .or_else(|| self.drafts.get(id).map(|draft| &draft.session))
    }
    pub fn pages(&self) -> impl Iterator<Item = &Session> {
        self.sessions
            .values()
            .chain(self.drafts.values().map(|draft| &draft.session))
    }
    pub fn is_draft(&self, id: &str) -> bool {
        self.drafts.contains_key(id)
    }
    pub(crate) fn session_mut(&mut self, id: &str) -> Option<&mut Session> {
        self.sessions.get_mut(id).or_else(|| {
            self.drafts
                .get_mut(id)
                .map(|draft| &mut Arc::make_mut(draft).session)
        })
    }
    pub(crate) fn focus(&mut self, id: &str) {
        if let Some(s) = self.sessions.get_mut(id) {
            s.unread = false;
        } else if !self.is_draft(id) {
            return;
        }
        self.focused = Some(id.into());
        self.opening = None;
        self.overlay = None;
    }
    pub(crate) fn cancel_open(&mut self) {
        if self.opening.take().is_some()
            && let Some(id) = &self.focused
            && let Some(session) = self.sessions.get_mut(id)
        {
            session.unread = false;
        }
    }
    pub(crate) fn route(&mut self, item: IdentifiedEvent) {
        let id = match &item.event {
            Event::SessionTitle { session_id, .. } => session_id,
            _ => &item.session_id,
        };
        if let Event::SessionTitle {
            title, generating, ..
        } = &item.event
            && let Some(project) = self.projects.iter().position(|p| p.id == item.project_id)
            && let Some(row) = self.projects[project]
                .rows
                .iter()
                .position(|r| r.summary.id == *id)
        {
            let project = &mut Arc::make_mut(&mut self.projects)[project];
            let row = &mut Arc::make_mut(&mut project.rows)[row];
            row.summary.title.clone_from(title);
            row.summary.title_generating = *generating;
        }
        let locale = self.locale;
        let Some(session) = self.sessions.get_mut(id) else {
            return;
        };
        if session.project != item.project_id {
            return;
        }
        match item.event {
            Event::SessionTitle {
                title, generating, ..
            } => {
                session.title = title;
                session.generating = generating;
                return;
            }
            Event::Turn(event) => {
                let waiting = matches!(
                    event.kind,
                    jarvix_transport::TurnEventKind::Exited(TurnExitReason::Completed)
                );
                if !session.main.apply(event) {
                    return;
                }
                session.waiting = waiting;
            }
            Event::BtwTurn { btw_id, event } => {
                let Some(drawer) = &mut session.drawer else {
                    return;
                };
                if btw_id != drawer.id || !drawer.chat.apply(event) {
                    return;
                }
            }
            Event::Wakeup { id, prompt } => {
                session.main.turn = Some(id);
                session.main.transcript.user(prompt);
            }
            Event::Idle(reason) => {
                session.main.turn = None;
                session.main.stopping = false;
                session.main.restore_pending_steers();
                session.main.ask = None;
                session.reviewing_turn = None;
                session.waiting = false;
                if let TurnExitReason::Failed(error) = reason {
                    session.main.transcript.error(error);
                }
            }
            Event::SubagentsChanged => {}
            Event::GoalChanged(snapshot) => {
                session.apply_goal(snapshot);
                return;
            }
            Event::GoalReviewed {
                session_id,
                verdict,
            } => {
                if session_id == local_id(&session.id) && verdict.met {
                    session.main.transcript.notice(locale.strings().goal_met);
                } else {
                    return;
                }
            }
        }
        session.unread |= self.opening.is_some() || self.focused.as_ref() != Some(&session.id);
    }
}

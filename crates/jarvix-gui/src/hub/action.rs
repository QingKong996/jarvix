use crate::state::{Filter, LocalePreference, Overlay, Pane, SettingsTab, Slash, ThemePreference};
use jarvix_transport::{
    InteractionMode, ReasoningEffort, RewindMode, UserMessage,
    ask_user::Answer,
    config::ModelConfig,
    models::{ModelRole, ProviderDraft},
    skills::SkillEntry,
};
use std::path::PathBuf;

#[derive(Clone)]
pub enum Action {
    More(String),
    MoreArchived(String),
    Project(ProjectAction),
    Open(String),
    New(String),
    Library {
        project: String,
        session: String,
        operation: LibraryAction,
    },
    Session(String, Command),
    OpenSettings(SettingsTab),
    GlobalSettings(SettingsAction),
    CopyText(String),
    Overlay(Option<Overlay>),
    SetLocale(LocalePreference),
    SetTheme(ThemePreference),
    SetDesktopNotifications(bool),
    SetLeftSidebarWidth(u16),
    SetRightSidebarWidth(u16),
    SetWindowFocused(bool),
    OpenNotification(String),
    DismissError,
    Quit,
}

#[derive(Clone)]
pub enum ProjectAction {
    Create {
        mode: InteractionMode,
        path: PathBuf,
        name: Option<String>,
    },
    Rename {
        project: String,
        workspace: Option<String>,
        name: String,
    },
    Delete(String),
    Add {
        project: String,
        path: PathBuf,
    },
    Remove {
        project: String,
        workspace: String,
    },
    Repoint {
        project: String,
        path: PathBuf,
    },
}

#[derive(Clone, Copy)]
pub enum LibraryAction {
    Archive,
    Restore,
    Delete,
    DeleteArchived,
}

#[derive(Clone)]
pub enum Command {
    Edit {
        pane: Pane,
        text: String,
        cursor: usize,
    },
    Accept(Pane, usize),
    DismissCompletion(Pane),
    Paste(Pane),
    Attach(Pane, PathBuf),
    RemoveImage(Pane, usize),
    Submit(Pane),
    Steer(UserMessage),
    Interrupt,
    Respond {
        request: u64,
        answers: Option<Vec<Answer>>,
    },
    Filter(Filter),
    EditAgentDraft(String, String),
    SubmitAgentDraft(String),
    SendToSubagent(String, UserMessage),
    InterruptSubagents,
    Slash(Slash),
    SetGoal(String),
    PauseGoal,
    ClearGoal,
    Fork {
        index: Option<usize>,
        project: Option<String>,
    },
    Rewind(String, RewindMode),
    Title,
    OpenBtw,
    SendBtw(UserMessage),
    InterruptBtw,
    ConfirmCloseBtw(bool),
    CloseBtw,
    SwitchModel(String, Option<ReasoningEffort>),
}

#[derive(Clone)]
pub enum SettingsAction {
    SetPromptPrediction(bool),
    SetPermissionMode(jarvix_transport::config::PermissionMode),
    SwitchRole(ModelRole, String, Option<ReasoningEffort>),
    ResetRole(ModelRole),
    Effort(ModelRole, Option<ReasoningEffort>),
    SaveProvider(ProviderDraft),
    ProviderModels(String),
    SaveModel {
        provider: String,
        original: Option<String>,
        id: String,
        detail: Box<ModelConfig>,
    },
    AllowSubagent {
        provider: String,
        model: String,
        allowed: bool,
    },
    RefreshCatalog,
    SyncProvider(String),
    ApplySkills(Vec<SkillEntry>),
}

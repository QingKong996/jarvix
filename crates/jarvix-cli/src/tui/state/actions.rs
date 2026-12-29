use jarvix_transport::{ReasoningEffort, TurnId};

use super::{RewindMode, attachments::PreparedSubmission};
use jarvix_transport::{
    config::ModelConfig,
    models::{ModelRole, ProviderDraft},
    skills::SkillEntry,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Waiting,
    Thinking,
    RunningTool,
    Streaming,
    Retrying {
        attempt: u32,
        max_attempts: u32,
        delay_secs: u64,
    },
    Compacting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Quit,
    Stop,
    Copied,
    CopyFailed,
    NoClipboardImage,
}

pub(crate) enum KeyAction {
    Continue,
    RespondAskUser {
        request_id: u64,
        answers: Option<Vec<jarvix_transport::ask_user::Answer>>,
    },
    Quit,
    InterruptSubagents,
    InterruptGoal,
    ToggleSubagentsSidebar,
    SendToSubagent(String),
    OpenBtw(Option<PreparedSubmission>),
    SendBtw,
    InterruptBtw {
        btw_id: u64,
        turn_id: TurnId,
    },
    CloseBtw,
    Copy(String),
    PasteClipboard {
        allow_text_fallback: bool,
    },
    Goal(String),
    Permissions(String),
    NewSession,
    Compact(Option<String>),
    OpenSessions,
    ResumeSession(String),
    ArchiveSession(String),
    DeleteSession(String),
    OpenArchive,
    RestoreSession(String),
    RestoreAndOpenSession(String),
    DeleteArchivedSession(String),
    OpenFork,
    ApplyFork {
        message_index: Option<usize>,
    },
    OpenRewind,
    ApplyRewind {
        checkpoint_id: String,
        mode: RewindMode,
    },
    OpenSkills,
    ApplySkills(Vec<SkillEntry>),
    OpenModels,
    OpenProvider,
    ResetModel(ModelRole),
    SetSubagentModel {
        provider_id: String,
        model_id: String,
        allowed: bool,
    },
    SelectModel {
        role: ModelRole,
        spec: String,
        reasoning_effort: Option<ReasoningEffort>,
    },
    SaveProvider {
        draft: ProviderDraft,
        open_models: bool,
    },
    SaveModelDetail {
        provider_id: String,
        original_model_id: Option<String>,
        model_id: String,
        detail: Box<ModelConfig>,
    },
    SyncProviderModels(String),
    RefreshCatalog,
}

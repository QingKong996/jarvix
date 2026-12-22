use jarvix_transport::ReasoningEffort;

use super::RewindMode;
use jarvix_transport::{config::ModelConfig, models::ProviderDraft, skills::SkillEntry};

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
    Quit,
    InterruptSubagents,
    ToggleSubagentsSidebar,
    SendToSubagent(String),
    Copy(String),
    PasteClipboard {
        allow_text_fallback: bool,
    },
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
    SelectModel {
        spec: String,
        reasoning_effort: Option<ReasoningEffort>,
    },
    SaveProvider {
        draft: ProviderDraft,
    },
    OpenProviderModels {
        draft: ProviderDraft,
        save_first: bool,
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

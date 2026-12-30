pub(super) use super::conversions::{history, images, user_parts};
use serde::{Deserialize, Serialize};
use serde_json::Value;

macro_rules! error_codes {
    ($($name:ident = $value:literal),* $(,)?) => {
        #[repr(i32)]
        pub(super) enum ErrorCode {
            $($name = $value),*
        }

        #[cfg(feature = "codegen")]
        impl ErrorCode {
            pub fn values() -> Value {
                serde_json::json!({$(stringify!($name): $value),*})
            }
        }
    }
}

error_codes! {
    ParseError = -32700,
    InvalidRequest = -32600,
    MethodNotFound = -32601,
    InvalidParams = -32602,
    InternalError = -32603,
    OperationFailed = -32000,
    NotInitialized = -32001,
    AlreadyInitialized = -32002,
    TurnEnded = -32003,
    VersionMismatch = -32004,
}

macro_rules! wire_types {
    ($($(#[$attr:meta])* $kind:ident $name:ident { $($fields:tt)* })*) => {
        $(
            #[derive(Serialize, Deserialize)]
            #[cfg_attr(feature="codegen", derive(ts_rs::TS, schemars::JsonSchema))]
            $(#[$attr])*
            pub(super) $kind $name { $($fields)* }
        )*
        #[cfg(feature="codegen")]
        pub(super) fn declarations(cfg: &ts_rs::Config) -> Vec<String> {
            use ts_rs::TS;
            vec![Value::decl(cfg), $($name::decl(cfg)),*]
        }
    }
}

wire_types! {
    #[serde(deny_unknown_fields)]
    struct Empty {}
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Initialize {
        pub protocol_version: u32,
    }
    #[serde(rename_all = "camelCase")]
    struct Initialized {
        pub project_id: Option<String>,
        pub read_only_reason: Option<String>,
        pub protocol_version: u32,
        pub cwd: String,
        pub session_id: String,
        pub goal: Option<GoalState>,
    }
    #[serde(deny_unknown_fields)]
    struct SetGoal {
        pub text: String,
    }
    #[serde(rename_all = "snake_case")]
    enum GoalStatus { Active, Paused }
    struct GoalState {
        pub text: String,
        pub status: GoalStatus,
        pub reason: Option<String>,
    }
    #[serde(rename_all = "camelCase")]
    struct GoalSnapshot {
        pub session_id: String,
        pub goal: Option<GoalState>,
        pub reviewing_turn_id: Option<String>,
    }
    #[serde(rename_all = "camelCase")]
    struct GoalReview {
        pub session_id: String,
        pub met: bool,
        pub reason: String,
    }
    struct RpcError {
        pub code: i32,
        pub message: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Turn {
        pub turn_id: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct BtwTurn {
        pub btw_id: String,
        pub turn_id: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Image {
        pub media_type: String,
        pub data: String,
    }
    #[serde(deny_unknown_fields)]
    struct Prompt {
        pub text: String,
        #[serde(default)]
        pub images: Vec<Image>,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Steer {
        pub turn_id: String,
        pub text: String,
        #[serde(default)]
        pub images: Vec<Image>,
    }
    #[serde(deny_unknown_fields)]
    struct Compact {
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub focus: Option<String>,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct SessionId {
        pub session_id: String,
    }
    struct PromptPrediction {
        pub text: Option<String>,
        pub usage: Option<PredictionUsage>,
    }
    #[serde(rename_all = "camelCase")]
    struct PredictionUsage {
        pub input_tokens: String,
        pub output_tokens: String,
        pub total_tokens: String,
        pub cached_tokens: Option<String>,
    }
    #[serde(rename_all = "camelCase")]
    #[serde(deny_unknown_fields)]
    struct GenerateSessionTitle {
        pub session_id: String,
        #[serde(default)]
        #[cfg_attr(feature="codegen", ts(optional=nullable))]
        pub force: Option<bool>,
    }
    #[serde(rename_all = "camelCase")]
    struct SessionSnapshot {
        pub session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature="codegen", ts(optional))]
        pub goal: Option<GoalState>,
    }
    #[serde(rename_all = "camelCase")]
    struct SessionTitle {
        pub session_id: String,
        pub title: Option<String>,
        pub title_generating: bool,
    }
    #[serde(rename_all = "camelCase")]
    struct SessionInfo {
        pub project_id: String,
        pub title: Option<String>,
        pub title_generating: bool,
        pub parent_session_id: Option<String>,
        pub session_id: String,
        pub preview: String,
        pub updated_at: String,
        pub created_at: Option<String>,
        pub archived_at: Option<String>,
    }
    #[serde(rename_all = "camelCase")]
    enum Mode {
        ChatAndCode,
        ChatOnly,
        CodeOnly,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Fork {
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub project_id: Option<String>,
        #[serde(default)]
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub message_index: Option<usize>,
    }
    #[serde(rename_all = "camelCase")]
    struct Forked {
        pub session_id: String,
        pub notice: String,
    }
    #[serde(rename_all = "camelCase")]
    struct ForkPoint {
        pub message_index: Option<usize>,
        pub turn_number: Option<usize>,
        pub preview: String,
        pub is_latest: bool,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Rewind {
        pub checkpoint_id: String,
        pub mode: Mode,
    }
    #[serde(rename_all = "camelCase")]
    struct Checkpoint {
        pub included: Vec<String>,
        pub skipped: Vec<String>,
        pub diff: Option<FileChanges>,
        pub checkpoint_id: String,
        pub label: String,
        pub created_at: String,
        pub modes: Vec<Mode>,
    }
    struct Rewound {
        pub prefill: Option<String>,
        pub notice: String,
    }
    #[derive(Clone, PartialEq)]
    #[serde(rename_all = "lowercase")]
    enum Effort {
        Off,
        Low,
        Medium,
        High,
        XHigh,
        Max,
    }
    #[serde(rename_all = "lowercase")]
    enum ModelRole {
        Main,
        Utility,
    }
    #[serde(deny_unknown_fields)]
    struct ResetModel {
        pub role: ModelRole,
    }
    #[serde(deny_unknown_fields)]
    struct SetEffort {
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub role: Option<ModelRole>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub effort: Option<Effort>,
    }
    #[serde(deny_unknown_fields)]
    struct SwitchModel {
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub role: Option<ModelRole>,
        pub spec: String,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub effort: Option<Effort>,
    }
    #[derive(Clone, PartialEq)]
    #[serde(rename_all = "camelCase")]
    struct SelectedModel {
        pub spec: String,
        pub label: String,
        pub effort: Option<Effort>,
        pub supports_images: bool,
    }
    #[derive(Clone, PartialEq)]
    struct RoleSelection {
        pub spec: String,
        pub effort: Option<Effort>,
        pub inherited: bool,
    }
    #[derive(Clone, PartialEq)]
    struct ModelRoles {
        pub main: RoleSelection,
        pub utility: RoleSelection,
    }
    #[derive(Clone, PartialEq)]
    struct ModelState {
        #[serde(flatten)]
        pub main: SelectedModel,
        pub roles: ModelRoles,
    }
    #[serde(rename_all = "camelCase")]
    struct Model {
        pub spec: String,
        pub display_name: String,
        pub provider_id: String,
        pub context_window: Option<String>,
        pub max_output_tokens: Option<String>,
        pub reasoning_efforts: Vec<Effort>,
    }
    #[serde(rename_all = "lowercase")]
    enum Modality {
        Text,
        Image,
        Pdf,
        Audio,
        Video,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct ModelCost {
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub input: Option<f64>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub output: Option<f64>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub cache_read: Option<f64>,
    }
    #[serde(rename_all = "camelCase")]
    struct ModelDetail {
        pub subagent: bool,
        pub model_id: String,
        pub display_name: String,
        pub spec: String,
        pub context_window: Option<String>,
        pub max_output_tokens: Option<String>,
        pub reasoning: bool,
        pub reasoning_efforts: Vec<Effort>,
        pub input_modalities: Vec<Modality>,
        pub cost: Option<ModelCost>,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct ProviderId {
        pub provider_id: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct SetSubagentModel {
        pub provider_id: String,
        pub model_id: String,
        pub allowed: bool,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct SaveModelDetail {
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub subagent: Option<bool>,
        pub provider_id: String,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub original_model_id: Option<String>,
        pub model_id: String,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub name: Option<String>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub context_window: Option<String>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub max_output_tokens: Option<String>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub reasoning: Option<bool>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub reasoning_efforts: Option<Vec<Effort>>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub input_modalities: Option<Vec<Modality>>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub cost: Option<ModelCost>,
    }
    #[serde(rename_all = "snake_case")]
    enum Protocol {
        Auto,
        #[serde(rename = "openai")]
        OpenAi,
        #[serde(rename = "openai_responses")]
        OpenAiResponses,
        Anthropic,
        Gemini,
    }
    #[serde(rename_all = "camelCase")]
    struct Provider {
        pub id: String,
        pub name: String,
        pub protocol: Protocol,
        pub configured: bool,
        pub has_credentials: bool,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct SaveProvider {
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub original_provider_id: Option<String>,
        pub id: String,
        pub name: String,
        pub protocol: Protocol,
        pub base_url: String,
        pub api_key: String,
        pub api_key_env: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct AgentMessage {
        pub agent_id: String,
        pub text: String,
        #[serde(default)]
        pub images: Vec<Image>,
    }
    #[serde(rename_all = "camelCase")]
    struct Agent {
        pub agent_id: String,
        pub parent_agent_id: String,
        pub depth: usize,
        pub name: Option<String>,
        pub status: String,
        pub task: String,
        pub activity: Option<String>,
        pub history: Vec<ChatMessage>,
    }
    #[serde(rename_all = "camelCase")]
    struct Skill {
        pub name: String,
        pub description: String,
        pub argument_hint: Option<String>,
        pub enabled: bool,
    }
    #[serde(deny_unknown_fields)]
    struct SkillToggle {
        pub name: String,
        pub enabled: bool,
    }
    #[serde(deny_unknown_fields)]
    struct ApplySkills {
        pub entries: Vec<SkillToggle>,
    }
    #[serde(
        tag = "type",
        rename_all = "camelCase",
        rename_all_fields = "camelCase"
    )]
    enum Part {
        Text {
            text: String,
        },
        Image(Image),
        Thinking {
            text: String,
        },
        ToolCall {
            call_id: String,
            name: String,
            arguments: Value,
        },
    }
    #[serde(
        tag = "role",
        rename_all = "camelCase",
        rename_all_fields = "camelCase"
    )]
    enum ChatMessage {
        System {
            text: String,
        },
        User {
            content: Vec<Part>,
        },
        Assistant {
            content: Vec<Part>,
        },
        ToolResult {
            call_id: String,
            name: String,
            is_error: bool,
            content: Vec<Part>,
        },
    }
    #[serde(rename_all = "camelCase")]
    struct Snapshot {
        pub project_id: String,
        pub cwd: String,
        pub read_only_reason: Option<String>,
        pub roots: Vec<String>,
        pub seq: String,
        pub session_id: String,
        pub goal: Option<GoalState>,
        pub reviewing_turn_id: Option<String>,
        pub model: ModelState,
        pub active_turn_id: Option<String>,
        pub pending_ask_user: Option<AskUserPrompt>,
        pub compacting: bool,
        pub context_tokens: String,
        pub history: Vec<ChatMessage>,
        pub subagents: Vec<Agent>,
        pub btw: Option<BtwSnapshot>,
    }
    #[serde(rename_all = "camelCase")]
    struct BtwSnapshot {
        pub btw_id: String,
        pub model: SelectedModel,
        pub active_turn_id: Option<String>,
        pub history: Vec<ChatMessage>,
    }
    #[serde(rename_all = "camelCase")]
    struct BtwEvent {
        pub btw_id: String,
        pub event: TurnPayload,
    }
    #[serde(tag = "type", rename_all = "camelCase")]
    enum TurnPayload {
        Started(Turn),
        AskUserChanged(AskUserChanged),
        TextDelta(Delta),
        ThinkingDelta(Delta),
        Steered(Delivered),
        WakeupDelivered(Delivered),
        Retrying(Retry),
        StepCompleted(Step),
        Completed(Completion),
        ToolStarted(ToolStart),
        ToolOutput(ToolOutput),
        ToolCompleted(ToolEnd),
        Usage(Usage),
        Compacted(Compacted),
    }
    #[serde(tag = "status", rename_all = "camelCase")]
    enum Exit {
        Completed,
        Cancelled,
        Failed { message: String },
    }
    #[serde(rename_all = "camelCase")]
    struct Completion {
        pub turn_id: String,
        pub reason: Exit,
    }
    #[serde(rename_all = "camelCase")]
    struct Delta {
        pub turn_id: String,
        pub delta: String,
    }
    #[serde(rename_all = "camelCase")]
    struct Delivered {
        pub turn_id: String,
        pub content: Vec<Part>,
    }
    #[serde(rename_all = "camelCase")]
    struct Wakeup {
        pub turn_id: String,
        pub prompt: String,
    }
    #[serde(rename_all = "camelCase")]
    struct ToolStart {
        pub turn_id: String,
        pub call_id: String,
        pub name: String,
        pub arguments: Value,
    }
    #[serde(rename_all = "camelCase")]
    struct AskUserChanged {
        pub turn_id: String,
        pub prompt: Option<AskUserPrompt>,
    }
    #[serde(rename_all = "camelCase")]
    struct AskUserPrompt {
        pub request_id: String,
        pub turn_id: String,
        pub call_id: String,
        pub questions: Vec<AskUserQuestion>,
    }
    #[serde(rename_all = "camelCase")]
    struct AskUserQuestion {
        pub question: String,
        pub header: Option<String>,
        pub multi_select: bool,
        pub options: Vec<AskUserOption>,
    }
    struct AskUserOption {
        pub label: String,
        pub description: Option<String>,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct AskUserCancel {
        pub request_id: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct AskUserReply {
        pub request_id: String,
        pub answers: Vec<AskUserAnswer>,
    }
    #[serde(deny_unknown_fields)]
    struct AskUserAnswer {
        pub selected: Vec<String>,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub custom: Option<String>,
    }
    #[serde(rename_all = "camelCase")]
    struct ToolOutput {
        pub turn_id: String,
        pub call_id: String,
        pub delta: String,
    }
    #[serde(rename_all = "camelCase")]
    struct ToolEnd {
        pub turn_id: String,
        pub call_id: String,
        pub summary: String,
        pub is_error: bool,
    }
    #[serde(rename_all = "camelCase")]
    struct Step {
        pub turn_id: String,
        pub summary: String,
        pub history_len: usize,
        pub snapshot: Option<String>,
    }
    #[serde(rename_all = "camelCase")]
    struct Usage {
        pub turn_id: String,
        pub input_tokens: String,
        pub output_tokens: String,
        pub total_tokens: String,
        pub cached_tokens: Option<String>,
    }
    #[serde(rename_all = "camelCase")]
    struct Retry {
        pub turn_id: String,
        pub attempt: u32,
        pub max_attempts: u32,
        pub delay_ms: String,
        pub reason: String,
    }
    #[serde(rename_all = "camelCase")]
    struct Compacted {
        pub turn_id: Option<String>,
        pub kind: String,
        pub before_tokens: String,
        pub after_tokens: String,
    }
    struct FileChanges {
        pub added: usize,
        pub modified: usize,
        pub deleted: usize,
    }
    #[serde(rename_all = "camelCase")]
    struct Project {
        pub id: String,
        pub name: String,
        pub primary_workspace_id: String,
        pub created_at: String,
        pub updated_at: String,
        pub read_only_reason: Option<String>,
        pub workspaces: Vec<Workspace>,
    }
    #[serde(rename_all = "camelCase")]
    struct Workspace {
        pub id: String,
        pub name: String,
        pub path: String,
        pub is_primary: bool,
        pub project_id: String,
        pub created_at: String,
        pub updated_at: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct ProjectId {
        pub project_id: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct RegisterProject {
        pub path: String,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub name: Option<String>,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct WorkspacePath {
        pub project_id: String,
        pub path: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct WorkspaceId {
        pub project_id: String,
        pub workspace_id: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Rename {
        pub project_id: String,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub workspace_id: Option<String>,
        pub name: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct SessionPage {
        pub project_id: String,
        pub limit: u32,
        pub offset: u32,
        pub archived: bool,
    }
    struct Gap {
        pub missed: String,
    }
}

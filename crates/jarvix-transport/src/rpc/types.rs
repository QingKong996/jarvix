use crate::{AssistantContent, ImageContent, Message, UserContent};
use jarvix_runtime::ToolResultContent;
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
        pub protocol_version: u32,
        pub cwd: String,
        pub session_id: String,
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
    #[serde(rename_all = "camelCase")]
    struct SessionInfo {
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
        #[serde(default)]
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub message_index: Option<usize>,
    }
    #[serde(rename_all = "camelCase")]
    struct Forked {
        pub session_id: String,
        pub notice: String,
    }
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Rewind {
        pub checkpoint_id: String,
        pub mode: Mode,
    }
    #[serde(rename_all = "camelCase")]
    struct Checkpoint {
        pub checkpoint_id: String,
        pub label: String,
        pub created_at: String,
        pub modes: Vec<Mode>,
    }
    struct Rewound {
        pub prefill: Option<String>,
        pub notice: String,
    }
    #[serde(rename_all = "lowercase")]
    enum Effort {
        Off,
        Low,
        Medium,
        High,
        XHigh,
        Max,
    }
    #[serde(deny_unknown_fields)]
    struct SetEffort {
        pub effort: Effort,
    }
    #[serde(deny_unknown_fields)]
    struct SwitchModel {
        pub spec: String,
        #[cfg_attr(feature="codegen",ts(optional=nullable))]
        pub effort: Option<Effort>,
    }
    #[serde(rename_all = "camelCase")]
    struct SelectedModel {
        pub spec: String,
        pub label: String,
        pub effort: Option<Effort>,
        pub supports_images: bool,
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
        pub seq: String,
        pub session_id: String,
        pub model: SelectedModel,
        pub active_turn_id: Option<String>,
        pub compacting: bool,
        pub context_tokens: String,
        pub history: Vec<ChatMessage>,
        pub subagents: Vec<Agent>,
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
    struct Gap {
        pub missed: String,
    }
}

macro_rules! mapping {
    ($wire:ident, $native:path, $($case:ident),+) => {
        impl From<$native> for $wire {
            fn from(value: $native) -> Self {
                use $native as Native;
                match value { $(Native::$case => Self::$case),+ }
            }
        }
        impl From<$wire> for $native {
            fn from(value: $wire) -> Self {
                match value { $($wire::$case => Self::$case),+ }
            }
        }
    };
}
mapping!(
    Effort,
    crate::ReasoningEffort,
    Off,
    Low,
    Medium,
    High,
    XHigh,
    Max
);
mapping!(Mode, crate::RewindMode, ChatAndCode, ChatOnly, CodeOnly);
mapping!(
    Protocol,
    crate::ProviderProtocol,
    Auto,
    OpenAi,
    OpenAiResponses,
    Anthropic,
    Gemini
);

impl From<ImageContent> for Image {
    fn from(image: ImageContent) -> Self {
        Self {
            media_type: image.media_type,
            data: image.data,
        }
    }
}
pub(super) fn images(items: Vec<Image>) -> Vec<ImageContent> {
    items
        .into_iter()
        .map(|image| ImageContent {
            media_type: image.media_type,
            data: image.data,
            width: None,
            height: None,
        })
        .collect()
}

pub(super) fn user_parts(message: crate::UserMessage) -> Vec<Part> {
    message
        .content
        .into_iter()
        .map(|part| match part {
            UserContent::Text(t) => Part::Text { text: t.text },
            UserContent::Image(i) => Part::Image(i.into()),
        })
        .collect()
}

pub(super) fn history(messages: Vec<Message>) -> Vec<ChatMessage> {
    messages
        .into_iter()
        .map(|message| match message {
            Message::System(m) => ChatMessage::System { text: m.text },
            Message::User(m) => ChatMessage::User {
                content: user_parts(m),
            },
            Message::Assistant(m) => ChatMessage::Assistant {
                content: m
                    .content
                    .into_iter()
                    .filter_map(|part| match part {
                        AssistantContent::Text(t) => Some(Part::Text { text: t.text }),
                        AssistantContent::Thinking(t) => t.text.map(|text| Part::Thinking { text }),
                        AssistantContent::ToolCall(t) => Some(Part::ToolCall {
                            call_id: t.call_id,
                            name: t.name,
                            arguments: t.arguments,
                        }),
                    })
                    .collect(),
            },
            Message::ToolResult(m) => ChatMessage::ToolResult {
                call_id: m.call_id,
                name: m.tool_name,
                is_error: m.is_error,
                content: m
                    .content
                    .into_iter()
                    .map(|part| match part {
                        ToolResultContent::Text(t) => Part::Text { text: t.text },
                        ToolResultContent::Image(i) => Part::Image(i.into()),
                    })
                    .collect(),
            },
        })
        .collect()
}

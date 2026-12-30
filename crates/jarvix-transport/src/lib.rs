pub mod directory;
mod rpc;
#[cfg(test)]
mod tests;
pub use directory::Directory;
use jarvix_runtime::Runtime;
pub use jarvix_runtime::{
    AssistantContent, BtwSnapshot, CompactError, CompactionConfig, CompactionKind,
    CompactionOutcome, Conversation, Event, ForkPoint, ForkResult, GoalSnapshot, GoalState,
    GoalStatus, GoalVerdict, IdentifiedEvent, ImageContent, InteractionMode, Message, ModelOptions,
    ModelSettings, PromptPrediction, ProviderProtocol, ReasoningEffort, RewindEntry, RewindMode,
    RewindResult, SessionStart, SteerError, TURN_CANCELLED_NOTICE, TextContent, TurnEvent,
    TurnEventKind, TurnExitReason, TurnId, UserContent, UserMessage, ask_user,
    is_compaction_summary, is_final_turn_reply,
};
#[cfg(feature = "codegen")]
pub use rpc::protocol;
pub use rpc::serve_directory;
pub use rpc::serve_stdio;
use std::{error::Error, path::PathBuf, sync::Arc};
use tokio::sync::{broadcast, oneshot};
pub mod config {
    pub use jarvix_runtime::config::{
        ConfigPaths, DUPLICATE_MODEL_ID, DUPLICATE_PROVIDER_ID, LAST_SUBAGENT_MODEL, Modality,
        ModelConfig, ModelCost, PermissionMode,
    };
}
pub mod models {
    pub use jarvix_runtime::models::{
        ModelChoice, ModelRole, ModelRoles, ModelsSnapshot, ProviderDraft, ProviderListItem,
        RoleSelection, format_cost, format_modalities, format_token_count, format_usd,
        split_model_spec,
    };
}
pub mod session_store {
    pub use jarvix_runtime::session_store::{ArchivedSessionSummary, SessionSummary};
}
pub mod skills {
    pub use jarvix_runtime::skills::{
        SkillEntry, SkillInvocation, is_dollar_blocker, is_skill_name_char,
    };
}
pub mod subagent {
    pub use jarvix_runtime::subagent::{
        KILL_SUBAGENT_TOOL, LIST_SUBAGENTS_TOOL, LiveStep, LiveStepItem, MAIN_AGENT_ID,
        SEND_MESSAGE_TOOL, SPAWN_SUBAGENT_TOOL, SubagentListItem, SubagentStatus,
        WAIT_SUBAGENT_TOOL, WHITEBOARD_APPEND_TOOL, WHITEBOARD_PATCH_TOOL, WHITEBOARD_READ_TOOL,
        summarize_main_wakeup_notice, wait_label, wakeup_parts,
    };
}
pub mod apply_patch {
    pub use jarvix_runtime::apply_patch::{
        APPLY_PATCH_TOOL, preview_patch_diff, preview_text_patch_diff,
    };
}
pub mod shell {
    pub use jarvix_runtime::shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL};
}
pub mod view_image {
    pub use jarvix_runtime::view_image::{
        LoadedImage, VIEW_IMAGE_TOOL, encode_rgba_image, has_image_extension, load_image_from_path,
    };
}
pub mod checkpoint {
    pub use jarvix_runtime::checkpoint::{CheckpointKind, DiffSummary};
}
use config::{ModelConfig, PermissionMode};
use models::{ModelChoice, ModelRole, ModelsSnapshot, ProviderDraft};
use session_store::{ArchivedSessionSummary, SessionSummary};
use skills::SkillEntry;
use subagent::SubagentListItem;

pub type PendingPrediction = std::pin::Pin<Box<dyn Future<Output = PromptPrediction> + Send>>;

#[derive(Clone)]
pub struct BtwEvent {
    pub btw_id: u64,
    pub event: TurnEvent,
}

#[derive(Clone)]
pub struct Client {
    runtime: Arc<Runtime>,
    scoped: broadcast::Sender<IdentifiedEvent>,
    events: broadcast::Sender<Event>,
    btw_events: broadcast::Sender<BtwEvent>,
}

impl Client {
    pub fn open(
        cwd: PathBuf,
        start: SessionStart,
        model: Option<String>,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self, Box<dyn Error>> {
        Ok(Self::connect(Runtime::open(cwd, start, model, effort)?))
    }
    pub fn connect(runtime: Runtime) -> Self {
        let (events, _) = broadcast::channel(1024);
        let (btw_events, _) = broadcast::channel(1024);
        let (scoped, _) = broadcast::channel(1024);
        let scoped_tx = scoped.clone();
        let tx = events.clone();
        let btw_tx = btw_events.clone();
        let runtime = runtime.connect_identified(move |item| {
            if scoped_tx.receiver_count() != 0 {
                let _ = scoped_tx.send(item.clone());
            }
            match item.event {
                Event::BtwTurn { btw_id, event } => {
                    let _ = btw_tx.send(BtwEvent { btw_id, event });
                }
                other => {
                    let _ = tx.send(other);
                }
            }
        });
        Self {
            scoped,
            runtime,
            events,
            btw_events,
        }
    }
    pub fn subscribe_identified(&self) -> broadcast::Receiver<IdentifiedEvent> {
        self.scoped.subscribe()
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }
    pub fn subscribe_btw(&self) -> broadcast::Receiver<BtwEvent> {
        self.btw_events.subscribe()
    }
    pub fn goal(&self) -> GoalSnapshot {
        self.runtime.goal()
    }
    pub fn set_goal(&self, text: String) -> Result<GoalSnapshot, String> {
        self.runtime.set_goal(text)
    }
    pub fn pause_goal(&self) -> Result<GoalSnapshot, String> {
        self.runtime.pause_goal()
    }
    pub fn clear_goal(&self) -> Result<GoalSnapshot, String> {
        self.runtime.clear_goal()
    }
    pub fn send_message(
        &self,
        prompt: String,
        content: Vec<UserContent>,
        prefill: Option<String>,
    ) -> Result<TurnId, String> {
        self.runtime.send_message(prompt, content, prefill)
    }
    pub fn send_prompt(&self, prompt: String, images: Vec<ImageContent>) -> Result<TurnId, String> {
        self.runtime.send_prompt(prompt, images)
    }
    pub fn steer(&self, id: TurnId, prompt: &str, message: UserMessage) -> Result<(), SteerError> {
        self.runtime.steer(id, prompt, message)
    }
    pub fn interrupt(&self, id: TurnId) -> bool {
        self.runtime.interrupt(id)
    }
    pub fn pending_ask_user(&self) -> Option<ask_user::Prompt> {
        self.runtime.pending_ask_user()
    }
    pub fn active_turn(&self) -> Option<TurnId> {
        self.runtime.active_turn()
    }
    pub fn prompt_prediction_enabled(&self) -> bool {
        self.runtime.prompt_prediction_enabled()
    }
    pub fn save_prompt_prediction(&self, enabled: bool) -> Result<(), String> {
        self.runtime.save_prompt_prediction(enabled)
    }
    pub fn predict_prompt(&self) -> PendingPrediction {
        let runtime = self.runtime.clone();
        Box::pin(async move { runtime.predict_prompt().await })
    }
    pub fn respond_ask_user(
        &self,
        request_id: u64,
        answers: Option<Vec<ask_user::Answer>>,
    ) -> Result<(), String> {
        self.runtime.respond_ask_user(request_id, answers)
    }
    pub fn interrupt_goal(&self) {
        self.runtime.interrupt_goal();
    }
    pub fn interrupt_all(&self) -> bool {
        self.runtime.interrupt_all()
    }
    pub fn interrupt_subagents(&self) {
        self.runtime.interrupt_subagents()
    }
    pub fn btw_snapshot(&self) -> Option<BtwSnapshot> {
        self.runtime.btw_snapshot()
    }
    pub fn open_btw(&self) -> Result<BtwSnapshot, String> {
        self.runtime.open_btw()
    }
    pub fn send_btw_message(
        &self,
        prompt: String,
        content: Vec<UserContent>,
    ) -> Result<TurnId, String> {
        self.runtime.send_btw_message(prompt, content)
    }
    pub fn interrupt_btw(&self, btw_id: u64, id: TurnId) -> bool {
        self.runtime.interrupt_btw(btw_id, id)
    }
    pub fn close_btw(&self) -> Result<(), String> {
        self.runtime.close_btw()
    }
    pub fn subagents(&self) -> Vec<(SubagentListItem, Conversation)> {
        self.runtime.subagents()
    }
    pub fn whiteboard_snapshot(&self) -> Arc<str> {
        self.runtime.whiteboard_snapshot()
    }
    pub fn send_to_subagent(&self, id: &str, message: UserMessage) -> Result<(), String> {
        self.runtime.send_to_subagent(id, message)
    }
    pub fn compact(
        &self,
        focus: Option<String>,
    ) -> Result<oneshot::Receiver<Result<CompactionOutcome, CompactError>>, String> {
        self.runtime.compact(focus)
    }
    pub fn mode(&self) -> InteractionMode {
        self.runtime.mode()
    }
    pub fn project_id(&self) -> String {
        self.runtime.project_id()
    }
    pub fn read_only_reason(&self) -> Option<String> {
        self.runtime.read_only_reason()
    }
    pub fn roots(&self) -> Vec<PathBuf> {
        self.runtime.roots()
    }
    pub fn directory(&self) -> Directory {
        Directory(self.runtime.store())
    }
    pub fn fork_to_project(
        &self,
        project: &str,
        index: Option<usize>,
    ) -> Result<ForkResult, String> {
        self.runtime.fork_to_project(project, index)
    }
    pub fn cwd(&self) -> PathBuf {
        self.runtime.cwd()
    }
    pub fn session_id(&self) -> String {
        self.runtime.session_id()
    }
    pub fn history(&self) -> Vec<Message> {
        self.runtime.history()
    }
    pub fn history_snapshot(&self) -> Arc<Vec<Message>> {
        self.runtime.history_snapshot()
    }
    pub fn children(&self) -> Result<Vec<Conversation>, String> {
        self.runtime.children()
    }
    pub fn context_tokens(&self) -> u64 {
        self.runtime.context_tokens()
    }
    pub fn generate_session_title(&self, id: &str, force: bool) -> Result<bool, String> {
        self.runtime.generate_session_title(id, force)
    }
    pub fn list_sessions(&self) -> Result<Vec<SessionSummary>, String> {
        self.runtime.list_sessions()
    }
    pub fn list_archived_sessions(&self) -> Result<Vec<ArchivedSessionSummary>, String> {
        self.runtime.list_archived_sessions()
    }
    pub fn new_session(&self) -> Result<(), String> {
        self.runtime.new_session()
    }
    pub fn resume_session(&self, id: &str) -> Result<(), String> {
        self.runtime.resume_session(id)
    }
    pub fn resume_session_with_reload(&self, id: &str) -> Result<bool, String> {
        self.runtime.resume_session_with_reload(id)
    }
    pub fn archive_session(&self, id: &str) -> Result<bool, String> {
        self.runtime.archive_session(id)
    }
    pub fn delete_session(&self, id: &str) -> Result<bool, String> {
        self.runtime.delete_session(id)
    }
    pub fn restore_session(&self, id: &str) -> Result<(), String> {
        self.runtime.restore_session(id)
    }
    pub fn delete_archived_session(&self, id: &str) -> Result<(), String> {
        self.runtime.delete_archived_session(id)
    }
    pub fn list_fork_points(&self) -> Vec<ForkPoint> {
        self.runtime.list_fork_points()
    }
    pub fn fork_session(&self, message_index: Option<usize>) -> Result<ForkResult, String> {
        self.runtime.fork_session(message_index)
    }
    pub fn list_checkpoints(&self) -> Vec<RewindEntry> {
        self.runtime.list_checkpoints()
    }
    pub fn rewind(&self, id: &str, mode: RewindMode) -> Result<RewindResult, String> {
        self.runtime.rewind(id, mode)
    }
    pub fn list_skills(&self) -> Vec<SkillEntry> {
        self.runtime.list_skills()
    }
    pub fn prepare_skill_scan(&self) -> impl FnOnce() -> Vec<SkillEntry> + use<> {
        self.runtime.prepare_skill_scan()
    }
    pub fn refresh_skills(&self) -> Arc<[SkillEntry]> {
        self.runtime.refresh_skills()
    }
    pub fn synced_skills(&self) -> Option<Arc<[SkillEntry]>> {
        self.runtime.synced_skills()
    }
    pub fn apply_skills(&self, entries: &[SkillEntry]) -> Result<(), String> {
        self.runtime.apply_skills(entries)
    }
    pub fn permission_mode(&self) -> PermissionMode {
        self.runtime.permission_mode()
    }
    pub fn set_permission_mode(&self, mode: PermissionMode) {
        self.runtime.set_permission_mode(mode)
    }
    pub fn save_permission_mode(&self, mode: PermissionMode) -> Result<(), String> {
        self.runtime.save_permission_mode(mode)
    }
    pub fn model(&self) -> ModelSettings {
        self.runtime.model()
    }
    pub fn list_models(&self) -> ModelsSnapshot {
        self.runtime.list_models()
    }
    pub fn reload_models(&self) -> Result<(), String> {
        self.runtime.reload_models()
    }
    pub fn switch_model(&self, spec: &str, effort: Option<ReasoningEffort>) -> Result<(), String> {
        self.runtime.switch_model(spec, effort)
    }
    pub fn switch_model_role(
        &self,
        role: ModelRole,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        self.runtime.switch_model_role(role, spec, effort)
    }
    pub fn reset_model_role(&self, role: ModelRole) -> Result<(), String> {
        self.runtime.reset_model_role(role)
    }
    pub fn set_role_effort(
        &self,
        role: ModelRole,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        self.runtime.set_role_effort(role, effort)
    }
    pub fn save_provider(&self, draft: ProviderDraft) -> Result<String, String> {
        self.runtime.save_provider(draft)
    }
    pub fn set_subagent_model(
        &self,
        provider: &str,
        model: &str,
        allowed: bool,
    ) -> Result<(), String> {
        self.runtime.set_subagent_model(provider, model, allowed)
    }
    pub fn switch_session_model(
        &self,
        spec: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<(), String> {
        self.runtime.switch_session_model(spec, effort)
    }
    pub fn provider_models(&self, id: &str) -> Vec<ModelChoice> {
        self.runtime.provider_models(id)
    }
    pub fn save_model_detail(
        &self,
        provider: &str,
        original: Option<&str>,
        id: &str,
        detail: ModelConfig,
    ) -> Result<bool, String> {
        self.runtime
            .save_model_detail(provider, original, id, detail)
    }

    pub async fn refresh_catalog(&self) -> Result<usize, String> {
        self.runtime.refresh_catalog().await
    }
    pub async fn sync_provider(&self, id: &str) -> Result<usize, String> {
        self.runtime.sync_provider(id).await
    }
}

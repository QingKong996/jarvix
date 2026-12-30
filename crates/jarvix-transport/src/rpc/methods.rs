#[cfg(test)]
mod tests;

use super::{Background, Server, VERSION, events::Notice, types::*};
use crate::{Client, TurnId, UserMessage, config, models::ProviderDraft};
use serde_json::Value;
use std::collections::HashMap;

impl RpcError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: code as i32,
            message: message.into(),
        }
    }

    fn invalid_params() -> Self {
        Self::new(ErrorCode::InvalidParams, "Invalid params")
    }

    fn model_operation(operation: &str, error: &str) -> Self {
        // Runtime diagnostics can contain a credential-bearing URL or a line of TOML.
        let message = if let Some(status) = error
            .rsplit_once(" returned HTTP ")
            .and_then(|(_, status)| status.split_whitespace().next())
            .and_then(|code| code.parse::<u16>().ok())
        {
            format!("{operation} failed (HTTP {status})")
        } else if error == "Provider configuration changed during sync"
            || error == config::LAST_SUBAGENT_MODEL
            || error == config::DUPLICATE_MODEL_ID
            || error == config::DUPLICATE_PROVIDER_ID
        {
            error.into()
        } else if error.ends_with("has no base_url configured")
            || error.starts_with("provider base_url is required")
        {
            "Provider base URL is required".into()
        } else if error.starts_with("invalid TOML in ")
            || error.starts_with("invalid config in ")
            || error.starts_with("fix invalid ")
        {
            format!("{operation} failed (invalid configuration)")
        } else if error.starts_with("invalid models.dev JSON")
            || error.starts_with("invalid OpenAI models JSON")
            || error.starts_with("OpenAI models response missing")
        {
            format!("{operation} failed (invalid response)")
        } else if error.starts_with("failed to write ") || error.starts_with("failed to read ") {
            format!("{operation} failed (read or write error)")
        } else if error.contains(" failed: ") {
            format!("{operation} failed (request error)")
        } else {
            format!("{operation} failed")
        };
        Self::new(ErrorCode::OperationFailed, message)
    }
}

impl From<String> for RpcError {
    fn from(message: String) -> Self {
        Self::new(ErrorCode::OperationFailed, message)
    }
}

pub(super) fn selected(client: &Client) -> ModelState {
    let m = client.model();
    ModelState {
        main: SelectedModel {
            spec: m.spec,
            label: m.label,
            effort: m.options.reasoning_effort.map(Into::into),
            supports_images: m.options.supports_images,
        },
        roles: ModelRoles {
            main: m.roles.main.into(),
            utility: m.roles.utility.into(),
        },
    }
}

pub(super) fn btw_state(client: &Client) -> Option<(u64, SelectedModel)> {
    client.btw_snapshot().map(|btw| {
        (
            btw.id,
            SelectedModel {
                spec: btw.model,
                label: btw.model_label,
                effort: btw.options.reasoning_effort.map(Into::into),
                supports_images: btw.options.supports_images,
            },
        )
    })
}

pub(super) fn parse_u64(value: &str) -> Result<u64, RpcError> {
    value
        .parse::<u64>()
        .ok()
        .filter(|number| number.to_string() == value)
        .ok_or_else(RpcError::invalid_params)
}

pub(super) fn output_limit(value: &str) -> Result<u64, RpcError> {
    let limit = parse_u64(value)?;
    u32::try_from(limit).map_err(|_| RpcError::invalid_params())?;
    Ok(limit)
}

impl TryFrom<ModelCost> for config::ModelCost {
    type Error = RpcError;

    fn try_from(cost: ModelCost) -> Result<Self, Self::Error> {
        if [cost.input, cost.output, cost.cache_read]
            .into_iter()
            .flatten()
            .any(|n| !n.is_finite() || n < 0.0)
        {
            return Err(RpcError::invalid_params());
        }
        Ok(Self {
            input: cost.input,
            output: cost.output,
            cache_read: cost.cache_read,
        })
    }
}

fn encode(value: impl serde::Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(value)
        .map_err(|_| RpcError::new(ErrorCode::InternalError, "Internal error"))
}

fn agents(client: &Client) -> Vec<Agent> {
    client
        .subagents()
        .into_iter()
        .map(|(a, conversation)| Agent {
            agent_id: a.id,
            parent_agent_id: a.parent_agent_id,
            depth: a.depth,
            name: a.name,
            status: a.status.as_str().into(),
            task: a.task_preview,
            activity: a.current_activity,
            history: history(conversation.messages()),
        })
        .collect()
}

impl Server {
    fn params<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, RpcError> {
        if !self.initialized && method != "initialize" {
            return Err(RpcError::new(ErrorCode::NotInitialized, "Initialize first"));
        }
        serde_json::from_value(params).map_err(|_| RpcError::invalid_params())
    }

    fn active(&self, requested: &str) -> Result<TurnId, RpcError> {
        self.client
            .runtime
            .active_turn()
            .filter(|id| id.to_string() == requested)
            .ok_or_else(|| RpcError::new(ErrorCode::TurnEnded, "Turn is no longer running"))
    }
    fn session_changed(&mut self) {
        let snapshot = GoalSnapshot::from(self.client.goal());
        self.notices.push_back(Notice::Session(SessionSnapshot {
            session_id: snapshot.session_id,
            goal: snapshot.goal,
        }));
    }

    fn change_session<T>(
        &mut self,
        change: impl FnOnce(&Client) -> Result<T, String>,
    ) -> Result<T, RpcError> {
        let result = change(&self.client)?;
        self.session_changed();
        self.check_btw();
        self.check_model();
        Ok(result)
    }

    fn publish_model(&mut self, model: ModelState) {
        self.selected_model = model.clone();
        self.notices.push_back(Notice::Model(model));
    }

    fn check_btw(&mut self) {
        let current = btw_state(&self.client);
        if current != self.btw_state {
            self.btw_state = current;
            self.notices.push_back(Notice::BtwChanged(Empty {}));
        }
    }

    pub(super) fn check_model(&mut self) {
        // Read the current selection here so a late job cannot replay an older model.
        let current = selected(&self.client);
        if current != self.selected_model {
            self.publish_model(current);
        }
        self.check_btw();
    }
}

macro_rules! methods {
    (
        $($name:ident $method:literal ($server:ident, $arg:ident: $params:ty) -> $result:ty $body:block)*
        @background
        $($job:ident $route:literal ($client:ident, $input:ident: $request:ty) -> $output:ty $work:block)*
    ) => {
        impl Server {
            $(fn $name(&mut $server, $arg: $params) -> Result<$result, RpcError> $body)*
            $(async fn $job($client: Client, $input: $request) -> Result<$output, RpcError> $work)*

            pub(super) fn dispatch(
                &mut self,
                method: &str,
                params: Value,
                id: Option<&Value>,
            ) -> Result<Option<Value>, RpcError> {
                match method {
                    $($method => {
                        let input = self.params(method, params)?;
                        encode(self.$name(input)?).map(Some)
                    },)*
                    $($route => {
                        let input = self.params(method, params)?;
                        let future = Self::$job(self.client.clone(), input);
                        let tx = self.background.clone();
                        self.pending.start($route, id, async move {
                            let result = future.await?;
                            let _ = tx.send(Background::CheckModel).await;
                            encode(result)
                        })?;
                        Ok(None)
                    },)*
                    _ if self.initialized =>super::directory::dispatch(&self.client.directory(),method,params).map(Some),
                    _ => Err(RpcError::new(ErrorCode::MethodNotFound, "Method not found")),
                }
            }
        }

        #[cfg(feature = "codegen")]
        pub(super) fn methods(cfg: &ts_rs::Config, schemas: &mut schemars::SchemaGenerator) -> Vec<Value> {
            use ts_rs::TS;
            macro_rules! register {
                ($rpc:literal, $handler:ident, $p:ty, $r:ty) => {
                    serde_json::json!({
                        "method":$rpc, "name":stringify!($handler),
                        "params":<$p>::name(cfg), "result":<$r>::name(cfg),
                        "paramsSchema":schemas.subschema_for::<$p>(),
                        "resultSchema":schemas.subschema_for::<$r>()
                    })
                }
            }
            vec![
                $(register!($method, $name, $params, $result),)*
                $(register!($route, $job, $request, $output),)*
            ]
        }
    }
}

methods! {
    initialize "initialize" (self, input: Initialize) -> Initialized {
        if self.initialized {
            return Err(RpcError::new(ErrorCode::AlreadyInitialized, "Already initialized"));
        }
        if input.protocol_version != VERSION {
            return Err(RpcError::new(
                ErrorCode::VersionMismatch,
                format!("Expected protocol version {VERSION}"),
            ));
        }
        self.initialized = true;
        Ok(Initialized {
            protocol_version: VERSION,
            project_id: Some(self.client.project_id()),
            read_only_reason: self.client.read_only_reason(),
            cwd: self.client.cwd().to_string_lossy().into_owned(),
            goal: GoalSnapshot::from(self.client.goal()).goal,
            session_id: self.client.session_id(),
        })
    }
    shutdown "shutdown" (self, _input: Empty) -> () {
        self.stopping = true;
        Ok(())
    }
    snapshot "state/snapshot" (self, _input: Empty) -> Snapshot {
        let (active, compacting, messages, goal) = self.client.runtime.execution_snapshot();
        let goal = GoalSnapshot::from(goal);
        Ok(Snapshot {
            seq: self.seq.to_string(),
            project_id: self.client.project_id(),
            cwd: self.client.cwd().display().to_string(),
            read_only_reason: self.client.read_only_reason(),
            roots: self.client.roots().iter().map(|p| p.display().to_string()).collect(),
            session_id: goal.session_id,
            goal: goal.goal,
            reviewing_turn_id: goal.reviewing_turn_id,
            model: selected(&self.client),
            active_turn_id: active.map(|id| id.to_string()),
            pending_ask_user: self.client.pending_ask_user().map(Into::into),
            compacting,
            context_tokens: self.client.context_tokens().to_string(),
            history: history(messages),
            subagents: agents(&self.client),
            btw: self.client.btw_snapshot().map(Into::into),
        })
    }
    interrupt_all "state/interruptAll" (self, _input: Empty) -> bool {
        let cancelled = self.client.interrupt_all();
        self.check_btw();
        Ok(cancelled)
    }
    get_goal "goal/get" (self, _input: Empty) -> GoalSnapshot {
        Ok(self.client.goal().into())
    }
    set_goal "goal/set" (self, input: SetGoal) -> GoalSnapshot {
        if input.text.trim().is_empty() {
            return Err(RpcError::invalid_params());
        }
        Ok(self.client.set_goal(input.text)?.into())
    }
    pause_goal "goal/pause" (self, _input: Empty) -> GoalSnapshot {
        Ok(self.client.pause_goal()?.into())
    }
    clear_goal "goal/clear" (self, _input: Empty) -> GoalSnapshot {
        Ok(self.client.clear_goal()?.into())
    }
    btw_snapshot "btw/snapshot" (self, _input: Empty) -> Option<BtwSnapshot> {
        Ok(self.client.btw_snapshot().map(Into::into))
    }
    open_btw "btw/open" (self, _input: Empty) -> BtwSnapshot {
        let snapshot = self.client.open_btw()?;
        self.btw_state = btw_state(&self.client);
        self.notices.push_back(Notice::BtwChanged(Empty {}));
        Ok(snapshot.into())
    }
    send_btw_message "btw/sendMessage" (self, input: Prompt) -> Turn {
        let message = UserMessage::with_images(&input.text, images(input.images));
        let id = self.client.send_btw_message(input.text, message.content)?;
        Ok(Turn { turn_id: id.to_string() })
    }
    interrupt_btw "btw/interrupt" (self, input: BtwTurn) -> bool {
        let btw_id = parse_u64(&input.btw_id)?;
        parse_u64(&input.turn_id)?;
        let id = self.client.btw_snapshot()
            .filter(|btw| btw.id == btw_id)
            .and_then(|btw| btw.active_turn)
            .filter(|id| id.to_string() == input.turn_id)
            .ok_or_else(|| RpcError::new(ErrorCode::TurnEnded, "Btw turn is no longer running"))?;
        Ok(self.client.interrupt_btw(btw_id, id))
    }
    close_btw "btw/close" (self, _input: Empty) -> () {
        self.client.close_btw()?;
        self.btw_state = btw_state(&self.client);
        self.notices.push_back(Notice::BtwChanged(Empty {}));
        Ok(())
    }
    send_message "turn/start" (self, input: Prompt) -> Turn {
        let id = self.client.send_prompt(input.text, images(input.images))?;
        Ok(Turn {
            turn_id: id.to_string(),
        })
    }
    steer "turn/steer" (self, input: Steer) -> () {
        let id = self.active(&input.turn_id)?;
        let message = UserMessage::with_images(&input.text, images(input.images));
        self.client
            .steer(id, &input.text, message)
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    interrupt "turn/interrupt" (self, input: Turn) -> bool {
        Ok(self.client.interrupt(self.active(&input.turn_id)?))
    }
    answer_ask_user "askUser/answer" (self, input: AskUserReply) -> () {
        let answers = input.answers.into_iter().map(|answer| crate::ask_user::Answer {
            selected: answer.selected,
            custom: answer.custom,
        }).collect();
        self.client.respond_ask_user(parse_u64(&input.request_id)?, Some(answers))?;
        Ok(())
    }
    cancel_ask_user "askUser/cancel" (self, input: AskUserCancel) -> () {
        self.client.respond_ask_user(parse_u64(&input.request_id)?, None)?;
        Ok(())
    }
    compact "context/compact" (self, input: Compact) -> () {
        let result = self.client.compact(input.focus)?;
        let tx = self.background.clone();
        tokio::spawn(async move {
            let event = match result.await {
                Ok(Ok(outcome)) => Notice::Compacted(Compacted::new(None, outcome)),
                Ok(Err(e)) => Notice::CompactFailed(e.to_string().into()),
                Err(_) => Notice::CompactFailed(RpcError::new(ErrorCode::InternalError, "Compaction stopped")),
            };
            let _ = tx.send(Background::Notice(event)).await;
        });
        Ok(())
    }
    new_session "session/new" (self, _input: Empty) -> SessionId {
        self.change_session(Client::new_session)?;
        Ok(SessionId { session_id: self.client.session_id() })
    }
    generate_session_title "session/generateTitle" (self, input: GenerateSessionTitle) -> bool {
        Ok(self.client.generate_session_title(&input.session_id, input.force.unwrap_or(false))?)
    }
    list_sessions "session/list" (self, _input: Empty) -> Vec<SessionInfo> {
        Ok(self
            .client
            .list_sessions()?
            .into_iter()
            .map(|s| SessionInfo {
                project_id: self.client.project_id(),
                title: s.title,
                title_generating: s.title_generating,
                parent_session_id: s.parent_session_id,
                session_id: s.id,
                preview: s.preview,
                updated_at: s.updated_at.to_rfc3339(),
                created_at: Some(s.created_at),
                archived_at: None,
            })
            .collect())
    }
    list_archived_sessions "session/listArchived" (self, _input: Empty) -> Vec<SessionInfo> {
        Ok(self
            .client
            .list_archived_sessions()?
            .into_iter()
            .map(|s| SessionInfo {
                project_id: self.client.project_id(),
                title: s.title,
                title_generating: s.title_generating,
                parent_session_id: s.parent_session_id,
                session_id: s.id,
                preview: s.preview,
                updated_at: s.updated_at.to_rfc3339(),
                created_at: None,
                archived_at: Some(s.archived_at.to_rfc3339()),
            })
            .collect())
    }
    list_fork_points "session/forkPoints" (self, _input: Empty) -> Vec<ForkPoint> {
        Ok(self.client.list_fork_points().into_iter().map(|point| ForkPoint {
            message_index: point.message_index,
            turn_number: point.turn_number,
            preview: point.preview,
            is_latest: point.is_latest,
        }).collect())
    }
    fork_session "session/fork" (self, input: Fork) -> Forked {
        let result = self.change_session(|client| match input.project_id {
            Some(id) => client.fork_to_project(&id, input.message_index),
            None => client.fork_session(input.message_index),
        })?;
        Ok(Forked {
            session_id: result.session_id,
            notice: result.notice,
        })
    }
    resume_session "session/resume" (self, input: SessionId) -> SessionId {
        self.change_session(|client| client.resume_session(&input.session_id))?;
        Ok(SessionId { session_id: self.client.session_id() })
    }
    archive_session "session/archive" (self, input: SessionId) -> bool {
        self.change_session(|client| client.archive_session(&input.session_id))
    }
    restore_session "session/restore" (self, input: SessionId) -> () {
        self.client.restore_session(&input.session_id)?;
        self.session_changed();
        Ok(())
    }
    delete_session "session/delete" (self, input: SessionId) -> bool {
        self.change_session(|client| client.delete_session(&input.session_id))
    }
    delete_archived_session "session/deleteArchived" (self, input: SessionId) -> () {
        self.client.delete_archived_session(&input.session_id)?;
        self.session_changed();
        Ok(())
    }
    list_checkpoints "session/checkpoints" (self, _input: Empty) -> Vec<Checkpoint> {
        Ok(self
            .client
            .list_checkpoints()
            .into_iter()
            .map(|entry| {
                let modes = entry
                    .available_modes()
                    .into_iter()
                    .map(Into::into)
                    .collect();
                Checkpoint {
                    checkpoint_id: entry.id,
                    included: entry.included,
                    skipped: entry.skipped,
                    diff: entry.diff.map(|diff| FileChanges {
                        added: diff.added,
                        modified: diff.modified,
                        deleted: diff.deleted,
                    }),
                    label: entry.label,
                    created_at: entry.created_at.to_rfc3339(),
                    modes,
                }
            })
            .collect())
    }
    rewind "session/rewind" (self, input: Rewind) -> Rewound {
        let result = self.change_session(|client| client.rewind(&input.checkpoint_id, input.mode.into()))?;
        Ok(Rewound {
            prefill: result.prefill,
            notice: result.notice,
        })
    }
    list_models "model/list" (self, _input: Empty) -> Vec<Model> {
        Ok(self
            .client
            .list_models()
            .models
            .into_iter()
            .map(|m| Model {
                spec: m.spec,
                display_name: m.display_name,
                provider_id: m.provider_id,
                context_window: m.context_window.map(|n| n.to_string()),
                max_output_tokens: m.max_output_tokens.map(|n| n.to_string()),
                reasoning_efforts: m.reasoning_efforts.into_iter().map(Into::into).collect(),
            })
            .collect())
    }
    switch_model "model/switch" (self, input: SwitchModel) -> () {
        let role = input.role.unwrap_or(ModelRole::Main).into();
        self.client.switch_model_role(role, &input.spec, input.effort.map(Into::into))?;
        self.publish_model(selected(&self.client));
        Ok(())
    }
    set_effort "model/setEffort" (self, input: SetEffort) -> () {
        let role = input.role.unwrap_or(ModelRole::Main).into();
        self.client.set_role_effort(role, input.effort.map(Into::into))?;
        self.publish_model(selected(&self.client));
        Ok(())
    }
    reset_model "model/reset" (self, input: ResetModel) -> () {
        if matches!(input.role, ModelRole::Main) {
            return Err(RpcError::invalid_params());
        }
        self.client.reset_model_role(input.role.into())?;
        self.publish_model(selected(&self.client));
        Ok(())
    }
    list_providers "provider/list" (self, _input: Empty) -> Vec<Provider> {
        Ok(self
            .client
            .list_models()
            .providers
            .into_iter()
            .map(|p| Provider {
                id: p.id,
                name: p.name,
                protocol: p.protocol.into(),
                configured: p.configured,
                has_credentials: p.has_credentials,
            })
            .collect())
    }
    save_provider "provider/save" (self, input: SaveProvider) -> String {
        let id = self.client.save_provider(ProviderDraft {
            original_id: input.original_provider_id,
            id: input.id,
            name: input.name,
            protocol: input.protocol.into(),
            base_url: input.base_url,
            api_key: input.api_key,
            api_key_env: input.api_key_env,
        }).map_err(|error| RpcError::model_operation("Saving provider", &error))?;
        self.check_model();
        Ok(id)
    }
    provider_models "provider/models" (self, input: ProviderId) -> Vec<ModelDetail> {
        let id = input.provider_id.trim();
        if id.is_empty() {
            return Err(RpcError::invalid_params());
        }
        Ok(self.client.provider_models(id).into_iter().map(Into::into).collect())
    }
    set_subagent_model "model/setSubagent" (self, input: SetSubagentModel) -> () {
        let provider_id = input.provider_id.trim();
        if provider_id.is_empty() || provider_id.contains("::") || input.model_id.trim().is_empty() {
            return Err(RpcError::invalid_params());
        }
        self.client.set_subagent_model(provider_id, &input.model_id, input.allowed)
            .map_err(|error| RpcError::model_operation("Updating subagent model", &error))?;
        self.check_model();
        Ok(())
    }
    save_model_detail "model/saveDetail" (self, input: SaveModelDetail) -> bool {
        let provider_id = input.provider_id.trim();
        if provider_id.is_empty() || provider_id.contains("::") || input.model_id.trim().is_empty() {
            return Err(RpcError::invalid_params());
        }
        let detail = config::ModelConfig {
            subagent: input.subagent,
            name: input.name,
            context_window: input.context_window.as_deref().map(parse_u64).transpose()?,
            max_output_tokens: input.max_output_tokens.as_deref().map(output_limit).transpose()?,
            reasoning: input.reasoning,
            reasoning_efforts: input.reasoning_efforts.map(|v| v.into_iter().map(Into::into).collect()),
            input_modalities: input.input_modalities.map(|v| v.into_iter().map(Into::into).collect()),
            cost: input.cost.map(TryInto::try_into).transpose()?,
        };
        let active = self.client.save_model_detail(
            provider_id, input.original_model_id.as_deref(), &input.model_id, detail,
        ).map_err(|error| RpcError::model_operation("Saving model", &error))?;
        if active {
            self.publish_model(selected(&self.client));
            self.check_btw();
        } else {
            self.check_model();
        }
        Ok(active)
    }
    list_subagents "subagent/list" (self, _input: Empty) -> Vec<Agent> {
        Ok(agents(&self.client))
    }
    send_to_subagent "subagent/sendMessage" (self, input: AgentMessage) -> () {
        self.client.send_to_subagent(
            &input.agent_id,
            UserMessage::with_images(input.text, images(input.images)),
        )?;
        Ok(())
    }
    interrupt_subagents "subagent/interrupt" (self, _input: Empty) -> () {
        self.client.interrupt_subagents();
        Ok(())
    }
    list_skills "skill/list" (self, _input: Empty) -> Vec<Skill> {
        Ok(self
            .client
            .list_skills()
            .into_iter()
            .map(|s| Skill {
                name: s.name,
                description: s.description,
                argument_hint: s.argument_hint,
                enabled: s.enabled,
            })
            .collect())
    }
    apply_skills "skill/apply" (self, input: ApplySkills) -> () {
        let mut available: HashMap<_, _> = self.client.list_skills().into_iter()
            .map(|entry| (entry.name.clone(), entry)).collect();
        let mut updates = Vec::with_capacity(input.entries.len());
        for toggle in input.entries {
            let mut entry = available.remove(&toggle.name).ok_or_else(|| {
                RpcError::new(ErrorCode::InvalidParams, "Unknown or duplicate skill name")
            })?;
            entry.enabled = toggle.enabled;
            updates.push(entry);
        }
        self.client.apply_skills(&updates)?;
        Ok(())
    }
    @background
    predict_prompt "session/predictPrompt" (client, input: SessionId) -> PromptPrediction {
        if input.session_id != client.session_id() {
            return Err(RpcError::invalid_params());
        }
        let prediction = client.predict_prompt().await;
        Ok(PromptPrediction {
            text: prediction.text.filter(|_| input.session_id == client.session_id()),
            usage: prediction.usage.map(|usage| PredictionUsage {
                input_tokens: usage.input_tokens.to_string(),
                output_tokens: usage.output_tokens.to_string(),
                total_tokens: usage.total_tokens.to_string(),
                cached_tokens: usage.cached_tokens.map(|n| n.to_string()),
            }),
        })
    }
    sync_provider "provider/sync" (client, input: ProviderId) -> usize {
        let id = input.provider_id.trim();
        if id.is_empty() {
            return Err(RpcError::invalid_params());
        }
        client.sync_provider(id).await
            .map_err(|error| RpcError::model_operation("Provider sync", &error))
    }
    refresh_catalog "model/refreshCatalog" (client, _input: Empty) -> usize {
        client.refresh_catalog().await
            .map_err(|error| RpcError::model_operation("Catalog refresh", &error))
    }
}

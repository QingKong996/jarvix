use super::{Server, VERSION, events::Notice, types::*};
use crate::{Client, TurnId, UserMessage, models::ProviderDraft};
use serde_json::Value;

impl RpcError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: code as i32,
            message: message.into(),
        }
    }
}

impl From<String> for RpcError {
    fn from(message: String) -> Self {
        Self::new(ErrorCode::OperationFailed, message)
    }
}

fn selected(client: &Client) -> SelectedModel {
    let m = client.model();
    SelectedModel {
        spec: m.spec,
        label: m.label,
        effort: m.options.reasoning_effort.map(Into::into),
        supports_images: m.options.supports_images,
    }
}

fn agents(client: &Client) -> Vec<Agent> {
    client
        .subagents()
        .into_iter()
        .map(|(a, conversation)| Agent {
            agent_id: a.id,
            name: a.name,
            status: a.status.as_str().into(),
            task: a.task_preview,
            activity: a.current_activity,
            history: history(conversation.messages()),
        })
        .collect()
}

impl Server {
    fn active(&self, requested: &str) -> Result<TurnId, RpcError> {
        self.client
            .runtime
            .active_turn()
            .filter(|id| id.to_string() == requested)
            .ok_or_else(|| RpcError::new(ErrorCode::TurnEnded, "Turn is no longer running"))
    }
    fn session_changed(&mut self) -> SessionId {
        let session_id = self.client.session_id();
        self.notice = Some(Notice::Session(SessionId {
            session_id: session_id.clone(),
        }));
        SessionId { session_id }
    }
    fn select(&mut self, spec: &str, effort: Option<Effort>) -> Result<(), RpcError> {
        self.client.switch_model(spec, effort.map(Into::into))?;
        self.notice = Some(Notice::Model(selected(&self.client)));
        Ok(())
    }
}

macro_rules! methods {
    ($($name:ident $method:literal ($server:ident, $arg:ident: $params:ty) -> $result:ty $body:block)*) => {
        impl Server {
            $(fn $name(&mut $server, $arg: $params) -> Result<$result, RpcError> $body)*

            pub(super) fn dispatch(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
                match method {
                    $($method => {
                        if !self.initialized && stringify!($name) != "initialize" {
                            return Err(RpcError::new(ErrorCode::NotInitialized, "Initialize first"));
                        }
                        let input = serde_json::from_value(params)
                            .map_err(|_| RpcError::new(ErrorCode::InvalidParams, "Invalid params"))?;
                        serde_json::to_value(self.$name(input)?)
                            .map_err(|_| RpcError::new(ErrorCode::InternalError, "Internal error"))
                    }),*
                    _ => Err(RpcError::new(ErrorCode::MethodNotFound, "Method not found")),
                }
            }
        }

        #[cfg(feature = "codegen")]
        pub(super) fn methods(cfg: &ts_rs::Config, schemas: &mut schemars::SchemaGenerator) -> Vec<Value> {
            use ts_rs::TS;
            vec![$(serde_json::json!({
                "method":$method, "name":stringify!($name),
                "params":<$params>::name(cfg), "result":<$result>::name(cfg),
                "paramsSchema":schemas.subschema_for::<$params>(),
                "resultSchema":schemas.subschema_for::<$result>()
            })),*]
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
            cwd: self.client.cwd().to_string_lossy().into_owned(),
            session_id: self.client.session_id(),
        })
    }
    shutdown "shutdown" (self, _input: Empty) -> () {
        self.stopping = true;
        Ok(())
    }
    snapshot "state/snapshot" (self, _input: Empty) -> Snapshot {
        let (active, compacting, messages) = self.client.runtime.execution_snapshot();
        Ok(Snapshot {
            seq: self.seq.to_string(),
            session_id: self.client.session_id(),
            model: selected(&self.client),
            active_turn_id: active.map(|id| id.to_string()),
            compacting,
            context_tokens: self.client.context_tokens().to_string(),
            history: history(messages),
            subagents: agents(&self.client),
        })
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
    compact "context/compact" (self, input: Compact) -> () {
        let result = self.client.compact(input.focus)?;
        let tx = self.background.clone();
        tokio::spawn(async move {
            let event = match result.await {
                Ok(Ok(outcome)) => Notice::compacted(None, outcome),
                Ok(Err(e)) => Notice::CompactFailed(e.to_string().into()),
                Err(_) => Notice::CompactFailed(RpcError::new(ErrorCode::InternalError, "Compaction stopped")),
            };
            let _ = tx.send(event).await;
        });
        Ok(())
    }
    new_session "session/new" (self, _input: Empty) -> SessionId {
        self.client.new_session()?;
        Ok(self.session_changed())
    }
    list_sessions "session/list" (self, _input: Empty) -> Vec<SessionInfo> {
        Ok(self
            .client
            .list_sessions()?
            .into_iter()
            .map(|s| SessionInfo {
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
                parent_session_id: s.parent_session_id,
                session_id: s.id,
                preview: s.preview,
                updated_at: s.updated_at.to_rfc3339(),
                created_at: None,
                archived_at: Some(s.archived_at.to_rfc3339()),
            })
            .collect())
    }
    fork_session "session/fork" (self, input: Fork) -> Forked {
        let result = self.client.fork_session(input.message_index)?;
        self.session_changed();
        Ok(Forked {
            session_id: result.session_id,
            notice: result.notice,
        })
    }
    resume_session "session/resume" (self, input: SessionId) -> SessionId {
        self.client.resume_session(&input.session_id)?;
        Ok(self.session_changed())
    }
    archive_session "session/archive" (self, input: SessionId) -> bool {
        let active = self.client.archive_session(&input.session_id)?;
        self.session_changed();
        Ok(active)
    }
    restore_session "session/restore" (self, input: SessionId) -> () {
        self.client.restore_session(&input.session_id)?;
        self.session_changed();
        Ok(())
    }
    delete_session "session/delete" (self, input: SessionId) -> bool {
        let active = self.client.delete_session(&input.session_id)?;
        self.session_changed();
        Ok(active)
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
                    label: entry.label,
                    created_at: entry.created_at.to_rfc3339(),
                    modes,
                }
            })
            .collect())
    }
    rewind "session/rewind" (self, input: Rewind) -> Rewound {
        let result = self
            .client
            .rewind(&input.checkpoint_id, input.mode.into())?;
        self.session_changed();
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
        self.select(&input.spec, input.effort)
    }
    set_effort "model/setEffort" (self, input: SetEffort) -> () {
        self.select(&self.client.model().spec, Some(input.effort))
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
        Ok(self.client.save_provider(ProviderDraft {
            id: input.id,
            name: input.name,
            protocol: input.protocol.into(),
            base_url: input.base_url,
            api_key: input.api_key,
            api_key_env: input.api_key_env,
        })?)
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
}

use super::{
    LiveStep, PendingPrompts, SpawnedSubagent, SubagentManager, SubagentSlot, SubagentStatus,
    SubagentTable,
};
use crate::{
    ConversationSession, Core, MemorySession, ReasoningEffort, SubagentSessionMeta, UserMessage,
    subagent::{
        CreateSessionError, MAIN_AGENT_ID, MAX_AGENT_DEPTH, SavedSubagent, SubagentModel,
        format_agent_message,
        runner::{ActorConfig, SubagentControl, run_subagent_actor},
        subagent_system_prompt,
        tools::agent_tools,
    },
};
use std::sync::Arc;
use tokio::runtime::Handle;

enum ChildStart<'a> {
    New {
        parent: &'a str,
        task: String,
        name: Option<String>,
    },
    Resume {
        message: UserMessage,
        session: Arc<dyn ConversationSession>,
    },
}

impl SubagentManager {
    pub fn spawn(
        &self,
        task: String,
        name: Option<String>,
        model: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<SpawnedSubagent, String> {
        self.spawn_from(MAIN_AGENT_ID, task, name, model, effort)
    }

    pub(in super::super) fn spawn_from(
        &self,
        parent: &str,
        task: String,
        name: Option<String>,
        model: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<SpawnedSubagent, String> {
        if !model
            .split_once("::")
            .is_some_and(|(provider, id)| !provider.trim().is_empty() && !id.trim().is_empty())
        {
            return Err("Expected a full provider::model ID from list_agent_models.".into());
        }
        let task = task.trim().to_owned();
        if task.is_empty() {
            return Err("task must not be empty".into());
        }
        let name = name
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        self.start_child(ChildStart::New { parent, task, name }, model, effort)
    }

    pub(super) fn resume_child(
        &self,
        saved: SavedSubagent,
        id: &str,
        message: UserMessage,
    ) -> Result<(), String> {
        let meta = saved
            .session
            .subagent()
            .filter(|meta| meta.agent_id == id && meta.depth() <= MAX_AGENT_DEPTH)
            .ok_or("Invalid subagent session")?;
        let effort = meta.reasoning_effort;
        self.start_child(
            ChildStart::Resume {
                message,
                session: saved.session,
            },
            &saved.model,
            effort,
        )?;
        Ok(())
    }

    fn start_child(
        &self,
        start: ChildStart<'_>,
        model: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<SpawnedSubagent, String> {
        let (mut ctx, agents_prompt) = {
            let context = self
                .inner
                .model_context
                .lock()
                .expect("model context lock poisoned");
            let selected = context
                .models
                .iter()
                .find(|candidate| candidate.model == model)
                .ok_or_else(|| {
                    format!(
                        "Model `{model}` is not allowed for subagents. Check list_agent_models."
                    )
                })?;
            (selected.clone(), context.agents_prompt.clone())
        };
        if let Some(effort) = effort {
            if !ctx.reasoning_efforts.contains(&effort) {
                return Err(format!(
                    "Unsupported reasoning_effort `{effort}` for `{model}`. Check list_agent_models."
                ));
            }
        } else if matches!(start, ChildStart::New { .. }) && !ctx.reasoning_efforts.is_empty() {
            return Err(format!(
                "reasoning_effort is required for `{model}`. Check list_agent_models."
            ));
        }
        ctx.options.reasoning_effort = effort;
        let runtime =
            Handle::try_current().map_err(|_| "spawning a subagent requires a Tokio runtime")?;

        let mut table = self
            .inner
            .table
            .lock()
            .expect("subagent table lock poisoned");
        let active_count = table
            .slots
            .iter()
            .filter(|slot| slot.status != SubagentStatus::Killed)
            .count();
        if active_count >= self.inner.max_active_subagents {
            return Err(format!(
                "maximum active subagents ({}) reached; kill an existing subagent before spawning another",
                self.inner.max_active_subagents
            ));
        }
        let (meta, session, message, task) = match start {
            ChildStart::New { parent, task, name } => {
                let caller = table.caller(parent)?;
                let mut ancestors = Vec::new();
                if let Some(slot) = caller {
                    if slot.meta.depth() >= MAX_AGENT_DEPTH {
                        return Err(format!("maximum agent depth ({MAX_AGENT_DEPTH}) reached"));
                    }
                    ancestors.clone_from(&slot.meta.ancestors);
                    ancestors.push(parent.to_owned());
                }
                let sender = caller.and_then(|slot| slot.meta.name.as_deref());
                let message = UserMessage::text(format_agent_message(parent, sender, &task));
                let (meta, session) =
                    self.create_child_session(&mut table, &ctx, name, ancestors)?;
                (meta, session, message, task)
            }
            ChildStart::Resume { message, session } => {
                let meta = session.subagent().ok_or("Missing subagent metadata")?;
                if table.parent.as_ref() != Some(&meta.parent_session_id)
                    || table.slots.iter().any(|s| s.meta.agent_id == meta.agent_id)
                {
                    return Err("Subagent session is no longer available".into());
                }
                if message.has_images() && !ctx.options.supports_images {
                    return Err("Subagent model does not support images".into());
                }
                let task = message.text_body();
                (meta.clone(), session, message, task)
            }
        };
        let id = meta.agent_id.clone();
        let name = meta.name.clone();
        let environment = self.inner.host.tools();
        let system =
            subagent_system_prompt(&environment.system_prompt, &meta, agents_prompt.as_deref());
        let core = Core::new(Arc::clone(&self.inner.adapter))
            .with_system(system)
            .with_tools(environment.tools)
            .with_tools(agent_tools(self, &id, meta.depth()));
        let core = Arc::new(core.with_shared_session(Arc::clone(&session)));
        let pending = PendingPrompts::new(session.as_ref(), &message);
        let control = Arc::new(SubagentControl::new(Arc::clone(&core), message));

        table.slots.push(SubagentSlot {
            supports_images: ctx.options.supports_images,
            pending,
            live_step: LiveStep::default(),
            turn_started_at: None,
            last_worked: None,
            session,
            meta,
            task,
            status: SubagentStatus::Running,
            current_activity: Some("starting".into()),
            turns_completed: 0,
            last_reply: None,
            last_error: None,
            waiters: Vec::new(),
            deferred_notice: None,
            control: Some(Arc::clone(&control)),
        });
        drop(table);

        let actor = ActorConfig {
            id: id.clone(),
            core,
            control,
            manager: Arc::downgrade(&self.inner),
            model: ctx.model,
            options: ctx.options,
            compaction: ctx.compaction,
        };
        runtime.spawn(run_subagent_actor(actor));
        self.inner.notify_state_changed();

        Ok(SpawnedSubagent {
            model: model.to_owned(),
            reasoning_effort: effort,
            id,
            name,
            status: SubagentStatus::Running,
        })
    }

    fn create_child_session(
        &self,
        table: &mut SubagentTable,
        model: &SubagentModel,
        name: Option<String>,
        ancestors: Vec<String>,
    ) -> Result<(SubagentSessionMeta, Arc<dyn ConversationSession>), String> {
        let mut meta = SubagentSessionMeta {
            parent_session_id: table.parent.clone().unwrap_or_default(),
            agent_id: String::new(),
            ancestors,
            name,
            reasoning_effort: model.options.reasoning_effort,
        };
        loop {
            table.next_id += 1;
            meta.agent_id = format!("sa-{}", table.next_id);
            if table.parent.is_none() {
                return Ok((meta, Arc::new(MemorySession::default())));
            }
            match self.inner.host.create_session(model, meta.clone()) {
                Ok(session) => return Ok((meta, session)),
                Err(CreateSessionError::AlreadyExists) => continue,
                Err(CreateSessionError::Failed(error)) => {
                    return Err(format!("failed to create subagent session: {error}"));
                }
            }
        }
    }
}

mod blocks;
pub use blocks::Blocks;

use super::{Agent, Composer, Session};
use jarvix_transport::{
    AssistantContent, Message, TurnEvent, TurnEventKind, TurnExitReason, TurnId, UserMessage,
    apply_patch::{APPLY_PATCH_TOOL, preview_patch_diff},
    ask_user, is_compaction_summary, is_final_turn_reply,
    subagent::{SubagentListItem, wakeup_parts},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

#[derive(Clone)]
pub struct PendingSteer {
    pub block: Arc<Block>,
    user: Arc<UserMessage>,
    pub label: Arc<str>,
}

#[derive(Clone, Default)]
pub struct Chat {
    pub turn: Option<TurnId>,
    pub stopping: bool,
    pub pending_steers: VecDeque<PendingSteer>,
    pub transcript: Transcript,
    pub composer: Composer,
    pub ask: Option<ask_user::Prompt>,
    pub retry: Option<String>,
    pub tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Transcript(pub Arc<Blocks>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    User(String),
    Thinking(String),
    Markdown(String),
    Tool(ToolCard),
    Notice(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCard {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    pub diff: Option<String>,
    pub output: String,
    pub result: Option<String>,
    pub error: bool,
}

impl Session {
    pub(crate) fn load_history(&mut self, messages: &[Message]) {
        let mut forks = BTreeMap::new();
        let transcript = Transcript::from_messages(messages, Some(&mut forks));
        if !self.main.pending_steers.is_empty() {
            let seen = self.main.transcript.users().count();
            for block in transcript.users().skip(seen) {
                self.main.pending_steers.pop_front_if(|p| p.block == *block);
            }
        }
        self.main.transcript = transcript;
        self.fork_indices = Arc::new(forks);
    }

    pub(crate) fn update_agents(
        &mut self,
        snapshots: impl IntoIterator<Item = (SubagentListItem, Arc<Vec<Message>>)>,
    ) {
        let mut agents = BTreeMap::new();
        for (live, history) in snapshots {
            let transcript = Transcript::live(
                self.agents.get(&live.id).map(|a| &a.transcript),
                &history,
                live.pending.uncommitted(&history),
                &live.live_step,
            );
            agents.insert(
                live.id.clone(),
                Agent {
                    parent_agent_id: live.parent_agent_id.clone(),
                    name: live.name.clone().unwrap_or_else(|| live.id.clone()),
                    live: Some(live),
                    transcript,
                },
            );
        }
        for (id, saved) in self.agents.iter() {
            if !agents.contains_key(id) {
                agents.insert(
                    id.clone(),
                    Agent {
                        parent_agent_id: saved.parent_agent_id.clone(),
                        name: saved.name.clone(),
                        live: None,
                        transcript: saved.transcript.clone(),
                    },
                );
            }
        }
        self.agents = Arc::new(agents);
    }
}

fn display_message(user: &UserMessage) -> String {
    user.inline_text(|n| format!("[Image {n}]"))
}

impl Transcript {
    fn users(&self) -> impl Iterator<Item = &Arc<Block>> {
        self.0
            .iter()
            .filter(|b| matches!(b.as_ref(), Block::User(_)))
    }
    pub(crate) fn history(messages: &[Message]) -> Self {
        Self::from_messages(messages, None)
    }
    fn from_messages(messages: &[Message], mut forks: Option<&mut BTreeMap<usize, usize>>) -> Self {
        let mut log = Self::default();
        for (index, message) in messages.iter().enumerate() {
            match message {
                Message::System(system) if is_compaction_summary(&system.text) => {
                    log.notice("Conversation compacted")
                }
                Message::System(_) => {}
                Message::User(user) => log.message(user),
                Message::Assistant(assistant) => {
                    let start = log.0.tail.len();
                    for part in &assistant.content {
                        match part {
                            AssistantContent::Thinking(t) => {
                                if let Some(text) = &t.text {
                                    log.push(Block::Thinking(text.clone()));
                                }
                            }
                            AssistantContent::Text(t) => log.push(Block::Markdown(t.text.clone())),
                            AssistantContent::ToolCall(t) => {
                                log.start(t.call_id.clone(), t.name.clone(), t.arguments.clone())
                            }
                        }
                    }
                    if let Some(forks) = forks.as_deref_mut()
                        && is_final_turn_reply(messages, index)
                        && let Some(offset) = log.0.tail[start..].iter().rposition(|b| {
                            matches!(b.as_ref(), Block::Markdown(text) if !text.trim().is_empty())
                        })
                    {
                        forks.insert(start + offset, index);
                    }
                }
                Message::ToolResult(r) => log.finish(&r.call_id, r.text_body(), r.is_error),
            }
        }
        log.committed();
        log
    }
    fn push(&mut self, block: Block) {
        Arc::make_mut(&mut self.0).push(Arc::new(block));
    }
    pub(crate) fn notice(&mut self, text: impl Into<String>) {
        let block = Block::Notice(text.into());
        if self.0.last().map(Arc::as_ref) != Some(&block) {
            self.push(block);
        }
    }
    pub(crate) fn error(&mut self, text: impl Into<String>) {
        let block = Block::Error(text.into());
        if self.0.last().map(Arc::as_ref) != Some(&block) {
            self.push(block);
        }
    }
    pub(crate) fn message(&mut self, user: &UserMessage) {
        self.user(display_message(user));
    }
    pub(crate) fn user(&mut self, text: String) {
        if let Some(items) = wakeup_parts(&text) {
            for (notice, body) in items {
                self.notice(notice);
                if let Some(body) = body {
                    self.push(Block::User(body.to_owned()));
                }
            }
        } else {
            self.push(Block::User(text));
        }
    }
    fn delta(&mut self, thinking: bool, delta: String) {
        let kind = if thinking {
            Block::Thinking
        } else {
            Block::Markdown
        };
        if !matches!(
            (thinking, self.0.last().map(Arc::as_ref)),
            (true, Some(Block::Thinking(_))) | (false, Some(Block::Markdown(_)))
        ) {
            self.push(kind(delta));
            return;
        }
        let last = Arc::make_mut(&mut self.0).last_mut().unwrap();
        if let Some(Block::Thinking(text) | Block::Markdown(text)) = Arc::get_mut(last) {
            text.push_str(&delta);
        } else if let Block::Thinking(text) | Block::Markdown(text) = last.as_ref() {
            *last = Arc::new(kind([text.as_str(), &delta].concat()));
        }
    }
    fn start(&mut self, id: String, name: String, arguments: Value) {
        let diff = (name == APPLY_PATCH_TOOL)
            .then(|| {
                arguments
                    .get("input")
                    .and_then(Value::as_str)
                    .map(preview_patch_diff)
            })
            .flatten()
            .filter(|d| !d.is_empty());
        self.push(Block::Tool(ToolCard {
            id,
            name,
            arguments,
            diff,
            output: String::new(),
            result: None,
            error: false,
        }));
    }
    pub(crate) fn card(&mut self, id: &str) -> Option<&mut ToolCard> {
        let index = (0..self.0.len())
            .rfind(|&i| matches!(self.0[i].as_ref(), Block::Tool(t) if t.id == id))?;
        let block = Arc::make_mut(&mut self.0).get_mut(index)?;
        match Arc::make_mut(block) {
            Block::Tool(t) => Some(t),
            _ => None,
        }
    }
    pub(crate) fn live(
        previous: Option<&Self>,
        messages: &Arc<Vec<Message>>,
        pending: &[Arc<UserMessage>],
        step: &jarvix_transport::subagent::LiveStep,
    ) -> Self {
        use jarvix_transport::subagent::LiveStepItem::*;
        let mut log = Self::live_history(previous, messages);
        for message in pending {
            log.message(message);
        }
        if messages.len() == step.committed_len {
            for item in &step.items {
                match item {
                    Thinking(t) => log.push(Block::Thinking(t.clone())),
                    Reply(t) => log.push(Block::Markdown(t.clone())),
                    ToolCall {
                        call_id,
                        name,
                        arguments,
                        output,
                        finished,
                    } => {
                        log.start(call_id.clone(), name.clone(), arguments.clone());
                        if let Some(tool) = log.card(call_id) {
                            tool.output.clone_from(output);
                        }
                        if let Some((summary, error)) = finished {
                            log.finish(call_id, summary.clone(), *error);
                        }
                    }
                }
            }
        }
        if let Some(old) = previous
            && log.same_blocks(old)
        {
            return old.clone();
        }
        log
    }
    fn finish(&mut self, id: &str, summary: String, error: bool) {
        if let Some(tool) = self.card(id) {
            tool.result = Some(summary);
            tool.error = error;
        }
    }
}

impl Chat {
    pub fn queue_steer(&mut self, user: UserMessage) {
        self.pending_steers.push_back(PendingSteer {
            label: user
                .text_body()
                .trim()
                .chars()
                .take(64)
                .collect::<String>()
                .into(),
            block: Arc::new(Block::User(display_message(&user))),
            user: Arc::new(user),
        });
    }

    pub(crate) fn restore_pending_steers(&mut self) {
        if self.pending_steers.is_empty() {
            return;
        }
        let mut texts = Vec::new();
        let mut images = Vec::new();
        for pending in self.pending_steers.drain(..) {
            texts.push(pending.user.text_body());
            images.extend(pending.user.images().cloned());
        }
        texts.push(std::mem::take(&mut self.composer.text));
        texts.retain(|text| !text.is_empty());
        images.extend(self.composer.attachments.iter().cloned());
        self.composer = Composer {
            text: texts.join("\n"),
            attachments: Arc::new(images),
            ..Default::default()
        };
    }

    pub(crate) fn apply(&mut self, event: TurnEvent) -> bool {
        use TurnEventKind::*;
        if self.turn.is_some_and(|id| id != event.turn_id) && !matches!(event.kind, Started) {
            return false;
        }
        if matches!(event.kind, Exited(_)) {
            self.restore_pending_steers();
        }
        let log = &mut self.transcript;
        self.retry = None;
        match event.kind {
            Started => self.turn = Some(event.turn_id),
            ThinkingDelta(delta) => log.delta(true, delta),
            TextDelta(delta) => log.delta(false, delta),
            AskUserChanged(prompt) => self.ask = prompt,
            ToolCallStarted {
                call_id,
                name,
                arguments,
            } => log.start(call_id, name, arguments),
            ToolCallOutput { call_id, delta } => {
                if let Some(card) = log.card(&call_id) {
                    card.output.push_str(&delta);
                }
            }
            ToolCallFinished {
                call_id,
                summary,
                is_error,
            } => log.finish(&call_id, summary, is_error),
            UserSteered(user) => {
                if let Some(pending) = self.pending_steers.pop_front_if(|p| *p.user == user) {
                    Arc::make_mut(&mut log.0).push(pending.block);
                } else {
                    log.message(&user);
                }
            }
            WakeupDelivered(user) => log.message(&user),
            Retrying {
                attempt,
                max_attempts,
                reason,
                delay,
            } => {
                self.retry = Some(format!(
                    "Retry {attempt}/{max_attempts} in {:.1}s · {reason}",
                    delay.as_secs_f32()
                ));
            }
            Compacted(outcome) => log.notice(format!(
                "Compacted · {} → {} tokens",
                outcome.before_tokens, outcome.after_tokens
            )),
            Usage(usage) => self.tokens = usage.total_tokens,
            Exited(reason) => {
                self.turn = None;
                self.stopping = false;
                self.ask = None;
                match reason {
                    TurnExitReason::Cancelled => log.notice("Interrupted"),
                    TurnExitReason::Failed(reason) => log.error(reason),
                    TurnExitReason::Completed => {}
                }
                log.committed();
            }
            StepCompleted { .. } => {}
        }
        true
    }
}

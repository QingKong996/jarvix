mod messages;
#[cfg(test)]
mod tests;

use futures_util::StreamExt;
use jarvix_core::{
    AssistantContent, AssistantMessage, CompactError, CompactionKind, CompactionOutcome,
    ManualCompactionContext, Message, ModelAdapter, ModelError, ModelEvent, ModelOptions,
    ModelRequest, RetryPolicy, StepCompactionContext, StepCompactionExit, SystemMessage,
    TURN_CANCELLED_NOTICE, TextContent, ToolResultContent, UserMessage, format_compaction_summary,
    is_compaction_summary, sleep_with_cancel,
};
use tokio_util::sync::CancellationToken;

use self::messages::{extract_assistant_text, sanitize_for_summarizer, strip_thinking};

const OMITTED_TOOL_OUTPUT_PREFIX: &str = "[omitted earlier ";
const MAX_DIRECTION_BUDGET: u64 = 6_000;
const PRUNE_KEEP_RECENT_TOOL_RESULTS: usize = 4;
const PRUNE_MIN_TOOL_RESULT_CHARS: usize = 1_000;
const SUMMARY_MAX_OUTPUT_TOKENS: u32 = 4_096;

const SUMMARY_SYSTEM_PROMPT: &str = "You are compacting a coding-assistant conversation so work can continue seamlessly in a shorter context window. Write a concise, factual handoff summary in plain text or short bullets covering: the user's goal and constraints, work completed so far, key files/symbols/decisions and current workspace state, and remaining issues or next steps. Do not call tools, do not invent facts, and do not add boilerplate headings for empty topics.";

pub(crate) struct StepCompactionRun {
    pub(crate) updated: Option<(CompactionKind, Vec<Message>)>,
    pub(crate) exit: StepCompactionExit,
}

fn merge_compaction_kind(slot: &mut Option<CompactionKind>, kind: CompactionKind) {
    if kind == CompactionKind::Drop || *slot != Some(CompactionKind::Summary) {
        *slot = Some(kind);
    }
}

pub(crate) async fn run_step_compaction(
    mut work: Vec<Message>,
    mut current_tokens: u64,
    ctx: StepCompactionContext<'_>,
) -> StepCompactionRun {
    let Some(thresholds) = ctx.config.thresholds() else {
        return StepCompactionRun {
            updated: None,
            exit: StepCompactionExit::Done(Vec::new()),
        };
    };

    let estimate_msg = |msg: &Message| {
        ctx.adapter
            .estimate_message_tokens(ctx.model, ctx.options, msg)
    };
    let build_request = |base: &[Message]| -> Vec<Message> {
        let mut out = Vec::with_capacity(base.len() + ctx.pending_messages.len());
        out.extend(base.iter().cloned());
        out.extend(ctx.pending_messages.iter().cloned());
        out
    };

    let mut request_messages = build_request(&work);
    let est_now =
        ctx.adapter
            .estimate_tokens(ctx.model, ctx.options, ctx.system, &request_messages);
    let mut outcomes = Vec::new();
    let mut highest_kind: Option<CompactionKind> = None;

    if current_tokens >= thresholds.prune_at {
        let pruned = prune_tool_outputs(&mut work);
        if pruned > 0 {
            request_messages = build_request(&work);
            let after_est =
                ctx.adapter
                    .estimate_tokens(ctx.model, ctx.options, ctx.system, &request_messages);
            let saved = est_now.saturating_sub(after_est);
            let after_tokens = current_tokens.saturating_sub(saved);
            outcomes.push(CompactionOutcome {
                kind: CompactionKind::Prune,
                before_tokens: current_tokens,
                after_tokens,
            });
            merge_compaction_kind(&mut highest_kind, CompactionKind::Prune);
            current_tokens = after_tokens;
        }
    }

    if current_tokens >= thresholds.summary_at {
        let before_tokens = current_tokens;
        let split = if !ctx.user_committed {
            (!work.is_empty())
                .then(|| split_between_turns(&work, thresholds.tail_budget, &estimate_msg))
        } else {
            work.iter()
                .rposition(|message| matches!(message, Message::User(_)))
                .map(|last_user_idx| {
                    split_mid_turn(
                        &work[..last_user_idx],
                        &work[last_user_idx..],
                        thresholds.tail_budget,
                        &estimate_msg,
                    )
                })
        };
        if let Some(split) = split
            && !split.to_summarize.is_empty()
        {
            let pinned = collect_pinned_systems(&work);
            let summary = tokio::select! {
                biased;
                _ = ctx.cancellation.cancelled() => {
                    return StepCompactionRun {
                        updated: highest_kind.map(|kind| (kind, work)),
                        exit: StepCompactionExit::Cancelled,
                    };
                }
                res = generate_summary(
                    ctx.adapter,
                    ctx.model,
                    ctx.options,
                    &split.to_summarize,
                    None,
                    Some(thresholds.usable),
                    ctx.retry_policy,
                    Some(ctx.cancellation),
                ) => res,
            };
            match summary {
                Ok(text) => {
                    work = assemble_compacted_history(pinned, &text, split.tail);
                    request_messages = build_request(&work);
                    let after_tokens = ctx.adapter.estimate_tokens(
                        ctx.model,
                        ctx.options,
                        ctx.system,
                        &request_messages,
                    );
                    outcomes.push(CompactionOutcome {
                        kind: CompactionKind::Summary,
                        before_tokens,
                        after_tokens,
                    });
                    merge_compaction_kind(&mut highest_kind, CompactionKind::Summary);
                    current_tokens = after_tokens;
                }
                Err(error) => {
                    return StepCompactionRun {
                        updated: highest_kind.map(|kind| (kind, work)),
                        exit: StepCompactionExit::Failed(error),
                    };
                }
            }
        }
    }

    if current_tokens >= thresholds.summary_at {
        let est_before =
            ctx.adapter
                .estimate_tokens(ctx.model, ctx.options, ctx.system, &request_messages);
        let res = drop_oldest_exponential(
            &work,
            current_tokens,
            thresholds.summary_at,
            ctx.user_committed,
            &estimate_msg,
        );
        if res.dropped_units > 0 {
            work = res.messages;
            request_messages = build_request(&work);
            let after_est =
                ctx.adapter
                    .estimate_tokens(ctx.model, ctx.options, ctx.system, &request_messages);
            let saved = est_before.saturating_sub(after_est);
            let after_tokens = current_tokens.saturating_sub(saved);
            outcomes.push(CompactionOutcome {
                kind: CompactionKind::Drop,
                before_tokens: current_tokens,
                after_tokens,
            });
            merge_compaction_kind(&mut highest_kind, CompactionKind::Drop);
        }
    }

    StepCompactionRun {
        updated: highest_kind.map(|kind| (kind, work)),
        exit: StepCompactionExit::Done(outcomes),
    }
}

pub(crate) async fn run_manual_compaction(
    snapshot: Vec<Message>,
    before_tokens: u64,
    ctx: ManualCompactionContext<'_>,
) -> Result<(Vec<Message>, CompactionOutcome), CompactError> {
    let model = ctx.request.model.trim();
    let tail_budget = ctx.request.config.manual_tail_budget();
    let split = split_between_turns(&snapshot, tail_budget, &|msg| {
        ctx.adapter
            .estimate_message_tokens(model, &ctx.request.options, msg)
    });
    if split.to_summarize.is_empty() {
        return Err(CompactError::EmptyHistory);
    }
    let preserved = if ctx.request.preserved_systems.is_empty() {
        collect_pinned_systems(&snapshot)
    } else {
        ctx.request.preserved_systems
    };
    let summary = generate_summary(
        ctx.adapter,
        model,
        &ctx.request.options,
        &split.to_summarize,
        ctx.request.focus.as_deref(),
        ctx.request.config.thresholds().map(|t| t.usable),
        ctx.retry_policy,
        None,
    )
    .await
    .map_err(CompactError::Model)?;

    let compacted = assemble_compacted_history(preserved, &summary, split.tail);
    let after_tokens =
        ctx.adapter
            .estimate_tokens(model, &ctx.request.options, ctx.system, &compacted);
    Ok((
        compacted,
        CompactionOutcome {
            kind: CompactionKind::Summary,
            before_tokens,
            after_tokens,
        },
    ))
}

pub fn prune_tool_outputs(messages: &mut [Message]) -> usize {
    prune_tool_outputs_keeping(messages, PRUNE_KEEP_RECENT_TOOL_RESULTS)
}

fn prune_tool_outputs_keeping(messages: &mut [Message], keep_recent: usize) -> usize {
    let tool_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, message)| matches!(message, Message::ToolResult(_)).then_some(idx))
        .collect();
    if tool_indices.len() <= keep_recent {
        return 0;
    }
    let cutoff = tool_indices.len() - keep_recent;
    let mut pruned = 0;
    for &idx in &tool_indices[..cutoff] {
        let Message::ToolResult(result) = &mut messages[idx] else {
            continue;
        };
        let body = result.text_body();
        if body.starts_with(OMITTED_TOOL_OUTPUT_PREFIX) {
            continue;
        }
        let has_images = result.has_images();
        let char_count = body.chars().count();
        if !has_images && char_count <= PRUNE_MIN_TOOL_RESULT_CHARS {
            continue;
        }
        result.content = vec![ToolResultContent::Text(TextContent {
            text: format_omitted_tool_output(&result.tool_name, char_count, has_images),
        })];
        pruned += 1;
    }
    pruned
}

fn format_omitted_tool_output(tool_name: &str, chars: usize, has_images: bool) -> String {
    if has_images {
        return format!("{OMITTED_TOOL_OUTPUT_PREFIX}{tool_name} image output]");
    }
    let size = if chars >= 1_000 {
        format!("{:.1}k", chars as f64 / 1_000.0)
    } else {
        chars.to_string()
    };
    format!("{OMITTED_TOOL_OUTPUT_PREFIX}{tool_name} output ({size} chars)]")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactionSplit {
    pub(crate) to_summarize: Vec<Message>,
    pub(crate) tail: Vec<Message>,
}

pub(crate) fn split_between_turns(
    messages: &[Message],
    tail_budget: u64,
    estimate: &dyn Fn(&Message) -> u64,
) -> CompactionSplit {
    let turn_starts: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, message)| matches!(message, Message::User(_)).then_some(idx))
        .collect();
    if turn_starts.is_empty() {
        return CompactionSplit {
            to_summarize: Vec::new(),
            tail: Vec::new(),
        };
    }

    if turn_starts.len() == 1 {
        let user_msg = &messages[turn_starts[0]];
        let tail = if estimate(user_msg) <= tail_budget {
            vec![user_msg.clone()]
        } else {
            Vec::new()
        };
        return CompactionSplit {
            to_summarize: messages.to_vec(),
            tail,
        };
    }

    let mut kept_turns: Vec<Vec<Message>> = Vec::new();
    let mut kept_tokens = 0u64;
    let mut split_turn_index = turn_starts.len();

    for turn_idx in (1..turn_starts.len()).rev() {
        let start = turn_starts[turn_idx];
        let end = turn_starts
            .get(turn_idx + 1)
            .copied()
            .unwrap_or(messages.len());
        let distilled = distill_completed_turn(&messages[start..end]);
        let tokens: u64 = distilled.iter().map(estimate).sum();
        if kept_tokens + tokens <= tail_budget {
            kept_tokens += tokens;
            kept_turns.push(distilled);
            split_turn_index = turn_idx;
        } else {
            break;
        }
    }

    if kept_turns.is_empty() {
        let last_user = &messages[*turn_starts.last().unwrap()];
        let tail = if estimate(last_user) <= tail_budget {
            vec![last_user.clone()]
        } else {
            Vec::new()
        };
        return CompactionSplit {
            to_summarize: messages.to_vec(),
            tail,
        };
    }

    kept_turns.reverse();
    let split_msg_index = turn_starts[split_turn_index];
    let to_summarize = messages[..split_msg_index].to_vec();
    let tail = kept_turns.into_iter().flatten().collect();
    CompactionSplit { to_summarize, tail }
}

pub(crate) fn split_mid_turn(
    prior_history: &[Message],
    current_turn: &[Message],
    tail_budget: u64,
    estimate: &dyn Fn(&Message) -> u64,
) -> CompactionSplit {
    let mut tail = Vec::new();
    let mut used = 0u64;

    let direction_budget = (tail_budget / 3).min(MAX_DIRECTION_BUDGET);
    let prior_users = select_direction_users(prior_history, direction_budget, estimate);
    for user in prior_users {
        used += estimate(&user);
        tail.push(user);
    }

    let mut to_summarize = prior_history.to_vec();
    let Some((first, rest)) = current_turn.split_first() else {
        return CompactionSplit { to_summarize, tail };
    };

    let first_tokens = estimate(first);
    if matches!(first, Message::User(_)) {
        used += first_tokens;
        tail.push(first.clone());
    }

    let steps = collect_tool_steps(rest);
    let remaining_budget = tail_budget.saturating_sub(used);
    let mut kept_steps: Vec<Vec<Message>> = Vec::new();
    let mut step_tokens = 0u64;
    let mut split_step = steps.len();

    for step_idx in (0..steps.len()).rev() {
        let mut step = steps[step_idx].clone();
        let mut cost: u64 = step.iter().map(estimate).sum();
        if kept_steps.is_empty() && cost > remaining_budget {
            prune_tool_outputs_keeping(&mut step, 0);
            cost = step.iter().map(estimate).sum();
        }
        if step_tokens + cost <= remaining_budget {
            step_tokens += cost;
            kept_steps.push(step);
            split_step = step_idx;
        } else {
            break;
        }
    }

    if split_step > 0 {
        to_summarize.push(first.clone());
        for step in &steps[..split_step] {
            to_summarize.extend(step.iter().cloned());
        }
    } else if to_summarize.is_empty() {
        to_summarize.extend(current_turn.iter().cloned());
    }

    kept_steps.reverse();
    for step in kept_steps {
        tail.extend(step);
    }

    CompactionSplit { to_summarize, tail }
}

pub(crate) fn collect_pinned_systems(messages: &[Message]) -> Vec<SystemMessage> {
    let mut out: Vec<SystemMessage> = Vec::new();
    for message in messages {
        let Message::System(system) = message else {
            continue;
        };
        if system.text == TURN_CANCELLED_NOTICE || is_compaction_summary(&system.text) {
            continue;
        }
        if let Some(pos) = out.iter().position(|existing| existing.text == system.text) {
            out.remove(pos);
        }
        out.push(system.clone());
    }
    out
}

pub(crate) fn assemble_compacted_history(
    preserved_systems: Vec<SystemMessage>,
    summary: &str,
    tail: Vec<Message>,
) -> Vec<Message> {
    let mut out = Vec::with_capacity(preserved_systems.len() + 1 + tail.len());
    for system in preserved_systems {
        if !system.text.trim().is_empty() {
            out.push(Message::System(system));
        }
    }
    out.push(Message::System(SystemMessage::text(
        format_compaction_summary(summary),
    )));
    out.extend(tail);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DropResult {
    pub(crate) messages: Vec<Message>,
    pub(crate) dropped_units: usize,
    pub(crate) saved_tokens: u64,
}

struct DroppableUnit {
    messages: Vec<Message>,
    tokens: u64,
}

pub(crate) fn drop_oldest_exponential(
    messages: &[Message],
    current_tokens: u64,
    target_tokens: u64,
    protect_last_user: bool,
    estimate: &dyn Fn(&Message) -> u64,
) -> DropResult {
    let non_pinned: Vec<&Message> = messages
        .iter()
        .filter(|message| !is_pinned_system(message))
        .collect();
    let split_at = if protect_last_user {
        non_pinned
            .iter()
            .rposition(|message| matches!(message, Message::User(_)))
    } else {
        None
    };

    let (prior_slice, protected_user, inner_slice) = match split_at {
        Some(idx) => (
            &non_pinned[..idx],
            Some(non_pinned[idx].clone()),
            &non_pinned[idx + 1..],
        ),
        None => (&non_pinned[..], None, &[][..]),
    };

    let mut units = group_turn_units(prior_slice, estimate);
    let prior_unit_count = units.len();
    units.extend(group_step_units(inner_slice, estimate));

    let mut dropped = 0usize;
    let mut saved = 0u64;
    for exp in 0..usize::BITS {
        if current_tokens.saturating_sub(saved) < target_tokens {
            break;
        }
        let next = dropped.saturating_add(1usize << exp).min(units.len());
        for unit in &units[dropped..next] {
            saved = saved.saturating_add(unit.tokens);
        }
        dropped = next;
    }

    if dropped == 0 {
        return DropResult {
            messages: messages.to_vec(),
            dropped_units: 0,
            saved_tokens: 0,
        };
    }

    let mut out = Vec::with_capacity(messages.len());
    for system in collect_pinned_systems(messages) {
        if !system.text.trim().is_empty() {
            out.push(Message::System(system));
        }
    }
    for unit in &units[dropped.min(prior_unit_count)..prior_unit_count] {
        out.extend(unit.messages.iter().cloned());
    }
    if let Some(user) = protected_user {
        out.push(user);
    }
    for unit in &units[dropped.max(prior_unit_count)..] {
        out.extend(unit.messages.iter().cloned());
    }

    DropResult {
        messages: out,
        dropped_units: dropped,
        saved_tokens: saved,
    }
}

fn is_pinned_system(message: &Message) -> bool {
    matches!(
        message,
        Message::System(system)
            if system.text != TURN_CANCELLED_NOTICE && !is_compaction_summary(&system.text)
    )
}

fn make_unit(messages: Vec<Message>, estimate: &dyn Fn(&Message) -> u64) -> DroppableUnit {
    let tokens = messages.iter().map(estimate).sum();
    DroppableUnit { messages, tokens }
}

fn group_turn_units(slice: &[&Message], estimate: &dyn Fn(&Message) -> u64) -> Vec<DroppableUnit> {
    let Some(first_user) = slice
        .iter()
        .position(|message| matches!(message, Message::User(_)))
    else {
        return group_step_units(slice, estimate);
    };
    let mut units = group_step_units(&slice[..first_user], estimate);
    let mut current: Vec<Message> = Vec::new();
    for &message in &slice[first_user..] {
        if matches!(message, Message::User(_)) && !current.is_empty() {
            units.push(make_unit(std::mem::take(&mut current), estimate));
        }
        current.push(message.clone());
    }
    if !current.is_empty() {
        units.push(make_unit(current, estimate));
    }
    units
}

fn group_step_units(slice: &[&Message], estimate: &dyn Fn(&Message) -> u64) -> Vec<DroppableUnit> {
    let mut units = Vec::new();
    let mut iter = slice.iter().copied().peekable();
    while let Some(message) = iter.next() {
        let mut group = vec![message.clone()];
        while let Some(next) = iter.peek() {
            if !matches!(next, Message::ToolResult(_)) {
                break;
            }
            group.push(iter.next().unwrap().clone());
        }
        units.push(make_unit(group, estimate));
    }
    units
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn generate_summary(
    adapter: &dyn ModelAdapter,
    model: &str,
    options: &ModelOptions,
    messages: &[Message],
    focus: Option<&str>,
    max_input_tokens: Option<u64>,
    retry_policy: RetryPolicy,
    cancel: Option<&CancellationToken>,
) -> Result<String, String> {
    let mut input = sanitize_for_summarizer(messages);
    let mut instruction =
        String::from("Summarize the conversation above into a concise handoff note.");
    if let Some(focus) = focus.map(str::trim).filter(|text| !text.is_empty()) {
        instruction.push_str("\nPay special attention to preserving: ");
        instruction.push_str(focus);
    }
    let summary_options = ModelOptions {
        reasoning_effort: None,
        max_output_tokens: Some(
            options
                .max_output_tokens
                .map_or(SUMMARY_MAX_OUTPUT_TOKENS, |cap| {
                    cap.min(SUMMARY_MAX_OUTPUT_TOKENS)
                }),
        ),
        supports_images: false,
        prompt_cache_key: None,
    };
    let instruction_msg = Message::User(UserMessage::text(instruction));
    if let Some(limit) = max_input_tokens {
        let est = adapter
            .estimate_tokens(model, &summary_options, Some(SUMMARY_SYSTEM_PROMPT), &input)
            .saturating_add(adapter.estimate_message_tokens(
                model,
                &summary_options,
                &instruction_msg,
            ));
        input = drop_oldest_exponential(&input, est, limit, true, &|msg| {
            adapter.estimate_message_tokens(model, &summary_options, msg)
        })
        .messages;
    }
    input.push(instruction_msg);

    let request = ModelRequest {
        model: model.to_owned(),
        options: summary_options,
        system: Some(SUMMARY_SYSTEM_PROMPT.to_owned()),
        messages: input,
        tools: Vec::new(),
    };

    let mut attempt = 0_u32;
    loop {
        let mut stream = adapter.stream(request.clone());
        let mut completed: Option<AssistantMessage> = None;
        let mut streamed = String::new();
        let mut stream_err: Option<ModelError> = None;
        while let Some(event) = stream.next().await {
            match event {
                Ok(ModelEvent::TextDelta(delta)) => streamed.push_str(&delta),
                Ok(ModelEvent::Completed(message)) => {
                    completed = Some(message);
                    break;
                }
                Ok(ModelEvent::ThinkingDelta(_) | ModelEvent::Usage(_)) => {}
                Err(error) => {
                    stream_err = Some(error);
                    break;
                }
            }
        }
        if let Some(error) = stream_err {
            if !error.retryable || attempt >= retry_policy.max_retries {
                return Err(error.message);
            }
            attempt += 1;
            let delay = retry_policy.delay_for(attempt, error.retry_after);
            if !sleep_with_cancel(delay, cancel).await {
                return Err("compaction cancelled".into());
            }
            continue;
        }

        let text = completed
            .as_ref()
            .map(extract_assistant_text)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| streamed.trim().to_owned());
        if text.is_empty() {
            return Err("compaction summary returned empty text".into());
        }
        return Ok(text);
    }
}

fn distill_completed_turn(slice: &[Message]) -> Vec<Message> {
    let mut out = Vec::new();
    for message in slice {
        match message {
            Message::User(user) => out.push(Message::User(user.clone())),
            Message::System(system) if system.text == TURN_CANCELLED_NOTICE => {
                out.push(Message::System(system.clone()));
            }
            Message::Assistant(assistant) => {
                let text = extract_assistant_text(assistant);
                if !text.is_empty() {
                    out.push(Message::Assistant(AssistantMessage {
                        content: vec![AssistantContent::Text(TextContent { text })],
                    }));
                }
            }
            Message::System(_) | Message::ToolResult(_) => {}
        }
    }
    out
}

fn select_direction_users(
    prior_history: &[Message],
    budget: u64,
    estimate: &dyn Fn(&Message) -> u64,
) -> Vec<Message> {
    let users: Vec<&Message> = prior_history
        .iter()
        .filter(|message| matches!(message, Message::User(_)))
        .collect();
    if users.is_empty() || budget == 0 {
        return Vec::new();
    }

    let mut chosen_indices = Vec::new();
    let mut used = 0u64;

    let first_cost = estimate(users[0]);
    if first_cost <= budget {
        chosen_indices.push(0);
        used += first_cost;
    }

    let mut recent_indices = Vec::new();
    for idx in (1..users.len()).rev() {
        let cost = estimate(users[idx]);
        if used + cost <= budget {
            used += cost;
            recent_indices.push(idx);
        } else {
            break;
        }
    }
    recent_indices.reverse();
    chosen_indices.extend(recent_indices);

    chosen_indices
        .into_iter()
        .map(|idx| users[idx].clone())
        .collect()
}

fn collect_tool_steps(messages: &[Message]) -> Vec<Vec<Message>> {
    let mut steps = Vec::new();
    let mut iter = messages.iter().peekable();
    while let Some(message) = iter.next() {
        let Message::Assistant(assistant) = message else {
            continue;
        };
        if !assistant.has_tool_calls() {
            continue;
        }
        let stripped = strip_thinking(assistant);
        let mut step = vec![Message::Assistant(stripped)];
        while let Some(Message::ToolResult(_)) = iter.peek() {
            step.push(iter.next().unwrap().clone());
        }
        steps.push(step);
    }
    steps
}

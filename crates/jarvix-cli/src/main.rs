mod agents;
mod apply_patch;
mod checkpoint;
mod config;
mod models;
mod session_store;
mod shell;
mod skills;
mod subagent;
mod tui;
mod view_image;

#[cfg(test)]
mod e2e_tests;

use std::{
    collections::HashMap,
    env,
    error::Error,
    future::{Future, pending},
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
};

use anstyle::{AnsiColor, Style};
use chrono::Utc;
use clap::{Parser, Subcommand};
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{
    Core, DeliverWakeupError, ImageContent, ModelAdapter, ReasoningEffort, TurnEventKind,
    TurnExitReason, TurnRequest, UserMessage,
};
use serde_json::Value;
use tokio::sync::{broadcast::error::RecvError, mpsc};
use tracing::{error, warn};
use tracing_subscriber::EnvFilter;

use crate::{
    agents::{AgentsDirs, AgentsTracker},
    apply_patch::{APPLY_PATCH_TOOL, ApplyPatchTool},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session_store::SessionStore,
    shell::{EXEC_COMMAND_TOOL, ShellRuntime, WRITE_STDIN_TOOL},
    skills::{SkillsDirs, SkillsTracker},
    subagent::{
        KILL_SUBAGENT_TOOL, LIST_SUBAGENTS_TOOL, MainSubagentEvent, SEND_MESSAGE_TOOL,
        SPAWN_SUBAGENT_TOOL, SubagentManager, SubagentModelContext, WAIT_SUBAGENT_TOOL,
        WHITEBOARD_APPEND_TOOL, WHITEBOARD_PATCH_TOOL, WHITEBOARD_READ_TOOL, Whiteboard,
        WhiteboardLimits, default_whiteboards_dir, main_agent_system_prompt,
        summarize_main_wakeup_notice, wait_label,
    },
    tui::SessionRuntime,
    view_image::{VIEW_IMAGE_TOOL, ViewImageTool, load_image_from_path},
};

#[derive(Parser)]
#[command(
    name = "jarvix",
    version,
    about = "Chat interactively or stream a reply to one prompt",
    subcommand_negates_reqs = true
)]
struct Args {
    #[arg(long, global = true)]
    model: Option<String>,
    #[arg(long, global = true, value_parser = parse_reasoning_effort)]
    reasoning_effort: Option<ReasoningEffort>,
    #[arg(
        short = 'i',
        long = "image",
        value_name = "PATH",
        global = true,
        help = "Attach a local image file (repeatable)"
    )]
    images: Vec<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(help = "Prompt to run once. Omit it to open the interactive chat")]
    prompt: Option<String>,
}

fn parse_reasoning_effort(raw: &str) -> Result<ReasoningEffort, String> {
    ReasoningEffort::parse(raw).ok_or_else(|| {
        format!("invalid reasoning effort `{raw}` (expected off, low, medium, high, xhigh, max)")
    })
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Resume a previous session")]
    Resume {
        #[arg(
            help = "Session ID or unique prefix. Omit it to resume the latest session in this workspace"
        )]
        session_id: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let interactive = args.command.is_some()
        || args
            .prompt
            .as_deref()
            .is_none_or(|text| text.trim().is_empty());
    if !interactive {
        init_logging();
    }
    let result = run(args).await;
    if interactive {
        init_logging();
    }

    match result {
        Ok(TurnExitReason::Completed) => ExitCode::SUCCESS,
        Ok(TurnExitReason::Cancelled) => ExitCode::from(130),
        Ok(TurnExitReason::Failed(reason)) => {
            error!("{reason}");
            ExitCode::FAILURE
        }
        Err(error) => {
            error!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn init_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(io::stderr)
        .with_ansi(io::stderr().is_terminal())
        .without_time()
        .with_target(false)
        .init();
}

async fn run(args: Args) -> Result<TurnExitReason, Box<dyn Error>> {
    let cwd = env::current_dir()?;
    let store = SessionStore::default_location()?;
    let agents_dirs = AgentsDirs::default_locations();
    let skills_dirs = SkillsDirs::default_locations();
    let models = ModelManager::load(&cwd, ConfigPaths::default_locations());
    let reasoning_effort = models.default_reasoning_effort(args.reasoning_effort);
    let shell = ShellRuntime::new();
    let initial_images = load_cli_images(&cwd, &args.images)?;

    match args.command {
        Some(Command::Resume { session_id }) => {
            let session = Arc::new(match session_id {
                Some(id) => store.open(&id)?,
                None => store.open_latest_for_workspace(&cwd)?,
            });
            if let Some(child) = &session.meta().subagent {
                return Err(format!(
                    "resume the parent session {} to work with subagent {}",
                    child.parent_session_id, child.agent_id
                )
                .into());
            }
            let history = session.messages();
            let model = args.model.unwrap_or_else(|| session.model().to_owned());
            let agents = AgentsTracker::from_history(cwd.clone(), agents_dirs, &history);
            let skills = SkillsTracker::from_history(cwd.clone(), skills_dirs, &history);
            let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_workspace(&cwd)));
            let step_checkpoints = Arc::clone(&checkpoints);
            let adapter: Arc<dyn ModelAdapter> =
                Arc::new(GenaiAdapter::with_router(models.router())?);
            let whiteboard = Arc::new(Whiteboard::new(
                default_whiteboards_dir(),
                session.id(),
                WhiteboardLimits::default(),
            ));
            let model_ctx = SubagentModelContext {
                model: model.clone(),
                options: models.model_options(&model, reasoning_effort),
                compaction: models.compaction_config(&model),
                agents_prompt: agents.current_instructions(),
            };
            let (subagents, subagent_rx) =
                SubagentManager::new(Arc::clone(&adapter), cwd.clone(), whiteboard, model_ctx);
            subagents.bind_session_store(store.clone(), session.id());
            let core = Core::new(adapter)
                .with_system(main_agent_system_prompt(&shell.system_prompt()))
                .with_tools(shell.tools())
                .with_tool(ApplyPatchTool::from_current_dir())
                .with_tool(ViewImageTool::new(cwd.clone()))
                .with_tools(subagents.main_tools())
                .with_step_hook(move || {
                    step_checkpoints
                        .lock()
                        .ok()?
                        .capture_active_step_if_changed(Utc::now().timestamp_millis())
                })
                .with_session(Arc::clone(&session));
            tui::run(
                &core,
                model,
                reasoning_effort,
                SessionRuntime::new(
                    store,
                    cwd,
                    session,
                    agents,
                    skills,
                    models,
                    checkpoints,
                    history,
                )
                .with_subagents(subagents, subagent_rx),
                initial_images,
            )
            .await?;
            Ok(TurnExitReason::Completed)
        }
        None => {
            let prompt = args.prompt.filter(|text| !text.trim().is_empty());
            let model = models.default_model(args.model.as_deref());
            let session = Arc::new(store.create(&cwd, &model));
            let mut agents = AgentsTracker::new(cwd.clone(), agents_dirs);
            let mut skills = SkillsTracker::new(cwd.clone(), skills_dirs);
            let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_workspace(&cwd)));
            let step_checkpoints = Arc::clone(&checkpoints);
            let adapter: Arc<dyn ModelAdapter> =
                Arc::new(GenaiAdapter::with_router(models.router())?);
            let whiteboard = Arc::new(Whiteboard::new(
                default_whiteboards_dir(),
                session.id(),
                WhiteboardLimits::default(),
            ));
            let options = models.model_options(&model, reasoning_effort);
            let compaction = models.compaction_config(&model);
            let model_ctx = SubagentModelContext {
                model: model.clone(),
                options: options.clone(),
                compaction,
                agents_prompt: agents.current_instructions(),
            };
            let (subagents, mut subagent_rx) =
                SubagentManager::new(Arc::clone(&adapter), cwd.clone(), whiteboard, model_ctx);
            subagents.bind_session_store(store.clone(), session.id());
            let core = Core::new(adapter)
                .with_system(main_agent_system_prompt(&shell.system_prompt()))
                .with_tools(shell.tools())
                .with_tool(ApplyPatchTool::from_current_dir())
                .with_tool(ViewImageTool::new(cwd.clone()))
                .with_tools(subagents.main_tools())
                .with_step_hook(move || {
                    step_checkpoints
                        .lock()
                        .ok()?
                        .capture_active_step_if_changed(Utc::now().timestamp_millis())
                })
                .with_session(Arc::clone(&session));
            if let Some(prompt) = prompt {
                let exit = run_prompt(
                    &core,
                    TurnRequest::new(model, prompt)
                        .with_images(initial_images)
                        .with_options(options)
                        .with_compaction(compaction),
                    &mut agents,
                    &mut skills,
                    &subagents,
                    &mut subagent_rx,
                )
                .await?;
                return Ok(exit);
            }
            tui::run(
                &core,
                model,
                reasoning_effort,
                SessionRuntime::new(
                    store,
                    cwd,
                    session,
                    agents,
                    skills,
                    models,
                    checkpoints,
                    Vec::new(),
                )
                .with_subagents(subagents, subagent_rx),
                initial_images,
            )
            .await?;
            Ok(TurnExitReason::Completed)
        }
    }
}

fn load_cli_images(
    cwd: &std::path::Path,
    paths: &[PathBuf],
) -> Result<Vec<ImageContent>, Box<dyn Error>> {
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let loaded = load_image_from_path(cwd, path).map_err(io::Error::other)?;
        out.push(loaded.content);
    }
    Ok(out)
}

async fn run_prompt(
    core: &Core,
    request: TurnRequest,
    agents: &mut AgentsTracker,
    skills: &mut SkillsTracker,
    subagents: &SubagentManager,
    subagent_rx: &mut mpsc::UnboundedReceiver<MainSubagentEvent>,
) -> Result<TurnExitReason, Box<dyn Error>> {
    let stdout = io::stdout();
    let stderr = anstream::stderr();
    let shared_terminal = stdout.is_terminal() && stderr.is_terminal();
    run_prompt_with_subagents(
        core,
        request,
        agents,
        skills,
        stdout,
        stderr,
        shared_terminal,
        tokio::signal::ctrl_c(),
        Some((subagents, subagent_rx)),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_prompt_with_subagents(
    core: &Core,
    request: TurnRequest,
    agents: &mut AgentsTracker,
    skills: &mut SkillsTracker,
    stdout: impl Write,
    stderr: impl Write,
    shared_terminal: bool,
    interrupt: impl Future<Output = io::Result<()>>,
    mut subagents: Option<(
        &SubagentManager,
        &mut mpsc::UnboundedReceiver<MainSubagentEvent>,
    )>,
) -> Result<TurnExitReason, Box<dyn Error>> {
    agents.sync_changes(core);
    if let Some((mgr, _)) = &subagents {
        mgr.update_agents_prompt(agents.current_instructions());
    }
    skills.sync_changes(core);
    skills.inject_prompt_invocations(core, &request.prompt)?;
    let model = request.model.clone();
    let options = request.options.clone();
    let compaction = request.compaction;
    let mut events = core.subscribe();
    let mut active_turn = Some(core.take_turn(request)?);

    let mut answer = Output::new(stdout, Style::new());
    let mut thinking = Output::new(stderr, AnsiColor::BrightBlack.on_default());
    let mut tool_headers = HashMap::new();
    let mut visible_call = None;
    tokio::pin!(interrupt);
    let mut interrupted = false;

    let exit_reason = loop {
        if active_turn.is_none() {
            let Some((mgr, _)) = &subagents else {
                break TurnExitReason::Completed;
            };
            let items = mgr.take_main_inbox();
            if !items.is_empty() {
                let body = items
                    .iter()
                    .map(|item| item.body.as_str())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let notice = summarize_main_wakeup_notice(&body)
                    .unwrap_or_else(|| "· Update from subagent".into());
                thinking.finish_line()?;
                answer.finish_line()?;
                answer.write(&format!("{notice}\n"))?;
                agents.sync_changes(core);
                mgr.update_agents_prompt(agents.current_instructions());
                skills.sync_changes(core);
                let followup = TurnRequest {
                    model: model.clone(),
                    prompt: body,
                    content: Vec::new(),
                    options: options.clone(),
                    compaction,
                };
                active_turn = Some(core.take_turn(followup)?);
                continue;
            }
            if !mgr.has_running() && !mgr.has_pending_main_inbox() {
                break TurnExitReason::Completed;
            }
        }

        tokio::select! {
            signal = &mut interrupt, if !interrupted => {
                signal?;
                interrupted = true;
                if let Some((mgr, _)) = &subagents {
                    mgr.kill_all();
                }
                if let Some(turn_id) = active_turn {
                    core.cancel_turn(turn_id);
                } else {
                    break TurnExitReason::Cancelled;
                }
            }
            Some(sub_event) = async {
                match subagents.as_mut() {
                    Some((_, rx)) => rx.recv().await,
                    None => pending().await,
                }
            } => {
                if active_turn.is_some()
                    && matches!(sub_event, MainSubagentEvent::Wakeup)
                    && let Some((mgr, _)) = &subagents
                {
                    let items = mgr.take_main_inbox();
                    if !items.is_empty() {
                        let body = items
                            .iter()
                            .map(|item| item.body.as_str())
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        if matches!(
                            core.deliver_wakeup(UserMessage::text(body)),
                            Err(DeliverWakeupError::TurnClosing | DeliverWakeupError::NotRunning)
                        ) {
                            mgr.requeue_main_inbox_front(items);
                        }
                    }
                }
            }
            event = events.recv(), if active_turn.is_some() => {
                let Some(turn_id) = active_turn else {
                    continue;
                };
                match event {
                    Ok(event) if event.turn_id == turn_id => match event.kind {
                        TurnEventKind::ThinkingDelta(delta) => {
                            if shared_terminal {
                                answer.finish_line()?;
                            }
                            thinking.write(&delta)?;
                        }
                        TurnEventKind::TextDelta(delta) => {
                            thinking.finish_line()?;
                            answer.write(&delta)?;
                        }
                        TurnEventKind::ToolCallStarted {
                            call_id, name, arguments
                        } => {
                            agents.observe_tool_call(core, &name, &arguments);
                            if let Some((mgr, _)) = &subagents {
                                mgr.update_agents_prompt(agents.current_instructions());
                            }
                            skills.observe_tool_call(core, &name, &arguments);
                            thinking.finish_line()?;
                            answer.finish_line()?;
                            let header = format_tool_header(&name, &arguments);
                            answer.write(&format!("{header}\n"))?;
                            tool_headers.insert(call_id.clone(), header);
                            visible_call = Some(call_id);
                        }
                        TurnEventKind::ToolCallOutput { call_id, delta } => {
                            thinking.finish_line()?;
                            if visible_call.as_ref() != Some(&call_id)
                                && let Some(header) = tool_headers.get(&call_id)
                            {
                                answer.finish_line()?;
                                answer.write(&format!("{header}\n"))?;
                                visible_call = Some(call_id);
                            }
                            answer.write(&delta)?;
                        }
                        TurnEventKind::ToolCallFinished { call_id, summary, .. } => {
                            agents.sync_changes(core);
                            if let Some((mgr, _)) = &subagents {
                                mgr.update_agents_prompt(agents.current_instructions());
                            }
                            skills.sync_changes(core);
                            answer.finish_line()?;
                            if let Some(header) = tool_headers.remove(&call_id)
                                && visible_call.as_ref() != Some(&call_id)
                            {
                                answer.write(&format!("{header}\n"))?;
                            }
                            visible_call = None;
                            answer.write(&format!("[{summary}]\n"))?;
                        }
                        TurnEventKind::Retrying {
                            attempt,
                            max_attempts,
                            delay,
                            reason,
                        } => {
                            let secs = rounded_retry_secs(delay);
                            warn!("retrying ({attempt}/{max_attempts}) in {secs}s: {reason}");
                        }
                        TurnEventKind::WakeupDelivered(user) => {
                            let text = user.text_body();
                            let notice = summarize_main_wakeup_notice(&text)
                                .unwrap_or_else(|| "· Update from subagent".into());
                            thinking.finish_line()?;
                            answer.finish_line()?;
                            answer.write(&format!("{notice}\n"))?;
                        }
                        TurnEventKind::Exited(reason) => {
                            active_turn = None;
                            if reason != TurnExitReason::Completed || subagents.is_none() {
                                break reason;
                            }
                        }
                        TurnEventKind::Started
                        | TurnEventKind::StepCompleted { .. }
                        | TurnEventKind::Usage(_)
                        | TurnEventKind::Compacted(_)
                        | TurnEventKind::UserSteered(_) => {}
                    },
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => return Err("core event stream lagged".into()),
                    Err(RecvError::Closed) => {
                        return Err("core event stream closed during the turn".into());
                    }
                }
            }
        }
    };

    if let Some((mgr, _)) = &subagents {
        mgr.kill_all();
    }
    thinking.finish_line()?;
    answer.finish_line()?;
    Ok(exit_reason)
}

struct Output<W> {
    writer: W,
    style: Style,
    needs_newline: bool,
}

impl<W: Write> Output<W> {
    fn new(writer: W, style: Style) -> Self {
        Self {
            writer,
            style,
            needs_newline: false,
        }
    }

    fn write(&mut self, delta: &str) -> io::Result<()> {
        let style = self.style;
        write!(self.writer, "{style}{delta}{}", style.render_reset())?;
        self.writer.flush()?;
        self.needs_newline = !delta.ends_with('\n');
        Ok(())
    }

    fn finish_line(&mut self) -> io::Result<()> {
        if self.needs_newline {
            self.write("\n")?;
        }
        Ok(())
    }
}

fn format_tool_header(name: &str, arguments: &Value) -> String {
    match name {
        EXEC_COMMAND_TOOL => {
            let command = arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            format!("$ {command}")
        }
        WRITE_STDIN_TOOL => {
            let session_id = arguments
                .get("session_id")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            let input = arguments
                .get("input")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if input.is_empty() {
                format!("[session #{session_id} poll]")
            } else {
                format!("[session #{session_id} stdin: {:?}]", input)
            }
        }
        APPLY_PATCH_TOOL => "± apply_patch".into(),
        VIEW_IMAGE_TOOL => {
            let path = arguments
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            format!("▣ view_image {path}")
        }
        SPAWN_SUBAGENT_TOOL => {
            let name = arguments
                .get("name")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty());
            match name {
                Some(label) => format!("↳ spawn_subagent ({label})"),
                None => "↳ spawn_subagent".into(),
            }
        }
        SEND_MESSAGE_TOOL => {
            let to = arguments
                .get("to")
                .and_then(Value::as_str)
                .unwrap_or_default();
            format!("✉ send_message → {to}")
        }
        KILL_SUBAGENT_TOOL => {
            let id = arguments
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            format!("✕ kill_subagent {id}")
        }
        WAIT_SUBAGENT_TOOL => format!("◷ wait_subagent {}", wait_label(arguments)),
        LIST_SUBAGENTS_TOOL => "≡ list_subagents".into(),
        WHITEBOARD_READ_TOOL => "▦ whiteboard_read".into(),
        WHITEBOARD_APPEND_TOOL => "▦ whiteboard_append".into(),
        WHITEBOARD_PATCH_TOOL => "± whiteboard_patch".into(),
        _ => format!("[{name}] {arguments}"),
    }
}

fn rounded_retry_secs(delay: std::time::Duration) -> u64 {
    delay
        .as_secs()
        .saturating_add(u64::from(delay.subsec_millis() >= 500))
        .max(1)
}

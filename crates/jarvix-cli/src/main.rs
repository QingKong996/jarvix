mod agents;
mod apply_patch;
mod checkpoint;
mod config;
mod models;
mod session;
mod shell;
mod skills;
mod tui;
mod view_image;

#[cfg(test)]
mod e2e_tests;

use std::{
    env,
    error::Error,
    future::Future,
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
    Core, ImageContent, ReasoningEffort, TurnEventKind, TurnExitReason, TurnRequest,
};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tracing::{error, warn};
use tracing_subscriber::EnvFilter;

use crate::{
    agents::{AgentsDirs, AgentsTracker},
    apply_patch::{APPLY_PATCH_TOOL, ApplyPatchTool},
    checkpoint::CheckpointManager,
    config::ConfigPaths,
    models::ModelManager,
    session::SessionStore,
    shell::{EXEC_COMMAND_TOOL, ShellRuntime, WRITE_STDIN_TOOL},
    skills::{SkillsDirs, SkillsTracker},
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
            let (session, history) = match session_id {
                Some(id) => store.open(&id)?,
                None => store.open_latest_for_workspace(&cwd)?,
            };
            let model = args.model.unwrap_or_else(|| session.model().to_owned());
            let agents = AgentsTracker::from_history(cwd.clone(), agents_dirs, &history);
            let skills = SkillsTracker::from_history(cwd.clone(), skills_dirs, &history);
            let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_workspace(&cwd)));
            let step_checkpoints = Arc::clone(&checkpoints);
            let core = Core::new(GenaiAdapter::with_router(models.router())?)
                .with_system(shell.system_prompt())
                .with_tools(shell.tools())
                .with_tool(ApplyPatchTool::from_current_dir())
                .with_tool(ViewImageTool::new(cwd.clone()))
                .with_step_hook(move || {
                    step_checkpoints
                        .lock()
                        .ok()?
                        .capture_active_step_if_changed(Utc::now().timestamp_millis())
                })
                .with_history(history.clone());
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
                ),
                initial_images,
            )
            .await?;
            Ok(TurnExitReason::Completed)
        }
        None => {
            let prompt = args.prompt.filter(|text| !text.trim().is_empty());
            let model = models.default_model(args.model.as_deref());
            let mut session = store.create(&cwd, &model);
            let mut agents = AgentsTracker::new(cwd.clone(), agents_dirs);
            let mut skills = SkillsTracker::new(cwd.clone(), skills_dirs);
            let checkpoints = Arc::new(Mutex::new(CheckpointManager::for_workspace(&cwd)));
            let step_checkpoints = Arc::clone(&checkpoints);
            let core = Core::new(GenaiAdapter::with_router(models.router())?)
                .with_system(shell.system_prompt())
                .with_tools(shell.tools())
                .with_tool(ApplyPatchTool::from_current_dir())
                .with_tool(ViewImageTool::new(cwd.clone()))
                .with_step_hook(move || {
                    step_checkpoints
                        .lock()
                        .ok()?
                        .capture_active_step_if_changed(Utc::now().timestamp_millis())
                });
            if let Some(prompt) = prompt {
                let mut options = models.model_options(&model, reasoning_effort);
                options.prompt_cache_key = Some(session.id().to_owned());
                let compaction = models.compaction_config(&model);
                let exit = run_prompt(
                    &core,
                    TurnRequest::new(model, prompt)
                        .with_images(initial_images)
                        .with_options(options)
                        .with_compaction(compaction),
                    &mut agents,
                    &mut skills,
                )
                .await?;
                if let Err(error) = session.sync(&core.history()) {
                    warn!("failed to save session: {error}");
                }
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
                ),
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
) -> Result<TurnExitReason, Box<dyn Error>> {
    let stdout = io::stdout();
    let stderr = anstream::stderr();
    let shared_terminal = stdout.is_terminal() && stderr.is_terminal();
    run_prompt_with_io(
        core,
        request,
        agents,
        skills,
        stdout,
        stderr,
        shared_terminal,
        tokio::signal::ctrl_c(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_prompt_with_io(
    core: &Core,
    request: TurnRequest,
    agents: &mut AgentsTracker,
    skills: &mut SkillsTracker,
    stdout: impl Write,
    stderr: impl Write,
    shared_terminal: bool,
    interrupt: impl Future<Output = io::Result<()>>,
) -> Result<TurnExitReason, Box<dyn Error>> {
    agents.sync_changes(core);
    skills.sync_changes(core);
    skills.inject_prompt_invocations(core, &request.prompt)?;
    let mut events = core.subscribe();
    let turn_id = core.take_turn(request)?;

    let mut answer = Output::new(stdout, Style::new());
    let mut thinking = Output::new(stderr, AnsiColor::BrightBlack.on_default());
    tokio::pin!(interrupt);
    let mut interrupted = false;

    let exit_reason = loop {
        let event = tokio::select! {
            signal = &mut interrupt, if !interrupted => {
                signal?;
                interrupted = true;
                core.cancel_turn(turn_id);
                continue;
            }
            event = events.recv() => event,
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
                    name, arguments, ..
                } => {
                    agents.observe_tool_call(core, &name, &arguments);
                    skills.observe_tool_call(core, &name, &arguments);
                    thinking.finish_line()?;
                    answer.finish_line()?;
                    let header = format_tool_header(&name, &arguments);
                    answer.write(&format!("{header}\n"))?;
                }
                TurnEventKind::ToolCallOutput { delta, .. } => {
                    thinking.finish_line()?;
                    answer.write(&delta)?;
                }
                TurnEventKind::ToolCallFinished { summary, .. } => {
                    agents.sync_changes(core);
                    skills.sync_changes(core);
                    answer.finish_line()?;
                    answer.write(&format!("[{summary}]\n"))?;
                }
                TurnEventKind::Retrying {
                    attempt,
                    max_attempts,
                    delay,
                    reason,
                } => {
                    let secs = delay
                        .as_secs()
                        .saturating_add(u64::from(delay.subsec_millis() >= 500))
                        .max(1);
                    warn!("retrying ({attempt}/{max_attempts}) in {secs}s: {reason}");
                }
                TurnEventKind::Exited(reason) => break reason,
                TurnEventKind::Started
                | TurnEventKind::StepCompleted { .. }
                | TurnEventKind::Usage(_)
                | TurnEventKind::Compacted(_)
                | TurnEventKind::UserSteered(_) => {}
            },
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return Err("core event stream lagged".into()),
            Err(RecvError::Closed) => return Err("core event stream closed during the turn".into()),
        }
    };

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
        _ => format!("[{name}] {arguments}"),
    }
}

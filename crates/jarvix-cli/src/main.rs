mod tui;

#[cfg(test)]
mod e2e_tests;

use anstyle::{AnsiColor, Style};
use apply_patch::APPLY_PATCH_TOOL;
use clap::{Parser, Subcommand};
use jarvix_transport::{
    Client, Directory, Event, ImageContent, InteractionMode, ReasoningEffort, SessionStart,
    TurnEventKind, TurnExitReason, apply_patch, config::PermissionMode, shell, subagent,
    view_image,
};
use serde_json::Value;
use shell::{EXEC_COMMAND_TOOL, WRITE_STDIN_TOOL};
use std::{
    collections::HashMap,
    env,
    error::Error,
    future::Future,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::ExitCode,
};
use subagent::{
    KILL_SUBAGENT_TOOL, LIST_SUBAGENTS_TOOL, SEND_MESSAGE_TOOL, SPAWN_SUBAGENT_TOOL,
    WAIT_SUBAGENT_TOOL, WHITEBOARD_APPEND_TOOL, WHITEBOARD_PATCH_TOOL, WHITEBOARD_READ_TOOL,
    summarize_main_wakeup_notice, wait_label,
};
use tokio::sync::broadcast::error::RecvError;
use tracing::{error, warn};
use tracing_subscriber::EnvFilter;
use view_image::{VIEW_IMAGE_TOOL, load_image_from_path};
#[derive(Parser)]
#[command(
    name = "jarvix",
    version,
    about = "Chat interactively or stream a reply to one prompt",
    subcommand_negates_reqs = true
)]
struct Args {
    #[arg(
        long,
        global = true,
        default_value = "normal",
        help = "Project and session mode: normal or delegation"
    )]
    mode: InteractionMode,
    #[arg(long, global = true)]
    model: Option<String>,
    #[arg(long, global = true, value_parser = parse_reasoning_effort)]
    reasoning_effort: Option<ReasoningEffort>,
    #[arg(
        long,
        global = true,
        help = "Shell permissions for this run: auto-review or full-access"
    )]
    permission_mode: Option<PermissionMode>,
    #[arg(
        short = 'i',
        long = "image",
        value_name = "PATH",
        global = true,
        help = "Reference a local image in chat or attach it to a one-shot prompt (repeatable)"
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
    #[command(about = "Serve JSON-RPC over stdin and stdout")]
    AppServer {
        #[arg(long, conflicts_with = "project")]
        directory: bool,
        #[arg(long)]
        project: Option<String>,
    },
    Project {
        #[command(subcommand)]
        action: ProjectCommand,
    },
    Fork {
        session_id: String,
        #[arg(long)]
        project: String,
    },
    Migrate {
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "Resume a previous session")]
    Resume {
        #[arg(
            help = "Session ID or unique prefix. Omit it to resume the latest session in this workspace"
        )]
        session_id: Option<String>,
    },
}

#[derive(Subcommand)]
enum ProjectCommand {
    List,
    Show {
        id: String,
    },
    Create {
        path: PathBuf,
        #[arg(long)]
        name: Option<String>,
    },
    Delete {
        id: String,
    },
    Rename {
        id: String,
        name: String,
        #[arg(long)]
        workspace: Option<String>,
    },
    Add {
        id: String,
        path: PathBuf,
    },
    Remove {
        id: String,
        workspace: String,
    },
    Repoint {
        id: String,
        path: PathBuf,
    },
    Sessions {
        id: String,
        #[arg(long)]
        archived: bool,
        #[arg(long, default_value_t = 50)]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        offset: u32,
    },
}
fn manage(directory: Directory, action: ProjectCommand) -> Result<TurnExitReason, Box<dyn Error>> {
    let registry = directory.registry();
    let result = match action {
        ProjectCommand::List => serde_json::to_value(registry.list()?)?,
        ProjectCommand::Show { id } => serde_json::to_value(registry.get(&id)?)?,
        ProjectCommand::Create { path, name } => {
            serde_json::to_value(registry.create(&path, name.as_deref())?)?
        }
        ProjectCommand::Rename {
            id,
            workspace,
            name,
        } => serde_json::to_value(registry.rename(&id, workspace.as_deref(), &name)?)?,
        ProjectCommand::Add { id, path } => serde_json::to_value(registry.add(&id, &path)?)?,
        ProjectCommand::Repoint { id, path } => {
            serde_json::to_value(registry.repoint(&id, &path)?)?
        }
        ProjectCommand::Remove { id, workspace } => {
            serde_json::to_value(registry.remove(&id, &workspace)?)?
        }
        ProjectCommand::Delete { id } => {
            registry.delete(&id)?;
            return Ok(TurnExitReason::Completed);
        }
        ProjectCommand::Sessions {
            id,
            archived,
            limit,
            offset,
        } => {
            let rows = directory.sessions(&id, archived, limit, offset)?;
            Value::Array(
                rows.into_iter()
                    .map(|row| {
                        let session = row.summary;
                        serde_json::json!({
                            "id": session.id,
                            "project_id": session.project_id,
                            "title": session.title,
                            "preview": session.preview,
                            "updated_at": session.updated_at.to_rfc3339(),
                            "archived_at": row.archived_at.map(|time| time.to_rfc3339())
                        })
                    })
                    .collect(),
            )
        }
    };
    serde_json::to_writer_pretty(io::stdout(), &result)?;
    Ok(TurnExitReason::Completed)
}
#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    let interactive = matches!(args.command, Some(Command::Resume { .. }))
        || args.command.is_none()
            && args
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

fn prompt_session(prompt: Option<String>) -> (SessionStart, Option<String>) {
    match prompt.filter(|text| !text.trim().is_empty()) {
        Some(text) => (SessionStart::OneShot, Some(text)),
        None => (SessionStart::New, None),
    }
}

async fn run(args: Args) -> Result<TurnExitReason, Box<dyn Error>> {
    let cwd = env::current_dir()?;
    let app_server = matches!(args.command, Some(Command::AppServer { .. }));
    if app_server && !args.images.is_empty() {
        return Err("--image requires a prompt or interactive session".into());
    }
    let directory = Directory::open()?.for_mode(args.mode);
    let (start, prompt) = match args.command {
        Some(Command::Resume { session_id }) => (SessionStart::Resume(session_id), None),
        None => prompt_session(args.prompt),
        Some(Command::Project { action }) => return manage(directory, action),
        Some(Command::Migrate { dry_run }) => {
            let report = directory.migrate(dry_run)?;
            serde_json::to_writer_pretty(io::stdout(), &report)?;
            return Ok(TurnExitReason::Completed);
        }
        Some(Command::Fork {
            session_id,
            project,
        }) => {
            let source = directory.client(cwd, SessionStart::Resume(Some(session_id)))?;
            let fork = source.fork_to_project(&project, None)?;
            serde_json::to_writer(
                io::stdout(),
                &serde_json::json!({"session_id":fork.session_id,"project_id":project}),
            )?;
            return Ok(TurnExitReason::Completed);
        }
        Some(Command::AppServer {
            directory: true, ..
        }) => {
            jarvix_transport::serve_directory(directory).await?;
            return Ok(TurnExitReason::Completed);
        }
        Some(Command::AppServer {
            project: Some(id), ..
        }) => (SessionStart::Project(id), None),
        Some(Command::AppServer { .. }) => (SessionStart::New, None),
    };
    let client =
        directory.client_with_options(cwd.clone(), start, args.model, args.reasoning_effort)?;
    if let Some(mode) = args.permission_mode {
        client.set_permission_mode(mode);
    }
    if app_server {
        jarvix_transport::serve_stdio(client).await?;
        return Ok(TurnExitReason::Completed);
    }
    if let Some(prompt) = prompt {
        let images = load_cli_images(&cwd, &args.images)?;
        let stdout = io::stdout();
        let stderr = anstream::stderr();
        let shared = stdout.is_terminal() && stderr.is_terminal();
        let events = client.subscribe();
        client.send_prompt(prompt, images)?;
        return render_prompt(
            &client,
            events,
            stdout,
            stderr,
            shared,
            tokio::signal::ctrl_c(),
        )
        .await;
    }
    let paths = args
        .images
        .iter()
        .map(|path| {
            let path = jarvix_transport::directory::clean_path(&cwd.join(path));
            if !path.is_file() {
                return Err(io::Error::other(format!(
                    "cannot reference file `{}`",
                    path.display()
                )));
            }
            Ok(path)
        })
        .collect::<io::Result<_>>()?;
    tui::run(client, paths).await?;
    Ok(TurnExitReason::Completed)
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

async fn render_prompt(
    client: &Client,
    mut events: tokio::sync::broadcast::Receiver<Event>,
    stdout: impl Write,
    stderr: impl Write,
    shared_terminal: bool,
    interrupt: impl Future<Output = io::Result<()>>,
) -> Result<TurnExitReason, Box<dyn Error>> {
    let mut answer = Output::new(stdout, Style::new());
    let mut thinking = Output::new(stderr, AnsiColor::BrightBlack.on_default());
    let mut tool_headers = HashMap::new();
    let mut visible_call = None;
    tokio::pin!(interrupt);
    let mut interrupted = false;

    let exit_reason = loop {
        let event = tokio::select! {
            signal = &mut interrupt, if !interrupted => {
                signal?;
                interrupted = true;
                if !client.interrupt_all() {
                    break TurnExitReason::Cancelled;
                }
                continue;
            }
            event = events.recv() => event,
        };
        match event {
            Ok(Event::Idle(reason)) => break reason,
            Ok(
                Event::SessionTitle { .. }
                | Event::SubagentsChanged
                | Event::BtwTurn { .. }
                | Event::GoalChanged(_)
                | Event::GoalReviewed { .. },
            ) => {}
            Ok(Event::Wakeup { prompt, .. }) => {
                let notice = summarize_main_wakeup_notice(&prompt)
                    .unwrap_or_else(|| "· Update from subagent".into());
                thinking.finish_line()?;
                answer.finish_line()?;
                answer.write(&format!("{notice}\n"))?;
            }
            Ok(Event::Turn(event)) => match event.kind {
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
                    call_id,
                    name,
                    arguments,
                } => {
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
                TurnEventKind::ToolCallFinished {
                    call_id, summary, ..
                } => {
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
                TurnEventKind::Exited(_)
                | TurnEventKind::Started
                | TurnEventKind::StepCompleted { .. }
                | TurnEventKind::AskUserChanged(_)
                | TurnEventKind::Usage(_)
                | TurnEventKind::Compacted(_)
                | TurnEventKind::UserSteered(_) => {}
            },
            Err(RecvError::Lagged(_)) => return Err("core event stream lagged".into()),
            Err(RecvError::Closed) => {
                return Err("core event stream closed during the turn".into());
            }
        }
    };
    client.interrupt_all();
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

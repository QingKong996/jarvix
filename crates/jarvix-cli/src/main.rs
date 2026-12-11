mod apply_patch;
mod shell;
mod tui;

#[cfg(test)]
mod e2e_tests;

use std::{
    error::Error,
    future::Future,
    io::{self, IsTerminal, Write},
    process::ExitCode,
};

use anstyle::{AnsiColor, Style};
use clap::Parser;
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, TurnEventKind, TurnExitReason, TurnRequest};
use serde_json::Value;
use tokio::sync::broadcast::error::RecvError;
use tracing::error;
use tracing_subscriber::EnvFilter;

use crate::{
    apply_patch::{APPLY_PATCH_TOOL, ApplyPatchTool},
    shell::{EXEC_COMMAND_TOOL, ShellRuntime, WRITE_STDIN_TOOL},
};

#[derive(Parser)]
#[command(
    name = "jarvix",
    version,
    about = "Chat interactively or stream a reply to one prompt"
)]
struct Args {
    #[arg(long, default_value = "deepseek::deepseek-flash")]
    model: String,
    #[arg(help = "Prompt to run once. Omit it to open the interactive chat")]
    prompt: Option<String>,
}

#[tokio::main]
async fn main() -> ExitCode {
    let Args { model, prompt } = Args::parse();
    let prompt = prompt.filter(|text| !text.trim().is_empty());
    let interactive = prompt.is_none();
    if !interactive {
        init_logging();
    }
    let result = run(model, prompt).await;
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

async fn run(model: String, prompt: Option<String>) -> Result<TurnExitReason, Box<dyn Error>> {
    let shell = ShellRuntime::new();
    let core = Core::new(GenaiAdapter::new()?)
        .with_system(shell.system_prompt())
        .with_tools(shell.tools())
        .with_tool(ApplyPatchTool::from_current_dir());
    if let Some(prompt) = prompt {
        return run_prompt(&core, TurnRequest { model, prompt }).await;
    }
    tui::run(&core, model).await?;
    Ok(TurnExitReason::Completed)
}

async fn run_prompt(core: &Core, request: TurnRequest) -> Result<TurnExitReason, Box<dyn Error>> {
    let stdout = io::stdout();
    let stderr = anstream::stderr();
    let shared_terminal = stdout.is_terminal() && stderr.is_terminal();
    run_prompt_with_io(
        core,
        request,
        stdout,
        stderr,
        shared_terminal,
        tokio::signal::ctrl_c(),
    )
    .await
}

async fn run_prompt_with_io(
    core: &Core,
    request: TurnRequest,
    stdout: impl Write,
    stderr: impl Write,
    shared_terminal: bool,
    interrupt: impl Future<Output = io::Result<()>>,
) -> Result<TurnExitReason, Box<dyn Error>> {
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
                    answer.finish_line()?;
                    answer.write(&format!("[{summary}]\n"))?;
                }
                TurnEventKind::Exited(reason) => break reason,
                TurnEventKind::Started => {}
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
        _ => format!("[{name}] {arguments}"),
    }
}

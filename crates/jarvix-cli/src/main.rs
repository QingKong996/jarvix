use std::{
    error::Error,
    io::{self, IsTerminal, Write},
    process::ExitCode,
};

use anstyle::{AnsiColor, Style};
use clap::Parser;
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, ModelRequest, TurnEventKind, TurnExitReason};
use tokio::sync::broadcast::error::RecvError;
use tracing::error;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "jarvix",
    version,
    about = "Run one prompt and stream the reply"
)]
struct Args {
    #[arg(long, default_value = "deepseek::deepseek-flash")]
    model: String,
    prompt: String,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .without_time()
        .with_target(false)
        .init();

    match run(args).await {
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

async fn run(args: Args) -> Result<TurnExitReason, Box<dyn Error>> {
    let adapter = GenaiAdapter::new()?;
    let core = Core::new(adapter);
    let mut events = core.subscribe();
    let turn_id = core.take_turn(ModelRequest {
        prompt: args.prompt,
        model: args.model,
    })?;

    let stdout = io::stdout();
    let stderr = anstream::stderr();
    let shared_terminal = stdout.is_terminal() && stderr.is_terminal();
    let mut answer = Output::new(stdout, Style::new());
    let mut thinking = Output::new(stderr, AnsiColor::BrightBlack.on_default());
    let interrupt = tokio::signal::ctrl_c();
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

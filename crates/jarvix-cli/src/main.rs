use std::{error::Error, io::IsTerminal, process::ExitCode};

use clap::Parser;
use jarvix_adapter::GenaiAdapter;
use jarvix_core::{Core, ModelRequest, TurnEventKind, TurnExitReason};
use tokio::{
    io::{self, AsyncWriteExt, Stdout},
    sync::broadcast::error::RecvError,
};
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

    let mut output = Output::new();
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
                TurnEventKind::TextDelta(delta) => output.write(&delta).await?,
                TurnEventKind::Exited(reason) => break reason,
                TurnEventKind::Started | TurnEventKind::ThinkingDelta(_) => {}
            },
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return Err("core event stream lagged".into()),
            Err(RecvError::Closed) => return Err("core event stream closed during the turn".into()),
        }
    };

    output.finish().await?;
    Ok(exit_reason)
}

struct Output {
    writer: Stdout,
    needs_newline: bool,
}

impl Output {
    fn new() -> Self {
        Self {
            writer: io::stdout(),
            needs_newline: false,
        }
    }

    async fn write(&mut self, delta: &str) -> io::Result<()> {
        self.writer.write_all(delta.as_bytes()).await?;
        self.writer.flush().await?;
        self.needs_newline = !delta.ends_with('\n');
        Ok(())
    }

    async fn finish(&mut self) -> io::Result<()> {
        if self.needs_newline {
            self.writer.write_all(b"\n").await?;
        }
        self.writer.flush().await
    }
}

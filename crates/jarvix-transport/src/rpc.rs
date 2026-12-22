mod events;
mod methods;
#[cfg(test)]
mod tests;
mod types;

use crate::Client;
use events::Notice;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::{broadcast::error::RecvError, mpsc},
};
use types::{ErrorCode, Gap, RpcError};

const VERSION: u32 = 1;
const MAX_FRAME: usize = 32 * 1024 * 1024;

struct Server {
    client: Client,
    initialized: bool,
    stopping: bool,
    seq: u64,
    notice: Option<Notice>,
    background: mpsc::Sender<Notice>,
}

#[cfg(feature = "codegen")]
pub fn protocol() -> Value {
    let cfg = ts_rs::Config::default().with_large_int("number");
    let mut schemas = schemars::SchemaGenerator::default();
    let methods = methods::methods(&cfg, &mut schemas);
    let events = events::events(&cfg, &mut schemas);
    json!({
        "version": VERSION,
        "errors": ErrorCode::values(),
        "types": types::declarations(&cfg),
        "methods": methods,
        "events": events,
        "$defs": schemas.definitions()
    })
}

fn failure(id: Value, error: RpcError) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":error})
}

struct Request {
    id: Option<Value>,
    method: String,
    params: Value,
}

fn parse(line: &[u8]) -> Result<Request, RpcError> {
    let mut value: Value = serde_json::from_slice(line)
        .map_err(|_| RpcError::new(ErrorCode::ParseError, "Parse error"))?;
    let invalid = || RpcError::new(ErrorCode::InvalidRequest, "Invalid request");
    let obj = value.as_object_mut().ok_or_else(invalid)?;
    let id = obj.remove("id");
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || id
            .as_ref()
            .is_some_and(|i| !(i.is_null() || i.is_number() || i.is_string()))
    {
        return Err(invalid());
    }
    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .ok_or_else(invalid)?
        .to_owned();
    Ok(Request {
        id,
        method,
        params: obj.remove("params").unwrap_or_else(|| json!({})),
    })
}

impl Server {
    fn request(&mut self, line: &[u8]) -> Option<Value> {
        let request = match parse(line) {
            Ok(r) => r,
            Err(error) => return Some(failure(Value::Null, error)),
        };
        let result = if request.params.is_object() {
            self.dispatch(&request.method, request.params)
        } else {
            Err(RpcError::new(ErrorCode::InvalidParams, "Invalid params"))
        };
        let id = request.id?;
        Some(match result {
            Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
            Err(error) => failure(id, error),
        })
    }

    async fn run(
        &mut self,
        mut input: mpsc::Receiver<io::Result<Vec<u8>>>,
        mut background: mpsc::Receiver<Notice>,
        mut output: impl AsyncWrite + Unpin,
    ) -> io::Result<()> {
        let mut events = self.client.subscribe();
        while !self.stopping {
            tokio::select! {
                line = input.recv() => {
                    let Some(line) = line else { break };
                    if let Some(response) = self.request(&line?) {
                        write_frame(&mut output, response).await?;
                    }
                }
                Some(notice) = background.recv() => self.notice = Some(notice),
                event = events.recv(), if self.initialized => {
                    self.notice = match event {
                        Ok(event) => Notice::from_event(event),
                        Err(RecvError::Lagged(missed)) => {
                            self.seq += missed;
                            Some(Notice::Gap(Gap { missed: missed.to_string() }))
                        }
                        Err(RecvError::Closed) => break,
                    };
                }
            }
            if let Some(notice) = self.notice.take() {
                self.seq += 1;
                write_frame(&mut output, notice.frame(self.seq)).await?;
            }
        }
        Ok(())
    }
}

async fn write_frame(output: &mut (impl AsyncWrite + Unpin), value: Value) -> io::Result<()> {
    let mut frame = serde_json::to_vec(&value)?;
    frame.push(b'\n');
    output.write_all(&frame).await?;
    output.flush().await
}

fn read_frame(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut frame = Vec::new();
    let size = reader
        .by_ref()
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut frame)?;
    if size == 0 {
        return Ok(None);
    }
    if size > limit {
        if frame.last() != Some(&b'\n') {
            reader.skip_until(b'\n')?;
        }
        frame.clear();
    }
    Ok(Some(frame))
}

pub async fn serve_stdio(client: Client) -> io::Result<()> {
    let (tx, input) = mpsc::channel(4);
    // Tokio stdin waits for a pending read on shutdown, even when the peer keeps its pipe open.
    std::thread::Builder::new()
        .name("rpc-stdin".into())
        .spawn(move || {
            let mut reader = io::stdin().lock();
            while let Some(line) = read_frame(&mut reader, MAX_FRAME).transpose() {
                let failed = line.is_err();
                if tx.blocking_send(line).is_err() || failed {
                    break;
                }
            }
        })?;
    let (background, results) = mpsc::channel(4);
    let mut server = Server {
        client,
        background,
        initialized: false,
        stopping: false,
        seq: 0,
        notice: None,
    };
    let result = server.run(input, results, tokio::io::stdout()).await;
    server.client.interrupt_all();
    result
}

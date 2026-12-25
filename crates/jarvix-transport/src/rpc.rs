mod conversions;
mod directory;
mod events;
pub use directory::serve_directory;
mod methods;
#[cfg(test)]
mod tests;
mod types;

use crate::Client;
use events::Notice;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    io::{self, BufRead, Read},
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    sync::{broadcast::error::RecvError, mpsc},
    task::{Id, JoinSet},
};
use types::{ErrorCode, Gap, ModelState, RpcError, SelectedModel};

const VERSION: u32 = 1;
const MAX_FRAME: usize = 32 * 1024 * 1024;
const MAX_BACKGROUND_JOBS: usize = 4;

enum Background {
    Notice(Notice),
    CheckModel,
}

#[derive(Default)]
struct PendingJobs {
    tasks: JoinSet<Result<Value, RpcError>>,
    requests: HashMap<Id, (&'static str, Option<Value>)>,
}

impl PendingJobs {
    fn start(
        &mut self,
        method: &'static str,
        id: Option<&Value>,
        job: impl Future<Output = Result<Value, RpcError>> + Send + 'static,
    ) -> Result<(), RpcError> {
        if self.tasks.len() >= MAX_BACKGROUND_JOBS {
            return Err(RpcError::new(
                ErrorCode::OperationFailed,
                "Too many background requests",
            ));
        }
        if method == "model/refreshCatalog"
            && self.requests.values().any(|(name, _)| *name == method)
        {
            return Err(RpcError::new(
                ErrorCode::OperationFailed,
                "Catalog refresh already running",
            ));
        }
        let task = self.tasks.spawn(job);
        self.requests.insert(task.id(), (method, id.cloned()));
        Ok(())
    }

    async fn next_response(&mut self) -> Option<Value> {
        let (task, result) = match self.tasks.join_next_with_id().await? {
            Ok(result) => result,
            Err(error) => {
                let failure = if error.is_cancelled() {
                    RpcError::new(ErrorCode::OperationFailed, "Server shutting down")
                } else {
                    RpcError::new(ErrorCode::InternalError, "Internal error")
                };
                (error.id(), Err(failure))
            }
        };
        let (_, id) = self.requests.remove(&task).expect("registered RPC task");
        response(id, result)
    }
}

struct Server {
    client: Client,
    initialized: bool,
    stopping: bool,
    seq: u64,
    notices: VecDeque<Notice>,
    selected_model: ModelState,
    btw_state: Option<(u64, SelectedModel)>,
    background: mpsc::Sender<Background>,
    pending: PendingJobs,
}

#[cfg(feature = "codegen")]
pub fn protocol() -> Value {
    let cfg = ts_rs::Config::default().with_large_int("number");
    let mut schemas = schemars::SchemaGenerator::default();
    let mut methods = methods::methods(&cfg, &mut schemas);
    methods.extend(directory::methods(&cfg, &mut schemas));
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

fn response(id: Option<Value>, result: Result<Value, RpcError>) -> Option<Value> {
    let id = id?;
    Some(match result {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err(error) => failure(id, error),
    })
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
            self.dispatch(&request.method, request.params, request.id.as_ref())
        } else {
            Err(RpcError::new(ErrorCode::InvalidParams, "Invalid params"))
        };
        response(request.id, result.transpose()?)
    }

    fn received(&mut self, event: Result<Option<Notice>, RecvError>) {
        match event {
            Ok(notice) => self.notices.extend(notice),
            Err(RecvError::Lagged(missed)) => {
                self.seq += missed;
                self.notices.push_back(Notice::Gap(Gap {
                    missed: missed.to_string(),
                }));
            }
            Err(RecvError::Closed) => self.stopping = true,
        }
    }

    fn background_event(&mut self, event: Background) {
        match event {
            Background::Notice(notice) => self.notices.push_back(notice),
            Background::CheckModel => self.check_model(),
        }
    }

    async fn run(
        &mut self,
        mut input: mpsc::Receiver<io::Result<Vec<u8>>>,
        mut background: mpsc::Receiver<Background>,
        mut output: impl AsyncWrite + Unpin,
    ) -> io::Result<()> {
        let mut events = self.client.subscribe_identified();
        let mut eof = false;
        while !eof || !self.pending.tasks.is_empty() {
            let mut source = None;
            tokio::select! {
                line = input.recv(), if !eof => {
                    let Some(line) = line else {
                        eof = true;
                        continue;
                    };
                    if let Some(response) = self.request(&line?) {
                        write_frame(&mut output, response).await?;
                    }
                }
                result = self.pending.next_response(), if !self.pending.tasks.is_empty() => {
                    if let Some(response) = result {
                        write_frame(&mut output, response).await?;
                    }
                    while let Ok(event) = background.try_recv() {
                        self.background_event(event);
                    }
                }
                Some(event) = background.recv() => self.background_event(event),
                event = events.recv(), if self.initialized && !self.stopping => {
                    self.received(event.map(|item| {
                        source = Some((item.session_id, item.project_id));
                        match item.event {
                            crate::Event::BtwTurn { btw_id, event } => {
                                Some(Notice::from_btw(crate::BtwEvent { btw_id, event }))
                            }
                            other => Notice::from_event(other),
                        }
                    }));
                }
            }
            if self.stopping && !eof {
                eof = true;
                self.pending.tasks.abort_all();
            }
            while let Some(notice) = self.notices.pop_front() {
                self.seq += 1;
                let mut frame = notice.frame(self.seq);
                let (session, project) = source
                    .clone()
                    .unwrap_or_else(|| (self.client.session_id(), self.client.project_id()));
                frame["params"]["sessionId"] = session.into();
                frame["params"]["projectId"] = project.into();
                write_frame(&mut output, frame).await?;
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

fn stdin_frames() -> io::Result<mpsc::Receiver<io::Result<Vec<u8>>>> {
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
    Ok(input)
}
pub async fn serve_stdio(client: Client) -> io::Result<()> {
    let input = stdin_frames()?;
    let (background, results) = mpsc::channel(4);
    let mut server = Server {
        selected_model: methods::selected(&client),
        btw_state: methods::btw_state(&client),
        client,
        background,
        pending: PendingJobs::default(),
        initialized: false,
        stopping: false,
        seq: 0,
        notices: VecDeque::new(),
    };
    let result = server.run(input, results, tokio::io::stdout()).await;
    server.client.interrupt_all();
    result
}

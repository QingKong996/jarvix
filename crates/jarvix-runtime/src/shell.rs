mod review;
pub(crate) use review::ShellPolicy;

#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    env,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use futures_util::future::BoxFuture;
use jarvix_core::{Tool, ToolContext, ToolDefinition, ToolExecution};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Deserialize;
use serde_json::{Value, json};
use strip_ansi_escapes::Writer as AnsiStripper;
use tokio::{
    sync::Notify,
    time::{self, Instant},
};

const MAX_MODEL_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_PENDING_BUFFER_BYTES: usize = 256 * 1024;
const EXIT_DRAIN_IDLE: Duration = Duration::from_millis(80);
const EXIT_DRAIN_MAX: Duration = Duration::from_millis(300);

pub const EXEC_COMMAND_TOOL: &str = "exec_command";
pub const WRITE_STDIN_TOOL: &str = "write_stdin";

#[derive(Debug, Clone)]
pub struct ShellSpec {
    pub program: String,
    pub label: String,
}

impl ShellSpec {
    pub fn detect() -> Self {
        #[cfg(windows)]
        {
            if let Some(pwsh) = find_in_path("pwsh") {
                return Self {
                    program: pwsh.display().to_string(),
                    label: "PowerShell".into(),
                };
            }
            Self {
                program: "powershell.exe".into(),
                label: "Windows PowerShell 5.1".into(),
            }
        }

        #[cfg(not(windows))]
        {
            if let Some(shell) = env::var_os("SHELL")
                && !shell.is_empty()
                && Path::new(&shell).is_file()
            {
                let program = shell.to_string_lossy().into_owned();
                let label = Path::new(&program)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| program.clone());
                return Self { program, label };
            }
            if let Some(bash) = find_in_path("bash") {
                return Self {
                    program: bash.display().to_string(),
                    label: "bash".into(),
                };
            }
            Self {
                program: "/bin/sh".into(),
                label: "sh".into(),
            }
        }
    }

    pub fn system_prompt(&self, cwd: &Path) -> String {
        let os = env::consts::OS;
        let cwd = cwd.display();
        format!(
            "Environment:\n- OS: {os}\n- Shell: {} ({})\n- Initial working directory: {cwd}",
            self.label, self.program,
        )
    }

    fn command_builder(&self, command: &str, working_dir: &Path) -> CommandBuilder {
        let mut cmd = CommandBuilder::new(&self.program);
        #[cfg(windows)]
        {
            cmd.args(["-NoLogo", "-NoProfile", "-Command", command]);
        }
        #[cfg(not(windows))]
        {
            cmd.args(["-c", command]);
        }
        cmd.cwd(working_dir);
        cmd
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    #[cfg(windows)]
    let extensions: Vec<String> = env::var_os("PATHEXT")
        .map(|raw| {
            raw.to_string_lossy()
                .split(';')
                .filter(|ext| !ext.is_empty())
                .map(|ext| ext.to_owned())
                .collect()
        })
        .unwrap_or_else(|| vec![".EXE".into(), ".CMD".into(), ".BAT".into()]);

    for dir in env::split_paths(&path) {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        #[cfg(windows)]
        for ext in &extensions {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub struct ShellRuntime {
    sessions: Arc<SessionManager>,
}

impl ShellRuntime {
    pub fn new(cwd: &Path) -> Self {
        Self::for_roots(vec![crate::project::clean_path(cwd)], None)
    }
    pub(crate) fn for_roots(roots: Vec<PathBuf>, policy: Option<ShellPolicy>) -> Self {
        Self {
            sessions: Arc::new(SessionManager::new(roots, policy)),
        }
    }

    pub fn system_prompt(&self) -> String {
        let mut text = self.sessions.spec.system_prompt(&self.sessions.roots[0]);
        for root in &self.sessions.roots[1..] {
            text.push_str(&format!("\n- Additional workspace: {}", root.display()));
        }
        text
    }

    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(ExecCommandTool {
                sessions: Arc::clone(&self.sessions),
            }),
            Arc::new(WriteStdinTool {
                sessions: Arc::clone(&self.sessions),
            }),
        ]
    }
}

struct SessionManager {
    roots: Vec<PathBuf>,
    spec: ShellSpec,
    policy: Option<ShellPolicy>,
    next_id: AtomicU64,
    sessions: Mutex<HashMap<u64, Arc<PtySession>>>,
}

impl SessionManager {
    fn new(roots: Vec<PathBuf>, policy: Option<ShellPolicy>) -> Self {
        Self {
            roots,
            spec: ShellSpec::detect(),
            policy,
            next_id: AtomicU64::new(1),
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn insert(&self, session: Arc<PtySession>) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.sessions
            .lock()
            .expect("session table poisoned")
            .insert(id, session);
        id
    }

    fn get(&self, id: u64) -> Option<Arc<PtySession>> {
        self.sessions
            .lock()
            .expect("session table poisoned")
            .get(&id)
            .cloned()
    }

    fn remove(&self, id: u64) -> Option<Arc<PtySession>> {
        self.sessions
            .lock()
            .expect("session table poisoned")
            .remove(&id)
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            for (_, session) in sessions.drain() {
                session.kill();
            }
        }
    }
}

struct SessionBuffer {
    pending: String,
    exit_code: Option<u32>,
    reader_eof: bool,
}

struct PtySession {
    command: String,
    working_dir: PathBuf,
    input_history: tokio::sync::Mutex<review::InputHistory>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    buffer: Arc<Mutex<SessionBuffer>>,
    notify: Arc<Notify>,
}

impl PtySession {
    fn spawn(spec: &ShellSpec, command: &str, working_dir: &Path) -> Result<Self, String> {
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| format!("failed to open PTY: {error}"))?;

        let cmd = spec.command_builder(command, working_dir);
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

            // SAFETY: A null handler with FALSE clears the Ctrl+C ignore flag that
            // PowerShell would inherit, without registering a callback.
            if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
                return Err(format!(
                    "failed to enable Ctrl+C for PTY commands: {}",
                    io::Error::last_os_error()
                ));
            }
        }
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|error| format!("failed to spawn command: {error}"))?;
        drop(pair.slave);

        let killer = child.clone_killer();
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|error| format!("failed to open PTY reader: {error}"))?;
        let writer =
            Arc::new(Mutex::new(Some(pair.master.take_writer().map_err(
                |error| format!("failed to open PTY writer: {error}"),
            )?)));

        let buffer = Arc::new(Mutex::new(SessionBuffer {
            pending: String::new(),
            exit_code: None,
            reader_eof: false,
        }));
        let notify = Arc::new(Notify::new());

        spawn_reader_thread(
            reader,
            Arc::clone(&writer),
            Arc::clone(&buffer),
            Arc::clone(&notify),
        );
        spawn_waiter_thread(child, Arc::clone(&buffer), Arc::clone(&notify));

        Ok(Self {
            command: command.to_owned(),
            working_dir: working_dir.to_owned(),
            input_history: tokio::sync::Mutex::default(),
            killer: Mutex::new(killer),
            writer,
            master: Mutex::new(Some(pair.master)),
            buffer,
            notify,
        })
    }

    fn write_input(&self, input: &str) -> Result<(), String> {
        let mut writer = self.writer.lock().expect("pty writer lock poisoned");
        let Some(writer) = writer.as_mut() else {
            return Err("session input is closed".into());
        };
        #[cfg(windows)]
        let payload = input.replace("\r\n", "\r").replace('\n', "\r");
        #[cfg(not(windows))]
        let payload = input;
        writer
            .write_all(payload.as_bytes())
            .and_then(|()| writer.flush())
            .map_err(|error| format!("failed to write to session stdin: {error}"))
    }

    async fn collect(
        &self,
        timeout: Duration,
        context: &ToolContext,
    ) -> Result<(String, Option<u32>), ()> {
        let deadline = Instant::now() + timeout;
        let mut collected = String::new();
        let mut exit_drain_until: Option<Instant> = None;

        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (chunk, exit_code, reader_eof) = {
                let mut buffer = self.buffer.lock().expect("session buffer poisoned");
                let chunk = std::mem::take(&mut buffer.pending);
                (chunk, buffer.exit_code, buffer.reader_eof)
            };

            if !chunk.is_empty() {
                context.emit_output(chunk.clone());
                collected.push_str(&chunk);
            }

            if let Some(code) = exit_code {
                if reader_eof {
                    return Ok((collected, Some(code)));
                }
                // ConPTY on Windows may deliver final buffered bytes slightly after child exit
                // and block on EOF until the master handle closes.
                let now = Instant::now();
                let max_deadline = *exit_drain_until.get_or_insert(now + EXIT_DRAIN_MAX);
                if now >= max_deadline {
                    return Ok((collected, Some(code)));
                }
                let idle_deadline = (now + EXIT_DRAIN_IDLE).min(max_deadline);
                tokio::select! {
                    biased;
                    _ = context.cancellation().cancelled() => return Err(()),
                    _ = notified => {}
                    _ = time::sleep_until(idle_deadline) => return Ok((collected, Some(code))),
                }
                continue;
            }

            if Instant::now() >= deadline {
                return Ok((collected, None));
            }

            tokio::select! {
                biased;
                _ = context.cancellation().cancelled() => return Err(()),
                _ = notified => {}
                _ = time::sleep_until(deadline) => {
                    let tail = {
                        let mut buffer = self.buffer.lock().expect("session buffer poisoned");
                        let chunk = std::mem::take(&mut buffer.pending);
                        (chunk, buffer.exit_code)
                    };
                    if !tail.0.is_empty() {
                        context.emit_output(tail.0.clone());
                        collected.push_str(&tail.0);
                    }
                    return Ok((collected, tail.1));
                }
            }
        }
    }

    fn kill(&self) {
        if let Ok(mut killer) = self.killer.lock() {
            let _ = killer.kill();
        }
        if let Ok(mut writer) = self.writer.lock() {
            writer.take();
        }
        if let Ok(mut master) = self.master.lock() {
            master.take();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.kill();
    }
}

struct KillOnDrop(Option<Arc<PtySession>>);

impl KillOnDrop {
    fn disarm(&mut self) -> Option<Arc<PtySession>> {
        self.0.take()
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            session.kill();
        }
    }
}

struct SessionSink {
    buffer: Arc<Mutex<SessionBuffer>>,
    notify: Arc<Notify>,
}

impl Write for SessionSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let text = String::from_utf8_lossy(buf);
        let mut buffer = self.buffer.lock().expect("session buffer poisoned");
        buffer.pending.push_str(&text);
        if buffer.pending.len() > MAX_PENDING_BUFFER_BYTES {
            let excess = buffer.pending.len() - MAX_PENDING_BUFFER_BYTES;
            let cut = buffer.pending.ceil_char_boundary(excess);
            buffer.pending.drain(..cut);
        }
        drop(buffer);
        self.notify.notify_waiters();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn spawn_reader_thread(
    mut reader: Box<dyn Read + Send>,
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    buffer: Arc<Mutex<SessionBuffer>>,
    notify: Arc<Notify>,
) {
    thread::spawn(move || {
        let mut stripper = AnsiStripper::new(SessionSink {
            buffer: Arc::clone(&buffer),
            notify: Arc::clone(&notify),
        });
        let mut chunk = [0_u8; 4096];
        let mut dsr_tail: Vec<u8> = Vec::new();
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    respond_to_cursor_queries(&chunk[..n], &mut dsr_tail, &writer);
                    let _ = stripper.write_all(&chunk[..n]);
                    let _ = stripper.flush();
                }
            }
        }
        let _ = stripper.flush();
        if let Ok(mut state) = buffer.lock() {
            state.reader_eof = true;
        }
        notify.notify_waiters();
    });
}

// ConPTY with PSEUDOCONSOLE_INHERIT_CURSOR emits ESC[6n and blocks until it receives a cursor report.
fn respond_to_cursor_queries(
    chunk: &[u8],
    tail: &mut Vec<u8>,
    writer: &Arc<Mutex<Option<Box<dyn Write + Send>>>>,
) {
    let mut combined = Vec::with_capacity(tail.len() + chunk.len());
    combined.extend_from_slice(tail);
    combined.extend_from_slice(chunk);

    let mut replies = 0_usize;
    let mut i = 0;
    let mut consumed = 0;
    while i < combined.len() {
        if combined[i..].starts_with(b"\x1b[6n") {
            replies += 1;
            i += 4;
            consumed = i;
        } else if combined[i..].starts_with(b"\x1b[?6n") {
            replies += 1;
            i += 5;
            consumed = i;
        } else {
            i += 1;
        }
    }

    if replies > 0
        && let Ok(mut guard) = writer.lock()
        && let Some(pty_writer) = guard.as_mut()
    {
        for _ in 0..replies {
            let _ = pty_writer.write_all(b"\x1b[1;1R");
        }
        let _ = pty_writer.flush();
    }

    tail.clear();
    let remaining = &combined[consumed..];
    let keep = remaining.len().min(4);
    tail.extend_from_slice(&remaining[remaining.len() - keep..]);
}

fn spawn_waiter_thread(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    buffer: Arc<Mutex<SessionBuffer>>,
    notify: Arc<Notify>,
) {
    thread::spawn(move || {
        let code = child.wait().map(|status| status.exit_code()).unwrap_or(1);
        if let Ok(mut state) = buffer.lock() {
            state.exit_code = Some(code);
        }
        notify.notify_waiters();
    });
}

#[derive(Deserialize)]
struct ExecCommandArgs {
    command: String,
    working_dir: String,
    timeout_ms: u64,
}

struct ExecCommandTool {
    sessions: Arc<SessionManager>,
}

impl Tool for ExecCommandTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: EXEC_COMMAND_TOOL.into(),
            description: "Run a shell command in a PTY. Returns the output and exit code if the command finishes within timeout_ms; otherwise keeps it running in the background and returns a session_id for write_stdin.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command to execute"
                    },
                    "working_dir": {
                        "type": "string",
                        "description": "Absolute path or a path relative to the initial working directory"
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Milliseconds to wait for completion before yielding with a session_id"
                    }
                },
                "required": ["command", "working_dir", "timeout_ms"]
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: ExecCommandArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string()),
            };
            if args.command.trim().is_empty() {
                return tool_error("invalid arguments", "command must not be empty");
            }
            if args.timeout_ms == 0 {
                return tool_error("invalid arguments", "timeout_ms must be greater than 0");
            }
            let working_dir = self.sessions.roots[0].join(&args.working_dir);
            if args.working_dir.trim().is_empty() || !working_dir.is_dir() {
                return tool_error(
                    "invalid working_dir",
                    format!(
                        "working_dir is not an existing directory: {}",
                        args.working_dir
                    ),
                );
            }

            let working_dir = match crate::project::resolve_path(&self.sessions.roots, &working_dir)
            {
                Ok(path) => path,
                Err(e) => return tool_error("invalid working_dir", e),
            };
            if let Err(error) = self
                .sessions
                .authorize(&args.command, &working_dir, None)
                .await
            {
                return error;
            }
            if context.cancellation().is_cancelled() {
                return tool_error("cancelled", "command cancelled");
            }
            let session = match PtySession::spawn(&self.sessions.spec, &args.command, &working_dir)
            {
                Ok(session) => Arc::new(session),
                Err(error) => return tool_error("spawn failed", error),
            };
            let mut guard = KillOnDrop(Some(Arc::clone(&session)));
            let timeout = Duration::from_millis(args.timeout_ms);

            match session.collect(timeout, &context).await {
                Ok((output, Some(exit_code))) => {
                    guard.disarm();
                    format_exited(&output, exit_code)
                }
                Ok((output, None)) => {
                    let session = guard.disarm().expect("session guarded until backgrounded");
                    let session_id = self.sessions.insert(session);
                    format_running(&output, session_id)
                }
                Err(()) => tool_error("cancelled", "command cancelled"),
            }
        })
    }
}

#[derive(Deserialize)]
struct WriteStdinArgs {
    session_id: u64,
    input: String,
    timeout_ms: u64,
}

struct WriteStdinTool {
    sessions: Arc<SessionManager>,
}

impl Tool for WriteStdinTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: WRITE_STDIN_TOOL.into(),
            description: "Send input to a running PTY session (or pass an empty string to poll for new output) and wait up to timeout_ms for output or process exit. Send \"\\u0003\" to interrupt with Ctrl+C.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "session_id": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Session ID returned by exec_command"
                    },
                    "input": {
                        "type": "string",
                        "description": "Text to write to stdin (empty string to only wait and read output)"
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Milliseconds to wait for output or process exit"
                    }
                },
                "required": ["session_id", "input", "timeout_ms"]
            }),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, ToolExecution> {
        Box::pin(async move {
            let args: WriteStdinArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(error) => return tool_error("invalid arguments", error.to_string()),
            };
            if args.session_id == 0 {
                return tool_error("invalid arguments", "session_id must be greater than 0");
            }
            if args.timeout_ms == 0 {
                return tool_error("invalid arguments", "timeout_ms must be greater than 0");
            }

            let Some(session) = self.sessions.get(args.session_id) else {
                return tool_error(
                    format!("unknown session {}", args.session_id),
                    format!("no active PTY session with session_id {}", args.session_id),
                );
            };

            if let Err(error) = session.send_input(&self.sessions, &args.input).await {
                return error;
            }

            let timeout = Duration::from_millis(args.timeout_ms);
            match session.collect(timeout, &context).await {
                Ok((output, Some(exit_code))) => {
                    self.sessions.remove(args.session_id);
                    format_exited(&output, exit_code)
                }
                Ok((output, None)) => format_running(&output, args.session_id),
                Err(()) => tool_error("cancelled", "session wait cancelled"),
            }
        })
    }
}

fn tool_error(summary: impl Into<String>, message: impl Into<String>) -> ToolExecution {
    ToolExecution {
        output: format!("error: {}", message.into()),
        summary: summary.into(),
        is_error: true,
        images: Vec::new(),
    }
}

fn format_exited(output: &str, exit_code: u32) -> ToolExecution {
    let body = format_output_body(output);
    ToolExecution {
        output: format!("exit_code: {exit_code}\noutput:\n{body}"),
        summary: format!("exit {exit_code}"),
        is_error: exit_code != 0,
        images: Vec::new(),
    }
}

fn format_running(output: &str, session_id: u64) -> ToolExecution {
    let body = format_output_body(output);
    ToolExecution {
        output: format!("status: running\nsession_id: {session_id}\noutput:\n{body}"),
        summary: format!("running · session {session_id}"),
        is_error: false,
        images: Vec::new(),
    }
}

fn format_output_body(output: &str) -> String {
    let truncated = truncate_middle_out(output, MAX_MODEL_OUTPUT_BYTES);
    if truncated.trim().is_empty() {
        "(empty)".into()
    } else {
        truncated
    }
}

pub use jarvix_core::truncate_middle_out;

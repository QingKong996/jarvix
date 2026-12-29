#![allow(dead_code)]

use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use flate2::{Compression, write::GzEncoder};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};

pub struct Socks5Proxy {
    addr: SocketAddr,
    connections: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Socks5Proxy {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let conn_counter = Arc::clone(&connections);
        let stop_flag = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        conn_counter.fetch_add(1, Ordering::SeqCst);
                        thread::spawn(move || {
                            let _ = handle_socks5_client(stream);
                        });
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            connections,
            stop,
            handle: Some(handle),
        }
    }

    pub fn url(&self) -> String {
        format!("socks5://{}", self.addr)
    }

    pub fn count(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

impl Drop for Socks5Proxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_socks5_client(mut client: TcpStream) -> io::Result<()> {
    let mut greeting = [0u8; 2];
    client.read_exact(&mut greeting)?;
    if greeting[0] != 0x05 {
        return Err(io::Error::other("expected SOCKS5"));
    }
    let mut methods = vec![0u8; usize::from(greeting[1])];
    client.read_exact(&mut methods)?;
    client.write_all(&[0x05, 0x00])?;

    let mut header = [0u8; 4];
    client.read_exact(&mut header)?;
    if header[0] != 0x05 || header[1] != 0x01 {
        return Err(io::Error::other("unsupported SOCKS5 command"));
    }
    let target = match header[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            client.read_exact(&mut ip)?;
            let mut port = [0u8; 2];
            client.read_exact(&mut port)?;
            SocketAddr::from((Ipv4Addr::from(ip), u16::from_be_bytes(port))).to_string()
        }
        0x03 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len)?;
            let mut domain = vec![0u8; usize::from(len[0])];
            client.read_exact(&mut domain)?;
            let mut port = [0u8; 2];
            client.read_exact(&mut port)?;
            format!(
                "{}:{}",
                String::from_utf8_lossy(&domain),
                u16::from_be_bytes(port)
            )
        }
        0x04 => {
            let mut ip = [0u8; 16];
            client.read_exact(&mut ip)?;
            let mut port = [0u8; 2];
            client.read_exact(&mut port)?;
            SocketAddr::from((Ipv6Addr::from(ip), u16::from_be_bytes(port))).to_string()
        }
        _ => return Err(io::Error::other("unsupported SOCKS5 address type")),
    };

    let upstream = TcpStream::connect(target)?;
    client.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])?;

    let mut client_read = client.try_clone()?;
    let mut upstream_write = upstream.try_clone()?;
    let c2u = thread::spawn(move || {
        let _ = io::copy(&mut client_read, &mut upstream_write);
        let _ = upstream_write.shutdown(std::net::Shutdown::Write);
    });
    let mut upstream_read = upstream;
    let mut client_write = client;
    let _ = io::copy(&mut upstream_read, &mut client_write);
    let _ = client_write.shutdown(std::net::Shutdown::Write);
    let _ = c2u.join();
    Ok(())
}

pub fn accept_request(listener: &TcpListener) -> (TcpStream, String) {
    loop {
        let (mut stream, _) = listener.accept().unwrap();
        let raw = read_http_request(&mut stream);
        if raw.is_empty() {
            continue;
        }
        let reply = if raw.contains("single-line title") {
            sse_reply("Session title")
        } else if raw.contains("Predict the next message the user is most likely to type") {
            sse_reply("Run the tests")
        } else {
            return (stream, raw);
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        );
    }
}

pub fn read_http_request(stream: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut expected_total: Option<usize> = None;
    loop {
        let n = match stream.read(&mut chunk) {
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => return String::new(),
            result => result.unwrap(),
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if expected_total.is_none()
            && let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n")
        {
            let head = String::from_utf8_lossy(&buf[..pos]);
            let content_len = head
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            expected_total = Some(pos + 4 + content_len);
        }
        if let Some(total) = expected_total
            && buf.len() >= total
        {
            break;
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

pub fn gzip_bytes(text: &str) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

pub fn sse_tool_call(call_id: &str, name: &str, arguments: serde_json::Value) -> String {
    let args_str = serde_json::to_string(&arguments.to_string()).unwrap();
    let id_str = serde_json::to_string(call_id).unwrap();
    let name_str = serde_json::to_string(name).unwrap();
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":{id_str},\"type\":\"function\",\"function\":{{\"name\":{name_str},\"arguments\":{args_str}}}}}]}}}}]}}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
         data: [DONE]\n\n"
    )
}

pub fn sse_reply(text: &str) -> String {
    let escaped = serde_json::to_string(text).unwrap();
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":{escaped}}}}}]}}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: [DONE]\n\n"
    )
}

pub fn sse_reply_with_usage(text: &str, prompt_tokens: u64, completion_tokens: u64) -> String {
    let escaped = serde_json::to_string(text).unwrap();
    let total_tokens = prompt_tokens + completion_tokens;
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":{escaped}}}}}]}}\n\n\
         data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":{prompt_tokens},\"completion_tokens\":{completion_tokens},\"total_tokens\":{total_tokens}}}}}\n\n\
         data: [DONE]\n\n"
    )
}

pub struct PtySession {
    _master: Box<dyn portable_pty::MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    output: Arc<Mutex<String>>,
    grid: Arc<Mutex<ScreenGrid>>,
}

struct ScreenGrid {
    rows: usize,
    cols: usize,
    cells: Vec<Vec<char>>,
    row: usize,
    col: usize,
    state: VtState,
}

enum VtState {
    Ground,
    Esc,
    Csi(Vec<u8>),
    Osc,
    OscEsc,
    Utf8(Vec<u8>),
}

impl ScreenGrid {
    fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            cells: vec![vec![' '; cols]; rows],
            row: 0,
            col: 0,
            state: VtState::Ground,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.step(b);
        }
    }

    fn put_char(&mut self, ch: char) {
        if self.row < self.rows && self.col < self.cols {
            self.cells[self.row][self.col] = ch;
            if self.col + 1 < self.cols {
                self.col += 1;
            }
        }
    }

    fn step(&mut self, b: u8) {
        let state = std::mem::replace(&mut self.state, VtState::Ground);
        match state {
            VtState::Ground => match b {
                0x1b => self.state = VtState::Esc,
                b'\r' => self.col = 0,
                b'\n' => self.row = (self.row + 1).min(self.rows - 1),
                0x20..=0x7e => self.put_char(b as char),
                0x80..=0xff => self.state = VtState::Utf8(vec![b]),
                _ => {}
            },
            VtState::Utf8(mut buf) => {
                buf.push(b);
                if let Ok(s) = std::str::from_utf8(&buf) {
                    for ch in s.chars() {
                        self.put_char(ch);
                    }
                } else if buf.len() < 4 && (b & 0xc0) == 0x80 {
                    self.state = VtState::Utf8(buf);
                } else {
                    self.step(b);
                }
            }
            VtState::Esc => match b {
                b'[' => self.state = VtState::Csi(Vec::new()),
                b']' => self.state = VtState::Osc,
                _ => {}
            },
            VtState::Osc => match b {
                0x07 => {}
                0x1b => self.state = VtState::OscEsc,
                _ => self.state = VtState::Osc,
            },
            VtState::OscEsc => {
                if b != b'\\' {
                    self.state = VtState::Osc;
                }
            }
            VtState::Csi(mut buf) => {
                if (0x40..=0x7e).contains(&b) {
                    self.apply_csi(&buf, b);
                } else if buf.len() < 64 {
                    buf.push(b);
                    self.state = VtState::Csi(buf);
                }
            }
        }
    }

    fn apply_csi(&mut self, params: &[u8], cmd: u8) {
        if matches!(params.first(), Some(b'?' | b'>' | b'<' | b'=')) {
            return;
        }
        let nums: Vec<usize> = std::str::from_utf8(params)
            .unwrap_or_default()
            .split(';')
            .map(|p| p.parse::<usize>().unwrap_or(0))
            .collect();
        let p0 = nums.first().copied().unwrap_or(0);
        let p1 = nums.get(1).copied().unwrap_or(0);
        match cmd {
            b'H' | b'f' => {
                self.row = p0.saturating_sub(1).min(self.rows - 1);
                self.col = p1.saturating_sub(1).min(self.cols - 1);
            }
            b'A' => self.row = self.row.saturating_sub(p0.max(1)),
            b'B' => self.row = (self.row + p0.max(1)).min(self.rows - 1),
            b'C' => self.col = (self.col + p0.max(1)).min(self.cols - 1),
            b'D' => self.col = self.col.saturating_sub(p0.max(1)),
            b'G' => self.col = p0.saturating_sub(1).min(self.cols - 1),
            b'X' => {
                let end = self.col.saturating_add(p0.max(1)).min(self.cols);
                self.cells[self.row][self.col..end].fill(' ');
            }
            b'J' => match p0 {
                2 | 3 => {
                    for line in &mut self.cells {
                        line.fill(' ');
                    }
                }
                0 => {
                    for c in self.col..self.cols {
                        self.cells[self.row][c] = ' ';
                    }
                    for r in (self.row + 1)..self.rows {
                        self.cells[r].fill(' ');
                    }
                }
                _ => {}
            },
            b'K' => match p0 {
                2 => self.cells[self.row].fill(' '),
                0 => {
                    for c in self.col..self.cols {
                        self.cells[self.row][c] = ' ';
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn text(&self) -> String {
        self.cells
            .iter()
            .map(|row| row.iter().collect::<String>().trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl PtySession {
    pub fn spawn(
        cwd: &Path,
        home: &Path,
        models_dev_url: &str,
        socks_url: Option<&str>,
        deepseek_key: Option<&str>,
    ) -> Self {
        Self::spawn_with_args(cwd, home, models_dev_url, socks_url, deepseek_key, &[])
    }

    pub fn spawn_with_args(
        cwd: &Path,
        home: &Path,
        models_dev_url: &str,
        socks_url: Option<&str>,
        deepseek_key: Option<&str>,
        args: &[&str],
    ) -> Self {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_jarvix"));
        cmd.args(args);
        cmd.cwd(cwd);
        cmd.env("JARVIX_HOME", home);
        cmd.env("AGENTS_HOME", home.join("agents"));
        cmd.env("JARVIX_MODELS_DEV_URL", models_dev_url);
        for key in [
            "DEEPSEEK_API_KEY",
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "OPENROUTER_API_KEY",
            "HTTP_PROXY",
            "HTTPS_PROXY",
        ] {
            cmd.env_remove(key);
        }
        if let Some(key) = deepseek_key {
            cmd.env("DEEPSEEK_API_KEY", key);
        }
        if let Some(proxy) = socks_url {
            cmd.env_remove("NO_PROXY");
            cmd.env("ALL_PROXY", proxy);
        } else {
            cmd.env_remove("ALL_PROXY");
            cmd.env("NO_PROXY", "127.0.0.1,localhost");
        }
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = Arc::new(Mutex::new(pair.master.take_writer().unwrap()));
        let writer_clone = Arc::clone(&writer);
        let output = Arc::new(Mutex::new(String::new()));
        let output_clone = Arc::clone(&output);
        let grid = Arc::new(Mutex::new(ScreenGrid::new(24, 100)));
        let grid_clone = Arc::clone(&grid);
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut tail = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        let mut combined = Vec::with_capacity(tail.len() + chunk.len());
                        combined.extend_from_slice(&tail);
                        combined.extend_from_slice(chunk);
                        let mut replies = 0usize;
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
                            && let Ok(mut guard) = writer_clone.lock()
                        {
                            for _ in 0..replies {
                                let _ = guard.write_all(b"\x1b[1;1R");
                            }
                            let _ = guard.flush();
                        }
                        tail.clear();
                        let rem = &combined[consumed..];
                        let keep = rem.len().min(4);
                        tail.extend_from_slice(&rem[rem.len() - keep..]);

                        let clean = strip_ansi_escapes::strip(chunk);
                        let text = String::from_utf8_lossy(&clean);
                        output_clone.lock().unwrap().push_str(&text);
                        grid_clone.lock().unwrap().feed(chunk);
                    }
                }
            }
        });
        Self {
            _master: pair.master,
            child,
            writer,
            output,
            grid,
        }
    }

    pub fn send(&mut self, bytes: &[u8]) {
        let mut guard = self.writer.lock().unwrap();
        guard.write_all(bytes).unwrap();
        guard.flush().unwrap();
    }

    pub fn screen(&self) -> String {
        self.output.lock().unwrap().clone()
    }

    pub fn viewport(&self) -> String {
        self.grid.lock().unwrap().text()
    }

    pub fn exit(&mut self) {
        for _ in 0..3 {
            if let Ok(mut guard) = self.writer.lock() {
                let _ = guard.write_all(b"\x03");
                let _ = guard.flush();
            }
            thread::sleep(Duration::from_millis(120));
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn wait_until(timeout: Duration, predicate: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        thread::sleep(Duration::from_millis(30));
    }
    predicate()
}

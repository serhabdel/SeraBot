//! The child process and its JSON-RPC lines.
//!
//! DeskDive v0.4.2 `src/mcp.rs`: one JSON object per line on stdin and stdout,
//! numeric ids, answers in order. A `session_stop` call is acted on at once
//! even while another call runs, but its answer still waits for that call. So
//! writes never wait for answers here, and answers are matched by id.
//!
//! Everything read from the child is untrusted: lines are capped, a line that
//! is not JSON is dropped, and too many of them end the connection.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Longest line accepted from the child.
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Lines that are not JSON-RPC before the connection is given up.
const MAX_BAD_LINES: u32 = 8;
const START_TIMEOUT: Duration = Duration::from_secs(15);
/// How long `session_stop` may take before stdin is closed anyway.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the process may take to exit after stdin is closed.
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);

/// The only variables the child gets, by the names Windows uses. No keys,
/// tokens, proxy settings or `PATH`.
pub const CHILD_ENV: [&str; 7] = [
    "SystemRoot",
    "windir",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "LOCALAPPDATA",
    "APPDATA",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpError {
    /// The child ended or closed its output.
    Closed,
    Timeout,
    /// A line was longer than [`MAX_LINE_BYTES`].
    TooLarge,
    /// The child wrote things that are not JSON-RPC.
    Protocol,
    /// The child answered with an error. `state` is DeskDive's session state,
    /// when it is the reason.
    Rpc {
        code: i64,
        message: String,
        state: Option<String>,
    },
}

/// The process behind a client. A trait so tests can use pipes alone.
pub trait ChildProcess: Send {
    fn exited(&mut self) -> bool;
    /// End the process and everything it started.
    fn kill_tree(&mut self);
}

type Answer = Result<Value, McpError>;

#[derive(Default)]
struct Pending {
    waiting: HashMap<u64, Sender<Answer>>,
    closed: Option<McpError>,
}

struct Inner {
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    pending: Mutex<Pending>,
    process: Mutex<Option<Box<dyn ChildProcess>>>,
    next_id: AtomicU64,
}

/// A connection to one child. Clones share it.
#[derive(Clone)]
pub struct McpClient {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Lock without waiting longer than `wait`: a write to a child that stopped
/// reading can hold the writer for ever.
fn lock_within<T>(mutex: &Mutex<T>, wait: Duration) -> Option<MutexGuard<'_, T>> {
    let end = Instant::now() + wait;
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(error)) => return Some(error.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() >= end => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Read one line of at most [`MAX_LINE_BYTES`]. `Ok(false)` is end of file.
fn read_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> Result<bool, McpError> {
    line.clear();
    let read = reader
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_until(b'\n', line)
        .map_err(|_| McpError::Closed)?;
    if line.len() > MAX_LINE_BYTES && line.last() != Some(&b'\n') {
        return Err(McpError::TooLarge);
    }
    Ok(read > 0)
}

/// One answer as `(id, result)`. `None` for anything else.
fn parse_answer(line: &[u8]) -> Option<(u64, Answer)> {
    let mut value: Value = serde_json::from_slice(line).ok()?;
    if value["jsonrpc"] != "2.0" {
        return None;
    }
    let id = value["id"].as_u64()?;
    if let Some(error) = value.get("error").filter(|error| error.is_object()) {
        return Some((
            id,
            Err(McpError::Rpc {
                code: error["code"].as_i64().unwrap_or_default(),
                message: error["message"].as_str().unwrap_or_default().to_owned(),
                state: error["data"]["state"].as_str().map(str::to_owned),
            }),
        ));
    }
    let result = value.get_mut("result")?.take();
    Some((id, Ok(result)))
}

impl Inner {
    fn close(&self, reason: McpError) {
        let mut pending = lock(&self.pending);
        pending.closed.get_or_insert_with(|| reason.clone());
        for (_, sender) in pending.waiting.drain() {
            let _ = sender.send(Err(reason.clone()));
        }
    }

    fn read_loop(&self, output: impl Read) {
        let mut reader = BufReader::new(output);
        let mut line = Vec::new();
        let mut bad = 0;
        let reason = loop {
            match read_line(&mut reader, &mut line) {
                Ok(true) => {}
                Ok(false) => break McpError::Closed,
                Err(error) => break error,
            }
            match parse_answer(&line) {
                // An answer nobody waits for any more is dropped.
                Some((id, answer)) => {
                    if let Some(sender) = lock(&self.pending).waiting.remove(&id) {
                        let _ = sender.send(answer);
                    }
                }
                None => {
                    bad += 1;
                    if bad > MAX_BAD_LINES {
                        break McpError::Protocol;
                    }
                }
            }
        };
        self.close(reason);
    }
}

impl McpClient {
    /// Talk to a child over its output and input streams.
    pub fn connect(
        output: impl Read + Send + 'static,
        input: impl Write + Send + 'static,
        process: Option<Box<dyn ChildProcess>>,
    ) -> std::io::Result<Self> {
        let inner = Arc::new(Inner {
            writer: Mutex::new(Some(Box::new(input))),
            pending: Mutex::new(Pending::default()),
            process: Mutex::new(process),
            next_id: AtomicU64::new(1),
        });
        let reader = Arc::clone(&inner);
        std::thread::Builder::new()
            .name("serabot-deskdive-reader".into())
            .spawn(move || reader.read_loop(output))?;
        Ok(Self { inner })
    }

    fn write(&self, message: &Value, wait: Duration) -> Result<(), McpError> {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        let mut writer = lock_within(&self.inner.writer, wait).ok_or(McpError::Timeout)?;
        let stream = writer.as_mut().ok_or(McpError::Closed)?;
        stream
            .write_all(&line)
            .and_then(|()| stream.flush())
            .map_err(|_| McpError::Closed)
    }

    /// One request and its answer.
    pub fn request(&self, method: &str, params: Value, timeout: Duration) -> Answer {
        let end = Instant::now() + timeout;
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = channel();
        {
            let mut pending = lock(&self.inner.pending);
            if let Some(reason) = &pending.closed {
                return Err(reason.clone());
            }
            pending.waiting.insert(id, sender);
        }
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let answer = self.write(&message, timeout).and_then(|()| {
            match receiver.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(answer) => answer,
                Err(RecvTimeoutError::Timeout) => Err(McpError::Timeout),
                Err(RecvTimeoutError::Disconnected) => Err(McpError::Closed),
            }
        });
        lock(&self.inner.pending).waiting.remove(&id);
        answer
    }

    /// Call one DeskDive tool.
    pub fn tool(&self, name: &str, arguments: Value, timeout: Duration) -> Answer {
        self.request(
            "tools/call",
            json!({"name": name, "arguments": arguments}),
            timeout,
        )
    }

    /// The MCP handshake. Refuses anything that does not say it is DeskDive.
    pub fn initialize(&self) -> Result<(), McpError> {
        let result = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "serabot-desktop", "version": env!("CARGO_PKG_VERSION")},
            }),
            START_TIMEOUT,
        )?;
        if result["serverInfo"]["name"] != "deskdive" {
            return Err(McpError::Protocol);
        }
        self.write(
            &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            START_TIMEOUT,
        )
    }

    /// Why the connection ended, once it has.
    pub fn closed(&self) -> Option<McpError> {
        lock(&self.inner.pending).closed.clone()
    }

    /// Stop: callers still waiting get an answer at once, then `session_stop`,
    /// close stdin, wait two seconds, end the process tree. Blocks for about
    /// three seconds at most, so call it off the UI thread.
    pub fn shutdown(&self) {
        for (_, sender) in lock(&self.inner.pending).waiting.drain() {
            let _ = sender.send(Err(McpError::Closed));
        }
        // A write can block when the child stopped reading, so it gets its own
        // thread and a limit.
        let client = self.clone();
        let (done, finished) = channel();
        let asked = std::thread::Builder::new()
            .name("serabot-deskdive-stop".into())
            .spawn(move || {
                let _ = client.tool("session_stop", json!({}), STOP_TIMEOUT);
                let _ = done.send(());
            });
        if asked.is_ok() {
            let _ = finished.recv_timeout(STOP_TIMEOUT);
        }
        let stdin_closed = match lock_within(&self.inner.writer, Duration::from_millis(100)) {
            Some(mut writer) => {
                writer.take();
                true
            }
            None => false,
        };
        let Some(mut process) = lock(&self.inner.process).take() else {
            return;
        };
        let end = Instant::now() + EXIT_TIMEOUT;
        while stdin_closed && Instant::now() < end {
            if process.exited() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if !process.exited() {
            process.kill_tree();
        }
    }
}

/// The child's environment, read through `lookup`.
pub fn child_env(
    lookup: impl Fn(&str) -> Option<OsString>,
) -> impl Iterator<Item = (&'static str, OsString)> {
    CHILD_ENV
        .into_iter()
        .filter_map(move |name| lookup(name).map(|value| (name, value)))
}

/// The one command that is ever run. No shell and no caller-chosen arguments.
fn command(exe: &Path, config: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .arg("--config")
        .arg(config)
        .arg("mcp")
        .env_clear()
        .envs(child_env(|name| std::env::var_os(name)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    hide_console(&mut command);
    command
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

struct Process(Child);

impl ChildProcess for Process {
    fn exited(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(Some(_)))
    }

    fn kill_tree(&mut self) {
        // The handle is still open, so the id cannot belong to another process.
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            let mut taskkill = Command::new(Path::new(&root).join("System32").join("taskkill.exe"));
            taskkill
                .args(["/PID", &self.0.id().to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            hide_console(&mut taskkill);
            let _ = taskkill.status();
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The last thing DeskDive wrote about why it ended: `DeskDive: <reason>`.
fn failure_line(stderr: &str) -> Option<String> {
    let line = stderr
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("DeskDive: "))?;
    let clean: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
    (!clean.trim().is_empty()).then_some(clean)
}

/// Start DeskDive and finish the handshake. The error is ready to show.
pub fn launch(exe: &Path, config: &Path) -> Result<McpClient, String> {
    let mut child = command(exe, config).spawn().map_err(|error| {
        // Name the failure class so the owner can act on it: a missing file
        // means a broken install, a permission error usually means Windows
        // Security blocked the unsigned binary, anything else is transient.
        let reason = match error.kind() {
            std::io::ErrorKind::NotFound => "the program file is missing",
            std::io::ErrorKind::PermissionDenied => {
                "Windows did not allow it to run; check Windows Security > Protection history and allow the file if Defender flagged it"
            }
            _ => "Windows reported an error",
        };
        format!(
            "DeskDive could not be started: {reason}. Remove it, install it again, then press Start."
        )
    })?;
    let (input, output, errors) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let mut process = Process(child);
    let (Some(input), Some(output), Some(mut errors)) = (input, output, errors) else {
        process.kill_tree();
        return Err("DeskDive could not be started. Try again.".into());
    };
    // Keep reading its log so the pipe never fills, but hold only the start.
    let log = Arc::new(Mutex::new(Vec::new()));
    let log_writer = Arc::clone(&log);
    let log_thread = std::thread::Builder::new()
        .name("serabot-deskdive-log".into())
        .spawn(move || {
            let mut buffer = [0u8; 1024];
            while let Ok(read) = errors.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                let mut log = lock(&log_writer);
                if log.len() < 8 * 1024 {
                    log.extend_from_slice(&buffer[..read]);
                }
            }
        });
    let client = McpClient::connect(output, input, Some(Box::new(process)))
        .map_err(|_| "DeskDive could not be started. Try again.".to_owned())?;
    if let Err(error) = client.initialize() {
        client.shutdown();
        // The reason is the last thing written: give the reader a moment.
        for _ in 0..20 {
            if log_thread
                .as_ref()
                .is_ok_and(|thread| !thread.is_finished())
            {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        let text = String::from_utf8_lossy(&lock(&log)).into_owned();
        return Err(start_error(&error, &text));
    }
    Ok(client)
}

fn start_error(error: &McpError, log: &str) -> String {
    match (error, failure_line(log)) {
        (_, Some(line)) if line.starts_with("Another acting DeskDive") => {
            "DeskDive is already controlling this PC for another program. Close it, then press Start again.".into()
        }
        (_, Some(line)) => format!("DeskDive could not start. It said: {line}"),
        (McpError::Timeout, None) => {
            "DeskDive took too long to start. Press Start to try again.".into()
        }
        _ => "DeskDive closed before it was ready. Press Start to try again.".into(),
    }
}

/// True when a DeskDive daemon of this Windows session owns its IPC pipe.
///
/// `deskdive mcp` hands everything to a running daemon and ignores the
/// settings file SeraBot wrote, so view only and "no model" would not hold.
/// An error means the check itself failed.
pub fn daemon_running() -> std::io::Result<bool> {
    #[cfg(windows)]
    {
        Ok(std::fs::read_dir(r"\\.\pipe\")?
            .flatten()
            .any(|entry| is_daemon_pipe(&entry.file_name().to_string_lossy())))
    }
    #[cfg(not(windows))]
    {
        Ok(false)
    }
}

/// DeskDive v0.4.2 `default_ipc_endpoint`: `\\.\pipe\deskdive-ipc-<user SID>`.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_daemon_pipe(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("deskdive-ipc-")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::{PipeReader, PipeWriter, pipe};
    use std::sync::atomic::AtomicBool;

    /// What the synthetic child does with one tool call.
    pub(crate) enum Reply {
        /// A `result` object.
        Result(Value),
        /// An `error` object.
        Error(Value),
        /// Bytes written as they are.
        Raw(Vec<u8>),
        /// Never answered.
        Silent,
        /// Answered only after a `session_stop` arrives, as v0.4.2 does when an
        /// action is cut short.
        UntilStop(Value),
        /// The child ends.
        Exit,
    }

    /// `tool_result` of v0.4.2.
    pub(crate) fn tool_result(data: Value, failed: bool) -> Value {
        json!({
            "content": [{"type": "text", "text": data.to_string()}],
            "structuredContent": data,
            "isError": failed,
        })
    }

    pub(crate) fn status(state: &str) -> Value {
        tool_result(
            json!({
                "state": state, "session_id": "s", "generation_id": 1,
                "scene_revision": 0, "observation_id": null, "next_seq": 1,
                "review_id": null, "execution_epoch": 0
            }),
            false,
        )
    }

    fn answer(out: &mut PipeWriter, id: &Value, reply: Result<Value, Value>) {
        let line = match reply {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
        };
        let _ = out.write_all(format!("{line}\n").as_bytes());
    }

    pub(crate) struct FakeProcess {
        pub done: Arc<AtomicBool>,
        pub killed: Arc<AtomicBool>,
    }

    impl ChildProcess for FakeProcess {
        fn exited(&mut self) -> bool {
            self.done.load(Ordering::SeqCst)
        }
        fn kill_tree(&mut self) {
            self.killed.store(true, Ordering::SeqCst);
        }
    }

    /// A child that speaks the v0.4.2 protocol over pipes in this process.
    pub(crate) struct FakeChild {
        pub client: McpClient,
        /// Every tool call seen, in order.
        pub calls: Arc<Mutex<Vec<(String, Value)>>>,
        pub killed: Arc<AtomicBool>,
        pub done: Arc<AtomicBool>,
    }

    impl FakeChild {
        pub fn called(&self, name: &str) -> Vec<Value> {
            lock(&self.calls)
                .iter()
                .filter(|(tool, _)| tool == name)
                .map(|(_, args)| args.clone())
                .collect()
        }
    }

    pub(crate) fn fake_child(
        mut script: impl FnMut(&str, &Value) -> Reply + Send + 'static,
    ) -> FakeChild {
        let (child_in, to_child): (PipeReader, PipeWriter) = pipe().unwrap();
        let (from_child, mut child_out) = pipe().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let killed = Arc::new(AtomicBool::new(false));
        let (seen, finished) = (Arc::clone(&calls), Arc::clone(&done));
        std::thread::spawn(move || {
            let mut held: Option<(Value, Value)> = None;
            for line in BufReader::new(child_in).lines() {
                let Ok(line) = line else { break };
                let request: Value = serde_json::from_str(&line).expect("one JSON object a line");
                assert_eq!(request["jsonrpc"], "2.0");
                let id = request["id"].clone();
                if id.is_null() {
                    continue; // A notification.
                }
                if request["method"] == "initialize" {
                    answer(
                        &mut child_out,
                        &id,
                        Ok(json!({
                            "protocolVersion": request["params"]["protocolVersion"],
                            "capabilities": {"tools": {"listChanged": false}},
                            "serverInfo": {"name": "deskdive", "version": "0.4.2"},
                        })),
                    );
                    continue;
                }
                assert_eq!(request["method"], "tools/call");
                let name = request["params"]["name"].as_str().unwrap().to_owned();
                let args = request["params"]["arguments"].clone();
                lock(&seen).push((name.clone(), args.clone()));
                if name == "session_stop" {
                    if let Some((id, result)) = held.take() {
                        answer(&mut child_out, &id, Ok(result));
                    }
                    answer(&mut child_out, &id, Ok(status("terminated")));
                    continue;
                }
                match script(&name, &args) {
                    Reply::Result(result) => answer(&mut child_out, &id, Ok(result)),
                    Reply::Error(error) => answer(&mut child_out, &id, Err(error)),
                    Reply::Raw(bytes) => {
                        let _ = child_out.write_all(&bytes);
                    }
                    Reply::Silent => {}
                    Reply::UntilStop(result) => held = Some((id, result)),
                    Reply::Exit => break,
                }
            }
            finished.store(true, Ordering::SeqCst);
        });
        let process = FakeProcess {
            done: Arc::clone(&done),
            killed: Arc::clone(&killed),
        };
        let client = McpClient::connect(from_child, to_child, Some(Box::new(process))).unwrap();
        FakeChild {
            client,
            calls,
            killed,
            done,
        }
    }

    const SOON: Duration = Duration::from_secs(5);

    #[test]
    fn handshake_then_calls_are_matched_by_id() {
        let child = fake_child(|_, args| Reply::Result(json!({"echo": args})));
        child.client.initialize().unwrap();
        let threads: Vec<_> = (0..8)
            .map(|n| {
                let client = child.client.clone();
                std::thread::spawn(move || {
                    let result = client.tool("t", json!({"n": n}), SOON).unwrap();
                    assert_eq!(result["echo"]["n"], n);
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }

    #[test]
    fn something_that_is_not_deskdive_is_refused() {
        let (child_in, to_child) = pipe().unwrap();
        let (from_child, mut out) = pipe().unwrap();
        std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(child_in).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            answer(
                &mut out,
                &request["id"],
                Ok(json!({"serverInfo": {"name": "other"}})),
            );
        });
        let client = McpClient::connect(from_child, to_child, None).unwrap();
        assert_eq!(client.initialize(), Err(McpError::Protocol));
    }

    #[test]
    fn an_unanswered_call_times_out_and_its_late_answer_is_dropped() {
        let mut first = true;
        let child = fake_child(move |_, _| {
            if std::mem::take(&mut first) {
                Reply::Silent
            } else {
                // A late answer to call 1, then the answer to this call (2).
                Reply::Raw(
                    b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\"late\"}\n{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":\"right\"}\n"
                        .to_vec(),
                )
            }
        });
        let wait = Duration::from_millis(50);
        assert_eq!(
            child.client.tool("a", json!({}), wait),
            Err(McpError::Timeout)
        );
        assert_eq!(child.client.tool("b", json!({}), SOON).unwrap(), "right");
        assert_eq!(child.client.closed(), None);
    }

    #[test]
    fn a_line_over_the_limit_ends_the_connection() {
        let child = fake_child(|_, _| Reply::Raw(vec![b'a'; MAX_LINE_BYTES + 10]));
        assert_eq!(
            child.client.tool("a", json!({}), SOON),
            Err(McpError::TooLarge)
        );
        assert_eq!(child.client.closed(), Some(McpError::TooLarge));
        // Later calls fail at once.
        assert_eq!(
            child.client.tool("b", json!({}), SOON),
            Err(McpError::TooLarge)
        );
    }

    #[test]
    fn the_limit_is_per_line_and_includes_a_full_one() {
        let mut full = vec![b'a'; MAX_LINE_BYTES];
        full.extend_from_slice(b"\nnext\n");
        let mut reader = BufReader::new(full.as_slice());
        let mut line = Vec::new();
        assert_eq!(read_line(&mut reader, &mut line), Ok(true));
        assert_eq!(line.len(), MAX_LINE_BYTES + 1);
        assert_eq!(read_line(&mut reader, &mut line), Ok(true));
        assert_eq!(line, b"next\n");
        assert_eq!(read_line(&mut reader, &mut line), Ok(false));
    }

    #[test]
    fn a_garbage_line_is_skipped_but_a_stream_of_them_is_not() {
        let child = fake_child(|name, _| {
            match name {
            "one" => Reply::Raw(
                b"not json\n{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{}}\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":7}\n"
                    .to_vec(),
            ),
            _ => Reply::Raw(b"noise\n".repeat(20)),
        }
        });
        assert_eq!(child.client.tool("one", json!({}), SOON).unwrap(), 7);
        assert_eq!(
            child.client.tool("many", json!({}), SOON),
            Err(McpError::Protocol)
        );
    }

    #[test]
    fn a_child_that_ends_fails_the_call_in_flight() {
        let child = fake_child(|_, _| Reply::Exit);
        assert_eq!(
            child.client.tool("a", json!({}), SOON),
            Err(McpError::Closed)
        );
        assert_eq!(child.client.closed(), Some(McpError::Closed));
    }

    #[test]
    fn rpc_errors_carry_the_session_state() {
        let child = fake_child(|_, _| {
            Reply::Error(json!({
                "code": -32001, "message": "Action rejected: session is currently paused.",
                "data": {"state": "paused"}
            }))
        });
        let error = child.client.tool("a", json!({}), SOON).unwrap_err();
        assert!(
            matches!(error, McpError::Rpc { code: -32001, state: Some(state), .. } if state == "paused")
        );
    }

    #[test]
    fn shutdown_reaches_the_child_while_a_call_runs() {
        let child = fake_child(|_, _| Reply::UntilStop(json!("cut short")));
        let client = child.client.clone();
        let running = std::thread::spawn(move || client.tool("slow", json!({}), SOON));
        while child.called("slow").is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        child.client.shutdown();
        assert_eq!(running.join().unwrap(), Err(McpError::Closed));
        assert_eq!(child.called("session_stop").len(), 1);
        assert!(child.done.load(Ordering::SeqCst), "stdin was closed");
        assert!(!child.killed.load(Ordering::SeqCst), "it ended by itself");
    }

    #[test]
    fn a_child_that_ignores_stop_is_ended() {
        // Nothing reads the child's input and nothing is ever answered.
        let (_child_in, to_child) = pipe().unwrap();
        let (from_child, _out) = pipe().unwrap();
        let killed = Arc::new(AtomicBool::new(false));
        let process = FakeProcess {
            done: Arc::default(),
            killed: Arc::clone(&killed),
        };
        let client = McpClient::connect(from_child, to_child, Some(Box::new(process))).unwrap();
        let started = Instant::now();
        client.shutdown();
        assert!(killed.load(Ordering::SeqCst));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_environment_is_an_allowlist() {
        let env: Vec<_> = child_env(|name| Some(OsString::from(name))).collect();
        assert_eq!(env.len(), CHILD_ENV.len());
        // A variable that is not set is left out, not passed empty.
        assert_eq!(child_env(|_| None).count(), 0);
        for name in CHILD_ENV {
            let name = name.to_ascii_uppercase();
            for part in ["KEY", "TOKEN", "SECRET", "PROXY"] {
                assert!(!name.contains(part), "{name}");
            }
        }
        assert!(!CHILD_ENV.contains(&"PATH"));
    }

    /// The real spawn path with a stand-in program that records what it got.
    #[cfg(unix)]
    #[test]
    fn the_child_gets_the_fixed_arguments_and_a_cleared_environment() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("serabot-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("deskdive.exe");
        std::fs::write(
            &exe,
            "#!/bin/sh\n/usr/bin/env > env.txt\necho \"$@\" > args.txt\necho 'DeskDive: synthetic reason' >&2\n",
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = dir.join("deskdive.toml");
        // Another test's fork can hold the script open for a moment.
        let error = (0..50)
            .find_map(|_| match launch(&exe, &config) {
                Err(error) if error.contains("could not be started") => {
                    std::thread::sleep(Duration::from_millis(20));
                    None
                }
                Err(error) => Some(error),
                Ok(_) => panic!("the stand-in never answers"),
            })
            .expect("the stand-in ran");
        assert_eq!(error, "DeskDive could not start. It said: synthetic reason");
        let args = std::fs::read_to_string(dir.join("args.txt")).unwrap();
        assert_eq!(args.trim(), format!("--config {} mcp", config.display()));
        let env = std::fs::read_to_string(dir.join("env.txt")).unwrap();
        for line in env.lines() {
            let name = line.split('=').next().unwrap();
            // `sh` sets these itself.
            assert!(
                CHILD_ENV.contains(&name) || ["PWD", "SHLVL", "_", "OLDPWD"].contains(&name),
                "{name}"
            );
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn start_failures_say_what_to_do() {
        let busy = start_error(
            &McpError::Closed,
            "warn\nDeskDive: Another acting DeskDive process already holds C:\\x\n",
        );
        assert!(busy.contains("Close it, then press Start again"));
        assert!(!busy.contains("C:\\x"));
        assert!(start_error(&McpError::Timeout, "").contains("too long"));
        assert!(start_error(&McpError::Closed, "noise").contains("Press Start"));
    }

    #[test]
    fn daemon_pipes_are_recognised() {
        assert!(is_daemon_pipe("deskdive-ipc-S-1-5-21-1"));
        assert!(!is_daemon_pipe("chrome.123"));
    }
}

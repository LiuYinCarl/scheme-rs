//! Shared process/DAP test harness for the debugger end-to-end suite.
//!
//! Every blocking operation goes through a bounded timeout and every spawned
//! process has a `Drop` guard, so a regression fails fast with captured stderr
//! instead of hanging CI.
//!
//! This module is compiled into each integration-test crate, so helpers used
//! by only some suites carry targeted `dead_code` allowances instead of a
//! module-wide allow.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use scheme_rs::dap::{read_message, write_message};
use serde_json::{json, Value as Json};

pub const WAIT_TIMEOUT: Duration = Duration::from_secs(8);
static NEXT_TMP: AtomicUsize = AtomicUsize::new(0);

/// Killed instrumented child binaries leave corrupt `.profraw` files that
/// break `cargo llvm-cov` merging. When running under coverage, discard child
/// profiles; the test binary itself still records library coverage.
#[allow(dead_code)]
pub fn disable_child_coverage(cmd: &mut Command) {
    if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
        cmd.env("LLVM_PROFILE_FILE", "/dev/null");
    }
}

pub fn temp_program(name: &str, src: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
    std::fs::create_dir_all(&dir).unwrap();
    let id = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("e2e_{}_{}_{}.scm", name, std::process::id(), id));
    std::fs::write(&path, src).unwrap();
    std::fs::canonicalize(&path)
        .unwrap()
        .to_string_lossy()
        .to_string()
}

#[allow(dead_code)]
pub struct ChildGuard {
    pub child: Child,
}

#[allow(dead_code)]
impl ChildGuard {
    pub fn new(child: Child) -> Self {
        ChildGuard { child }
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[allow(dead_code)]
pub fn wait_for_socket(pid: u32, timeout: Duration) -> Option<PathBuf> {
    let name = format!("scheme-rs-attach-{}.sock", pid);
    let start = Instant::now();
    while start.elapsed() < timeout {
        let mut candidates = Vec::new();
        candidates.push(scheme_rs::attach::socket_path(pid));
        if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR") {
            candidates.push(PathBuf::from(xdg).join(&name));
        }
        let temp = std::env::temp_dir();
        candidates.push(temp.join(&name));
        if let Ok(entries) = std::fs::read_dir(&temp) {
            for entry in entries.flatten() {
                let entry_name = entry.file_name();
                if entry_name.to_string_lossy().starts_with("scheme-rs-") {
                    candidates.push(entry.path().join(&name));
                }
            }
        }
        for path in candidates {
            if path.exists() {
                return Some(path);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

#[allow(dead_code)]
pub fn spawn_scheme_rs_target(
    path: &str,
    env: &[(&str, Option<&str>)],
    timeout: Duration,
) -> (ChildGuard, PathBuf) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_scheme-rs"));
    cmd.arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (key, value) in env {
        match value {
            Some(v) => cmd.env(key, v),
            None => cmd.env_remove(key),
        };
    }
    disable_child_coverage(&mut cmd);
    let guard = ChildGuard::new(cmd.spawn().expect("spawn scheme-rs target"));
    let pid = guard.id();
    let sock = wait_for_socket(pid, timeout).unwrap_or_else(|| {
        panic!("attach socket missing for pid {} after {:?}", pid, timeout);
    });
    (guard, sock)
}

#[allow(dead_code)]
pub fn spawn_listen_server(program: Option<&str>) -> (ChildGuard, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"));
    cmd.args(["--listen", "127.0.0.1:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(program) = program {
        cmd.arg(program);
    }
    let mut guard = ChildGuard::new(cmd.spawn().expect("spawn --listen server"));
    let stdout = guard.child.stdout.take().expect("server stdout");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let line = match rx.recv_timeout(WAIT_TIMEOUT) {
        Ok(Ok(line)) if line.contains("listening on") => line,
        other => panic!("server did not print listening address: {:?}", other),
    };
    let addr = line
        .split_whitespace()
        .last()
        .expect("listening address")
        .to_string();
    (guard, addr)
}

#[allow(dead_code)]
pub struct CliRun {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CliRun {
    #[allow(dead_code)]
    pub fn assert_success(&self, context: &str) {
        assert!(
            !self.timed_out,
            "{} timed out\nstdout:\n{}\nstderr:\n{}",
            context, self.stdout, self.stderr
        );
        assert_eq!(
            self.code,
            Some(0),
            "{} exit code\nstdout:\n{}\nstderr:\n{}",
            context,
            self.stdout,
            self.stderr
        );
    }
}

#[allow(dead_code)]
pub fn run_command_with_input(mut cmd: Command, input: &str, timeout: Duration) -> CliRun {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn subprocess");
    let mut stdin = child.stdin.take().expect("stdin");
    let input = input.as_bytes().to_vec();
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&input);
        let _ = stdin.flush();
    });
    let stdout = child.stdout.take().expect("stdout");
    let stderr = child.stderr.take().expect("stderr");
    let stdout_reader = thread::spawn(move || {
        let mut reader = stdout;
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    });
    let stderr_reader = thread::spawn(move || {
        let mut reader = stderr;
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    });
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            break child.wait().ok();
        }
        thread::sleep(Duration::from_millis(10));
    };
    let _ = writer.join();
    let stdout = String::from_utf8_lossy(&stdout_reader.join().unwrap()).to_string();
    let stderr = String::from_utf8_lossy(&stderr_reader.join().unwrap()).to_string();
    CliRun {
        code: status.and_then(|s| s.code()),
        stdout,
        stderr,
        timed_out,
    }
}

#[allow(dead_code)]
pub fn run_cli_debugger(path: &str, input: &str) -> CliRun {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"));
    cmd.arg(path);
    run_command_with_input(cmd, input, WAIT_TIMEOUT)
}

enum ReaderEvent {
    Msg(Json),
    Err(String),
}

#[allow(dead_code)]
pub struct DapClient {
    label: String,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Receiver<ReaderEvent>,
    pub pending: VecDeque<Json>,
    seq: i64,
    timeout: Duration,
    stderr: Arc<Mutex<Vec<u8>>>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
}

#[allow(dead_code)]
impl DapClient {
    pub fn spawn() -> DapClient {
        DapClient::stdio()
    }

    pub fn spawn_with_args(args: &[String]) -> DapClient {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"));
        cmd.args(args);
        DapClient::from_command(cmd, "scheme-rs-dap stdio", &[], WAIT_TIMEOUT)
    }

    pub fn stdio() -> DapClient {
        let cmd = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"));
        DapClient::from_command(cmd, "scheme-rs-dap stdio", &[], WAIT_TIMEOUT)
    }

    pub fn attach(pid: u32, extra_args: &[&str], env: &[(&str, Option<&str>)]) -> DapClient {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"));
        cmd.args(extra_args).args(["--attach", &pid.to_string()]);
        DapClient::from_command(cmd, "scheme-rs-dap --attach", env, WAIT_TIMEOUT)
    }

    fn from_command(
        mut cmd: Command,
        label: &str,
        env: &[(&str, Option<&str>)],
        timeout: Duration,
    ) -> DapClient {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in env {
            match value {
                Some(v) => cmd.env(key, v),
                None => cmd.env_remove(key),
            };
        }
        let mut child = cmd.spawn().expect("spawn DAP adapter");
        let stdin = child.stdin.take().expect("adapter stdin");
        let stdout = child.stdout.take().expect("adapter stdout");
        let stderr = child.stderr.take().expect("adapter stderr");
        let (tx, rx) = mpsc::channel();
        let stdout_thread = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_message(&mut reader) {
                    Ok(Some(msg)) => {
                        if tx.send(ReaderEvent::Msg(msg)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(ReaderEvent::Err(format!("DAP read error: {}", e)));
                        break;
                    }
                }
            }
        });
        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        let stderr_sink = stderr_buf.clone();
        let stderr_thread = thread::spawn(move || {
            let mut reader = stderr;
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        stderr_sink.lock().unwrap().extend_from_slice(&buf[..n]);
                    }
                }
            }
        });
        DapClient {
            label: label.to_string(),
            child: Some(child),
            stdin: Some(stdin),
            rx,
            pending: VecDeque::new(),
            seq: 0,
            timeout,
            stderr: stderr_buf,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
        }
    }

    pub fn init(&mut self) -> Json {
        self.initialize(true)
    }

    pub fn initialize(&mut self, one_based: bool) -> Json {
        let r = self.request(
            "initialize",
            json!({
                "adapterID": "scheme-rs",
                "linesStartAt1": one_based,
                "columnsStartAt1": one_based
            }),
        );
        assert_eq!(
            r["success"],
            json!(true),
            "{} initialize failed: {}",
            self.label,
            r
        );
        self.wait_event("initialized");
        r
    }

    fn fail(&mut self, message: String) -> ! {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stdin.take();
        if let Some(thread) = self.stdout_thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
        let stderr = String::from_utf8_lossy(&self.stderr.lock().unwrap().clone()).to_string();
        panic!(
            "{}: {}\nstderr:\n{}\npending events: {:?}",
            self.label, message, stderr, self.pending
        );
    }

    fn next_message(&mut self, timeout: Duration) -> Json {
        match self.rx.recv_timeout(timeout) {
            Ok(ReaderEvent::Msg(msg)) => msg,
            Ok(ReaderEvent::Err(e)) => self.fail(e),
            Err(RecvTimeoutError::Timeout) => self.fail(format!(
                "timed out after {:?} waiting for DAP message",
                timeout
            )),
            Err(RecvTimeoutError::Disconnected) => {
                self.fail("DAP adapter closed stdout".to_string())
            }
        }
    }

    pub fn request(&mut self, command: &str, args: Json) -> Json {
        self.seq += 1;
        let seq = self.seq;
        let msg = json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": args
        });
        let Some(stdin) = self.stdin.as_mut() else {
            self.fail("adapter stdin closed".to_string());
        };
        if let Err(e) = write_message(stdin, &msg).and_then(|_| stdin.flush()) {
            let msg = format!("failed to send request '{}': {}", command, e);
            self.fail(msg);
        }
        loop {
            let msg = self.next_message(self.timeout);
            if msg.get("type").and_then(Json::as_str) == Some("response")
                && msg.get("request_seq").and_then(Json::as_i64) == Some(seq)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    pub fn wait_event(&mut self, name: &str) -> Json {
        if let Some(pos) = self.pending.iter().position(|m| {
            m.get("type").and_then(Json::as_str) == Some("event")
                && m.get("event").and_then(Json::as_str) == Some(name)
        }) {
            return self.pending.remove(pos).unwrap();
        }
        loop {
            let msg = self.next_message(self.timeout);
            if msg.get("type").and_then(Json::as_str) == Some("event")
                && msg.get("event").and_then(Json::as_str) == Some(name)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    pub fn drain_outputs(&mut self) -> String {
        self.drain_output()
    }

    pub fn drain_output(&mut self) -> String {
        while let Ok(ReaderEvent::Msg(msg)) = self.rx.try_recv() {
            self.pending.push_back(msg);
        }
        let mut out = String::new();
        let mut keep = VecDeque::new();
        for msg in self.pending.drain(..) {
            if msg.get("event").and_then(Json::as_str) == Some("output") {
                if let Some(text) = msg
                    .get("body")
                    .and_then(|b| b.get("output"))
                    .and_then(Json::as_str)
                {
                    out.push_str(text);
                }
            } else {
                keep.push_back(msg);
            }
        }
        self.pending = keep;
        out
    }

    pub fn disconnect(&mut self) {
        let r = self.request("disconnect", json!({}));
        assert_eq!(
            r["success"],
            json!(true),
            "{} disconnect failed: {}",
            self.label,
            r
        );
    }

    pub fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let Some(child) = self.child.as_mut() else {
            panic!("{} already exited", self.label);
        };
        let start = Instant::now();
        while start.elapsed() < timeout {
            if let Ok(Some(status)) = child.try_wait() {
                return status;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.fail(format!(
            "timed out after {:?} waiting for adapter exit",
            timeout
        ));
    }
}

impl Drop for DapClient {
    fn drop(&mut self) {
        self.stdin.take();
        if let Some(mut child) = self.child.take() {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(300) {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(thread) = self.stdout_thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
    }
}

#[allow(dead_code)]
pub struct TcpDap {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    pending: VecDeque<Json>,
    seq: i64,
    timeout: Duration,
}

#[allow(dead_code)]
impl TcpDap {
    pub fn connect(addr: &str) -> TcpDap {
        let stream = TcpStream::connect(addr).expect("connect DAP TCP server");
        stream
            .set_read_timeout(Some(WAIT_TIMEOUT))
            .expect("set read timeout");
        let writer = stream.try_clone().expect("clone TCP stream");
        TcpDap {
            reader: BufReader::new(stream),
            writer,
            pending: VecDeque::new(),
            seq: 0,
            timeout: WAIT_TIMEOUT,
        }
    }

    fn read(&mut self) -> Json {
        match read_message(&mut self.reader) {
            Ok(Some(msg)) => msg,
            Ok(None) => panic!("TCP DAP server closed connection"),
            Err(e) => panic!("TCP DAP read error after {:?}: {}", self.timeout, e),
        }
    }

    pub fn request(&mut self, command: &str, args: Json) -> Json {
        self.seq += 1;
        let seq = self.seq;
        let msg = json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": args
        });
        write_message(&mut self.writer, &msg).expect("write TCP DAP request");
        self.writer.flush().expect("flush TCP DAP request");
        loop {
            let msg = self.read();
            if msg.get("type").and_then(Json::as_str) == Some("response")
                && msg.get("request_seq").and_then(Json::as_i64) == Some(seq)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    pub fn wait_event(&mut self, name: &str) -> Json {
        if let Some(pos) = self.pending.iter().position(|m| {
            m.get("type").and_then(Json::as_str) == Some("event")
                && m.get("event").and_then(Json::as_str) == Some(name)
        }) {
            return self.pending.remove(pos).unwrap();
        }
        loop {
            let msg = self.read();
            if msg.get("type").and_then(Json::as_str) == Some("event")
                && msg.get("event").and_then(Json::as_str) == Some(name)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    pub fn drain_outputs(&mut self) -> String {
        let mut out = String::new();
        let mut keep = VecDeque::new();
        for msg in self.pending.drain(..) {
            if msg.get("event").and_then(Json::as_str) == Some("output") {
                if let Some(text) = msg
                    .get("body")
                    .and_then(|b| b.get("output"))
                    .and_then(Json::as_str)
                {
                    out.push_str(text);
                }
            } else {
                keep.push_back(msg);
            }
        }
        self.pending = keep;
        out
    }
}

//! Debug Adapter Protocol (DAP) server for scheme-rs.
//!
//! Transport: `Content-Length: N\r\n\r\n` framed JSON over stdio. The Scheme
//! evaluator runs on a worker thread (Scheme values are `Rc`, not `Send`);
//! the main thread owns the protocol stream, forwards inspection requests to
//! the worker while stopped, and translates worker events into DAP events.

use crate::error::EvalError;
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::rc::Rc as StdRc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Value as Json};

use crate::builtins;
use crate::debug::{
    self, Breakpoint, ConfigMailbox, DebugConfigUpdate, DebugFrontend, DebugSession,
    FunctionBreakpoint, ResumeAction, StopContext, StopReason,
};
use crate::dialect::Dialect;
use crate::eval;
use crate::reader;

mod inspect;
mod wire;

use inspect::handle_inspect;
pub use wire::{read_message, write_message};

// ---------------------------------------------------------------------------
// Channels

pub(crate) struct WorkerMessage {
    pub(crate) id: u64,
    pub(crate) event: WorkerEvent,
}

pub(crate) enum Event {
    Client(Json),
    Worker(WorkerMessage),
    Eof,
}

pub(crate) enum WorkerEvent {
    Output {
        category: String,
        text: String,
    },
    Stopped {
        reason: String,
        hit_ids: Vec<i64>,
        description: Option<String>,
    },
    Terminated {
        exit_code: i64,
        error: Option<String>,
    },
}

pub(crate) enum InspectRequest {
    StackTrace {
        start_frame: usize,
        levels: Option<usize>,
        one_based_lines: bool,
        one_based_columns: bool,
    },
    Scopes {
        frame_id: usize,
    },
    Variables {
        reference: i32,
    },
    Evaluate {
        expression: String,
        frame_id: Option<usize>,
    },
    SetVariable {
        reference: i32,
        name: String,
        value: String,
    },
    Completions {
        prefix: String,
        frame_id: Option<usize>,
    },
}

pub(crate) enum WorkerCommand {
    Inspect {
        request: InspectRequest,
        reply: Sender<Result<Json, EvalError>>,
    },
    Resume(ResumeAction),
    Quit,
}

// ---------------------------------------------------------------------------
// Worker-side frontend

struct DapFrontend {
    worker_id: u64,
    cmd_rx: Receiver<WorkerCommand>,
    event_tx: Sender<Event>,
    /// Live-attach sessions keep the target running on detach instead of
    /// aborting evaluation.
    detach_on_quit: bool,
}

impl DebugFrontend for DapFrontend {
    fn on_stop(&mut self, ctx: &mut StopContext, reason: StopReason) -> ResumeAction {
        let description = match &reason {
            StopReason::Exception(msg) => Some(msg.clone()),
            _ => None,
        };
        let _ = self.event_tx.send(Event::Worker(WorkerMessage {
            id: self.worker_id,
            event: WorkerEvent::Stopped {
                reason: reason.dap_reason().to_string(),
                hit_ids: reason.hit_breakpoint_ids(),
                description,
            },
        }));
        loop {
            match self.cmd_rx.recv() {
                Ok(WorkerCommand::Inspect { request, reply }) => {
                    let result = handle_inspect(ctx, request);
                    let _ = reply.send(result);
                }
                Ok(WorkerCommand::Resume(action)) => return action,
                Ok(WorkerCommand::Quit) => {
                    if self.detach_on_quit {
                        ctx.session.detach();
                        return ResumeAction::Continue;
                    }
                    return ResumeAction::Abort;
                }
                Err(_) => {
                    if self.detach_on_quit {
                        ctx.session.detach();
                        return ResumeAction::Continue;
                    }
                    return ResumeAction::Abort;
                }
            }
        }
    }

    fn on_output(&mut self, text: &str) {
        let _ = self.event_tx.send(Event::Worker(WorkerMessage {
            id: self.worker_id,
            event: WorkerEvent::Output {
                category: "console".into(),
                text: text.to_string(),
            },
        }));
    }
}

/// Frontend used by live-attach sessions created from inside the evaluator.
pub(crate) fn live_frontend(
    cmd_rx: Receiver<WorkerCommand>,
    event_tx: Sender<Event>,
) -> Box<dyn DebugFrontend> {
    Box::new(DapFrontend {
        worker_id: 1,
        cmd_rx,
        event_tx,
        detach_on_quit: true,
    })
}

// ---------------------------------------------------------------------------
// Worker thread

struct WorkerConfig {
    worker_id: u64,
    program: String,
    content: String,
    default_dialect: Dialect,
    breakpoints: Vec<Breakpoint>,
    function_breakpoints: Vec<FunctionBreakpoint>,
    filters: Vec<String>,
    stop_on_entry: bool,
    event_tx: Sender<Event>,
    cmd_rx: Receiver<WorkerCommand>,
    pause: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    mailbox: Arc<ConfigMailbox>,
}

fn spawn_worker(cfg: WorkerConfig) -> JoinHandle<()> {
    thread::spawn(move || {
        let WorkerConfig {
            worker_id,
            program,
            content,
            default_dialect,
            breakpoints,
            function_breakpoints,
            filters,
            stop_on_entry,
            event_tx,
            cmd_rx,
            pause,
            abort,
            mailbox,
        } = cfg;
        let parsed = reader::read_program_with_spans(&content, default_dialect, &program);
        let (dialect, forms, spans) = match parsed {
            Ok(x) => x,
            Err(reader::ReadError::Eof) => {
                let _ = event_tx.send(Event::Worker(WorkerMessage {
                    id: worker_id,
                    event: WorkerEvent::Terminated {
                        exit_code: 2,
                        error: Some("unexpected end of input".into()),
                    },
                }));
                return;
            }
            Err(reader::ReadError::Msg(m)) => {
                let _ = event_tx.send(Event::Worker(WorkerMessage {
                    id: worker_id,
                    event: WorkerEvent::Terminated {
                        exit_code: 2,
                        error: Some(m),
                    },
                }));
                return;
            }
        };
        let env = builtins::standard_env_with(dialect);
        // Redirect Scheme output into DAP `output` events and stop the
        // debuggee from stealing the DAP protocol stream on stdin.
        let sink_tx = event_tx.clone();
        crate::port::set_output_hook(Some(StdRc::new(move |text: &str, is_err: bool| {
            let _ = sink_tx.send(Event::Worker(WorkerMessage {
                id: worker_id,
                event: WorkerEvent::Output {
                    category: if is_err { "stderr" } else { "stdout" }.into(),
                    text: text.to_string(),
                },
            }));
        })));
        let prev_in = crate::port::current_input();
        crate::port::set_current_input(crate::port::Port::open_input_string(""));

        let frontend = DapFrontend {
            worker_id,
            cmd_rx,
            event_tx: event_tx.clone(),
            detach_on_quit: false,
        };
        let session = DebugSession::new(
            spans,
            env.clone(),
            dialect,
            breakpoints,
            filters,
            stop_on_entry,
            Box::new(frontend),
            pause,
            abort,
        );
        session.set_function_breakpoints(function_breakpoints);
        session.set_config_mailbox(mailbox);
        let session = StdRc::new(session);
        let result = debug::with_session(session, || {
            crate::repl::catch_internal(|| eval::eval_program(forms, &env))
        });

        crate::port::set_output_hook(None);
        crate::port::set_current_input(prev_in);

        let ev = match result {
            Ok(Ok(_)) => WorkerEvent::Terminated {
                exit_code: 0,
                error: None,
            },
            Ok(Err(e)) => {
                if debug::is_abort(&e) {
                    WorkerEvent::Terminated {
                        exit_code: 0,
                        error: None,
                    }
                } else if let Some(code) = debug::parse_exit_error(&e) {
                    WorkerEvent::Terminated {
                        exit_code: i64::from(code),
                        error: None,
                    }
                } else {
                    WorkerEvent::Terminated {
                        exit_code: 1,
                        error: Some(e.to_string()),
                    }
                }
            }
            Err(e) => WorkerEvent::Terminated {
                exit_code: 1,
                error: Some(e.to_string()),
            },
        };
        let _ = event_tx.send(Event::Worker(WorkerMessage {
            id: worker_id,
            event: ev,
        }));
    })
}

// ---------------------------------------------------------------------------
// Server state and main loop

#[derive(Clone)]
struct DapBp {
    id: i64,
    line: u32,
    condition: Option<String>,
    hit_condition: Option<String>,
    log_message: Option<String>,
}

#[derive(Clone)]
struct DapFunctionBp {
    id: i64,
    name: String,
    condition: Option<String>,
    hit_condition: Option<String>,
    log_message: Option<String>,
}

struct ServerState {
    out: Box<dyn Write>,
    tx: Sender<Event>,
    next_seq: i64,
    next_bp_id: i64,
    program: Option<String>,
    content: Option<String>,
    default_dialect: Dialect,
    stop_on_entry: bool,
    one_based_lines: bool,
    one_based_columns: bool,
    breakpoints: HashMap<String, Vec<DapBp>>,
    function_breakpoints: Vec<DapFunctionBp>,
    exception_filters: Vec<String>,
    source_lines: HashMap<String, HashSet<u32>>,
    next_worker_id: u64,
    worker_id: u64,
    worker: Option<JoinHandle<()>>,
    cmd_tx: Option<Sender<WorkerCommand>>,
    pause: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    config_mailbox: Option<Arc<ConfigMailbox>>,
    stopped: bool,
    configured: bool,
    terminated: bool,
    last_exception: Option<String>,
    last_exception_mode: String,
    shutdown_after_terminate: bool,
    exit_now: bool,
    attached: bool,
    attach_active: Option<Arc<AtomicBool>>,
}

impl ServerState {
    fn new(
        tx: Sender<Event>,
        force_r6rs: bool,
        out: Box<dyn Write>,
        preset: Option<(String, String)>,
    ) -> ServerState {
        let mut state = ServerState {
            out,
            tx,
            next_seq: 1,
            next_bp_id: 1,
            program: None,
            content: None,
            default_dialect: if force_r6rs {
                Dialect::R6rs
            } else {
                Dialect::R5rs
            },
            stop_on_entry: false,
            one_based_lines: true,
            one_based_columns: true,
            breakpoints: HashMap::new(),
            function_breakpoints: Vec::new(),
            exception_filters: Vec::new(),
            source_lines: HashMap::new(),
            next_worker_id: 0,
            worker_id: 0,
            worker: None,
            cmd_tx: None,
            pause: Arc::new(AtomicBool::new(false)),
            abort: Arc::new(AtomicBool::new(false)),
            config_mailbox: None,
            stopped: false,
            configured: false,
            terminated: false,
            last_exception: None,
            last_exception_mode: "unhandled".into(),
            shutdown_after_terminate: false,
            exit_now: false,
            attached: false,
            attach_active: None,
        };
        if let Some((path, content)) = preset {
            let dialect = if force_r6rs || path.ends_with(".sls") || path.ends_with(".r6rs") {
                Dialect::R6rs
            } else {
                Dialect::R5rs
            };
            state.default_dialect = dialect;
            if let Ok((_, _, spans)) = reader::read_program_with_spans(&content, dialect, &path) {
                state.source_lines.insert(path.clone(), spans.line_starts());
            }
            state.program = Some(path);
            state.content = Some(content);
        }
        state
    }

    #[allow(clippy::too_many_arguments)]
    fn new_attached(
        tx: Sender<Event>,
        out: Box<dyn Write>,
        program_path: String,
        program_content: String,
        dialect: Dialect,
        cmd_tx: Sender<WorkerCommand>,
        pause: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
        active: Arc<AtomicBool>,
        mailbox: Arc<ConfigMailbox>,
    ) -> ServerState {
        let mut state = ServerState::new(
            tx,
            dialect.is_r6rs(),
            out,
            Some((program_path, program_content)),
        );
        state.attached = true;
        state.worker_id = 1;
        state.cmd_tx = Some(cmd_tx);
        state.pause = pause;
        state.abort = abort;
        state.attach_active = Some(active);
        state.config_mailbox = Some(mailbox);
        state
    }

    fn send(&mut self, msg: &Json) {
        let _ = write_message(&mut self.out, msg);
    }

    fn send_event(&mut self, event: &str, body: Json) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.send(&json!({
            "seq": seq,
            "type": "event",
            "event": event,
            "body": body
        }));
    }

    fn respond_ok(&mut self, req: &Json, body: Option<Json>) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let request_seq = req.get("seq").and_then(Json::as_i64).unwrap_or(0);
        let command = req.get("command").and_then(Json::as_str).unwrap_or("");
        let body = body.unwrap_or_else(|| json!({}));
        self.send(&json!({
            "seq": seq,
            "type": "response",
            "request_seq": request_seq,
            "success": true,
            "command": command,
            "body": body
        }));
    }

    fn respond_err(&mut self, req: &Json, message: impl Into<String>) {
        let seq = self.next_seq;
        self.next_seq += 1;
        let request_seq = req.get("seq").and_then(Json::as_i64).unwrap_or(0);
        let command = req.get("command").and_then(Json::as_str).unwrap_or("");
        self.send(&json!({
            "seq": seq,
            "type": "response",
            "request_seq": request_seq,
            "success": false,
            "command": command,
            "message": message.into()
        }));
    }

    fn ensure_source_lines(&mut self, path: &str) -> HashSet<u32> {
        if let Some(set) = self.source_lines.get(path) {
            return set.clone();
        }
        let mut out = HashSet::new();
        if let Ok(content) = std::fs::read_to_string(path) {
            let d = if path.ends_with(".sls") || path.ends_with(".r6rs") {
                Dialect::R6rs
            } else {
                self.default_dialect
            };
            if let Ok((_, _, spans)) = reader::read_program_with_spans(&content, d, path) {
                out = spans.line_starts();
            }
        }
        self.source_lines.insert(path.to_string(), out.clone());
        out
    }

    fn engine_breakpoints(&self) -> Vec<Breakpoint> {
        let mut bps: Vec<Breakpoint> = self
            .breakpoints
            .iter()
            .flat_map(|(file, list)| {
                list.iter().map(|b| Breakpoint {
                    id: b.id,
                    file: file.clone(),
                    line: b.line,
                    condition: b.condition.clone(),
                    hit_condition: b.hit_condition.clone(),
                    log_message: b.log_message.clone(),
                    enabled: true,
                    hits: 0,
                    ignore: 0,
                })
            })
            .collect();
        bps.sort_by_key(|b| b.id);
        bps
    }

    fn engine_function_breakpoints(&self) -> Vec<FunctionBreakpoint> {
        let mut bps: Vec<FunctionBreakpoint> = self
            .function_breakpoints
            .iter()
            .map(|b| FunctionBreakpoint {
                id: b.id,
                name: b.name.clone(),
                condition: b.condition.clone(),
                hit_condition: b.hit_condition.clone(),
                log_message: b.log_message.clone(),
                enabled: true,
                hits: 0,
                ignore: 0,
            })
            .collect();
        bps.sort_by_key(|b| b.id);
        bps
    }

    /// Spawn a fresh evaluator worker for the current program/config. The old
    /// worker (if any) must already have been aborted by the caller.
    fn start_worker(&mut self) -> Result<u64, EvalError> {
        let Some(program) = self.program.clone() else {
            return Err("launch first".into());
        };
        let Some(content) = self.content.clone() else {
            return Err("launch first".into());
        };
        let (cmd_tx, cmd_rx) = mpsc::channel();
        self.next_worker_id += 1;
        let worker_id = self.next_worker_id;
        let pause = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let mailbox = ConfigMailbox::new();
        let cfg = WorkerConfig {
            worker_id,
            program,
            content,
            default_dialect: self.default_dialect,
            breakpoints: self.engine_breakpoints(),
            function_breakpoints: self.engine_function_breakpoints(),
            filters: self.exception_filters.clone(),
            stop_on_entry: self.stop_on_entry,
            event_tx: self.tx.clone(),
            cmd_rx,
            pause: pause.clone(),
            abort: abort.clone(),
            mailbox: mailbox.clone(),
        };
        self.worker_id = worker_id;
        self.pause = pause;
        self.abort = abort;
        self.config_mailbox = Some(mailbox);
        self.cmd_tx = Some(cmd_tx);
        self.worker = Some(spawn_worker(cfg));
        self.configured = true;
        self.stopped = false;
        self.terminated = false;
        self.last_exception = None;
        self.last_exception_mode = "unhandled".into();
        Ok(worker_id)
    }

    fn forward_inspect(&mut self, req: &Json, request: InspectRequest) {
        if !self.stopped {
            self.respond_err(req, "debuggee is not stopped");
            return;
        }
        let Some(cmd_tx) = self.cmd_tx.clone() else {
            self.respond_err(req, "no active debug session");
            return;
        };
        let (rtx, rrx) = mpsc::channel();
        if cmd_tx
            .send(WorkerCommand::Inspect {
                request,
                reply: rtx,
            })
            .is_err()
        {
            self.respond_err(req, "debug worker terminated");
            return;
        }
        match rrx.recv() {
            Ok(Ok(body)) => self.respond_ok(req, Some(body)),
            Ok(Err(msg)) => self.respond_err(req, msg.message()),
            Err(_) => self.respond_err(req, "debug worker terminated"),
        }
    }

    fn resume(&mut self, req: &Json, action: ResumeAction, body: Option<Json>) {
        if !self.stopped {
            self.respond_err(req, "debuggee is not stopped");
            return;
        }
        let Some(cmd_tx) = self.cmd_tx.clone() else {
            self.respond_err(req, "no active debug session");
            return;
        };
        if cmd_tx.send(WorkerCommand::Resume(action)).is_err() {
            self.respond_err(req, "debug worker terminated");
            return;
        }
        self.stopped = false;
        self.respond_ok(req, body);
        self.send_event(
            "continued",
            json!({"threadId": 1, "allThreadsContinued": true}),
        );
    }

    fn sync_worker_config(&mut self) {
        let update = DebugConfigUpdate {
            breakpoints: self.engine_breakpoints(),
            function_breakpoints: self.engine_function_breakpoints(),
            filters: self.exception_filters.clone(),
        };
        if let Some(mailbox) = &self.config_mailbox {
            mailbox.publish(update);
        }
    }

    fn abort_worker(&mut self) {
        if self.attached {
            // Detach: wake a stopped/running evaluator at its next safe point
            // and let it continue running without the debugger.
            self.pause.store(true, Ordering::SeqCst);
            if let Some(cmd_tx) = &self.cmd_tx {
                let _ = cmd_tx.send(WorkerCommand::Quit);
            }
            return;
        }
        self.abort.store(true, Ordering::SeqCst);
        // Send Quit unconditionally: the worker may already be entering (or
        // blocked in) the stopped-command loop even if the main loop has not
        // processed its `stopped` event yet. If it is still running, the
        // abort flag unwinds at the next safe point and the queued Quit is
        // simply never read.
        if let Some(cmd_tx) = &self.cmd_tx {
            let _ = cmd_tx.send(WorkerCommand::Quit);
        }
    }
}

mod handle;

use handle::handle_client;

fn handle_worker_event(state: &mut ServerState, msg: WorkerMessage) {
    if msg.id != state.worker_id {
        return; // stale event from a worker replaced by restart
    }
    match msg.event {
        WorkerEvent::Output { category, text } => {
            state.send_event("output", json!({"category": category, "output": text}));
        }
        WorkerEvent::Stopped {
            reason,
            hit_ids,
            description,
        } => {
            state.stopped = true;
            if reason == "exception" {
                state.last_exception = description.clone();
                state.last_exception_mode = if state.exception_filters.iter().any(|f| f == "all") {
                    "always".into()
                } else {
                    "unhandled".into()
                };
            } else {
                state.last_exception = None;
            }
            let mut body = serde_json::Map::new();
            body.insert("reason".into(), json!(reason));
            body.insert("threadId".into(), json!(1));
            body.insert("allThreadsStopped".into(), json!(true));
            if !hit_ids.is_empty() {
                body.insert("hitBreakpointIds".into(), json!(hit_ids));
            }
            if let Some(d) = description {
                body.insert("description".into(), json!(d));
                body.insert("text".into(), json!(d));
            }
            state.send_event("stopped", Json::Object(body));
        }
        WorkerEvent::Terminated { exit_code, error } => {
            if let Some(err) = error {
                state.send_event(
                    "output",
                    json!({"category": "stderr", "output": format!("Error: {}\n", err)}),
                );
            }
            state.stopped = false;
            state.terminated = true;
            state.send_event("exited", json!({"exitCode": exit_code}));
            state.send_event("terminated", json!({}));
            state.send_event("thread", json!({"reason": "exited", "threadId": 1}));
            if let Some(handle) = state.worker.take() {
                let _ = handle.join();
            }
            if state.shutdown_after_terminate {
                state.exit_now = true;
            }
        }
    }
}

/// Run the DAP stdio server until the client disconnects / closes stdin.
pub fn run_stdio(force_r6rs: bool) -> i32 {
    run_dap_io(BufReader::new(io::stdin()), io::stdout(), force_r6rs, None)
}

/// Run the DAP server over a TCP connection (remote attach / `--listen`).
/// `preset` supplies the program already loaded by the target process so the
/// client can use DAP `attach` instead of `launch`.
pub fn run_tcp(stream: TcpStream, force_r6rs: bool, preset: Option<(String, String)>) -> i32 {
    let read_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return 1,
    };
    run_dap_io(BufReader::new(read_stream), stream, force_r6rs, preset)
}

fn run_dap_io<R, W>(reader: R, writer: W, force_r6rs: bool, preset: Option<(String, String)>) -> i32
where
    R: BufRead + Send + 'static,
    W: Write + 'static,
{
    let (tx, rx) = mpsc::channel::<Event>();
    let reader_tx = tx.clone();
    thread::spawn(move || {
        let mut reader = reader;
        loop {
            match read_message(&mut reader) {
                Ok(Some(msg)) => {
                    if reader_tx.send(Event::Client(msg)).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = reader_tx.send(Event::Eof);
                    break;
                }
                Err(_) => {
                    let _ = reader_tx.send(Event::Eof);
                    break;
                }
            }
        }
    });
    let mut state = ServerState::new(tx, force_r6rs, Box::new(writer), preset);
    while let Ok(ev) = rx.recv() {
        match ev {
            Event::Client(msg) => handle_client(&mut state, msg),
            Event::Worker(we) => handle_worker_event(&mut state, we),
            Event::Eof => {
                state.abort_worker();
                break;
            }
        }
        if state.exit_now {
            break;
        }
    }
    0
}

/// Run the DAP protocol on an already-connected transport that is attached
/// to a live interpreter thread (created by `attach::install`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_attached_io<R, W>(
    reader: R,
    writer: W,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    cmd_tx: Sender<WorkerCommand>,
    program_path: String,
    program_content: String,
    dialect: Dialect,
    active: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    mailbox: Arc<ConfigMailbox>,
) -> i32
where
    R: BufRead + Send + 'static,
    W: Write + 'static,
{
    let reader_tx = tx.clone();
    thread::spawn(move || {
        let mut reader = reader;
        loop {
            match read_message(&mut reader) {
                Ok(Some(msg)) => {
                    if reader_tx.send(Event::Client(msg)).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = reader_tx.send(Event::Eof);
                    break;
                }
                Err(_) => {
                    let _ = reader_tx.send(Event::Eof);
                    break;
                }
            }
        }
    });
    let mut state = ServerState::new_attached(
        tx,
        Box::new(writer),
        program_path,
        program_content,
        dialect,
        cmd_tx,
        pause,
        abort,
        active,
        mailbox,
    );
    while let Ok(ev) = rx.recv() {
        match ev {
            Event::Client(msg) => handle_client(&mut state, msg),
            Event::Worker(we) => handle_worker_event(&mut state, we),
            Event::Eof => {
                state.abort_worker();
                break;
            }
        }
        if state.exit_now {
            break;
        }
    }
    0
}

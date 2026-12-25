//! Debug engine shared by the DAP adapter and the interactive CLI debugger.
//!
//! Design: docs/dap-debugger.md. The engine runs on the evaluator's thread
//! (Scheme values are `Rc`, not `Send`). `eval.rs` calls the small hooks in
//! this module:
//!
//! - `before_eval`: update the current source span/environment, check
//!   breakpoints/pause/stepping, and block in the frontend's `on_stop` when
//!   a stop is requested.
//! - `on_closure_enter`: maintain a lightweight call stack (used for real
//!   stack frames and call-depth based stepping; tail calls replace the top
//!   entry just like the evaluator replaces the continuation).
//! - `on_exception`: let the frontend inspect uncaught errors.
//!
//! With no session installed every hook returns after one thread-local
//! `Option` check; ordinary evaluation is unaffected.

use crate::error::EvalError;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use num_bigint::BigInt;

use crate::dialect::Dialect;
use crate::env::{resolve, Env, Meaning};
use crate::eval::{Cont, ContObj, Machine, WindHook, WindList};
use crate::printer::write_to_string;
use crate::reader::{self, ReadOptions};
use crate::source_map::{SourceMap, SourceSpan};
use crate::value::{display_name, list_to_vec, sym_str, Sym, Value};

/// Typed control-flow error used to unwind evaluation when the debugger is
/// asked to terminate (DAP disconnect/terminate, CLI quit).
pub fn abort_error() -> EvalError {
    EvalError::new(crate::error::ErrorKind::Abort, "")
}

pub fn is_abort(e: &EvalError) -> bool {
    e.kind() == crate::error::ErrorKind::Abort
}

/// Typed control-flow error used by `(exit code)` when a debug session is
/// installed, so the DAP worker / CLI can report a proper exit code instead of
/// killing the host process from inside the interpreter worker.
pub fn exit_error(code: i32) -> EvalError {
    EvalError::new(crate::error::ErrorKind::Exit(code), "")
}

pub fn parse_exit_error(e: &EvalError) -> Option<i32> {
    match e.kind() {
        crate::error::ErrorKind::Exit(code) => Some(code),
        _ => None,
    }
}

pub fn has_session() -> bool {
    any_session()
}

thread_local! {
    static ACTIVE: RefCell<Option<Rc<DebugSession>>> = const { RefCell::new(None) };
    /// Cheap fast-path flag mirroring `ACTIVE.is_some()`. Checked on every
    /// push/eval hook when no debugger is attached.
    static ACTIVE_FLAG: Cell<bool> = const { Cell::new(false) };
    static SUPPRESS: Cell<u32> = const { Cell::new(0) };
    static NEXT_TAG: Cell<u64> = const { Cell::new(1) };
}

fn next_tag() -> u64 {
    NEXT_TAG.with(|c| {
        let v = c.get();
        c.set(v + 1);
        v
    })
}

/// True when a real (armed, attached) debug session is active. Passive
/// pre-sessions used for live attach by PID are installed but not yet armed,
/// so normal error tracing and debug-session behavior stay unchanged.
pub fn is_active() -> bool {
    if !ACTIVE_FLAG.with(|c| c.get()) {
        return false;
    }
    ACTIVE.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|s| s.is_armed() && !s.is_detached())
    })
}

fn any_session() -> bool {
    ACTIVE_FLAG.with(|c| c.get())
}

fn active_session() -> Option<Rc<DebugSession>> {
    if !any_session() {
        return None;
    }
    ACTIVE.with(|c| c.borrow().clone())
}

fn suppressed() -> bool {
    SUPPRESS.with(|c| c.get() > 0)
}

/// Run `f` with debug hooks disabled (used for evaluate-in-frame, breakpoint
/// conditions, etc. so inspection never triggers another stop).
pub fn with_suppressed<T>(env: &Rc<Env>, f: impl FnOnce() -> T) -> T {
    struct Guard {
        env: Rc<Env>,
        saved_handlers: Option<Value>,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            if let Some(saved) = self.saved_handlers.take() {
                crate::conditions::set_handler_stack(&self.env, saved);
            }
            SUPPRESS.with(|c| c.set(c.get().saturating_sub(1)));
        }
    }
    let saved = crate::conditions::handler_stack(env);
    crate::conditions::set_handler_stack(env, Value::Nil);
    SUPPRESS.with(|c| c.set(c.get() + 1));
    let _g = Guard {
        env: env.clone(),
        saved_handlers: Some(saved),
    };
    f()
}

/// Install a session for the duration of `f` on this thread. Restores the
/// previous session even if `f` panics.
pub fn with_session<T>(session: Rc<DebugSession>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Rc<DebugSession>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let prev = self.0.take();
            let active = prev.is_some();
            ACTIVE.with(|c| *c.borrow_mut() = prev);
            ACTIVE_FLAG.with(|f| f.set(active));
        }
    }
    let prev = ACTIVE.with(|c| c.borrow_mut().replace(session));
    ACTIVE_FLAG.with(|f| f.set(true));
    let _guard = Restore(prev);
    f()
}

/// Install a session for the remainder of this thread's evaluation (used by
/// live attach, where the session is created from inside `before_eval`).
pub fn install_session(session: Rc<DebugSession>) {
    ACTIVE.with(|c| *c.borrow_mut() = Some(session));
    ACTIVE_FLAG.with(|f| f.set(true));
}

pub fn uninstall_session() {
    ACTIVE.with(|c| *c.borrow_mut() = None);
    ACTIVE_FLAG.with(|f| f.set(false));
}

// ---------------------------------------------------------------------------
// Frontend interface

#[derive(Clone, Debug)]
pub enum StopReason {
    Entry,
    Breakpoint(Vec<i64>),
    Step,
    Pause,
    Exception(String),
}

impl StopReason {
    pub fn dap_reason(&self) -> &'static str {
        match self {
            StopReason::Entry => "entry",
            StopReason::Breakpoint(_) => "breakpoint",
            StopReason::Step => "step",
            StopReason::Pause => "pause",
            StopReason::Exception(_) => "exception",
        }
    }

    pub fn hit_breakpoint_ids(&self) -> Vec<i64> {
        match self {
            StopReason::Breakpoint(ids) => ids.clone(),
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeAction {
    Continue,
    StepIn,
    Next,
    StepOut,
    StepExpr,
    Jump,
    Abort,
}

pub trait DebugFrontend {
    fn on_stop(&mut self, ctx: &mut StopContext, reason: StopReason) -> ResumeAction;
    /// Optional textual output initiated by the engine (currently DAP/CLI
    /// logpoints). Frontends decide how to present it; the default discards.
    fn on_output(&mut self, _text: &str) {}
}

// ---------------------------------------------------------------------------
// Session and frame metadata

#[derive(Clone)]
pub struct DebugFrame {
    pub span: Option<SourceSpan>,
    pub env: Option<Rc<Env>>,
    pub expr: Option<Value>,
}

#[derive(Clone)]
pub struct Breakpoint {
    pub id: i64,
    pub file: String,
    pub line: u32,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    /// DAP logpoint / GDB dprintf message. When set, a hit prints the
    /// interpolated message instead of stopping.
    pub log_message: Option<String>,
    pub enabled: bool,
    pub hits: u32,
    /// Number of upcoming hits to skip (pdb-style `ignore`).
    pub ignore: u32,
}

#[derive(Clone)]
pub struct FunctionBreakpoint {
    pub id: i64,
    pub name: String,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub log_message: Option<String>,
    pub enabled: bool,
    pub hits: u32,
    /// Number of upcoming hits to skip (pdb-style `ignore`).
    pub ignore: u32,
}

#[derive(Clone)]
struct CallEntry {
    /// Pointer id of the continuation the call returns to (0 for the empty
    /// continuation). Used to prune frames and to detect tail-call
    /// replacement.
    return_cont: usize,
    /// Machine/run that created this entry. Only meaningful for top-level
    /// calls (return_cont == 0), which have no continuation frame to key
    /// their lifetime.
    run_tag: u64,
    caller_env: Option<Rc<Env>>,
    call_span: Option<SourceSpan>,
    name: String,
    tail: bool,
}

#[derive(Clone)]
pub struct CallRecord {
    pub name: String,
    pub span: Option<SourceSpan>,
    pub tail: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepMode {
    None,
    In,
    Next,
    Out,
    Expr,
}

struct StepState {
    mode: StepMode,
    base_loc: Option<(Rc<str>, u32)>,
    base_depth: usize,
}

/// Pending breakpoint/exception configuration published from the DAP protocol
/// thread while the evaluator is running. Consumed at the next `before_eval`
/// safe point (so setBreakpoints takes effect immediately, not only after a
/// future stop).
#[derive(Clone)]
pub struct DebugConfigUpdate {
    pub breakpoints: Vec<Breakpoint>,
    pub function_breakpoints: Vec<FunctionBreakpoint>,
    pub filters: Vec<String>,
}

pub struct ConfigMailbox {
    pending: AtomicBool,
    update: Mutex<Option<DebugConfigUpdate>>,
}

impl ConfigMailbox {
    pub fn new() -> Arc<ConfigMailbox> {
        Arc::new(ConfigMailbox {
            pending: AtomicBool::new(false),
            update: Mutex::new(None),
        })
    }

    pub fn publish(&self, update: DebugConfigUpdate) {
        *self.update.lock().unwrap() = Some(update);
        self.pending.store(true, Ordering::Release);
    }

    fn take(&self) -> Option<DebugConfigUpdate> {
        if !self.pending.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.update.lock().unwrap().take()
    }
}

pub struct DebugSession {
    pub source_map: SourceMap,
    pub root_env: Rc<Env>,
    pub dialect: Dialect,
    breakpoints: RefCell<Vec<Breakpoint>>,
    function_breakpoints: RefCell<Vec<FunctionBreakpoint>>,
    /// Function-breakpoint ids that fired on the current call; consumed by
    /// the next Eval event (once parameters are bound and body starts).
    pending_fn_stops: RefCell<Vec<i64>>,
    exception_filters: RefCell<Vec<String>>,
    stop_on_entry: bool,
    entry_stopped: Cell<bool>,
    step: RefCell<StepState>,
    /// Breakpoints at the line where we just stopped are suppressed until
    /// evaluation reaches a different source line (avoids stopping again on
    /// nested/synthesized expressions of the same form).
    bp_suppress: RefCell<Option<(Rc<str>, u32)>>,
    calls: RefCell<Vec<CallEntry>>,
    call_history: RefCell<VecDeque<CallRecord>>,
    pending_jump: RefCell<Option<(Rc<ContObj>, Value)>>,
    frontend: RefCell<Box<dyn DebugFrontend>>,
    pause_flag: Arc<AtomicBool>,
    abort_flag: Arc<AtomicBool>,
    config_mailbox: RefCell<Option<Arc<ConfigMailbox>>>,
    /// Live attach starts with a passive (unarmed) pre-session that only
    /// tracks the current location and call stack; arming it activates full
    /// breakpoint/step/stack behavior. Normal sessions start armed.
    armed: Arc<AtomicBool>,
    /// Set by a live-attach frontend on detach; hooks become inert while the
    /// program keeps running under the same interpreter.
    detached: Cell<bool>,
}

impl DebugSession {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        source_map: SourceMap,
        root_env: Rc<Env>,
        dialect: Dialect,
        breakpoints: Vec<Breakpoint>,
        exception_filters: Vec<String>,
        stop_on_entry: bool,
        frontend: Box<dyn DebugFrontend>,
        pause_flag: Arc<AtomicBool>,
        abort_flag: Arc<AtomicBool>,
    ) -> DebugSession {
        DebugSession {
            source_map,
            root_env,
            dialect,
            breakpoints: RefCell::new(breakpoints),
            function_breakpoints: RefCell::new(Vec::new()),
            pending_fn_stops: RefCell::new(Vec::new()),
            exception_filters: RefCell::new(exception_filters),
            stop_on_entry,
            entry_stopped: Cell::new(false),
            step: RefCell::new(StepState {
                mode: StepMode::None,
                base_loc: None,
                base_depth: 0,
            }),
            bp_suppress: RefCell::new(None),
            calls: RefCell::new(Vec::new()),
            call_history: RefCell::new(VecDeque::new()),
            pending_jump: RefCell::new(None),
            frontend: RefCell::new(frontend),
            pause_flag,
            abort_flag,
            config_mailbox: RefCell::new(None),
            armed: Arc::new(AtomicBool::new(true)),
            detached: Cell::new(false),
        }
    }

    pub fn arm_control(&self) -> Arc<AtomicBool> {
        self.armed.clone()
    }

    pub fn set_config_mailbox(&self, mailbox: Arc<ConfigMailbox>) {
        *self.config_mailbox.borrow_mut() = Some(mailbox);
    }

    fn apply_config_updates(&self) {
        let Some(mailbox) = self.config_mailbox.borrow().clone() else {
            return;
        };
        if let Some(update) = mailbox.take() {
            self.set_breakpoints(update.breakpoints);
            self.set_function_breakpoints(update.function_breakpoints);
            *self.exception_filters.borrow_mut() = update.filters;
        }
    }

    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::Relaxed)
    }

    pub fn detach(&self) {
        self.detached.set(true);
        self.clear_step();
    }

    pub fn is_detached(&self) -> bool {
        self.detached.get()
    }

    pub fn set_breakpoints(&self, mut bps: Vec<Breakpoint>) {
        let old = self.breakpoints.borrow();
        for bp in &mut bps {
            if let Some(prev) = old.iter().find(|b| b.id == bp.id) {
                bp.hits = prev.hits;
                bp.ignore = prev.ignore;
            }
        }
        drop(old);
        *self.breakpoints.borrow_mut() = bps;
    }

    pub fn breakpoints_snapshot(&self) -> Vec<Breakpoint> {
        self.breakpoints.borrow().clone()
    }

    pub fn set_function_breakpoints(&self, mut bps: Vec<FunctionBreakpoint>) {
        let old = self.function_breakpoints.borrow();
        for bp in &mut bps {
            if let Some(prev) = old.iter().find(|b| b.id == bp.id) {
                bp.hits = prev.hits;
                bp.ignore = prev.ignore;
            }
        }
        drop(old);
        *self.function_breakpoints.borrow_mut() = bps;
    }

    pub fn function_breakpoints_snapshot(&self) -> Vec<FunctionBreakpoint> {
        self.function_breakpoints.borrow().clone()
    }

    /// Set the ignore count of a line or function breakpoint. Returns false
    /// when no breakpoint with that id exists.
    pub fn set_ignore(&self, id: i64, count: u32) -> bool {
        {
            let mut bps = self.breakpoints.borrow_mut();
            if let Some(bp) = bps.iter_mut().find(|b| b.id == id) {
                bp.ignore = count;
                return true;
            }
        }
        let mut bps = self.function_breakpoints.borrow_mut();
        if let Some(bp) = bps.iter_mut().find(|b| b.id == id) {
            bp.ignore = count;
            return true;
        }
        false
    }

    pub fn schedule_jump(&self, target: Rc<ContObj>, value: Value) {
        *self.pending_jump.borrow_mut() = Some((target, value));
    }

    fn take_pending_jump(&self) -> Option<(Rc<ContObj>, Value)> {
        self.pending_jump.borrow_mut().take()
    }

    /// Return the most recent `limit` closure-entry records (chronological).
    pub fn call_history_snapshot(&self, limit: Option<usize>) -> Vec<CallRecord> {
        let history = self.call_history.borrow();
        let start = limit.map(|n| history.len().saturating_sub(n)).unwrap_or(0);
        history.iter().skip(start).cloned().collect()
    }

    pub fn set_exception_filters(&self, filters: Vec<String>) {
        *self.exception_filters.borrow_mut() = filters;
    }

    fn clear_step(&self) {
        self.step.borrow_mut().mode = StepMode::None;
    }

    fn set_step(&self, mode: StepMode, base_loc: Option<(Rc<str>, u32)>, base_depth: usize) {
        let mut s = self.step.borrow_mut();
        s.mode = mode;
        s.base_loc = base_loc;
        s.base_depth = base_depth;
    }

    fn check_step(&self, loc: Option<&(Rc<str>, u32)>, depth: usize) -> bool {
        let s = self.step.borrow();
        match s.mode {
            StepMode::None => false,
            StepMode::In => match loc {
                None => false,
                Some(cur) => {
                    if depth > s.base_depth {
                        return true;
                    }
                    match &s.base_loc {
                        Some(base) => base.0 != cur.0 || base.1 != cur.1,
                        None => true,
                    }
                }
            },
            StepMode::Next => match loc {
                None => false,
                Some(cur) => {
                    let changed = match &s.base_loc {
                        Some(base) => base.0 != cur.0 || base.1 != cur.1,
                        None => true,
                    };
                    changed && depth <= s.base_depth
                }
            },
            StepMode::Out => depth < s.base_depth && loc.is_some(),
            StepMode::Expr => true,
        }
    }

    fn prune_calls(&self, cont: &Cont, run_tag: u64) {
        let mut calls = self.calls.borrow_mut();
        if calls.is_empty() {
            return;
        }
        let mut chain = HashSet::new();
        let mut cur = cont;
        while let Some(f) = cur {
            chain.insert(Rc::as_ptr(f) as usize);
            cur = &f.parent;
        }
        calls.retain(|c| {
            (c.return_cont == 0 && c.run_tag == run_tag) || chain.contains(&c.return_cont)
        });
    }

    fn check_breakpoints(&self, m: &Machine, env: &Rc<Env>) -> Option<Vec<i64>> {
        let span = m.cur_span.as_ref()?;
        // Ignore nested subexpressions that start on the same source line as
        // the pending parent expression: the line breakpoint already had its
        // chance at the outer expression.
        if let Some(parent_span) = m
            .cont
            .as_ref()
            .and_then(|f| f.debug.as_ref())
            .and_then(|d| d.span.as_ref())
        {
            if parent_span.file == span.file && parent_span.start_line == span.start_line {
                return None;
            }
        }
        let line = span.start_line;
        let file: &str = &span.file;
        struct Candidate {
            id: i64,
            condition: Option<String>,
            hit_condition: Option<String>,
            log_message: Option<String>,
        }
        let candidates: Vec<Candidate> = self
            .breakpoints
            .borrow()
            .iter()
            .filter(|b| b.enabled && b.line == line && b.file == file)
            .map(|b| Candidate {
                id: b.id,
                condition: b.condition.clone(),
                hit_condition: b.hit_condition.clone(),
                log_message: b.log_message.clone(),
            })
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let mut hit_ids = Vec::new();
        for cand in candidates {
            if let Some(c) = cand.condition {
                match eval_condition(&c, env, self.dialect) {
                    Ok(v) if v.is_truthy() => {}
                    _ => continue,
                }
            }
            let mut fired = false;
            {
                let mut bps = self.breakpoints.borrow_mut();
                if let Some(bp) = bps.iter_mut().find(|b| b.id == cand.id) {
                    bp.hits = bp.hits.saturating_add(1);
                    if bp.ignore > 0 {
                        bp.ignore -= 1;
                        fired = false;
                    } else {
                        fired = hit_condition_met(bp.hits, cand.hit_condition.as_deref());
                    }
                }
            }
            if !fired {
                continue;
            }
            match cand.log_message {
                Some(msg) => {
                    let rendered = interpolate_log_message(&msg, env, self.dialect);
                    self.frontend.borrow_mut().on_output(&rendered);
                }
                None => hit_ids.push(cand.id),
            }
        }
        if hit_ids.is_empty() {
            None
        } else {
            Some(hit_ids)
        }
    }
}

fn hit_condition_met(hits: u32, cond: Option<&str>) -> bool {
    let Some(s) = cond.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if let Some(rest) = s.strip_prefix(">=") {
        return rest
            .trim()
            .parse::<u32>()
            .map(|n| hits >= n)
            .unwrap_or(true);
    }
    if let Some(rest) = s.strip_prefix("==") {
        return rest
            .trim()
            .parse::<u32>()
            .map(|n| hits == n)
            .unwrap_or(true);
    }
    if let Some(rest) = s.strip_prefix('%') {
        return rest
            .trim()
            .parse::<u32>()
            .map(|n| n > 0 && hits.is_multiple_of(n))
            .unwrap_or(true);
    }
    s.parse::<u32>().map(|n| hits == n).unwrap_or(true)
}

fn eval_condition(cond: &str, env: &Rc<Env>, dialect: Dialect) -> Result<Value, EvalError> {
    let forms = reader::read_all_strict_with(cond, ReadOptions::for_dialect(dialect)).map_err(
        |e| match e {
            reader::ReadError::Eof => "unexpected end of input".to_string(),
            reader::ReadError::Msg(m) => m,
        },
    )?;
    if forms.is_empty() {
        return Err("empty condition".into());
    }
    with_suppressed(env, || crate::eval::eval_program(forms, env))
}

/// Expand `{expr}` placeholders in a logpoint message (like VS Code
/// logpoints / LLDB's `--auto-continue` with a printf). `{{`/`}}` escape
/// literal braces.
fn interpolate_log_message(msg: &str, env: &Rc<Env>, dialect: Dialect) -> String {
    let chars: Vec<char> = msg.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                out.push('{');
                i += 2;
                continue;
            }
            if let Some(off) = chars[i + 1..].iter().position(|&c| c == '}') {
                let end = i + 1 + off;
                let expr: String = chars[i + 1..end].iter().collect();
                let text = match eval_condition(&expr, env, dialect) {
                    Ok(v) => write_to_string(&v),
                    Err(e) => format!("<error: {}>", e),
                };
                out.push_str(&text);
                i = end + 1;
                continue;
            }
        } else if chars[i] == '}' && i + 1 < chars.len() && chars[i + 1] == '}' {
            out.push('}');
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Hooks called from eval.rs

/// Snapshot the current debug location when a continuation frame is pushed.
/// Returns `None` when no debug session is active (zero allocation).
pub fn capture_frame(m: &Machine) -> Option<DebugFrame> {
    if !any_session() || suppressed() {
        return None;
    }
    let keep = ACTIVE.with(|c| {
        c.borrow()
            .as_ref()
            .is_some_and(|s| s.is_armed() && !s.is_detached())
    });
    if !keep {
        return None;
    }
    Some(DebugFrame {
        span: m.cur_span.clone(),
        env: m.cur_env.clone(),
        expr: m.cur_expr.clone(),
    })
}

fn cont_ptr(cont: &Cont) -> usize {
    cont.as_ref()
        .map(|f| Rc::as_ptr(f) as *const () as usize)
        .unwrap_or(0)
}

/// Name of a direct call expression only when its head identifier resolves
/// to the closure actually being applied. Higher-order callbacks invoked by
/// `map`/`for-each`/`apply` keep the enclosing primitive call expression in
/// `cur_expr`, so check the binding identity before trusting the label.
fn call_name_for(m: &Machine, callee_id: usize) -> Option<String> {
    let expr = m.cur_expr.as_ref()?;
    let Value::Pair(p) = expr else {
        return None;
    };
    let head = p.borrow().0.clone();
    let Value::Symbol(s) = head else {
        return None;
    };
    let env = m.cur_env.as_ref()?;
    if let Meaning::Var(loc) = resolve(env, s) {
        if let Value::Closure(c) = &*loc.borrow() {
            if c.id == callee_id {
                return Some(display_name(s));
            }
        }
    }
    None
}

fn expr_name(v: &Value) -> String {
    if let Value::Pair(p) = v {
        let head = p.borrow().0.clone();
        if let Value::Symbol(s) = head {
            return display_name(s);
        }
    }
    "eval".into()
}

fn build_frames(session: &Rc<DebugSession>, m: &Machine, expr: &Value) -> Vec<FrameInfo> {
    let cur_env = m
        .cur_env
        .clone()
        .unwrap_or_else(|| session.root_env.clone());
    let mut frames = vec![FrameInfo {
        id: 0,
        name: expr_name(expr),
        env: cur_env,
        span: m.cur_span.clone(),
        tail: false,
    }];
    let calls = session.calls.borrow();
    for c in calls.iter().rev() {
        let id = frames.len();
        frames.push(FrameInfo {
            id,
            name: if c.name.is_empty() {
                "#<procedure>".into()
            } else {
                c.name.clone()
            },
            env: c
                .caller_env
                .clone()
                .unwrap_or_else(|| session.root_env.clone()),
            span: c.call_span.clone(),
            tail: c.tail,
        });
    }
    frames
}

pub fn before_eval(
    m: &mut Machine,
    expr: &Value,
    env: &Rc<Env>,
) -> Result<Option<crate::eval::State>, EvalError> {
    if !any_session() {
        if crate::attach::has_attach() && crate::attach::maybe_activate(expr) {
            // A live-attach client just armed the endpoint; fall through and
            // run this same evaluation event through the new session (so the
            // attach pause has a source location).
        } else {
            return Ok(None);
        }
    }
    // Fast passive path: update location/call-stack metadata without cloning
    // the session Rc or touching expression snapshots.
    let allowed = ACTIVE.with(|cell| {
        let borrow = cell.borrow();
        let s = borrow.as_ref()?;
        if s.is_detached() || suppressed() {
            return None;
        }
        if let Some(span) = s.source_map.span_of(expr) {
            m.cur_span = Some(span.clone());
        }
        m.cur_env = Some(env.clone());
        if m.debug_tag == 0 {
            m.debug_tag = next_tag();
        }
        if !s.is_armed() {
            return Some(None);
        }
        m.cur_expr = Some(expr.clone());
        Some(Some(s.clone()))
    });
    let Some(session) = (match allowed {
        Some(Some(s)) => Some(s),
        _ => None,
    }) else {
        return Ok(None);
    };
    session.apply_config_updates();

    if session.abort_flag.load(Ordering::Relaxed) {
        return Err(abort_error());
    }
    session.prune_calls(&m.cont, m.debug_tag);
    let depth = session.calls.borrow().len();
    let cur_loc: Option<(Rc<str>, u32)> =
        m.cur_span.as_ref().map(|s| (s.file.clone(), s.start_line));

    // Clear stale breakpoint suppression once execution moves to a new line.
    if let Some(cur) = cur_loc.as_ref() {
        let stale = session
            .bp_suppress
            .borrow()
            .as_ref()
            .is_some_and(|s| s.0 != cur.0 || s.1 != cur.1);
        if stale {
            *session.bp_suppress.borrow_mut() = None;
        }
    }
    let bp_suppressed = session
        .bp_suppress
        .borrow()
        .as_ref()
        .is_some_and(|s| cur_loc.as_ref() == Some(s));

    let mut reason: Option<StopReason> = None;
    let mut entry_candidate = false;
    if session.stop_on_entry && !session.entry_stopped.get() {
        session.entry_stopped.set(true);
        entry_candidate = true;
    }
    if entry_candidate {
        reason = Some(StopReason::Entry);
    } else if session.pause_flag.swap(false, Ordering::Relaxed) {
        reason = Some(StopReason::Pause);
    }
    if reason.is_none() {
        let pending: Vec<i64> = session.pending_fn_stops.borrow_mut().drain(..).collect();
        if !pending.is_empty() {
            reason = Some(StopReason::Breakpoint(pending));
        }
    }
    if reason.is_none() && !bp_suppressed {
        if let Some(hits) = session.check_breakpoints(m, env) {
            reason = Some(StopReason::Breakpoint(hits));
        }
    }
    if reason.is_none() && session.check_step(cur_loc.as_ref(), depth) {
        session.clear_step();
        reason = Some(StopReason::Step);
    }

    if let Some(reason) = reason {
        if let Some(loc) = cur_loc.clone() {
            *session.bp_suppress.borrow_mut() = Some(loc);
        }
        let base_depth = depth;
        let base_loc = cur_loc;
        let mut ctx = StopContext::new(
            session.clone(),
            build_frames(&session, m, expr),
            expr.clone(),
            Some(m),
        );
        let action = {
            let mut fe = session.frontend.borrow_mut();
            fe.on_stop(&mut ctx, reason)
        };
        let mut next_state = None;
        match action {
            ResumeAction::Continue => session.clear_step(),
            ResumeAction::StepIn => session.set_step(StepMode::In, base_loc, base_depth),
            ResumeAction::Next => session.set_step(StepMode::Next, base_loc, base_depth),
            ResumeAction::StepOut => session.set_step(StepMode::Out, base_loc, base_depth),
            ResumeAction::StepExpr => session.set_step(StepMode::Expr, base_loc, base_depth),
            ResumeAction::Jump => {
                session.clear_step();
                *session.bp_suppress.borrow_mut() = None;
                if let Some((target, value)) = session.take_pending_jump() {
                    next_state = Some(crate::eval::resume_continuation(m, target, value));
                }
            }
            ResumeAction::Abort => return Err(abort_error()),
        }
        return Ok(next_state);
    }
    Ok(None)
}

/// Called right before a closure body starts evaluating (with the freshly
/// bound parameter environment). Maintains a shadow call stack; a tail call
/// has the same continuation pointer as the previous call and replaces its
/// entry. Function breakpoints are evaluated here in the callee environment
/// and stop at the first body Eval.
pub fn on_closure_enter(m: &Machine, env2: &Rc<Env>, callee_id: usize) {
    let Some(session) = active_session() else {
        return;
    };
    if session.is_detached() || suppressed() {
        return;
    }
    let armed = session.is_armed();
    // A new function invocation can re-enter a breakpoint line that was
    // suppressed while finishing the previous expression on that line.
    if armed {
        session.bp_suppress.replace(None);
    }
    let cur = cont_ptr(&m.cont);
    let name = if armed {
        call_name_for(m, callee_id).unwrap_or_else(|| "#<procedure>".into())
    } else {
        String::new()
    };
    let tail = {
        let calls = session.calls.borrow();
        calls.last().is_some_and(|c| c.return_cont == cur)
    };
    if !tail {
        session.prune_calls(&m.cont, m.debug_tag);
    }
    {
        let mut calls = session.calls.borrow_mut();
        while calls.last().is_some_and(|c| c.return_cont == cur) {
            calls.pop();
        }
        calls.push(CallEntry {
            return_cont: cur,
            run_tag: m.debug_tag,
            caller_env: m.cur_env.clone(),
            call_span: m.cur_span.clone(),
            name: name.clone(),
            tail,
        });
    }
    if !armed {
        return;
    }
    {
        let mut history = session.call_history.borrow_mut();
        history.push_back(CallRecord {
            name: name.clone(),
            span: m.cur_span.clone(),
            tail,
        });
        while history.len() > 200 {
            history.pop_front();
        }
    }

    // Function breakpoints matching this call name.
    let candidates: Vec<FunctionBreakpoint> = session
        .function_breakpoints
        .borrow()
        .iter()
        .filter(|b| b.enabled && b.name == name)
        .cloned()
        .collect();
    if candidates.is_empty() {
        return;
    }
    let mut pending = Vec::new();
    for cand in candidates {
        if let Some(cond) = &cand.condition {
            match eval_condition(cond, env2, session.dialect) {
                Ok(v) if v.is_truthy() => {}
                _ => continue,
            }
        }
        let mut fired = false;
        {
            let mut bps = session.function_breakpoints.borrow_mut();
            if let Some(bp) = bps.iter_mut().find(|b| b.id == cand.id) {
                bp.hits = bp.hits.saturating_add(1);
                if bp.ignore > 0 {
                    bp.ignore -= 1;
                    fired = false;
                } else {
                    fired = hit_condition_met(bp.hits, cand.hit_condition.as_deref());
                }
            }
        }
        if !fired {
            continue;
        }
        match &cand.log_message {
            Some(msg) => {
                let rendered = interpolate_log_message(msg, env2, session.dialect);
                session.frontend.borrow_mut().on_output(&rendered);
            }
            None => pending.push(cand.id),
        }
    }
    if !pending.is_empty() {
        session.pending_fn_stops.borrow_mut().extend(pending);
    }
}

/// Called on an uncaught evaluator error. Returns `true` if the frontend
/// asked to abort (quit/terminate) instead of continuing to the error exit.
pub fn on_exception(m: &Machine, err: &EvalError, unhandled: bool) -> bool {
    let Some(session) = active_session() else {
        return false;
    };
    if !session.is_armed()
        || session.is_detached()
        || suppressed()
        || session.abort_flag.load(Ordering::Relaxed)
    {
        return false;
    }
    session.apply_config_updates();
    let want = {
        let filters = session.exception_filters.borrow();
        if unhandled {
            // "all" already had its chance before the condition handler ran;
            // avoid stopping twice when both filters are selected.
            filters.iter().any(|f| f == "uncaught") && !filters.iter().any(|f| f == "all")
        } else {
            filters.iter().any(|f| f == "all")
        }
    };
    if !want {
        return false;
    }
    session.prune_calls(&m.cont, m.debug_tag);
    let expr = m.cur_expr.clone().unwrap_or(Value::Unspecified);
    let msg = err.message().to_string();
    let mut ctx = StopContext::new(
        session.clone(),
        build_frames(&session, m, &expr),
        expr,
        None,
    );
    let mut fe = session.frontend.borrow_mut();
    matches!(
        fe.on_stop(&mut ctx, StopReason::Exception(msg)),
        ResumeAction::Abort
    )
}

// ---------------------------------------------------------------------------
// Stopped-context inspection API

#[derive(Clone)]
pub struct FrameInfo {
    pub id: usize,
    pub name: String,
    pub env: Rc<Env>,
    pub span: Option<SourceSpan>,
    pub tail: bool,
}

#[derive(Clone)]
pub struct WindInfo {
    pub before: String,
    pub after: String,
}

fn truncate_label(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

fn hook_label(hook: &WindHook) -> String {
    match hook {
        WindHook::Thunk(v) => match v {
            Value::Closure(c) => {
                let body = c
                    .body
                    .iter()
                    .map(write_to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                truncate_label(format!("#<procedure {}>", body), 120)
            }
            other => truncate_label(write_to_string(other), 120),
        },
        WindHook::PortEnter(sw) => {
            format!(
                "port-enter ({})",
                if sw.is_input { "input" } else { "output" }
            )
        }
        WindHook::PortLeave(sw) => {
            format!(
                "port-leave ({})",
                if sw.is_input { "input" } else { "output" }
            )
        }
    }
}

fn collect_winds(winds: &WindList) -> Vec<WindInfo> {
    let mut out = Vec::new();
    let mut cur = winds.clone();
    while let Some(node) = cur {
        out.push(WindInfo {
            before: hook_label(&node.wind.before),
            after: hook_label(&node.wind.after),
        });
        cur = node.parent.clone();
    }
    out.reverse();
    out
}

#[derive(Clone)]
pub struct ScopeInfo {
    pub name: String,
    pub variables_reference: i32,
    pub expensive: bool,
}

#[derive(Clone)]
pub struct VariableInfo {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    pub variables_reference: i32,
    pub indexed_variables: Option<usize>,
}

#[derive(Clone)]
pub struct EvaluateInfo {
    pub result: String,
    pub type_name: Option<String>,
    pub variables_reference: i32,
}

enum VarNode {
    Locals {
        env: Rc<Env>,
        #[allow(dead_code)]
        frame: usize,
    },
    Globals {
        env: Rc<Env>,
    },
    Value(Value),
}

struct VarStore {
    next: i32,
    nodes: HashMap<i32, VarNode>,
}

impl VarStore {
    fn new() -> VarStore {
        VarStore {
            next: 1,
            nodes: HashMap::new(),
        }
    }
    fn alloc(&mut self, node: VarNode) -> i32 {
        let id = self.next;
        self.next += 1;
        self.nodes.insert(id, node);
        id
    }
}

pub struct StopContext {
    pub session: Rc<DebugSession>,
    pub frames: Vec<FrameInfo>,
    pub current_expr: Value,
    winds: Vec<WindInfo>,
    cont: Option<Cont>,
    wind_list: Option<WindList>,
    vars: RefCell<VarStore>,
}

impl StopContext {
    fn new(
        session: Rc<DebugSession>,
        frames: Vec<FrameInfo>,
        current_expr: Value,
        machine: Option<&Machine>,
    ) -> StopContext {
        let (winds, cont, wind_list) = match machine {
            Some(m) => (
                collect_winds(&m.winds),
                Some(m.cont.clone()),
                Some(m.winds.clone()),
            ),
            None => (Vec::new(), None, None),
        };
        StopContext {
            session,
            frames,
            current_expr,
            winds,
            cont,
            wind_list,
            vars: RefCell::new(VarStore::new()),
        }
    }

    pub fn winds(&self) -> &[WindInfo] {
        &self.winds
    }

    pub fn has_continuation(&self) -> bool {
        self.cont.is_some() && self.wind_list.is_some()
    }

    pub fn capture_continuation(&self) -> Result<Rc<ContObj>, EvalError> {
        match (&self.cont, &self.wind_list) {
            (Some(cont), Some(winds)) => Ok(Rc::new(ContObj {
                cont: cont.clone(),
                winds: winds.clone(),
            })),
            _ => Err("capture: no continuation available at this stop".into()),
        }
    }

    pub fn frames(&self) -> &[FrameInfo] {
        &self.frames
    }

    pub fn frame(&self, id: usize) -> Option<&FrameInfo> {
        self.frames.iter().find(|f| f.id == id)
    }

    pub fn frame_name(&self, id: usize) -> Option<&str> {
        self.frame(id).map(|f| f.name.as_str())
    }

    fn frame_env(&self, frame: Option<usize>) -> Result<Rc<Env>, EvalError> {
        match frame {
            Some(id) => Ok(self
                .frame(id)
                .ok_or_else(|| format!("invalid frameId: {}", id))?
                .env
                .clone()),
            None => Ok(self.session.root_env.clone()),
        }
    }

    /// Evaluate `expr` in the selected frame's lexical environment (or the
    /// root environment when `frame` is `None`). Debug hooks are suppressed
    /// for the duration.
    pub fn evaluate_at(&self, frame: Option<usize>, expr: &str) -> Result<Value, EvalError> {
        let env = self.frame_env(frame)?;
        self.evaluate_env(&env, expr)
    }

    /// Expand outermost syntax-rules macro uses in `expr` using the selected
    /// frame's lexical environment.
    pub fn expand_at(&self, frame: Option<usize>, expr: &str) -> Result<Value, EvalError> {
        let env = self.frame_env(frame)?;
        let forms =
            reader::read_all_strict_with(expr, ReadOptions::for_dialect(self.session.dialect))
                .map_err(|e| match e {
                    reader::ReadError::Eof => "unexpected end of input".to_string(),
                    reader::ReadError::Msg(m) => m,
                })?;
        if forms.len() != 1 {
            return Err("expand: expected exactly one expression".into());
        }
        crate::eval::macroexpand(&forms[0], &env)
    }

    /// Expand the expression at the current stop.
    pub fn expand_current(&self, frame: Option<usize>) -> Result<Value, EvalError> {
        let env = self.frame_env(frame)?;
        crate::eval::macroexpand(&self.current_expr, &env)
    }

    pub fn evaluate_env(&self, env: &Rc<Env>, expr: &str) -> Result<Value, EvalError> {
        let forms =
            reader::read_all_strict_with(expr, ReadOptions::for_dialect(self.session.dialect))
                .map_err(|e| match e {
                    reader::ReadError::Eof => "unexpected end of input".to_string(),
                    reader::ReadError::Msg(m) => m,
                })?;
        if forms.is_empty() {
            return Err("empty expression".into());
        }
        with_suppressed(env, || crate::eval::eval_program(forms, env))
    }

    pub fn scopes(&self, frame_id: usize) -> Result<Vec<ScopeInfo>, EvalError> {
        let frame = self
            .frame(frame_id)
            .ok_or_else(|| format!("invalid frameId: {}", frame_id))?;
        let mut store = self.vars.borrow_mut();
        let locals_ref = store.alloc(VarNode::Locals {
            env: frame.env.clone(),
            frame: frame_id,
        });
        let globals_ref = store.alloc(VarNode::Globals {
            env: self.session.root_env.clone(),
        });
        Ok(vec![
            ScopeInfo {
                name: "Locals".into(),
                variables_reference: locals_ref,
                expensive: false,
            },
            ScopeInfo {
                name: "Globals".into(),
                variables_reference: globals_ref,
                expensive: true,
            },
        ])
    }

    fn alloc_value(&self, v: Value) -> i32 {
        if !is_expandable(&v) {
            return 0;
        }
        self.vars.borrow_mut().alloc(VarNode::Value(v))
    }

    fn variable_from_value(&self, name: String, v: &Value) -> VariableInfo {
        VariableInfo {
            name,
            value: preview(v),
            type_name: Some(type_name(v)),
            variables_reference: self.alloc_value(v.clone()),
            indexed_variables: indexed_len(v),
        }
    }

    pub fn variables(&self, reference: i32) -> Result<Vec<VariableInfo>, EvalError> {
        let node = {
            let store = self.vars.borrow();
            match store.nodes.get(&reference) {
                Some(VarNode::Locals { env, frame }) => VarNode::Locals {
                    env: env.clone(),
                    frame: *frame,
                },
                Some(VarNode::Globals { env }) => VarNode::Globals { env: env.clone() },
                Some(VarNode::Value(v)) => VarNode::Value(v.clone()),
                None => return Err(format!("invalid variablesReference: {}", reference).into()),
            }
        };
        match node {
            VarNode::Locals { env, .. } => Ok(self.env_variables(&env, true)),
            VarNode::Globals { env } => Ok(self.env_variables(&env, false)),
            VarNode::Value(v) => Ok(self.value_variables(&v)),
        }
    }

    fn env_variables(&self, env: &Rc<Env>, chain: bool) -> Vec<VariableInfo> {
        let mut seen = HashSet::new();
        let mut bindings: Vec<(String, Rc<RefCell<Value>>)> = Vec::new();
        let mut cur = Some(env.clone());
        while let Some(e) = cur {
            // Locals are the lexical frames below the global environment;
            // the global frame is exposed separately by the Globals scope.
            if chain && Rc::ptr_eq(&e, &self.session.root_env) {
                break;
            }
            let vars = e.vars.borrow();
            let mut entries: Vec<(String, Rc<RefCell<Value>>)> = vars
                .iter()
                .map(|(s, loc)| (display_name(*s), loc.clone()))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, loc) in entries {
                if seen.insert(name.clone()) {
                    bindings.push((name, loc));
                }
            }
            if !chain {
                break;
            }
            cur = e.parent.clone();
        }
        bindings.sort_by(|a, b| a.0.cmp(&b.0));
        bindings
            .into_iter()
            .map(|(name, loc)| {
                let v = loc.borrow().clone();
                self.variable_from_value(name, &v)
            })
            .collect()
    }

    fn value_variables(&self, v: &Value) -> Vec<VariableInfo> {
        let mut out = Vec::new();
        match v {
            Value::Pair(_) => {
                let mut seen = HashSet::new();
                let mut cur = v.clone();
                let mut idx = 0usize;
                loop {
                    match cur {
                        Value::Pair(ref p) => {
                            let ptr = Rc::as_ptr(p) as *const () as usize;
                            if !seen.insert(ptr) {
                                out.push(VariableInfo {
                                    name: format!("[{}]", idx),
                                    value: "<cycle>".into(),
                                    type_name: None,
                                    variables_reference: 0,
                                    indexed_variables: None,
                                });
                                break;
                            }
                            let (head, tail) = {
                                let b = p.borrow();
                                (b.0.clone(), b.1.clone())
                            };
                            out.push(self.variable_from_value(format!("[{}]", idx), &head));
                            idx += 1;
                            if idx >= 1000 {
                                out.push(VariableInfo {
                                    name: "...".into(),
                                    value: "<list truncated>".into(),
                                    type_name: None,
                                    variables_reference: 0,
                                    indexed_variables: None,
                                });
                                break;
                            }
                            cur = tail;
                        }
                        Value::Nil => break,
                        other => {
                            out.push(self.variable_from_value(".tail".into(), &other));
                            break;
                        }
                    }
                }
            }
            Value::Vector(vec) => {
                let items: Vec<Value> = vec.borrow().clone();
                for (i, item) in items.iter().take(1000).enumerate() {
                    out.push(self.variable_from_value(format!("[{}]", i), item));
                }
            }
            Value::Bytevector(bytes) => {
                let items: Vec<u8> = bytes.borrow().clone();
                for (i, b) in items.iter().take(1000).enumerate() {
                    let val = Value::Int(BigInt::from(*b));
                    out.push(self.variable_from_value(format!("[{}]", i), &val));
                }
            }
            Value::Values(vals) => {
                for (i, item) in vals.iter().take(1000).enumerate() {
                    out.push(self.variable_from_value(format!("[{}]", i), item));
                }
            }
            Value::Record(rec) => {
                let rtd = rec.rtd.borrow().clone();
                let mut names = Vec::new();
                collect_field_names(&rtd, &mut names);
                let fields: Vec<Value> = rec.fields.borrow().clone();
                for (i, field) in fields.iter().enumerate() {
                    let name = names
                        .get(i)
                        .map(|s| sym_str(*s))
                        .unwrap_or_else(|| format!("[{}]", i));
                    out.push(self.variable_from_value(name, field));
                }
            }
            Value::Hashtable(ht) => {
                let entries: Vec<(Value, Value)> = ht.entries.borrow().clone();
                for (i, (k, v)) in entries.iter().enumerate().take(1000) {
                    let key = preview(k);
                    out.push(self.variable_from_value(format!("[{}] {}", i, key), v));
                }
            }
            _ => {}
        }
        out
    }

    pub fn set_variable(
        &self,
        reference: i32,
        name: &str,
        value_expr: &str,
    ) -> Result<VariableInfo, EvalError> {
        let new_val = parse_value(value_expr, self.session.dialect)?;
        let node = {
            let store = self.vars.borrow();
            match store.nodes.get(&reference) {
                Some(VarNode::Locals { env, frame }) => VarNode::Locals {
                    env: env.clone(),
                    frame: *frame,
                },
                Some(VarNode::Globals { env }) => VarNode::Globals { env: env.clone() },
                Some(VarNode::Value(v)) => VarNode::Value(v.clone()),
                None => return Err(format!("invalid variablesReference: {}", reference).into()),
            }
        };
        match node {
            VarNode::Locals { env, .. } => {
                let loc = find_local_location(&env, name, &self.session.root_env)
                    .ok_or_else(|| format!("no such local variable: {}", name))?;
                *loc.borrow_mut() = new_val.clone();
                Ok(self.variable_from_value(name.to_string(), &new_val))
            }
            VarNode::Globals { env } => {
                let loc = find_location(&env, name, false)
                    .ok_or_else(|| format!("no such global variable: {}", name))?;
                *loc.borrow_mut() = new_val.clone();
                Ok(self.variable_from_value(name.to_string(), &new_val))
            }
            VarNode::Value(root) => {
                assign_child(&root, name, new_val.clone())?;
                Ok(self.variable_from_value(name.to_string(), &new_val))
            }
        }
    }

    pub fn evaluate_info(
        &self,
        frame: Option<usize>,
        expr: &str,
    ) -> Result<EvaluateInfo, EvalError> {
        let v = self.evaluate_at(frame, expr)?;
        Ok(EvaluateInfo {
            result: preview(&v),
            type_name: Some(type_name(&v)),
            variables_reference: self.alloc_value(v),
        })
    }

    pub fn value_ref(&self, v: Value) -> (String, Option<String>, i32) {
        let ref_id = self.alloc_value(v.clone());
        (preview(&v), Some(type_name(&v)), ref_id)
    }

    /// Completion candidates visible at `frame` (or the root environment)
    /// whose name starts with `prefix`. Used by DAP `completions`.
    pub fn completion_candidates(&self, frame: Option<usize>, prefix: &str) -> Vec<String> {
        let env = frame
            .and_then(|id| self.frame(id))
            .map(|f| f.env.clone())
            .unwrap_or_else(|| self.session.root_env.clone());
        let mut out = HashSet::new();
        let mut cur = Some(env);
        while let Some(e) = cur {
            for s in e.vars.borrow().keys() {
                let name = display_name(*s);
                if !name.contains(' ') && name.starts_with(prefix) {
                    out.insert(name);
                }
            }
            for s in e.macros.borrow().keys() {
                let name = display_name(*s);
                if !name.contains(' ') && name.starts_with(prefix) {
                    out.insert(name);
                }
            }
            cur = e.parent.clone();
        }
        for kw in crate::env::KEYWORDS {
            if kw.starts_with(prefix) {
                out.insert((*kw).to_string());
            }
        }
        let mut v: Vec<String> = out.into_iter().collect();
        v.sort();
        v.truncate(200);
        v
    }
}

fn find_local_location(env: &Rc<Env>, name: &str, root: &Rc<Env>) -> Option<Rc<RefCell<Value>>> {
    let mut cur = Some(env.clone());
    while let Some(e) = cur {
        if Rc::ptr_eq(&e, root) {
            break;
        }
        {
            let vars = e.vars.borrow();
            for (s, loc) in vars.iter() {
                if display_name(*s) == name {
                    return Some(loc.clone());
                }
            }
        }
        cur = e.parent.clone();
    }
    None
}

fn find_location(env: &Rc<Env>, name: &str, chain: bool) -> Option<Rc<RefCell<Value>>> {
    let mut cur = Some(env.clone());
    while let Some(e) = cur {
        {
            let vars = e.vars.borrow();
            for (s, loc) in vars.iter() {
                if display_name(*s) == name {
                    return Some(loc.clone());
                }
            }
        }
        if !chain {
            break;
        }
        cur = e.parent.clone();
    }
    None
}

fn parse_value(src: &str, dialect: Dialect) -> Result<Value, EvalError> {
    let mut forms = reader::read_all_strict_with(src, ReadOptions::for_dialect(dialect)).map_err(
        |e| match e {
            reader::ReadError::Eof => "unexpected end of input".to_string(),
            reader::ReadError::Msg(m) => m,
        },
    )?;
    if forms.len() != 1 {
        return Err("expected exactly one datum".into());
    }
    Ok(forms.remove(0))
}

fn assign_child(root: &Value, name: &str, new_val: Value) -> Result<(), EvalError> {
    let idx = name
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .and_then(|s| s.parse::<usize>().ok());
    match root {
        Value::Pair(_) => {
            if let Some(i) = idx {
                let mut cur = root.clone();
                let mut n = 0;
                let mut seen = HashSet::new();
                loop {
                    match cur {
                        Value::Pair(ref p) => {
                            if !seen.insert(Rc::as_ptr(p) as *const () as usize) {
                                return Err("cannot assign into a cyclic list".into());
                            }
                            let next = {
                                let mut b = p.borrow_mut();
                                if n == i {
                                    b.0 = new_val;
                                    return Ok(());
                                }
                                b.1.clone()
                            };
                            cur = next;
                            n += 1;
                        }
                        _ => return Err(format!("index out of range: {}", name).into()),
                    }
                }
            } else if name == ".tail" {
                // Walk to the last pair of the spine and replace its cdr.
                let mut cur = root.clone();
                let mut seen = HashSet::new();
                loop {
                    match cur {
                        Value::Pair(ref p) => {
                            if !seen.insert(Rc::as_ptr(p) as *const () as usize) {
                                return Err("cannot assign into a cyclic list".into());
                            }
                            let next = p.borrow().1.clone();
                            if !matches!(next, Value::Pair(_)) {
                                p.borrow_mut().1 = new_val;
                                return Ok(());
                            }
                            cur = next;
                        }
                        _ => return Err("not a pair".into()),
                    }
                }
            } else {
                Err(format!("unknown field: {}", name).into())
            }
        }
        Value::Vector(vec) => {
            let i = idx.ok_or_else(|| format!("unknown field: {}", name))?;
            let mut b = vec.borrow_mut();
            if i >= b.len() {
                return Err(format!("index out of range: {}", name).into());
            }
            b[i] = new_val;
            Ok(())
        }
        Value::Bytevector(bytes) => {
            let i = idx.ok_or_else(|| format!("unknown field: {}", name))?;
            let n = match new_val {
                Value::Int(ref bi) => {
                    use num_traits::ToPrimitive;
                    bi.to_u8()
                        .ok_or_else(|| "value is not a byte".to_string())?
                }
                _ => return Err("value is not a byte".into()),
            };
            let mut b = bytes.borrow_mut();
            if i >= b.len() {
                return Err(format!("index out of range: {}", name).into());
            }
            b[i] = n;
            Ok(())
        }
        Value::Record(rec) => {
            let rtd = rec.rtd.borrow().clone();
            let mut names = Vec::new();
            collect_field_names(&rtd, &mut names);
            let i = idx.or_else(|| names.iter().position(|s| sym_str(*s) == name));
            let Some(i) = i else {
                return Err(format!("unknown field: {}", name).into());
            };
            let mut fields = rec.fields.borrow_mut();
            if i >= fields.len() {
                return Err(format!("index out of range: {}", name).into());
            }
            fields[i] = new_val;
            Ok(())
        }
        _ => Err("value has no expandable children".into()),
    }
}

pub fn is_expandable(v: &Value) -> bool {
    matches!(
        v,
        Value::Pair(_)
            | Value::Vector(_)
            | Value::Bytevector(_)
            | Value::Values(_)
            | Value::Record(_)
            | Value::Hashtable(_)
    )
}

fn collect_field_names(rtd: &Rc<crate::records::RecordType>, out: &mut Vec<Sym>) {
    if let Some(parent) = &rtd.parent {
        collect_field_names(parent, out);
    }
    out.extend(rtd.fields.iter().copied());
}

fn indexed_len(v: &Value) -> Option<usize> {
    match v {
        Value::Vector(vec) => Some(vec.borrow().len()),
        Value::Bytevector(b) => Some(b.borrow().len()),
        Value::Values(vals) => Some(vals.len()),
        Value::Pair(_) => list_to_vec(v).map(|(items, tail)| {
            let extra = if tail.is_nil() { 0 } else { 1 };
            items.len() + extra
        }),
        _ => None,
    }
}

fn type_name(v: &Value) -> String {
    match v {
        Value::Nil => "nil",
        Value::Bool(_) => "boolean",
        Value::Int(_) | Value::Rational(_) | Value::Real(_) | Value::Complex(_) => "number",
        Value::Char(_) => "char",
        Value::Str(_) => "string",
        Value::Symbol(_) => "symbol",
        Value::Pair(_) => "pair",
        Value::Vector(_) => "vector",
        Value::Bytevector(_) => "bytevector",
        Value::Primitive(_) | Value::Closure(_) | Value::Continuation(_) => "procedure",
        Value::Port(_) => "port",
        Value::Eof => "eof",
        Value::Unspecified => "unspecified",
        Value::Unassigned => "unassigned",
        Value::Promise(_) => "promise",
        Value::Values(_) => "values",
        Value::Env(_) => "environment",
        Value::RecordType(_) | Value::Record(_) | Value::ConstructorDescriptor(_) => "record",
        Value::Hashtable(_) => "hashtable",
        Value::Condition(_) => "condition",
        Value::Syntax(_) => "syntax",
        Value::VariableTransformer(_) => "procedure",
    }
    .into()
}

/// Short human-readable preview; bounded so huge/cyclic data does not blow
/// up the protocol frame.
fn preview(v: &Value) -> String {
    let mut out = String::new();
    write_preview(v, 0, &mut out);
    if out.chars().count() > 400 {
        let mut s: String = out.chars().take(400).collect();
        s.push('…');
        s
    } else {
        out
    }
}

fn write_preview(v: &Value, depth: usize, out: &mut String) {
    if out.chars().count() > 400 {
        return;
    }
    match v {
        Value::Pair(_) => {
            if depth >= 3 {
                out.push_str("(…)");
                return;
            }
            out.push('(');
            let mut seen = HashSet::new();
            let mut cur = v.clone();
            let mut count = 0usize;
            while let Value::Pair(ref p) = cur {
                let ptr = Rc::as_ptr(p) as *const () as usize;
                if !seen.insert(ptr) {
                    out.push('…');
                    break;
                }
                let (head, tail) = {
                    let b = p.borrow();
                    (b.0.clone(), b.1.clone())
                };
                if count > 0 {
                    out.push(' ');
                }
                write_preview(&head, depth + 1, out);
                count += 1;
                if count >= 16 {
                    out.push_str(" …");
                    break;
                }
                if matches!(tail, Value::Pair(_)) {
                    cur = tail;
                } else if tail.is_nil() {
                    break;
                } else {
                    out.push_str(" . ");
                    write_preview(&tail, depth + 1, out);
                    break;
                }
            }
            out.push(')');
        }
        Value::Vector(vec) => {
            if depth >= 3 {
                out.push_str("#(…)");
                return;
            }
            out.push_str("#(");
            let b = vec.borrow();
            for (i, item) in b.iter().take(16).enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_preview(item, depth + 1, out);
            }
            if b.len() > 16 {
                out.push_str(" …");
            }
            out.push(')');
        }
        _ => out.push_str(&write_to_string(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_conditions() {
        assert!(hit_condition_met(1, None));
        assert!(hit_condition_met(5, Some("5")));
        assert!(!hit_condition_met(4, Some("5")));
        assert!(hit_condition_met(5, Some(">=5")));
        assert!(hit_condition_met(6, Some(">=5")));
        assert!(!hit_condition_met(6, Some("==5")));
        assert!(hit_condition_met(10, Some("%5")));
        assert!(!hit_condition_met(10, Some("%3")));
    }

    #[test]
    fn preview_is_bounded() {
        let mut v = Value::Nil;
        for i in 0..10000 {
            v = crate::value::cons(Value::Int(BigInt::from(i)), v);
        }
        let p = preview(&v);
        assert!(p.chars().count() <= 401);
        assert!(p.ends_with("…)") || p.ends_with('…') || p.len() < 500);
    }
}

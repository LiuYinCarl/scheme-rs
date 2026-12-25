//! Debugger session state: active-session storage, breakpoints, stepping,
//! configuration mailbox and the frontend interface.

use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::context::StopContext;
use crate::dialect::Dialect;
use crate::env::Env;
use crate::error::EvalError;
use crate::eval::{Cont, ContObj, Machine};
use crate::printer::write_to_string;
use crate::reader::{self, ReadOptions};
use crate::source_map::{SourceMap, SourceSpan};
use crate::value::Value;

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
    pub(super) static ACTIVE: RefCell<Option<Rc<DebugSession>>> = const { RefCell::new(None) };
    /// Cheap fast-path flag mirroring `ACTIVE.is_some()`. Checked on every
    /// push/eval hook when no debugger is attached.
    static ACTIVE_FLAG: Cell<bool> = const { Cell::new(false) };
    static SUPPRESS: Cell<u32> = const { Cell::new(0) };
    static NEXT_TAG: Cell<u64> = const { Cell::new(1) };
}

pub(super) fn next_tag() -> u64 {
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

pub(super) fn any_session() -> bool {
    ACTIVE_FLAG.with(|c| c.get())
}

pub(super) fn active_session() -> Option<Rc<DebugSession>> {
    if !any_session() {
        return None;
    }
    ACTIVE.with(|c| c.borrow().clone())
}

pub(super) fn suppressed() -> bool {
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
pub(super) struct CallEntry {
    /// Pointer id of the continuation the call returns to (0 for the empty
    /// continuation). Used to prune frames and to detect tail-call
    /// replacement.
    pub(super) return_cont: usize,
    /// Machine/run that created this entry. Only meaningful for top-level
    /// calls (return_cont == 0), which have no continuation frame to key
    /// their lifetime.
    pub(super) run_tag: u64,
    pub(super) caller_env: Option<Rc<Env>>,
    pub(super) call_span: Option<SourceSpan>,
    pub(super) name: String,
    pub(super) tail: bool,
}

#[derive(Clone)]
pub struct CallRecord {
    pub name: String,
    pub span: Option<SourceSpan>,
    pub tail: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StepMode {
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
    pub(super) breakpoints: RefCell<Vec<Breakpoint>>,
    pub(super) function_breakpoints: RefCell<Vec<FunctionBreakpoint>>,
    /// Function-breakpoint ids that fired on the current call; consumed by
    /// the next Eval event (once parameters are bound and body starts).
    pub(super) pending_fn_stops: RefCell<Vec<i64>>,
    pub(super) exception_filters: RefCell<Vec<String>>,
    pub(super) stop_on_entry: bool,
    pub(super) entry_stopped: Cell<bool>,
    step: RefCell<StepState>,
    /// Breakpoints at the line where we just stopped are suppressed until
    /// evaluation reaches a different source line (avoids stopping again on
    /// nested/synthesized expressions of the same form).
    pub(super) bp_suppress: RefCell<Option<(Rc<str>, u32)>>,
    pub(super) calls: RefCell<Vec<CallEntry>>,
    pub(super) call_history: RefCell<VecDeque<CallRecord>>,
    pub(super) pending_jump: RefCell<Option<(Rc<ContObj>, Value)>>,
    pub(super) frontend: RefCell<Box<dyn DebugFrontend>>,
    pub(super) pause_flag: Arc<AtomicBool>,
    pub(super) abort_flag: Arc<AtomicBool>,
    pub(super) config_mailbox: RefCell<Option<Arc<ConfigMailbox>>>,
    /// Live attach starts with a passive (unarmed) pre-session that only
    /// tracks the current location and call stack; arming it activates full
    /// breakpoint/step/stack behavior. Normal sessions start armed.
    pub(super) armed: Arc<AtomicBool>,
    /// Set by a live-attach frontend on detach; hooks become inert while the
    /// program keeps running under the same interpreter.
    pub(super) detached: Cell<bool>,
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

    pub(super) fn apply_config_updates(&self) {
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

    pub(super) fn take_pending_jump(&self) -> Option<(Rc<ContObj>, Value)> {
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

    pub(super) fn clear_step(&self) {
        self.step.borrow_mut().mode = StepMode::None;
    }

    pub(super) fn set_step(
        &self,
        mode: StepMode,
        base_loc: Option<(Rc<str>, u32)>,
        base_depth: usize,
    ) {
        let mut s = self.step.borrow_mut();
        s.mode = mode;
        s.base_loc = base_loc;
        s.base_depth = base_depth;
    }

    pub(super) fn check_step(&self, loc: Option<&(Rc<str>, u32)>, depth: usize) -> bool {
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

    pub(super) fn prune_calls(&self, cont: &Cont, run_tag: u64) {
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

    pub(super) fn check_breakpoints(&self, m: &Machine, env: &Rc<Env>) -> Option<Vec<i64>> {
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

pub(super) fn hit_condition_met(hits: u32, cond: Option<&str>) -> bool {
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

pub(super) fn eval_condition(
    cond: &str,
    env: &Rc<Env>,
    dialect: Dialect,
) -> Result<Value, EvalError> {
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
pub(super) fn interpolate_log_message(msg: &str, env: &Rc<Env>, dialect: Dialect) -> String {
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
}

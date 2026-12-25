//! Evaluator hooks: frame snapshots, breakpoint/step stops, call-stack
//! tracking and uncaught-exception stops.

use std::rc::Rc;
use std::sync::atomic::Ordering;

use super::context::{FrameInfo, StopContext};
use super::session::{
    abort_error, active_session, any_session, eval_condition, hit_condition_met,
    interpolate_log_message, next_tag, suppressed, CallEntry, CallRecord, DebugFrame, DebugSession,
    FunctionBreakpoint, ResumeAction, StepMode, StopReason, ACTIVE,
};
use crate::env::{resolve, Env, Meaning};
use crate::error::EvalError;
use crate::eval::{Cont, Machine};
use crate::value::{display_name, Value};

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

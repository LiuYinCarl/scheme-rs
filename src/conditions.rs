//! R6RS conditions and the bridge between Rust evaluation errors and the
//! Scheme exception handler stack.
//!
//! Compound conditions (`(condition c1 c2 ...)`) are `Value::Condition`
//! holding their simple conditions. The public API (`condition?`,
//! `condition-predicate`, `condition-accessor`, `raise`, `guard`, the
//! standard condition types) is written in Scheme in
//! `src/prelude/conditions.scm`.
//!
//! Rust-level evaluation errors are *not* typed conditions; when a handler is
//! installed they are turned into an `&error` + `&message` compound and the
//! innermost handler is invoked from [`handle_runtime_error`]. Without a
//! handler they keep propagating as the interpreter's ordinary error string.

use std::cell::RefCell;
use std::rc::Rc;

use crate::env::{lookup_var, Env};
use crate::value::{intern, Value};

pub const NAMES: &[&str] = &[
    "%%make-compound-condition",
    "%%compound-condition?",
    "%%compound-simples",
    "%%uncaught",
];

pub fn is_primitive(name: &str) -> bool {
    NAMES.contains(&name)
}

const HANDLERS: &str = "%%handlers";

pub fn handler_stack(env: &Rc<Env>) -> Value {
    lookup_var(env, intern(HANDLERS))
        .map(|l| l.borrow().clone())
        .unwrap_or(Value::Nil)
}

pub fn set_handler_stack(env: &Rc<Env>, v: Value) {
    if let Some(l) = lookup_var(env, intern(HANDLERS)) {
        *l.borrow_mut() = v;
    }
}

pub fn dispatch(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "%%make-compound-condition" => {
            let simples = crate::value::proper_list(&args[0])
                .ok_or_else(|| "condition: expected a list of conditions".to_string())?;
            Ok(Value::Condition(Rc::new(RefCell::new(simples))))
        }
        "%%compound-condition?" => Ok(Value::Bool(matches!(&args[0], Value::Condition(_)))),
        "%%compound-simples" => match &args[0] {
            Value::Condition(s) => Ok(crate::value::list_from_vec(s.borrow().clone())),
            _ => Err("condition-simples: not a compound condition".into()),
        },
        "%%uncaught" => Err(format!(
            "uncaught exception: {}",
            crate::printer::write_to_string(&args[0])
        )),
        _ => Err(format!("unbound variable: {}", name)),
    }
}

/// Route a Rust evaluation error to the innermost Scheme exception handler.
///
/// Returns `None` when no handler is installed (the caller then propagates the
/// error as before). When a handler escapes (as `guard`'s always does) the
/// nested evaluation returns the value the escape produced.
pub fn handle_runtime_error(msg: &str) -> Option<Result<Value, String>> {
    let env = crate::builtins::global_env();
    let stack = handler_stack(&env);
    let (handler, rest) = match &stack {
        Value::Pair(p) => {
            let b = p.borrow();
            (b.0.clone(), b.1.clone())
        }
        _ => return None,
    };
    // The handler runs with the outer handler stack installed.
    set_handler_stack(&env, rest);
    let condition = error_condition(msg, &env);
    Some(crate::eval::run(crate::eval::State::Apply(
        handler,
        vec![condition],
    )))
}

/// Build `(condition &error &message)` for an internal error message.
fn error_condition(msg: &str, env: &Rc<Env>) -> Value {
    let (kind, text) = crate::error::split(msg);
    let type_ctor = match kind {
        "assertion" => "make-assertion-violation",
        "lexical" => "make-lexical-violation",
        "syntax" => "make-syntax-violation",
        "i/o" => "make-i/o-error",
        _ => "make-error",
    };
    let mut simples = Vec::new();
    if let Some(ctor_loc) = lookup_var(env, intern(type_ctor)) {
        let ctor = ctor_loc.borrow().clone();
        let ctor_args = if type_ctor == "make-syntax-violation" {
            vec![Value::Bool(false), Value::Bool(false)]
        } else {
            vec![]
        };
        if let Ok(v) = crate::eval::run(crate::eval::State::Apply(ctor, ctor_args)) {
            simples.push(v);
        }
    }
    if let Some(make_message) = lookup_var(env, intern("make-message-condition")) {
        let ctor = make_message.borrow().clone();
        let text = Value::Str(Rc::new(RefCell::new(text.to_string())));
        if let Ok(v) = crate::eval::run(crate::eval::State::Apply(ctor, vec![text])) {
            simples.push(v);
        }
    }
    if simples.is_empty() {
        // No condition library (e.g. a bare R5RS environment): fall back to a
        // bare message so callers still see something useful.
        Value::Str(Rc::new(RefCell::new(msg.to_string())))
    } else {
        Value::Condition(Rc::new(RefCell::new(simples)))
    }
}

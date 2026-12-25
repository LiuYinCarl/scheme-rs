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

use crate::error::EvalError;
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

pub fn dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    crate::builtins::arity(name, args, 1)?;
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
        )
        .into()),
        _ => Err(format!("unbound variable: {}", name).into()),
    }
}

// Extra condition-constructor data recorded by the failing operation
// (port / filename / character / position), consumed when the condition is
// built for the innermost handler.
thread_local! {
    static IO_DATA: RefCell<Option<Vec<Value>>> = const { RefCell::new(None) };
}

pub fn set_io_data(data: Vec<Value>) {
    IO_DATA.with(|d| *d.borrow_mut() = Some(data));
}

fn take_io_data() -> Option<Vec<Value>> {
    IO_DATA.with(|d| d.borrow_mut().take())
}

/// Route a Rust evaluation error to the innermost Scheme exception handler.
///
/// Returns `None` when no handler is installed (the caller then propagates the
/// error as before). When a handler escapes (as `guard`'s always does) the
/// nested evaluation returns the value the escape produced.
pub fn handle_runtime_error(msg: &EvalError, env: &Rc<Env>) -> Option<Result<Value, EvalError>> {
    let stack = handler_stack(env);
    let (handler, rest) = match &stack {
        Value::Pair(p) => {
            let b = p.borrow();
            (b.0.clone(), b.1.clone())
        }
        _ => return None,
    };
    // The handler runs with the outer handler stack installed.
    set_handler_stack(env, rest);
    let condition = error_condition(msg, env);
    Some(crate::eval::run_with_root(
        crate::eval::State::Apply(handler, vec![condition]),
        Some(crate::env::root_of(env)),
    ))
}

/// Build `(condition <typed> &message)` for an internal error message.
/// I/O errors map to the fine-grained `&i/o-*` condition types, with the
/// port/filename/character recorded by the failing operation when available.
fn error_condition(msg: &EvalError, env: &Rc<Env>) -> Value {
    use crate::error::ErrorKind;
    let text = msg.message();
    let type_ctor = match msg.kind() {
        ErrorKind::Assertion => "make-assertion-violation",
        ErrorKind::Lexical => "make-lexical-violation",
        ErrorKind::Syntax => "make-syntax-violation",
        ErrorKind::Io => "make-i/o-error",
        ErrorKind::IoRead => "make-i/o-read-error",
        ErrorKind::IoWrite => "make-i/o-write-error",
        ErrorKind::IoPort => "make-i/o-port-error",
        ErrorKind::IoDecoding => "make-i/o-decoding-error",
        ErrorKind::IoEncoding => "make-i/o-encoding-error",
        ErrorKind::IoFilename => "make-i/o-filename-error",
        ErrorKind::IoFileAlreadyExists => "make-i/o-file-already-exists-error",
        ErrorKind::IoFileDoesNotExist => "make-i/o-file-does-not-exist-error",
        ErrorKind::IoFileProtection => "make-i/o-file-protection-error",
        ErrorKind::IoInvalidPosition => "make-i/o-invalid-position-error",
        _ => "make-error",
    };
    let mut simples = Vec::new();
    let ctor_args = match type_ctor {
        "make-syntax-violation" => vec![Value::Bool(false), Value::Bool(false)],
        "make-i/o-error" | "make-i/o-read-error" | "make-i/o-write-error" => vec![],
        _ if type_ctor.starts_with("make-i/o") => match take_io_data() {
            Some(data) => match type_ctor {
                "make-i/o-encoding-error" => {
                    let mut a = vec![data.first().cloned().unwrap_or(Value::Bool(false))];
                    if let Some(c) = data.get(1) {
                        a.push(c.clone());
                    }
                    a
                }
                "make-i/o-invalid-position-error" => data,
                _ => vec![data.first().cloned().unwrap_or(Value::Bool(false))],
            },
            // No recorded data (e.g. an error raised on a bare bytevector):
            // pad to the constructor's arity with #f.
            None => match type_ctor {
                "make-i/o-encoding-error" => vec![Value::Bool(false), Value::Bool(false)],
                _ => vec![Value::Bool(false)],
            },
        },
        _ => vec![],
    };
    if let Some(ctor_loc) = lookup_var(env, intern(type_ctor)) {
        let ctor = ctor_loc.borrow().clone();
        if let Ok(v) = crate::eval::run_with_root(
            crate::eval::State::Apply(ctor, ctor_args),
            Some(crate::env::root_of(env)),
        ) {
            simples.push(v);
        }
    }
    if let Some(make_message) = lookup_var(env, intern("make-message-condition")) {
        let ctor = make_message.borrow().clone();
        let text = Value::Str(Rc::new(RefCell::new(text.to_string())));
        if let Ok(v) = crate::eval::run_with_root(
            crate::eval::State::Apply(ctor, vec![text]),
            Some(crate::env::root_of(env)),
        ) {
            simples.push(v);
        }
    }
    if simples.is_empty() {
        // No condition library (e.g. a bare R5RS environment): fall back to a
        // bare message so callers still see something useful.
        Value::Str(Rc::new(RefCell::new(msg.message().to_string())))
    } else {
        Value::Condition(Rc::new(RefCell::new(simples)))
    }
}

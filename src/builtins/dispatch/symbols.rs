//! Primitive dispatch group: symbols.

use super::super::*;
use super::dispatch_chars;
use crate::error::EvalError;

pub(super) fn dispatch_symbols(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- symbols
        "symbol?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Symbol(_))))
        }
        "symbol->string" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Symbol(s) => ret(make_string(sym_str(*s))),
                _ => Err("symbol->string: not a symbol".into()),
            }
        }
        "string->symbol" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            ret(Value::Symbol(intern(&t)))
        }

        _ => dispatch_chars(m, name, args),
    }
}

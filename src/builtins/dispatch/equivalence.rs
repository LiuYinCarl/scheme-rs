//! Primitive dispatch group: equivalence.

use super::dispatch_pairs;
use crate::builtins::{arity, assert_err, boolv, ret};
use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::printer::write_to_string;
use crate::value::{scm_eq, scm_equal, scm_eqv, Value};

pub(super) fn dispatch_equivalence(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- equivalence
        "eq?" => {
            arity(name, &args, 2)?;
            ret(boolv(scm_eq(&args[0], &args[1])))
        }
        "eqv?" => {
            arity(name, &args, 2)?;
            ret(boolv(scm_eqv(&args[0], &args[1])))
        }
        "equal?" => {
            arity(name, &args, 2)?;
            ret(boolv(scm_equal(&args[0], &args[1])))
        }
        "boolean=?" => {
            if args.len() < 2 {
                return Err("boolean=?: needs at least two arguments".into());
            }
            let first = match &args[0] {
                Value::Bool(b) => *b,
                other => {
                    return Err(assert_err(format!(
                        "boolean=?: not a boolean: {}",
                        write_to_string(other)
                    )))
                }
            };
            for a in &args[1..] {
                match a {
                    Value::Bool(b) => {
                        if *b != first {
                            return ret(Value::Bool(false));
                        }
                    }
                    other => {
                        return Err(assert_err(format!(
                            "boolean=?: not a boolean: {}",
                            write_to_string(other)
                        )))
                    }
                }
            }
            ret(Value::Bool(true))
        }
        "symbol=?" => {
            if args.len() < 2 {
                return Err("symbol=?: needs at least two arguments".into());
            }
            let first = match &args[0] {
                Value::Symbol(s) => *s,
                other => {
                    return Err(assert_err(format!(
                        "symbol=?: not a symbol: {}",
                        write_to_string(other)
                    )))
                }
            };
            for a in &args[1..] {
                match a {
                    Value::Symbol(s) => {
                        if *s != first {
                            return ret(Value::Bool(false));
                        }
                    }
                    other => {
                        return Err(assert_err(format!(
                            "symbol=?: not a symbol: {}",
                            write_to_string(other)
                        )))
                    }
                }
            }
            ret(Value::Bool(true))
        }

        _ => dispatch_pairs(m, name, args),
    }
}

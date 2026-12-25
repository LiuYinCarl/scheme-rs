//! Primitive dispatch group: misc.

use std::rc::Rc;

use super::dispatch_extensions;
use crate::builtins::{arity, boolv, ret};
use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::value::Value;

pub(super) fn dispatch_misc(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- misc
        "not" => {
            arity(name, &args, 1)?;
            ret(boolv(!args[0].is_truthy()))
        }
        "boolean?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Bool(_))))
        }
        "unspecified?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Unspecified)))
        }
        "make-variable-transformer" => {
            arity(name, &args, 1)?;
            ret(Value::VariableTransformer(Rc::new(args[0].clone())))
        }

        _ => dispatch_extensions(m, name, args),
    }
}

//! Primitive dispatch group: vectors.

use std::rc::Rc;

use super::dispatch_control;
use crate::builtins::{
    arity, arity_range, assert_err, boolv, list_from_vec, ret, want_usize, want_usize_as, want_vec,
};
use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::value::{proper_list, Value};

pub(super) fn dispatch_vectors(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- vectors
        "vector?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Vector(_))))
        }
        "make-vector" => {
            arity_range(name, &args, 1, 2)?;
            let k = want_usize_as(name, "length", &args[0])?;
            let fill = if args.len() == 2 {
                args[1].clone()
            } else {
                Value::Int(num_bigint::BigInt::from(0))
            };
            ret(Value::Vector(Rc::new(crate::value::VectorObj::new(
                vec![fill; k],
            ))))
        }
        "vector" => ret(Value::Vector(Rc::new(crate::value::VectorObj::new(args)))),
        "vector-length" => {
            arity(name, &args, 1)?;
            let v = want_vec(name, &args[0])?;
            let n = v.borrow().len();
            ret(Value::Int(num_bigint::BigInt::from(n)))
        }
        "vector-ref" => {
            arity(name, &args, 2)?;
            let v = want_vec(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let x = v.borrow().get(k).cloned();
            match x {
                Some(x) => ret(x),
                None => Err("vector-ref: index out of range".into()),
            }
        }
        "vector-set!" => {
            arity(name, &args, 3)?;
            let v = want_vec(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            if !v.is_mutable() {
                return Err(assert_err(
                    "vector-set!: immutable vector (literal)".to_string(),
                ));
            }
            let mut b = v.borrow_mut();
            if k >= b.len() {
                return Err("vector-set!: index out of range".into());
            }
            b[k] = args[2].clone();
            ret(Value::Unspecified)
        }
        "vector->list" => {
            arity(name, &args, 1)?;
            let v = want_vec(name, &args[0])?;
            let items = v.borrow().clone();
            ret(list_from_vec(items))
        }
        "list->vector" => {
            arity(name, &args, 1)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| "list->vector: not a list".to_string())?;
            ret(Value::Vector(Rc::new(crate::value::VectorObj::new(items))))
        }
        "vector-fill!" => {
            arity(name, &args, 2)?;
            let v = want_vec(name, &args[0])?;
            if !v.is_mutable() {
                return Err(assert_err(
                    "vector-fill!: immutable vector (literal)".to_string(),
                ));
            }
            for x in v.borrow_mut().iter_mut() {
                *x = args[1].clone();
            }
            ret(Value::Unspecified)
        }

        _ => dispatch_control(m, name, args),
    }
}

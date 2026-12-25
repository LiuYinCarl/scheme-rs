//! Primitive dispatch group: pairs.

use std::rc::Rc;

use super::dispatch_symbols;
use crate::builtins::{arity, assert_err, boolv, ret, want_pair, want_usize};
use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::value::{
    cons, list_from_vec, list_to_vec, proper_list, scm_eq, scm_equal, scm_eqv, Value,
};

pub(super) fn dispatch_pairs(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- pairs / lists
        "cons" => {
            arity(name, &args, 2)?;
            ret(cons(args[0].clone(), args[1].clone()))
        }
        "car" => {
            arity(name, &args, 1)?;
            let p = want_pair(name, &args[0])?;
            let v = p.borrow().0.clone();
            ret(v)
        }
        "cdr" => {
            arity(name, &args, 1)?;
            let p = want_pair(name, &args[0])?;
            let v = p.borrow().1.clone();
            ret(v)
        }
        "set-car!" => {
            arity(name, &args, 2)?;
            let p = want_pair(name, &args[0])?;
            p.borrow_mut().0 = args[1].clone();
            ret(Value::Unspecified)
        }
        "set-cdr!" => {
            arity(name, &args, 2)?;
            let p = want_pair(name, &args[0])?;
            p.borrow_mut().1 = args[1].clone();
            ret(Value::Unspecified)
        }
        "null?" => {
            arity(name, &args, 1)?;
            ret(boolv(args[0].is_nil()))
        }
        "pair?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Pair(_))))
        }
        "list?" => {
            arity(name, &args, 1)?;
            ret(boolv(proper_list(&args[0]).is_some()))
        }
        "list" => ret(list_from_vec(args)),
        "length" => {
            arity(name, &args, 1)?;
            match proper_list(&args[0]) {
                Some(v) => ret(Value::Int(num_bigint::BigInt::from(v.len()))),
                None => Err("length: improper or circular list".into()),
            }
        }
        "append" => {
            if args.is_empty() {
                return ret(Value::Nil);
            }
            let mut result = args.last().unwrap().clone();
            for l in args[..args.len() - 1].iter().rev() {
                match list_to_vec(l) {
                    Some((items, tail)) => {
                        if !tail.is_nil() {
                            return Err("append: not a list".into());
                        }
                        for x in items.into_iter().rev() {
                            result = cons(x, result);
                        }
                    }
                    None => return Err("append: circular list".into()),
                }
            }
            ret(result)
        }
        "reverse" => {
            arity(name, &args, 1)?;
            match proper_list(&args[0]) {
                Some(v) => {
                    let mut out = Value::Nil;
                    for x in v {
                        out = cons(x, out);
                    }
                    ret(out)
                }
                None => Err("reverse: improper or circular list".into()),
            }
        }
        "list-tail" => {
            arity(name, &args, 2)?;
            let k = want_usize(name, &args[1])?;
            let mut cur = args[0].clone();
            for _ in 0..k {
                match cur {
                    Value::Pair(p) => cur = p.borrow().1.clone(),
                    _ => return Err("list-tail: index out of range".into()),
                }
            }
            ret(cur)
        }
        "list-ref" => {
            arity(name, &args, 2)?;
            let k = want_usize(name, &args[1])?;
            let mut cur = args[0].clone();
            for _ in 0..k {
                match cur {
                    Value::Pair(p) => cur = p.borrow().1.clone(),
                    _ => return Err("list-ref: index out of range".into()),
                }
            }
            match cur {
                Value::Pair(p) => ret(p.borrow().0.clone()),
                _ => Err("list-ref: index out of range".into()),
            }
        }
        "memq" | "memv" | "member" => {
            arity(name, &args, 2)?;
            let mut cur = args[1].clone();
            let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
            loop {
                match cur {
                    Value::Pair(p) => {
                        if !seen.insert(Rc::as_ptr(&p) as usize) {
                            return Err(format!("{}: circular list", name).into());
                        }
                        let (a, d) = {
                            let b = p.borrow();
                            (b.0.clone(), b.1.clone())
                        };
                        let hit = match name {
                            "memq" => scm_eq(&args[0], &a),
                            "memv" => scm_eqv(&args[0], &a),
                            _ => scm_equal(&args[0], &a),
                        };
                        if hit {
                            return ret(Value::Pair(p.clone()));
                        }
                        cur = d;
                    }
                    Value::Nil => return ret(Value::Bool(false)),
                    _ => return Err(assert_err(format!("{}: improper list", name))),
                }
            }
        }
        "assq" | "assv" | "assoc" => {
            arity(name, &args, 2)?;
            let mut cur = args[1].clone();
            let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
            loop {
                match cur {
                    Value::Pair(p) => {
                        if !seen.insert(Rc::as_ptr(&p) as usize) {
                            return Err(format!("{}: circular list", name).into());
                        }
                        let (a, d) = {
                            let b = p.borrow();
                            (b.0.clone(), b.1.clone())
                        };
                        if let Value::Pair(entry) = &a {
                            let key = entry.borrow().0.clone();
                            let hit = match name {
                                "assq" => scm_eq(&args[0], &key),
                                "assv" => scm_eqv(&args[0], &key),
                                _ => scm_equal(&args[0], &key),
                            };
                            if hit {
                                return ret(a);
                            }
                        }
                        cur = d;
                    }
                    Value::Nil => return ret(Value::Bool(false)),
                    _ => return Err(assert_err(format!("{}: improper list", name))),
                }
            }
        }

        _ => dispatch_symbols(m, name, args),
    }
}

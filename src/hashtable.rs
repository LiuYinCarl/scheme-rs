//! R6RS `(rnrs hashtables)`.
//!
//! Native eq/eqv/equal hashtables live here; the public API and the custom
//! hash/equivalence path are written in Scheme (`src/prelude/hashtables.scm`)
//! on top of the `%%`-prefixed primitives, so custom equivalence procedures
//! are called through the ordinary evaluator.
//!
//! Entries are kept in insertion order in a vector and looked up by scanning
//! with the appropriate equivalence predicate. That is O(n) rather than O(1),
//! which is fine for correctness-focused tests and easy to replace with real
//! hashing later (the interface does not change).

use crate::error::EvalError;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use num_bigint::BigInt;

use crate::printer::write_to_string;
use crate::value::{scm_eq, scm_equal, scm_eqv, sym_str, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Eq,
    Eqv,
    Equal,
}

pub struct Hashtable {
    pub kind: Kind,
    pub entries: RefCell<Vec<(Value, Value)>>,
    pub mutable: Cell<bool>,
}

impl Hashtable {
    fn equiv(&self, a: &Value, b: &Value) -> bool {
        match self.kind {
            Kind::Eq => scm_eq(a, b),
            Kind::Eqv => scm_eqv(a, b),
            Kind::Equal => scm_equal(a, b),
        }
    }
    fn find(&self, key: &Value) -> Option<usize> {
        self.entries
            .borrow()
            .iter()
            .position(|(k, _)| self.equiv(k, key))
    }
}

pub const NAMES: &[&str] = &[
    "%%native-hashtable?",
    "%%make-native-hashtable",
    "%%hashtable-ref",
    "%%hashtable-set!",
    "%%hashtable-delete!",
    "%%hashtable-contains?",
    "%%hashtable-size",
    "%%hashtable-keys",
    "%%hashtable-entries",
    "%%hashtable-clear!",
    "%%hashtable-copy",
    "%%hashtable-mutable?",
    "%%native-hashtable-kind",
    "equal-hash",
    "string-hash",
    "string-ci-hash",
    "symbol-hash",
];

pub fn is_primitive(name: &str) -> bool {
    NAMES.contains(&name)
}

fn want_ht(name: &str, v: &Value) -> Result<Rc<Hashtable>, EvalError> {
    match v {
        Value::Hashtable(h) => Ok(h.clone()),
        _ => Err(format!("{}: not a hashtable: {}", name, write_to_string(v)).into()),
    }
}

fn want_mutable(name: &str, h: &Hashtable) -> Result<(), EvalError> {
    if h.mutable.get() {
        Ok(())
    } else {
        Err(format!("{}: hashtable is immutable", name).into())
    }
}

pub fn dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    use crate::builtins::arity;
    match name {
        "%%hashtable-ref" | "%%hashtable-set!" => arity(name, args, 3)?,
        "%%hashtable-delete!" | "%%hashtable-contains?" => arity(name, args, 2)?,
        "%%hashtable-copy" => crate::builtins::arity_range(name, args, 1, 2)?,
        "%%make-native-hashtable" => arity(name, args, 1)?,
        "%%hashtable-size"
        | "%%hashtable-keys"
        | "%%hashtable-entries"
        | "%%hashtable-clear!"
        | "%%hashtable-mutable?"
        | "%%native-hashtable-kind"
        | "%%native-hashtable?"
        | "equal-hash"
        | "string-hash"
        | "string-ci-hash"
        | "symbol-hash" => arity(name, args, 1)?,
        _ => {}
    }
    match name {
        "%%native-hashtable?" => Ok(Value::Bool(matches!(&args[0], Value::Hashtable(_)))),
        "%%make-native-hashtable" => {
            let kind = match &args[0] {
                Value::Symbol(s) => match sym_str(*s).as_str() {
                    "eq" => Kind::Eq,
                    "eqv" => Kind::Eqv,
                    "equal" => Kind::Equal,
                    other => return Err(format!("make-hashtable: unknown kind {}", other).into()),
                },
                _ => return Err("make-hashtable: bad kind".into()),
            };
            Ok(Value::Hashtable(Rc::new(Hashtable {
                kind,
                entries: RefCell::new(Vec::new()),
                mutable: Cell::new(true),
            })))
        }
        "%%hashtable-ref" => {
            if args.len() != 3 {
                return Err("hashtable-ref: expected 3 arguments".into());
            }
            let h = want_ht(name, &args[0])?;
            match h.find(&args[1]) {
                Some(i) => Ok(h.entries.borrow()[i].1.clone()),
                None => Ok(args[2].clone()),
            }
        }
        "%%hashtable-set!" => {
            if args.len() != 3 {
                return Err("hashtable-set!: expected 3 arguments".into());
            }
            let h = want_ht(name, &args[0])?;
            want_mutable(name, &h)?;
            match h.find(&args[1]) {
                Some(i) => h.entries.borrow_mut()[i].1 = args[2].clone(),
                None => h
                    .entries
                    .borrow_mut()
                    .push((args[1].clone(), args[2].clone())),
            }
            Ok(Value::Unspecified)
        }
        "%%hashtable-delete!" => {
            let h = want_ht(name, &args[0])?;
            want_mutable(name, &h)?;
            if let Some(i) = h.find(&args[1]) {
                h.entries.borrow_mut().remove(i);
            }
            Ok(Value::Unspecified)
        }
        "%%hashtable-contains?" => {
            let h = want_ht(name, &args[0])?;
            Ok(Value::Bool(h.find(&args[1]).is_some()))
        }
        "%%hashtable-size" => {
            let h = want_ht(name, &args[0])?;
            let len = h.entries.borrow().len();
            Ok(Value::Int(BigInt::from(len)))
        }
        "%%hashtable-keys" => {
            let h = want_ht(name, &args[0])?;
            let keys: Vec<Value> = h.entries.borrow().iter().map(|(k, _)| k.clone()).collect();
            Ok(Value::Vector(Rc::new(crate::value::VectorObj::new(keys))))
        }
        "%%hashtable-entries" => {
            let h = want_ht(name, &args[0])?;
            let entries = h.entries.borrow();
            let keys: Vec<Value> = entries.iter().map(|(k, _)| k.clone()).collect();
            let vals: Vec<Value> = entries.iter().map(|(_, v)| v.clone()).collect();
            Ok(Value::Values(Rc::new(vec![
                Value::Vector(Rc::new(crate::value::VectorObj::new(keys))),
                Value::Vector(Rc::new(crate::value::VectorObj::new(vals))),
            ])))
        }
        "%%hashtable-clear!" => {
            let h = want_ht(name, &args[0])?;
            want_mutable(name, &h)?;
            h.entries.borrow_mut().clear();
            Ok(Value::Unspecified)
        }
        "%%hashtable-copy" => {
            let h = want_ht(name, &args[0])?;
            let mutable = match args.get(1) {
                Some(Value::Bool(b)) => *b,
                Some(v) => {
                    return Err(
                        format!("hashtable-copy: not a boolean: {}", write_to_string(v)).into(),
                    )
                }
                None => false,
            };
            let entries = h.entries.borrow().clone();
            Ok(Value::Hashtable(Rc::new(Hashtable {
                kind: h.kind,
                entries: RefCell::new(entries),
                mutable: Cell::new(mutable),
            })))
        }
        "%%hashtable-mutable?" => {
            let h = want_ht(name, &args[0])?;
            Ok(Value::Bool(h.mutable.get()))
        }
        "%%native-hashtable-kind" => {
            let h = want_ht(name, &args[0])?;
            Ok(Value::Symbol(match h.kind {
                Kind::Eq => crate::value::intern("eq"),
                Kind::Eqv => crate::value::intern("eqv"),
                Kind::Equal => crate::value::intern("equal"),
            }))
        }
        "equal-hash" | "string-hash" | "string-ci-hash" | "symbol-hash" => {
            Ok(Value::Int(BigInt::from(hash_value(&args[0]))))
        }
        _ => Err(format!("unbound variable: {}", name).into()),
    }
}

/// A small structural hash (FNV-1a over an S-expression rendering). R6RS only
/// requires `equal?`-respecting equivalence, not a particular distribution.
fn hash_value(v: &Value) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |b: u8| {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for b in write_to_string(v).as_bytes() {
        mix(*b);
    }
    h
}

//! R6RS records: `(rnrs records procedural)`, `(rnrs records syntactic)`
//! and `(rnrs records inspection)`.
//!
//! A record type descriptor (RTD) holds the type name, parent, uid, flags
//! and the *own* field names/mutability. Instances store all fields of the
//! whole parent chain flattened (parent fields first). Protocol plumbing
//! (`record-constructor` and friends) is written in Scheme in
//! `src/prelude/records.scm` on top of the `%%`-prefixed primitives here;
//! `define-record-type` is expanded to a `begin` of definitions by
//! [`expand_define_record_type`].

use crate::error::EvalError;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use num_traits::ToPrimitive;

use crate::env::Env;
use crate::printer::write_to_string;
use crate::value::{intern, list_from_vec, proper_list, sym_str, Sym, Value};

pub struct RecordType {
    pub name: Sym,
    pub parent: Option<Rc<RecordType>>,
    pub uid: Option<Sym>,
    pub sealed: bool,
    pub opaque: bool,
    pub fields: Vec<Sym>,
    pub mutable: Vec<bool>,
    /// The constructor descriptor installed by `define-record-type` /
    /// `make-record-constructor-descriptor` (the record name is bound to the
    /// RTD, and this is how the syntactic layer finds the parent's cd).
    pub cd: RefCell<Option<Rc<ConstructorDescriptor>>>,
}

impl RecordType {
    pub fn parent_fields(&self) -> usize {
        self.parent.as_ref().map(|p| p.total_fields()).unwrap_or(0)
    }
    pub fn total_fields(&self) -> usize {
        self.parent_fields() + self.fields.len()
    }
    pub fn is_opaque(&self) -> bool {
        self.opaque || self.parent.as_ref().map(|p| p.is_opaque()).unwrap_or(false)
    }
    pub fn is_a(&self, other: &Rc<RecordType>) -> bool {
        let mut cur: Option<&RecordType> = Some(self);
        while let Some(c) = cur {
            if std::ptr::eq(c, other.as_ref()) {
                return true;
            }
            cur = c.parent.as_deref();
        }
        false
    }
}

pub struct Record {
    pub rtd: RefCell<Rc<RecordType>>,
    pub fields: RefCell<Vec<Value>>,
}

pub struct ConstructorDescriptor {
    pub rtd: Rc<RecordType>,
    pub parent: Option<Rc<ConstructorDescriptor>>,
    pub protocol: Option<Value>,
}

thread_local! {
    /// Nongenerative record types, keyed by uid. This registry is shared by
    /// every environment on the thread (R6RS nongenerative uids are
    /// program-wide); `reset()` clears it when a fresh standard environment
    /// is created.
    static NG: RefCell<HashMap<Sym, Rc<RecordType>>> = RefCell::new(HashMap::new());
}

/// Forget nongenerative record types (a fresh standard environment).
pub fn reset() {
    NG.with(|g| g.borrow_mut().clear());
}

pub const NAMES: &[&str] = &[
    "%%make-rtd",
    "%%rtd?",
    "%%rtd-cd",
    "%%rtd-set-cd!",
    "%%make-cd",
    "%%cd-rtd",
    "%%cd-parent",
    "%%cd-protocol",
    "%%record-make",
    "%%record-extend!",
    "%%record-is-a?",
    "%%record-ref",
    "%%record-set!",
    "make-record-type-descriptor",
    "record-type-descriptor?",
    "record?",
    "record-rtd",
    "record-type-name",
    "record-type-parent",
    "record-type-uid",
    "record-type-generative?",
    "record-type-sealed?",
    "record-type-opaque?",
    "record-type-field-names",
    "record-field-mutable?",
    "record-type-descriptor",
    "record-constructor-descriptor",
];

pub fn is_primitive(name: &str) -> bool {
    NAMES.contains(&name)
}

fn want_rtd(name: &str, v: &Value) -> Result<Rc<RecordType>, EvalError> {
    match v {
        Value::RecordType(t) => Ok(t.clone()),
        _ => Err(format!(
            "{}: not a record-type descriptor: {}",
            name,
            write_to_string(v)
        )
        .into()),
    }
}

fn want_record(name: &str, v: &Value) -> Result<Rc<Record>, EvalError> {
    match v {
        Value::Record(r) => Ok(r.clone()),
        _ => Err(format!("{}: not a record: {}", name, write_to_string(v)).into()),
    }
}

fn want_cd(name: &str, v: &Value) -> Result<Rc<ConstructorDescriptor>, EvalError> {
    match v {
        Value::ConstructorDescriptor(cd) => Ok(cd.clone()),
        _ => Err(format!(
            "{}: not a record-constructor descriptor: {}",
            name,
            write_to_string(v)
        )
        .into()),
    }
}

fn want_index(name: &str, v: &Value) -> Result<usize, EvalError> {
    match v {
        Value::Int(i) => Ok(i
            .to_usize()
            .ok_or_else(|| format!("{}: bad field index: {}", name, i))?),
        _ => Err(format!("{}: bad field index: {}", name, write_to_string(v)).into()),
    }
}

fn want_bool(name: &str, v: &Value) -> Result<bool, EvalError> {
    match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(format!("{}: not a boolean: {}", name, write_to_string(v)).into()),
    }
}

fn want_fields_vector(v: &Value) -> Result<(Vec<Sym>, Vec<bool>), EvalError> {
    let items = match v {
        Value::Vector(items) => items.borrow().clone(),
        _ => {
            return Err(format!(
                "make-record-type-descriptor: fields must be a vector: {}",
                write_to_string(v)
            )
            .into())
        }
    };
    let mut names = Vec::new();
    let mut mutable = Vec::new();
    for spec in items {
        let parts = proper_list(&spec)
            .ok_or_else(|| "make-record-type-descriptor: bad field spec".to_string())?;
        let (is_mutable, name) = match parts.as_slice() {
            [Value::Symbol(m), Value::Symbol(n)] if sym_str(*m) == "mutable" => (true, *n),
            [Value::Symbol(m), Value::Symbol(n)] if sym_str(*m) == "immutable" => (false, *n),
            [Value::Symbol(n)] => (false, *n),
            _ => {
                return Err(format!(
                    "make-record-type-descriptor: bad field spec: {}",
                    write_to_string(&spec)
                )
                .into())
            }
        };
        names.push(name);
        mutable.push(is_mutable);
    }
    Ok((names, mutable))
}

fn make_rtd(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    if args.len() != 6 {
        return Err(format!("{}: expected 6 arguments", name).into());
    }
    let type_name = match &args[0] {
        Value::Symbol(s) => *s,
        other => {
            return Err(format!(
                "{}: name must be a symbol: {}",
                name,
                write_to_string(other)
            )
            .into())
        }
    };
    let parent = match &args[1] {
        Value::Bool(false) => None,
        v => Some(want_rtd(name, v)?),
    };
    if let Some(p) = &parent {
        if p.sealed {
            return Err(format!("{}: parent record type is sealed", name).into());
        }
    }
    let uid = match &args[2] {
        Value::Bool(false) => None,
        Value::Symbol(s) => Some(*s),
        other => {
            return Err(format!(
                "{}: uid must be #f or an identifier: {}",
                name,
                write_to_string(other)
            )
            .into())
        }
    };
    let sealed = want_bool(name, &args[3])?;
    let opaque = want_bool(name, &args[4])?;
    let (fields, mutable) = want_fields_vector(&args[5])?;

    if let Some(u) = uid {
        let existing = NG.with(|g| g.borrow().get(&u).cloned());
        if let Some(rtd) = existing {
            // R6RS: definitions with the same uid must be equivalent; we
            // check the parts that matter for field layout.
            let same_parent = match (&rtd.parent, &parent) {
                (None, None) => true,
                (Some(a), Some(b)) => std::ptr::eq(a.as_ref(), b.as_ref()),
                _ => false,
            };
            if rtd.fields != fields || rtd.mutable != mutable || !same_parent {
                return Err(format!(
                    "{}: nongenerative uid {} reused with a different definition",
                    name,
                    sym_str(u)
                )
                .into());
            }
            return Ok(Value::RecordType(rtd));
        }
    }

    let rtd = Rc::new(RecordType {
        name: type_name,
        parent,
        uid,
        sealed,
        opaque,
        fields,
        mutable,
        cd: RefCell::new(None),
    });
    if let Some(u) = uid {
        NG.with(|g| g.borrow_mut().insert(u, rtd.clone()));
    }
    Ok(Value::RecordType(rtd))
}

pub fn dispatch(name: &str, args: &[Value]) -> Result<Value, EvalError> {
    use crate::builtins::arity;
    match name {
        "%%make-rtd" | "make-record-type-descriptor" => arity(name, args, 6)?,
        "%%rtd-set-cd!" | "%%record-is-a?" | "record-field-mutable?" => arity(name, args, 2)?,
        "%%make-cd" | "%%record-extend!" | "%%record-ref" => arity(name, args, 3)?,
        "%%record-make" => arity(name, args, 2)?,
        "%%record-set!" => arity(name, args, 4)?,
        _ => arity(name, args, 1)?,
    }
    match name {
        "%%make-rtd" | "make-record-type-descriptor" => make_rtd(name, args),
        "%%rtd?" | "record-type-descriptor?" => {
            Ok(Value::Bool(matches!(&args[0], Value::RecordType(_))))
        }
        "%%rtd-cd" | "record-constructor-descriptor" => {
            let rtd = want_rtd(name, &args[0])?;
            let cd = rtd.cd.borrow().clone();
            match cd {
                Some(cd) => Ok(Value::ConstructorDescriptor(cd)),
                None => Err(format!("{}: no constructor descriptor", name).into()),
            }
        }
        "%%rtd-set-cd!" => {
            let rtd = want_rtd(name, &args[0])?;
            let cd = want_cd(name, &args[1])?;
            *rtd.cd.borrow_mut() = Some(cd);
            Ok(Value::Unspecified)
        }
        "%%make-cd" => {
            if args.len() != 3 {
                return Err(format!("{}: expected 3 arguments", name).into());
            }
            let rtd = want_rtd(name, &args[0])?;
            let parent = match &args[1] {
                Value::Bool(false) => None,
                v => Some(want_cd(name, v)?),
            };
            let protocol = match &args[2] {
                Value::Bool(false) => None,
                v => Some(v.clone()),
            };
            Ok(Value::ConstructorDescriptor(Rc::new(
                ConstructorDescriptor {
                    rtd,
                    parent,
                    protocol,
                },
            )))
        }
        "%%cd-rtd" => {
            let cd = want_cd(name, &args[0])?;
            Ok(Value::RecordType(cd.rtd.clone()))
        }
        "%%cd-parent" => {
            let cd = want_cd(name, &args[0])?;
            Ok(match &cd.parent {
                Some(p) => Value::ConstructorDescriptor(p.clone()),
                None => Value::Bool(false),
            })
        }
        "%%cd-protocol" => {
            let cd = want_cd(name, &args[0])?;
            Ok(cd.protocol.clone().unwrap_or(Value::Bool(false)))
        }
        "%%record-make" => {
            if args.len() != 2 {
                return Err(format!("{}: expected 2 arguments", name).into());
            }
            let rtd = want_rtd(name, &args[0])?;
            let values = proper_list(&args[1])
                .ok_or_else(|| format!("{}: field values must be a list", name))?;
            if values.len() != rtd.total_fields() {
                return Err(format!(
                    "{}: {} field(s) expected, got {}",
                    name,
                    rtd.total_fields(),
                    values.len()
                )
                .into());
            }
            Ok(Value::Record(Rc::new(Record {
                rtd: RefCell::new(rtd),
                fields: RefCell::new(values),
            })))
        }
        "%%record-extend!" => {
            if args.len() != 3 {
                return Err(format!("{}: expected 3 arguments", name).into());
            }
            let rec = want_record(name, &args[0])?;
            let rtd = want_rtd(name, &args[1])?;
            let values = proper_list(&args[2])
                .ok_or_else(|| format!("{}: field values must be a list", name))?;
            let cur = rec.rtd.borrow().clone();
            if !rtd.is_a(&cur) && !std::ptr::eq(rtd.as_ref(), cur.as_ref()) {
                return Err(format!("{}: record type is not a subtype", name).into());
            }
            if values.len() != rtd.fields.len() || rec.fields.borrow().len() != rtd.parent_fields()
            {
                return Err(format!("{}: field count mismatch", name).into());
            }
            rec.fields.borrow_mut().extend(values);
            *rec.rtd.borrow_mut() = rtd;
            Ok(Value::Unspecified)
        }
        "%%record-is-a?" => {
            let rtd = want_rtd(name, &args[0])?;
            Ok(Value::Bool(match &args[1] {
                Value::Record(r) => {
                    let cur = r.rtd.borrow().clone();
                    cur.is_a(&rtd)
                }
                _ => false,
            }))
        }
        "%%record-ref" => {
            if args.len() != 3 {
                return Err(format!("{}: expected 3 arguments", name).into());
            }
            let rtd = want_rtd(name, &args[0])?;
            let k = want_index(name, &args[1])?;
            let rec = want_record(name, &args[2])?;
            let cur = rec.rtd.borrow().clone();
            if !cur.is_a(&rtd) {
                return Err(format!("{}: record is not of the requested type", name).into());
            }
            if k >= rtd.fields.len() {
                return Err(format!("{}: field index out of range", name).into());
            }
            let abs = rtd.parent_fields() + k;
            let out = rec.fields.borrow()[abs].clone();
            Ok(out)
        }
        "%%record-set!" => {
            if args.len() != 4 {
                return Err(format!("{}: expected 4 arguments", name).into());
            }
            let rtd = want_rtd(name, &args[0])?;
            let k = want_index(name, &args[1])?;
            let rec = want_record(name, &args[2])?;
            let cur = rec.rtd.borrow().clone();
            if !cur.is_a(&rtd) {
                return Err(format!("{}: record is not of the requested type", name).into());
            }
            if k >= rtd.fields.len() || !rtd.mutable[k] {
                return Err(format!("{}: field is not mutable", name).into());
            }
            let abs = rtd.parent_fields() + k;
            rec.fields.borrow_mut()[abs] = args[3].clone();
            Ok(Value::Unspecified)
        }
        "record?" => Ok(Value::Bool(match &args[0] {
            Value::Record(r) => !r.rtd.borrow().is_opaque(),
            _ => false,
        })),
        "record-rtd" => {
            let rec = want_record(name, &args[0])?;
            let rtd = rec.rtd.borrow().clone();
            if rtd.is_opaque() {
                return Err("record-rtd: record type is opaque".to_string().into());
            }
            Ok(Value::RecordType(rtd))
        }
        "record-type-descriptor" => want_rtd(name, &args[0]).map(Value::RecordType),
        "record-type-name" => {
            let rtd = want_rtd(name, &args[0])?;
            Ok(Value::Symbol(rtd.name))
        }
        "record-type-parent" => {
            let rtd = want_rtd(name, &args[0])?;
            Ok(match &rtd.parent {
                Some(p) => Value::RecordType(p.clone()),
                None => Value::Bool(false),
            })
        }
        "record-type-uid" => {
            let rtd = want_rtd(name, &args[0])?;
            Ok(match rtd.uid {
                Some(u) => Value::Symbol(u),
                None => Value::Bool(false),
            })
        }
        "record-type-generative?" => {
            let rtd = want_rtd(name, &args[0])?;
            Ok(Value::Bool(rtd.uid.is_none()))
        }
        "record-type-sealed?" => {
            let rtd = want_rtd(name, &args[0])?;
            Ok(Value::Bool(rtd.sealed))
        }
        "record-type-opaque?" => {
            let rtd = want_rtd(name, &args[0])?;
            Ok(Value::Bool(rtd.opaque))
        }
        "record-type-field-names" => {
            let rtd = want_rtd(name, &args[0])?;
            let names: Vec<Value> = rtd.fields.iter().map(|s| Value::Symbol(*s)).collect();
            Ok(Value::Vector(Rc::new(crate::value::VectorObj::new(names))))
        }
        "record-field-mutable?" => {
            let rtd = want_rtd(name, &args[0])?;
            let k = want_index(name, &args[1])?;
            if k >= rtd.mutable.len() {
                return Err(format!("{}: field index out of range", name).into());
            }
            Ok(Value::Bool(rtd.mutable[k]))
        }
        _ => Err(format!("unbound variable: {}", name).into()),
    }
}

// ---------------------------------------------------------------------------
// `define-record-type` expansion

struct FieldSpec {
    mutable: bool,
    field_name: Sym,
    accessor: Sym,
    mutator: Option<Sym>,
}

fn define_form(name: Sym, expr: Value) -> Value {
    list_from_vec(vec![Value::sym("define"), Value::Symbol(name), expr])
}

/// Expand `(define-record-type <name spec> <clause> ...)` into a `begin` of
/// definitions (R6RS 6.2). The protocol is an ordinary expression: the
/// expansion calls `make-record-constructor-descriptor` and
/// `record-constructor`, both defined in Scheme in the builtin prelude.
pub fn expand_define_record_type(args: &[Value], env: &Rc<Env>) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err("define-record-type: malformed".into());
    }
    let (type_name, ctor_name, pred_name) = match &args[0] {
        Value::Symbol(s) => {
            let t = sym_str(*s);
            (
                *s,
                intern(&format!("make-{}", t)),
                intern(&format!("{}?", t)),
            )
        }
        Value::Pair(_) => {
            let parts = proper_list(&args[0])
                .ok_or_else(|| "define-record-type: bad name spec".to_string())?;
            if parts.len() != 3 {
                return Err("define-record-type: bad name spec".into());
            }
            match (&parts[0], &parts[1], &parts[2]) {
                (Value::Symbol(t), Value::Symbol(c), Value::Symbol(p)) => (*t, *c, *p),
                _ => return Err("define-record-type: names must be identifiers".into()),
            }
        }
        _ => return Err("define-record-type: bad name spec".into()),
    };

    let mut fields: Vec<FieldSpec> = Vec::new();
    let mut parent: Option<Value> = None;
    let mut parent_rtd: Option<(Value, Value)> = None;
    let mut protocol: Option<Value> = None;
    let mut sealed = false;
    let mut opaque = false;
    let mut nongenerative: Option<Option<Sym>> = None;

    for clause in &args[1..] {
        let parts = proper_list(clause).ok_or_else(|| {
            format!(
                "define-record-type: bad clause: {}",
                write_to_string(clause)
            )
        })?;
        let key = match parts.first() {
            Some(Value::Symbol(s)) => sym_str(crate::value::root_symbol(*s)),
            _ => return Err("define-record-type: bad clause".into()),
        };
        match key.as_str() {
            "fields" => {
                let type_str = sym_str(type_name);
                for spec in &parts[1..] {
                    // A bare field name abbreviates `(immutable <name>)`.
                    let (mutable, fname, accessor, mutator) = match spec {
                        Value::Symbol(f) => {
                            let a = intern(&format!("{}-{}", type_str, sym_str(*f)));
                            (false, *f, a, None)
                        }
                        _ => {
                            let sp = proper_list(spec).ok_or_else(|| {
                                format!("define-record-type: bad field: {}", write_to_string(spec))
                            })?;
                            match sp.as_slice() {
                                [Value::Symbol(m), Value::Symbol(f), Value::Symbol(a), Value::Symbol(mu)]
                                    if sym_str(crate::value::root_symbol(*m)) == "mutable" =>
                                {
                                    (true, *f, *a, Some(*mu))
                                }
                                [Value::Symbol(m), Value::Symbol(f), Value::Symbol(a)]
                                    if sym_str(crate::value::root_symbol(*m)) == "immutable" =>
                                {
                                    (false, *f, *a, None)
                                }
                                [Value::Symbol(m), Value::Symbol(f)]
                                    if sym_str(crate::value::root_symbol(*m)) == "mutable" =>
                                {
                                    let a = intern(&format!("{}-{}", type_str, sym_str(*f)));
                                    let mu = intern(&format!("{}-set!", sym_str(a)));
                                    (true, *f, a, Some(mu))
                                }
                                [Value::Symbol(m), Value::Symbol(f)]
                                    if sym_str(crate::value::root_symbol(*m)) == "immutable" =>
                                {
                                    let a = intern(&format!("{}-{}", type_str, sym_str(*f)));
                                    (false, *f, a, None)
                                }
                                [Value::Symbol(f)] => {
                                    let a = intern(&format!("{}-{}", type_str, sym_str(*f)));
                                    (false, *f, a, None)
                                }
                                _ => {
                                    return Err(format!(
                                        "define-record-type: bad field: {}",
                                        write_to_string(spec)
                                    )
                                    .into())
                                }
                            }
                        }
                    };
                    fields.push(FieldSpec {
                        mutable,
                        field_name: fname,
                        accessor,
                        mutator,
                    });
                }
            }
            "parent" | "parent-rtd" => {
                if key == "parent" {
                    if parts.len() != 2 {
                        return Err("define-record-type: bad parent clause".into());
                    }
                    parent = Some(parts[1].clone());
                } else {
                    if parts.len() != 3 {
                        return Err("define-record-type: bad parent-rtd clause".into());
                    }
                    parent_rtd = Some((parts[1].clone(), parts[2].clone()));
                }
            }
            "protocol" => {
                if parts.len() != 2 {
                    return Err("define-record-type: bad protocol clause".into());
                }
                protocol = Some(parts[1].clone());
            }
            "sealed" | "opaque" => {
                if parts.len() != 2 {
                    return Err(format!("define-record-type: bad {} clause", key).into());
                }
                let b = want_bool("define-record-type", &parts[1])?;
                if key == "sealed" {
                    sealed = b;
                } else {
                    opaque = b;
                }
            }
            "nongenerative" => {
                nongenerative = Some(match parts.get(1) {
                    Some(Value::Symbol(s)) => Some(*s),
                    Some(_) => return Err("define-record-type: uid must be an identifier".into()),
                    None => None,
                });
            }
            other => return Err(format!("define-record-type: unknown clause: {}", other).into()),
        }
    }
    if parent.is_some() && parent_rtd.is_some() {
        return Err("define-record-type: cannot have both parent and parent-rtd".into());
    }

    let rtd_var = crate::value::gensym("rtd");
    let cd_var = crate::value::gensym("cd");

    // Fields vector for make-record-type-descriptor.
    let field_specs: Vec<Value> = fields
        .iter()
        .map(|f| {
            let parts = vec![
                Value::sym(if f.mutable { "mutable" } else { "immutable" }),
                Value::Symbol(f.field_name),
            ];
            list_from_vec(parts)
        })
        .collect();
    let fields_vec = Value::Vector(Rc::new(crate::value::VectorObj::new(field_specs)));

    // uid: quoted symbol, or #f. An absent uid is generative; `(nongenerative)`
    // without a uid gets a fresh generated uid at expansion time.
    let uid_value = match &nongenerative {
        None => Value::Bool(false),
        Some(Some(u)) => list_from_vec(vec![Value::sym("quote"), Value::Symbol(*u)]),
        Some(None) => {
            let g = crate::value::gensym("uid");
            list_from_vec(vec![Value::sym("quote"), Value::Symbol(g)])
        }
    };

    let parent_rtd_expr = match (&parent, &parent_rtd) {
        (Some(p), _) => p.clone(),
        (_, Some((rtd, _))) => rtd.clone(),
        _ => Value::Bool(false),
    };
    let parent_cd_expr = match (&parent, &parent_rtd) {
        (Some(p), _) => list_from_vec(vec![Value::sym("%%rtd-cd"), p.clone()]),
        (_, Some((_, cd))) => cd.clone(),
        _ => Value::Bool(false),
    };
    let protocol_expr = protocol.clone().unwrap_or(Value::Bool(false));

    let mut forms: Vec<Value> = vec![
        define_form(
            rtd_var,
            list_from_vec(vec![
                Value::sym("%%make-rtd"),
                list_from_vec(vec![Value::sym("quote"), Value::Symbol(type_name)]),
                parent_rtd_expr,
                uid_value,
                Value::Bool(sealed),
                Value::Bool(opaque),
                list_from_vec(vec![Value::sym("quote"), fields_vec]),
            ]),
        ),
        define_form(
            cd_var,
            list_from_vec(vec![
                crate::eval::core_ref("make-record-constructor-descriptor", env),
                Value::Symbol(rtd_var),
                parent_cd_expr,
                protocol_expr,
            ]),
        ),
        define_form(type_name, Value::Symbol(rtd_var)),
        define_form(
            ctor_name,
            list_from_vec(vec![
                crate::eval::core_ref("record-constructor", env),
                Value::Symbol(cd_var),
            ]),
        ),
        define_form(
            pred_name,
            list_from_vec(vec![Value::sym("record-predicate"), Value::Symbol(rtd_var)]),
        ),
    ];
    for (i, f) in fields.iter().enumerate() {
        forms.push(define_form(
            f.accessor,
            list_from_vec(vec![
                crate::eval::core_ref("record-accessor", env),
                Value::Symbol(rtd_var),
                Value::Int(num_bigint::BigInt::from(i)),
            ]),
        ));
        if f.mutable {
            let m = f
                .mutator
                .ok_or_else(|| "define-record-type: mutable field needs a mutator".to_string())?;
            forms.push(define_form(
                m,
                list_from_vec(vec![
                    crate::eval::core_ref("record-mutator", env),
                    Value::Symbol(rtd_var),
                    Value::Int(num_bigint::BigInt::from(i)),
                ]),
            ));
        }
    }

    let mut begin = vec![Value::sym("begin")];
    begin.extend(forms);
    Ok(list_from_vec(begin))
}

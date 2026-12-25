//! Derived-form desugaring (`let`/`let-values`/`guard`/`do`/`case` etc.).
//!
//! Kept separate from the trampoline core in `eval.rs`; all functions operate
//! on syntax datums and immutable environments only.

use std::cell::RefCell;
use std::rc::Rc;

use num_bigint::BigInt;

use super::parse_params;
use crate::env::{aux_name, Env};
use crate::error::{ErrorKind, EvalError};
use crate::printer::write_to_string;
use crate::value::{
    cons, gensym, intern, list_from_vec, list_to_vec, proper_list, sym_str, Sym, Value,
};

// ---------------------------------------------------------------------------
// Derived form desugaring

pub(super) fn vl(items: Vec<Value>) -> Value {
    list_from_vec(items)
}

pub(super) fn vs(s: &str) -> Value {
    Value::Symbol(intern(s))
}

/// A hygienic reference to a binding of the standard environment: a fresh
/// symbol that resolves like `name` does there, immune to local rebinding.
/// Builtin derived forms (with-syntax, let-values, …) use this so their
/// expansions keep meaning the core `let`/`list`/… even when a library
/// redefines those names (R6RS report: derived forms are library macros).
pub(crate) fn core_ref(name: &str, env: &Rc<Env>) -> Value {
    let orig = intern(name);
    let fresh = gensym(name);
    let std_env = env
        .standard_root()
        .unwrap_or_else(|| crate::env::root_of(env));
    crate::value::register_rename(fresh, orig, std_env);
    Value::Symbol(fresh)
}

/// Like [`core_ref`] but for a builtin special form: the alias resolves to the
/// keyword even when the program or a library has rebound the name.
pub(super) fn core_kw(name: &str) -> Value {
    let orig = intern(name);
    let fresh = gensym(name);
    crate::value::register_rename(fresh, orig, Env::new(None));
    Value::Symbol(fresh)
}

pub(super) fn parse_bindings(v: &Value) -> Result<(Vec<Sym>, Vec<Value>), EvalError> {
    const WANT: &str = "expected (name value)";
    let bs = proper_list(v)
        .ok_or_else(|| format!("bad binding list: {} ({})", write_to_string(v), WANT))?;
    let mut vars = Vec::new();
    let mut inits = Vec::new();
    for b in bs {
        let pair = proper_list(&b)
            .ok_or_else(|| format!("bad binding: {} ({})", write_to_string(&b), WANT))?;
        if pair.len() != 2 {
            return Err(format!("bad binding: {} ({})", write_to_string(&b), WANT).into());
        }
        match &pair[0] {
            Value::Symbol(s) => {
                // R5RS：同一批绑定里名字重复是错误（let/letrec/named let
                // 都经过这里；let* 不走本函数，其嵌套语义允许重名）。
                if vars.contains(s) {
                    return Err(format!("duplicate binding name: {}", sym_str(*s)).into());
                }
                vars.push(*s);
            }
            _ => {
                return Err(format!(
                    "binding name must be identifier: {}",
                    write_to_string(&pair[0])
                )
                .into())
            }
        }
        inits.push(pair[1].clone());
    }
    Ok((vars, inits))
}

pub(super) fn make_lambda(params: Vec<Value>, body: Vec<Value>) -> Value {
    let mut l = vec![vs("lambda"), list_from_vec(params)];
    l.extend(body);
    list_from_vec(l)
}

pub(super) fn make_lambda_value(formals: Value, body: Vec<Value>) -> Value {
    let mut l = vec![vs("lambda"), formals];
    l.extend(body);
    list_from_vec(l)
}

/// Build a possibly-improper list from `items` with `tail`.
pub(super) fn list_with_tail(items: Vec<Value>, tail: Value) -> Value {
    let mut out = tail;
    for x in items.into_iter().rev() {
        out = cons(x, out);
    }
    out
}

/// Fresh gensym formals matching `formals`, plus (original, temp) pairs.
///
/// `let-values` evaluates every init in the outer scope, so its lambda
/// formals must not be visible to user code; gensyms keep that boundary
/// without disturbing the real bindings, which are installed by the trailing
/// `let`.
pub(super) fn fresh_formals(formals: &Value) -> Result<(Value, Vec<(Sym, Sym)>), EvalError> {
    let (fixed, rest) = parse_params(formals)?;
    let mut binds = Vec::new();
    let mut temps = Vec::new();
    for v in &fixed {
        let t = gensym(&sym_str(*v));
        binds.push((*v, t));
        temps.push(Value::Symbol(t));
    }
    let out_formals = match rest {
        Some(r) => {
            let t = gensym(&sym_str(r));
            binds.push((r, t));
            list_with_tail(temps, Value::Symbol(t))
        }
        None => list_from_vec(temps),
    };
    Ok((out_formals, binds))
}

/// `(let-values ((formals init) ...) body ...)` and its `let*-values`
/// variant, both desugared to nested `call-with-values`. `let-values`
/// evaluates all inits in the outer scope (gensym temporaries); `let*-values`
/// binds each clause's real variables before evaluating the next init.
pub(super) fn desugar_let_values(
    args: &[Value],
    sequential: bool,
    env: &Rc<Env>,
) -> Result<Value, EvalError> {
    let name = if sequential {
        "let*-values"
    } else {
        "let-values"
    };
    if args.is_empty() {
        return Err(format!("{}: malformed", name).into());
    }
    let bindings = proper_list(&args[0]).ok_or_else(|| format!("{}: bad bindings", name))?;
    let body = args[1..].to_vec();
    if body.is_empty() {
        return Err(format!("{}: missing body", name).into());
    }
    let mut parsed: Vec<(Value, Value)> = Vec::new();
    for b in &bindings {
        let p = proper_list(b).ok_or_else(|| format!("{}: bad binding", name))?;
        if p.len() != 2 {
            return Err(format!("{}: bad binding", name).into());
        }
        parsed.push((p[0].clone(), p[1].clone()));
    }

    let body_form = vl(vec![vs("begin")]).append_body(body);
    let mut binds: Vec<(Sym, Sym)> = Vec::new();
    let mut lam_formals_list: Vec<Value> = Vec::new();
    for (formals, _) in &parsed {
        if sequential {
            lam_formals_list.push(formals.clone());
        } else {
            let (tf, bs) = fresh_formals(formals)?;
            binds.extend(bs);
            lam_formals_list.push(tf);
        }
    }

    let mut inner = if sequential || binds.is_empty() {
        body_form
    } else {
        let let_bindings: Vec<Value> = binds
            .iter()
            .map(|(v, t)| vl(vec![Value::Symbol(*v), Value::Symbol(*t)]))
            .collect();
        vl(vec![vs("let"), list_from_vec(let_bindings), body_form])
    };
    for ((_, init), lam_formals) in parsed.into_iter().zip(lam_formals_list).rev() {
        inner = vl(vec![
            core_ref("call-with-values", env),
            make_lambda_value(Value::Nil, vec![init]),
            make_lambda_value(lam_formals, vec![inner]),
        ]);
    }
    Ok(inner)
}

/// `(define-values formals expr)`:
///
/// ```scheme
/// (begin
///   (define v ...)
///   (call-with-values (lambda () expr)
///     (lambda (t ...) (set! v t) ...)))
/// ```
///
/// Spliced into the enclosing body by `prepare_body`, so the inner `define`s
/// go through the normal internal-definition path (letrec* in R6RS).
pub(super) fn desugar_define_values(args: &[Value], env: &Rc<Env>) -> Result<Value, EvalError> {
    if args.len() != 2 {
        return Err("define-values: malformed".into());
    }
    let formals = args[0].clone();
    let expr = args[1].clone();
    let (fixed, rest) = parse_params(&formals)?;
    let mut names: Vec<Sym> = fixed.clone();
    if let Some(r) = rest {
        names.push(r);
    }
    let mut forms: Vec<Value> = Vec::new();
    for n in &names {
        forms.push(vl(vec![vs("define"), Value::Symbol(*n)]));
    }
    let (temps, binds) = fresh_formals(&formals)?;
    let mut sets: Vec<Value> = binds
        .into_iter()
        .map(|(v, t)| vl(vec![vs("set!"), Value::Symbol(v), Value::Symbol(t)]))
        .collect();
    if sets.is_empty() {
        // `(define-values () expr)` accepts zero values and defines nothing.
        sets.push(Value::Unspecified);
    }
    forms.push(vl(vec![
        core_ref("call-with-values", env),
        make_lambda_value(Value::Nil, vec![expr]),
        make_lambda_value(temps, sets),
    ]));
    Ok(vl(vec![vs("begin")]).append_body(forms))
}

/// `(case-lambda (formals body ...) ...)`: a dispatch lambda that tries each
/// clause in order and applies the first one whose arity matches.
pub(super) fn desugar_case_lambda(args: &[Value], env: &Rc<Env>) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err("case-lambda: needs at least one clause".into());
    }
    let rest_sym = gensym("args");
    let len_sym = gensym("n");
    let mut clauses: Vec<(Value, Value)> = Vec::new();
    for clause in args {
        let (items, tail) =
            list_to_vec(clause).ok_or_else(|| "case-lambda: bad clause".to_string())?;
        if !tail.is_nil() || items.is_empty() {
            return Err("case-lambda: bad clause".into());
        }
        let formals = items[0].clone();
        let body = items[1..].to_vec();
        if body.is_empty() {
            return Err("case-lambda: clause needs a body".into());
        }
        let (fixed, rest) = parse_params(&formals)?;
        let n = fixed.len();
        let cond = if rest.is_some() && fixed.is_empty() {
            // A bare identifier clause matches any number of arguments.
            Value::Bool(true)
        } else if rest.is_some() {
            vl(vec![
                vs(">="),
                Value::Symbol(len_sym),
                Value::Int(BigInt::from(n)),
            ])
        } else {
            vl(vec![
                core_ref("=", env),
                Value::Symbol(len_sym),
                Value::Int(BigInt::from(n)),
            ])
        };
        let apply = vl(vec![
            core_ref("apply", env),
            make_lambda_value(formals, body),
            Value::Symbol(rest_sym),
        ]);
        clauses.push((cond, apply));
    }
    let mut result = vl(vec![
        vs("error"),
        Value::Str(Rc::new(RefCell::new(
            "case-lambda: no matching clause".to_string(),
        ))),
    ]);
    for (cond, apply) in clauses.into_iter().rev() {
        result = vl(vec![vs("if"), cond, apply, result]);
    }
    let let_form = vl(vec![
        vs("let"),
        vl(vec![vl(vec![
            Value::Symbol(len_sym),
            vl(vec![vs("length"), Value::Symbol(rest_sym)]),
        ])]),
        result,
    ]);
    Ok(make_lambda_value(Value::Symbol(rest_sym), vec![let_form]))
}

/// `(define-enumeration <type-name> (<symbol> ...) <constructor>)` expands to
/// the enumeration value plus a syntax-rules constructor that maps a symbol
/// (or several) to the corresponding quoted symbol(s).
pub(super) fn desugar_define_enumeration(
    args: &[Value],
    env: &Rc<Env>,
) -> Result<Value, EvalError> {
    if args.len() != 3 {
        return Err("define-enumeration: malformed".into());
    }
    let type_name = match &args[0] {
        Value::Symbol(s) => *s,
        _ => return Err("define-enumeration: type name must be an identifier".into()),
    };
    let constructor = match &args[2] {
        Value::Symbol(s) => *s,
        _ => return Err("define-enumeration: constructor must be an identifier".into()),
    };
    let symbols =
        proper_list(&args[1]).ok_or_else(|| "define-enumeration: bad symbol list".to_string())?;
    for s in &symbols {
        if !matches!(s, Value::Symbol(_)) {
            return Err("define-enumeration: members must be identifiers".into());
        }
    }
    let quoted_enum = vec![vs("quote"), list_from_vec(symbols.clone())];
    let enum_def = vl(vec![
        vs("define"),
        Value::Symbol(type_name),
        vl(vec![
            core_ref("make-enumeration", env),
            list_from_vec(quoted_enum),
        ]),
    ]);
    let rule1 = vl(vec![
        vl(vec![vs("_"), vs("s")]),
        vl(vec![vs("quote"), vs("s")]),
    ]);
    let rule2 = vl(vec![
        vl(vec![vs("_"), vs("s1"), vs("s2"), vs("...")]),
        vl(vec![vs("quote"), vl(vec![vs("s1"), vs("s2"), vs("...")])]),
    ]);
    let ctor_def = vl(vec![
        vs("define-syntax"),
        Value::Symbol(constructor),
        vl(vec![vs("syntax-rules"), Value::Nil, rule1, rule2]),
    ]);
    Ok(vl(vec![vs("begin"), enum_def, ctor_def]))
}

/// `(guard (var clause ...) body ...)` per R6RS 11.8: the handler escapes to
/// the guard's continuation with a thunk that evaluates the clauses; if no
/// clause matches, `(handler-k condition)` makes the handler return, which the
/// non-continuable `raise` turns into a re-raise with the outer handlers.
pub(super) fn desugar_guard(args: &[Value], env: &Rc<Env>) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err("guard: malformed".into());
    }
    let spec = proper_list(&args[0]).ok_or_else(|| "guard: bad clause list".to_string())?;
    if spec.is_empty() {
        return Err("guard: missing variable".into());
    }
    let var = match &spec[0] {
        Value::Symbol(s) => *s,
        _ => return Err("guard: variable must be an identifier".into()),
    };
    let clauses = spec[1..].to_vec();
    let body = args[1..].to_vec();

    let gk = gensym("guard-k");
    let hk = gensym("handler-k");
    let c = gensym("condition");
    let rest = gensym("args");

    let mut cond_items = vec![vs("cond")];
    cond_items.extend(clauses);
    let has_else = spec[1..]
        .last()
        .and_then(proper_list)
        .and_then(|p| p.first().cloned())
        .map(|f| matches!(f, Value::Symbol(s) if sym_str(s) == "else"))
        .unwrap_or(false);
    if !has_else {
        cond_items.push(vl(vec![
            vs("else"),
            vl(vec![Value::Symbol(hk), Value::Symbol(c)]),
        ]));
    }
    // Desugar the clauses to `if`s here: the guard's clause dispatch must not
    // go through the (user-rebindable) `cond` binding.
    let cond_form = desugar_cond(&cond_items[1..], env)?;
    let clauses_thunk = vl(vec![
        vs("lambda"),
        Value::Nil,
        vl(vec![
            vs("let"),
            vl(vec![vl(vec![Value::Symbol(var), Value::Symbol(c)])]),
            cond_form,
        ]),
    ]);
    let handler = vl(vec![
        vs("lambda"),
        vl(vec![Value::Symbol(c)]),
        vl(vec![
            core_ref("call-with-current-continuation", env),
            vl(vec![
                vs("lambda"),
                vl(vec![Value::Symbol(hk)]),
                vl(vec![Value::Symbol(gk), clauses_thunk]),
            ]),
        ]),
    ]);
    let body_seq = vl(vec![vs("begin")]).append_body(body);
    let cwv = vl(vec![
        core_ref("call-with-values", env),
        vl(vec![vs("lambda"), Value::Nil, body_seq]),
        vl(vec![
            vs("lambda"),
            Value::Symbol(rest),
            vl(vec![
                Value::Symbol(gk),
                vl(vec![
                    vs("lambda"),
                    Value::Nil,
                    vl(vec![
                        core_ref("apply", env),
                        core_ref("values", env),
                        Value::Symbol(rest),
                    ]),
                ]),
            ]),
        ]),
    ]);
    let body_thunk = vl(vec![vs("lambda"), Value::Nil, cwv]);
    let weh = vl(vec![
        core_ref("with-exception-handler", env),
        handler,
        body_thunk,
    ]);
    let outer = vl(vec![
        core_ref("call-with-current-continuation", env),
        vl(vec![vs("lambda"), vl(vec![Value::Symbol(gk)]), weh]),
    ]);
    Ok(vl(vec![outer]))
}

/// `(define-condition-type <type> <parent> <constructor> <predicate>
/// (field accessor) ...)` (R6RS 11.4.7): a record type deriving from
/// `&condition`, with condition-aware predicate and accessors.
pub(super) fn desugar_define_condition_type(
    args: &[Value],
    env: &Rc<Env>,
) -> Result<Value, EvalError> {
    if args.len() < 4 {
        return Err("define-condition-type: malformed".into());
    }
    let type_name = as_identifier("define-condition-type", &args[0])?;
    let parent = args[1].clone();
    let ctor = as_identifier("define-condition-type", &args[2])?;
    let pred = as_identifier("define-condition-type", &args[3])?;
    let internal_ctor = gensym("make-cond");
    let internal_pred = gensym("cond?");
    let mut record_fields = Vec::new();
    let mut accessors: Vec<(Sym, Sym)> = Vec::new();
    for spec in &args[4..] {
        let parts =
            proper_list(spec).ok_or_else(|| "define-condition-type: bad field spec".to_string())?;
        if parts.len() != 2 {
            return Err("define-condition-type: bad field spec".into());
        }
        let field = as_identifier("define-condition-type", &parts[0])?;
        let accessor = as_identifier("define-condition-type", &parts[1])?;
        let internal = gensym(&sym_str(accessor));
        record_fields.push(vl(vec![
            vs("immutable"),
            Value::Symbol(field),
            Value::Symbol(internal),
        ]));
        accessors.push((accessor, internal));
    }

    let mut record_clauses = vec![vl(vec![vs("parent"), parent])];
    if !record_fields.is_empty() {
        let mut fields_clause = vec![vs("fields")];
        fields_clause.extend(record_fields);
        record_clauses.push(list_from_vec(fields_clause));
    }
    // (define-record-type (type internal-ctor internal-pred) clauses...)
    let mut record_def = vec![vs("define-record-type")];
    record_def.push(vl(vec![
        Value::Symbol(type_name),
        Value::Symbol(internal_ctor),
        Value::Symbol(internal_pred),
    ]));
    record_def.extend(record_clauses);

    let mut forms = vec![
        list_from_vec(record_def),
        vl(vec![
            vs("define"),
            Value::Symbol(ctor),
            vl(vec![
                vs("record-constructor"),
                vl(vec![
                    vs("record-constructor-descriptor"),
                    Value::Symbol(type_name),
                ]),
            ]),
        ]),
        vl(vec![
            vs("define"),
            Value::Symbol(pred),
            vl(vec![
                core_ref("condition-predicate", env),
                vl(vec![
                    core_ref("record-type-descriptor", env),
                    Value::Symbol(type_name),
                ]),
            ]),
        ]),
    ];
    for (accessor, internal) in accessors {
        forms.push(vl(vec![
            vs("define"),
            Value::Symbol(accessor),
            vl(vec![
                core_ref("condition-accessor", env),
                vl(vec![
                    core_ref("record-type-descriptor", env),
                    Value::Symbol(type_name),
                ]),
                Value::Symbol(internal),
            ]),
        ]));
    }
    let mut begin = vec![vs("begin")];
    begin.extend(forms);
    Ok(list_from_vec(begin))
}

pub(super) fn as_identifier(what: &str, v: &Value) -> Result<Sym, EvalError> {
    match v {
        Value::Symbol(s) => Ok(*s),
        _ => Err(format!(
            "{}: expected an identifier, got {}",
            what,
            write_to_string(v)
        )
        .into()),
    }
}

pub(super) fn desugar_let(args: &[Value]) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err("let: malformed".into());
    }
    if let Value::Symbol(name) = &args[0] {
        // named let
        if args.len() < 2 {
            return Err("named let: malformed".into());
        }
        let (vars, inits) = parse_bindings(&args[1])?;
        let body = args[2..].to_vec();
        let lam = make_lambda(vars.iter().map(|s| Value::Symbol(*s)).collect(), body);
        // ((letrec ((name lam)) name) inits...) -- inits are evaluated
        // outside the scope of the loop binding.
        let binding = vl(vec![vl(vec![Value::Symbol(*name), lam])]);
        let letrec = vl(vec![vs("letrec"), binding, Value::Symbol(*name)]);
        let mut app = vec![letrec];
        app.extend(inits);
        Ok(list_from_vec(app))
    } else {
        let (vars, inits) = parse_bindings(&args[0])?;
        let body = args[1..].to_vec();
        let lam = make_lambda(vars.iter().map(|s| Value::Symbol(*s)).collect(), body);
        let mut app = vec![lam];
        app.extend(inits);
        Ok(list_from_vec(app))
    }
}

pub(super) fn desugar_letstar(args: &[Value]) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err("let*: malformed".into());
    }
    let bs = proper_list(&args[0]).ok_or_else(|| "let*: bad bindings".to_string())?;
    let body = args[1..].to_vec();
    if bs.is_empty() {
        let lam = make_lambda(vec![], body);
        return Ok(vl(vec![lam]));
    }
    let first = bs[0].clone();
    // bs 已是 proper_list 解析出的完整绑定列表，直接取尾部重建即可，
    // 无需对 args[0] 再做一次 list_to_vec。
    let rest_bindings = list_from_vec(bs[1..].to_vec());
    let inner = vl(vec![vs("let*"), rest_bindings]).append_body(body);
    Ok(vl(vec![vs("let"), vl(vec![first]), inner]))
}

pub(super) trait AppendBody {
    fn append_body(self, body: Vec<Value>) -> Value;
}
impl AppendBody for Value {
    fn append_body(self, body: Vec<Value>) -> Value {
        let (mut items, rest) = list_to_vec(&self).unwrap();
        debug_assert!(rest.is_nil());
        items.extend(body);
        list_from_vec(items)
    }
}

pub(super) fn desugar_letrec(args: &[Value]) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err("letrec: malformed".into());
    }
    let (vars, inits) = parse_bindings(&args[0])?;
    let body = args[1..].to_vec();
    // ((lambda (vars...) ((lambda (temps...) (set! v t)... body...) inits...)) <unspec>...)
    let temps: Vec<Sym> = vars.iter().map(|_| gensym("t")).collect();
    let mut inner_body: Vec<Value> = Vec::new();
    for (v, t) in vars.iter().zip(temps.iter()) {
        inner_body.push(vl(vec![vs("set!"), Value::Symbol(*v), Value::Symbol(*t)]));
    }
    inner_body.extend(body);
    let inner_lam = make_lambda(
        temps.iter().map(|s| Value::Symbol(*s)).collect(),
        inner_body,
    );
    let mut inner_app = vec![inner_lam];
    inner_app.extend(inits);
    let outer_lam = make_lambda(
        vars.iter().map(|s| Value::Symbol(*s)).collect(),
        vec![list_from_vec(inner_app)],
    );
    let mut outer_app = vec![outer_lam];
    for _ in &vars {
        outer_app.push(Value::Unassigned);
    }
    Ok(list_from_vec(outer_app))
}

/// `(letrec* ((v init) ...) body ...)` is `((lambda (v ...) (set! v init) ...
/// body ...) <unspecified> ...)`: the parameters pre-bind every variable, so
/// all inits see them, and the `set!`s run strictly left to right — each
/// assignment happens before the next init is evaluated.
pub(super) fn desugar_letrec_star(args: &[Value]) -> Result<Value, EvalError> {
    if args.is_empty() {
        return Err("letrec*: malformed".into());
    }
    let (vars, inits) = parse_bindings(&args[0])?;
    let body = args[1..].to_vec();
    if body.is_empty() {
        return Err("letrec*: missing body".into());
    }
    let mut inner: Vec<Value> = Vec::new();
    for (v, init) in vars.iter().zip(inits.iter()) {
        inner.push(vl(vec![vs("set!"), Value::Symbol(*v), init.clone()]));
    }
    inner.extend(body);
    let lam = make_lambda(vars.iter().map(|s| Value::Symbol(*s)).collect(), inner);
    let mut app = vec![lam];
    for _ in &vars {
        app.push(Value::Unassigned);
    }
    Ok(list_from_vec(app))
}

pub(super) fn desugar_do(args: &[Value]) -> Result<Value, EvalError> {
    if args.len() < 2 {
        return Err("do: malformed".into());
    }
    let bs = proper_list(&args[0]).ok_or_else(|| "do: bad bindings".to_string())?;
    let mut vars = Vec::new();
    let mut inits = Vec::new();
    let mut steps = Vec::new();
    for b in bs {
        let parts = proper_list(&b).ok_or_else(|| "do: bad binding".to_string())?;
        if parts.len() < 2 || parts.len() > 3 {
            return Err("do: bad binding".into());
        }
        match &parts[0] {
            Value::Symbol(s) => vars.push(*s),
            _ => return Err("do: bad binding".into()),
        }
        inits.push(parts[1].clone());
        steps.push(if parts.len() == 3 {
            parts[2].clone()
        } else {
            parts[0].clone()
        });
    }
    let test_clause = proper_list(&args[1]).ok_or_else(|| "do: bad test clause".to_string())?;
    if test_clause.is_empty() {
        return Err("do: bad test clause".into());
    }
    let test = test_clause[0].clone();
    let result_exprs = test_clause[1..].to_vec();
    let commands = args[2..].to_vec();
    let loop_sym = gensym("loop");
    let mut call = vec![Value::Symbol(loop_sym)];
    call.extend(steps);
    let mut else_body = commands;
    else_body.push(list_from_vec(call));
    let if_form = vl(vec![
        vs("if"),
        test,
        vl(vec![vs("begin")]).append_body(result_exprs),
        vl(vec![vs("begin")]).append_body(else_body),
    ]);
    let lam = make_lambda(
        vars.iter().map(|s| Value::Symbol(*s)).collect(),
        vec![if_form],
    );
    let binding = vl(vec![vl(vec![Value::Symbol(loop_sym), lam])]);
    let mut top_call = vec![Value::Symbol(loop_sym)];
    top_call.extend(inits);
    Ok(vl(vec![vs("letrec"), binding, list_from_vec(top_call)]))
}

pub(super) fn desugar_cond(clauses: &[Value], env: &Rc<Env>) -> Result<Value, EvalError> {
    // 先正向校验全部子句（尤其 else 必须在最后），再反向迭代构建嵌套
    // if：既避免递归深度随子句数增长，也保证 `(cond (else 1) bad)` 报
    // "else must be last" 而不是被内层递归抢先报成 "bad clause"。
    for (i, c) in clauses.iter().enumerate() {
        let clause = proper_list(c).ok_or_else(|| "cond: bad clause".to_string())?;
        if clause.is_empty() {
            return Err("cond: empty clause".into());
        }
        if let Value::Symbol(s) = &clause[0] {
            if aux_name(env, *s)?.as_deref() == Some("else") && i + 1 != clauses.len() {
                return Err("cond: else must be last".into());
            }
        }
    }
    let mut rest = Value::Unspecified;
    for c in clauses.iter().rev() {
        // 第一遍已校验过，这里必然是正确的子句列表。
        let clause = proper_list(c).expect("cond clause validated above");
        let first = &clause[0];
        // else clause
        if let Value::Symbol(s) = first {
            if aux_name(env, *s)?.as_deref() == Some("else") {
                rest = if clause.len() == 1 {
                    Value::Bool(true)
                } else {
                    vl(vec![vs("begin")]).append_body(clause[1..].to_vec())
                };
                continue;
            }
        }
        if clause.len() == 1 {
            let g = gensym("t");
            rest = vl(vec![
                vs("let"),
                vl(vec![vl(vec![Value::Symbol(g), first.clone()])]),
                vl(vec![vs("if"), Value::Symbol(g), Value::Symbol(g), rest]),
            ]);
            continue;
        }
        let mut handled = false;
        if let Value::Symbol(s) = &clause[1] {
            if aux_name(env, *s)?.as_deref() == Some("=>") {
                if clause.len() != 3 {
                    return Err("cond: bad => clause".into());
                }
                let g = gensym("t");
                rest = vl(vec![
                    vs("let"),
                    vl(vec![vl(vec![Value::Symbol(g), first.clone()])]),
                    vl(vec![
                        vs("if"),
                        Value::Symbol(g),
                        vl(vec![clause[2].clone(), Value::Symbol(g)]),
                        rest,
                    ]),
                ]);
                handled = true;
            }
        }
        if !handled {
            rest = vl(vec![
                vs("if"),
                first.clone(),
                vl(vec![vs("begin")]).append_body(clause[1..].to_vec()),
                rest,
            ]);
        }
    }
    Ok(rest)
}

pub(super) fn desugar_case(
    key: &Value,
    clauses: &[Value],
    env: &Rc<Env>,
) -> Result<Value, EvalError> {
    let g = gensym("key");
    let inner = case_chain(&Value::Symbol(g), clauses, env)?;
    Ok(vl(vec![
        vs("let"),
        vl(vec![vl(vec![Value::Symbol(g), key.clone()])]),
        inner,
    ]))
}

pub(super) fn case_chain(k: &Value, clauses: &[Value], env: &Rc<Env>) -> Result<Value, EvalError> {
    // 与 desugar_cond 同理：先正向校验（else 必须在最后），再反向迭代
    // 构建，避免深递归以及错误消息被内层递归抢先。
    for (i, c) in clauses.iter().enumerate() {
        let clause = proper_list(c).ok_or_else(|| "case: bad clause".to_string())?;
        if clause.is_empty() {
            return Err("case: empty clause".into());
        }
        let is_else = matches!(
            &clause[0],
            Value::Symbol(s) if aux_name(env, *s)?.as_deref() == Some("else")
        );
        if is_else {
            if i + 1 != clauses.len() {
                return Err("case: else must be last".into());
            }
        } else if proper_list(&clause[0]).is_none() {
            // R6RS/R5RS: a non-`else` clause starts with a list of datums.
            // A bare identifier here (e.g. `else` rebound as a variable) is a
            // syntax violation rather than a runtime `memv` error.
            return Err(crate::error::tag(
                ErrorKind::Syntax,
                format!(
                    "case: clause datum must be a list: {}",
                    write_to_string(&clause[0])
                ),
            ));
        }
    }
    let mut rest = Value::Unspecified;
    for c in clauses.iter().rev() {
        // 第一遍已校验过，这里必然是正确的子句列表。
        let clause = proper_list(c).expect("case clause validated above");
        // else clause
        if let Value::Symbol(s) = &clause[0] {
            if aux_name(env, *s)?.as_deref() == Some("else") {
                if clause.len() == 3 {
                    if let Value::Symbol(a) = &clause[1] {
                        if aux_name(env, *a)?.as_deref() == Some("=>") {
                            rest = vl(vec![clause[2].clone(), k.clone()]);
                            continue;
                        }
                    }
                }
                rest = vl(vec![vs("begin")]).append_body(clause[1..].to_vec());
                continue;
            }
        }
        let datums = clause[0].clone();
        // => variant
        let mut handled = false;
        if clause.len() == 3 {
            if let Value::Symbol(a) = &clause[1] {
                if aux_name(env, *a)?.as_deref() == Some("=>") {
                    rest = vl(vec![
                        vs("if"),
                        vl(vec![
                            core_ref("memv", env),
                            k.clone(),
                            vl(vec![vs("quote"), datums.clone()]),
                        ]),
                        vl(vec![clause[2].clone(), k.clone()]),
                        rest,
                    ]);
                    handled = true;
                }
            }
        }
        if !handled {
            rest = vl(vec![
                vs("if"),
                vl(vec![
                    core_ref("memv", env),
                    k.clone(),
                    vl(vec![vs("quote"), datums]),
                ]),
                vl(vec![vs("begin")]).append_body(clause[1..].to_vec()),
                rest,
            ]);
        }
    }
    Ok(rest)
}

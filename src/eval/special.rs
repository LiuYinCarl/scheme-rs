//! Special-form dispatch (`special` / `special_inner`).

use std::cell::RefCell;
use std::rc::Rc;

use super::desugar::{
    core_ref, desugar_case, desugar_case_lambda, desugar_cond, desugar_define_condition_type,
    desugar_define_enumeration, desugar_define_values, desugar_do, desugar_guard, desugar_let,
    desugar_let_values, desugar_letrec, desugar_letrec_star, desugar_letstar, vl, vs, AppendBody,
};
use super::quasi::{kick_quasi, quasi_rename};
use super::{
    desugar_identifier_syntax, desugar_with_syntax, do_define_syntax, forbid_redefining_standard,
    is_syntax_rules_spec, let_syntax, parse_define, parse_params, seq,
};
use crate::env::{lookup_var, resolve, Env, Meaning};
use crate::error::{ErrorKind, EvalError};
use crate::eval::{ContKind, Machine, State};
use crate::printer::write_to_string;
use crate::value::{intern, list_from_vec, list_to_vec, proper_list, sym_str, Promise, Sym, Value};

// ---------------------------------------------------------------------------
// Special forms

/// All errors raised while expanding/dispatching a special form are syntax
/// violations (R6RS 11.18); errors already classified by the callee keep
/// their tag.
pub(super) fn special(
    m: &mut Machine,
    kw: Sym,
    expr: &Value,
    env: Rc<Env>,
) -> Result<State, EvalError> {
    special_inner(m, kw, expr, env).map_err(|e| {
        if e.kind().is_plain() {
            crate::error::tag(ErrorKind::Syntax, e.message())
        } else {
            e
        }
    })
}

fn special_inner(m: &mut Machine, kw: Sym, expr: &Value, env: Rc<Env>) -> Result<State, EvalError> {
    let cdr = match expr {
        Value::Pair(p) => p.borrow().1.clone(),
        _ => unreachable!(),
    };
    let (args, rest) = list_to_vec(&cdr).ok_or_else(|| "circular form".to_string())?;
    if !rest.is_nil() {
        return Err(format!("malformed special form: {}", write_to_string(expr)).into());
    }
    let name = sym_str(kw);
    match name.as_str() {
        "quote" => {
            if args.len() != 1 {
                return Err("quote: needs one argument".into());
            }
            // Quoted data must not expose hygienic renames: a template's
            // `(quote x)` yields the plain symbol `x`.
            let datum = crate::syntax_case::datum_of(&args[0]);
            // R6RS constants are immutable (report §11.4.1).
            if env.dialect().is_r6rs() {
                crate::value::freeze_literals(&datum);
            }
            Ok(State::Return(datum))
        }
        "lambda" => {
            if args.is_empty() {
                return Err("lambda: malformed".into());
            }
            let (fixed, rest) = parse_params(&args[0])?;
            Ok(State::Return(Value::Closure(Rc::new(
                crate::value::Closure::new(fixed, rest, Rc::new(args[1..].to_vec()), env),
            ))))
        }
        "if" => {
            if args.len() < 2 || args.len() > 3 {
                return Err("if: needs 2 or 3 arguments".into());
            }
            m.push(ContKind::If {
                conseq: args[1].clone(),
                alt: args.get(2).cloned(),
                env: env.clone(),
            });
            Ok(State::Eval(args[0].clone(), env))
        }
        "define" => {
            let (name, rhs) = parse_define(&args)?;
            forbid_redefining_standard(&env, name, "define")?;
            m.push(ContKind::Define {
                name,
                env: env.clone(),
            });
            Ok(State::Eval(rhs, env))
        }
        "set!" => {
            if args.len() != 2 {
                return Err("set!: malformed".into());
            }
            let name = match &args[0] {
                Value::Symbol(s) => *s,
                _ => return Err("set!: not an identifier".into()),
            };
            // A variable transformer handles the whole `(set! id val)` form.
            if let Meaning::Macro(t) = resolve(&env, name) {
                if t.variable {
                    if let Some(proc) = &t.procedure {
                        let stx = Value::Syntax(Rc::new(crate::value::SyntaxObj {
                            datum: expr.clone(),
                            env: env.clone(),
                            multi: None,
                        }));
                        m.push(ContKind::MacroExpand { env: env.clone() });
                        return Ok(State::Apply(proc.clone(), vec![stx]));
                    }
                }
            }
            m.push(ContKind::Set {
                name,
                env: env.clone(),
            });
            Ok(State::Eval(args[1].clone(), env))
        }
        "begin" => Ok(seq(m, args, env)),
        "and" => {
            if args.is_empty() {
                return Ok(State::Return(Value::Bool(true)));
            }
            let mut a = args;
            let first = a.remove(0);
            if a.is_empty() {
                Ok(State::Eval(first, env))
            } else {
                m.push(ContKind::And {
                    rest: a,
                    env: env.clone(),
                });
                Ok(State::Eval(first, env))
            }
        }
        "or" => {
            if args.is_empty() {
                return Ok(State::Return(Value::Bool(false)));
            }
            let mut a = args;
            let first = a.remove(0);
            if a.is_empty() {
                Ok(State::Eval(first, env))
            } else {
                m.push(ContKind::Or {
                    rest: a,
                    env: env.clone(),
                });
                Ok(State::Eval(first, env))
            }
        }
        "cond" => {
            let d = desugar_cond(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "case" => {
            if args.is_empty() {
                return Err("case: malformed".into());
            }
            let d = desugar_case(&args[0], &args[1..], &env)?;
            Ok(State::Eval(d, env))
        }
        "let" => {
            let d = desugar_let(&args)?;
            Ok(State::Eval(d, env))
        }
        "let*" => {
            let d = desugar_letstar(&args)?;
            Ok(State::Eval(d, env))
        }
        "letrec" => {
            let d = desugar_letrec(&args)?;
            Ok(State::Eval(d, env))
        }
        "letrec*" => {
            let d = desugar_letrec_star(&args)?;
            Ok(State::Eval(d, env))
        }
        "let-values" => {
            let d = desugar_let_values(&args, false, &env)?;
            Ok(State::Eval(d, env))
        }
        "let*-values" => {
            let d = desugar_let_values(&args, true, &env)?;
            Ok(State::Eval(d, env))
        }
        "define-values" => {
            let d = desugar_define_values(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "when" | "unless" => {
            if args.len() < 2 {
                return Err(format!("{}: needs a test and a body", name).into());
            }
            let test = args[0].clone();
            let body = vl(vec![vs("begin")]).append_body(args[1..].to_vec());
            let d = if name == "when" {
                vl(vec![vs("if"), test, body, Value::Unspecified])
            } else {
                vl(vec![vs("if"), test, Value::Unspecified, body])
            };
            Ok(State::Eval(d, env))
        }
        "assert" => {
            if args.len() != 1 {
                return Err("assert: malformed".into());
            }
            let d = vl(vec![
                vs("if"),
                args[0].clone(),
                Value::Unspecified,
                vl(vec![
                    core_ref("error", &env),
                    Value::Str(Rc::new(RefCell::new("assertion failed".to_string()))),
                ]),
            ]);
            Ok(State::Eval(d, env))
        }
        "case-lambda" => {
            let d = desugar_case_lambda(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "import" => {
            for spec in &args {
                crate::library::import_into(&env, spec)?;
            }
            Ok(State::Return(Value::Unspecified))
        }
        "library" => {
            let std_root = env
                .standard_root()
                .unwrap_or_else(|| crate::env::root_of(&env));
            crate::library::eval_library_form(&args, env.dialect(), &std_root)?;
            Ok(State::Return(Value::Unspecified))
        }
        "define-record-type" => {
            let d = crate::records::expand_define_record_type(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "define-enumeration" => {
            let d = desugar_define_enumeration(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "define-condition-type" => {
            let d = desugar_define_condition_type(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "guard" => {
            let d = desugar_guard(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "do" => {
            let d = desugar_do(&args)?;
            Ok(State::Eval(d, env))
        }
        "delay" => {
            if args.len() != 1 {
                return Err("delay: malformed".into());
            }
            Ok(State::Return(Value::Promise(Rc::new(RefCell::new(
                Promise {
                    forced: false,
                    value: Value::Unspecified,
                    expr: args[0].clone(),
                    env,
                },
            )))))
        }
        "quasiquote" => {
            if args.len() != 1 {
                return Err("quasiquote: malformed".into());
            }
            kick_quasi(m, &args[0], 1, &env, true)
        }
        "define-syntax" => {
            if args.len() != 2 {
                return Err("define-syntax: malformed".into());
            }
            let name = match &args[0] {
                Value::Symbol(s) => *s,
                _ => return Err("define-syntax: name must be identifier".into()),
            };
            forbid_redefining_standard(&env, name, "define-syntax")?;
            if is_syntax_rules_spec(&args[1]) {
                do_define_syntax(&args, &env)?;
                Ok(State::Return(Value::Unspecified))
            } else {
                crate::syntax_case::check_patvar_context(&args[1], &env)?;
                // R6RS: a procedure transformer; evaluate the expression and
                // install the resulting procedure.
                m.push(ContKind::DefineSyntaxProc {
                    name,
                    env: env.clone(),
                });
                Ok(State::Eval(args[1].clone(), env))
            }
        }
        "syntax" => {
            if args.len() != 1 {
                return Err("syntax: malformed".into());
            }
            let expanded = crate::syntax_case::expand_template(&args[0], &env)?;
            Ok(State::Return(match expanded {
                // A bare pattern variable already *is* a syntax object with
                // its use-site context; keep it rather than re-wrapping.
                Value::Syntax(_) => expanded,
                other => Value::Syntax(Rc::new(crate::value::SyntaxObj {
                    datum: other,
                    env,
                    multi: None,
                })),
            }))
        }
        "quasisyntax" => {
            // Desugar to the quasiquote machinery: rename template
            // identifiers for hygiene, turn `unsyntax`/`unsyntax-splicing`
            // markers into `unquote`/`unquote-splicing`, evaluate the
            // template, then wrap the result back into a syntax object.
            if args.len() != 1 {
                return Err("quasisyntax: malformed".into());
            }
            let mut renames = std::collections::HashMap::new();
            let t = quasi_rename(&args[0], &env, &mut renames, false)?;
            m.push(ContKind::QuasiSyntax { env: env.clone() });
            kick_quasi(m, &t, 1, &env, false)
        }
        "unsyntax" | "unsyntax-splicing" => Err(crate::error::tag(
            ErrorKind::Syntax,
            format!("{}: not within a quasisyntax template", name),
        )),
        "syntax-case" => {
            if args.len() < 2 {
                return Err("syntax-case: malformed".into());
            }
            let literals =
                proper_list(&args[1]).ok_or_else(|| "syntax-case: bad literal list".to_string())?;
            let literals: Vec<Sym> = literals
                .iter()
                .map(|l| match l {
                    Value::Symbol(s) => Ok(*s),
                    _ => Err("syntax-case: literal must be an identifier".to_string()),
                })
                .collect::<Result<_, _>>()?;
            let mut clauses = Vec::new();
            for c in &args[2..] {
                let p = proper_list(c).ok_or_else(|| "syntax-case: bad clause".to_string())?;
                match p.len() {
                    2 => clauses.push((p[0].clone(), None, p[1].clone())),
                    3 => clauses.push((p[0].clone(), Some(p[1].clone()), p[2].clone())),
                    _ => return Err(
                        "syntax-case: clause must be (pattern output) or (pattern fender output)"
                            .into(),
                    ),
                }
            }
            m.push(ContKind::SyntaxCase {
                literals,
                clauses,
                env: env.clone(),
            });
            Ok(State::Eval(args[0].clone(), env))
        }
        "with-syntax" => {
            let d = desugar_with_syntax(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "identifier-syntax" => {
            let d = desugar_identifier_syntax(&args, &env)?;
            Ok(State::Eval(d, env))
        }
        "let-syntax" => let_syntax(m, &args, env, false),
        "letrec-syntax" => let_syntax(m, &args, env, true),
        "endianness" => {
            if args.len() != 1 {
                return Err("endianness: malformed".into());
            }
            match &args[0] {
                Value::Symbol(s) if matches!(sym_str(*s).as_str(), "big" | "little") => {
                    Ok(State::Return(Value::Symbol(*s)))
                }
                other => Err(format!(
                    "endianness: expected big or little, got {}",
                    write_to_string(other)
                )
                .into()),
            }
        }
        // R6RS (rnrs io ports) auxiliary syntax: each yields the symbol naming
        // the requested option.
        "file-options" => {
            // `(file-options <option> ...)` is an enum set over the
            // file-options universe (report §8.2); the ports ignore it.
            let universe = list_from_vec(vec![vs("no-create"), vs("no-fail"), vs("no-truncate")]);
            let mut members = Vec::with_capacity(args.len());
            for a in &args {
                match a {
                    Value::Symbol(s) => members.push(Value::Symbol(*s)),
                    other => {
                        return Err(format!(
                            "file-options: expected a symbol, got {}",
                            write_to_string(other)
                        )
                        .into())
                    }
                }
            }
            let ctor = lookup_var(&env, intern("%%make-enum-set"))
                .ok_or_else(|| "file-options: enum support not loaded".to_string())?;
            let ctor = ctor.borrow().clone();
            Ok(State::Apply(ctor, vec![universe, list_from_vec(members)]))
        }
        "buffer-mode" | "eol-style" | "error-handling-mode" => {
            if args.len() != 1 {
                return Err(format!("{}: malformed", name).into());
            }
            match &args[0] {
                Value::Symbol(s) => Ok(State::Return(Value::Symbol(*s))),
                other => Err(format!(
                    "{}: expected a symbol, got {}",
                    name,
                    write_to_string(other)
                )
                .into()),
            }
        }
        other => Err(format!("unknown special form: {}", other).into()),
    }
}

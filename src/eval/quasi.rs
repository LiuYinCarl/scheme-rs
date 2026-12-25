//! Quasiquote template evaluation driven by trampoline continuation frames.

use std::rc::Rc;

use super::desugar::{vl, vs};
use crate::env::{aux_name, Env};
use crate::error::EvalError;
use crate::eval::{ContKind, Machine, State};
use crate::value::{cons, list_from_vec, list_to_vec, sym_str, Sym, Value};

// ---------------------------------------------------------------------------
// Quasiquote
//
// 模板构造被压平成求值机帧（QuasiCar/QuasiCdr/QuasiWrap/QuasiVec），
// depth==1 的 unquote/unquote-splicing 表达式在**当前机器的续延之下**求值，
// 而不是在 cont/winds 为空的独立 Machine 里嵌套 run。因此其中 call/cc
// 捕获的续延天然包含模板重建帧与外层 dynamic-wind 节点：重入时模板构造
// 随续延恢复而重做（值回填进模板），逃逸也正常触发 dynamic-wind 的
// after/before。模板只是数据时 kick 直接返回 State::Return，不压帧。

pub(super) fn has_renamed_symbol(v: &Value) -> bool {
    let mut stack = vec![v.clone()];
    while let Some(cur) = stack.pop() {
        match cur {
            Value::Symbol(s) => {
                if crate::value::get_rename(s).is_some() {
                    return true;
                }
            }
            Value::Pair(p) => {
                let (a, d) = {
                    let b = p.borrow();
                    (b.0.clone(), b.1.clone())
                };
                stack.push(d);
                stack.push(a);
            }
            Value::Vector(items) => {
                stack.extend(items.borrow().iter().cloned());
            }
            _ => {}
        }
    }
    false
}

pub(super) fn kick_quasi(
    m: &mut Machine,
    t: &Value,
    depth: usize,
    env: &Rc<Env>,
    strip_renames: bool,
) -> Result<State, EvalError> {
    // A subtree with no quasiquote syntax at all is constant: return it as-is
    // so repeated evaluations share the literal structure (R6RS permits this,
    // and the report's `qq lit` examples require it). When `quasiquote` runs
    // on a macro expansion that introduced hygienically renamed symbols, strip
    // those renames so quoted data never leaks internal gensym names.
    if is_quasi_constant(t, env)? {
        if strip_renames && has_renamed_symbol(t) {
            return Ok(State::Return(crate::syntax_case::datum_of(t)));
        }
        return Ok(State::Return(t.clone()));
    }
    match t {
        Value::Pair(p) => {
            let (a, d) = {
                let b = p.borrow();
                (b.0.clone(), b.1.clone())
            };
            if let Value::Symbol(s) = &a {
                if aux_name(env, *s)?.as_deref() == Some("unquote") {
                    let (xs, tail) =
                        list_to_vec(&d).ok_or_else(|| "unquote: circular".to_string())?;
                    if !tail.is_nil() || xs.is_empty() {
                        return Err("unquote: malformed".into());
                    }
                    if !env.dialect().is_r6rs() && xs.len() != 1 {
                        // R5RS unquote takes exactly one operand.
                        return Err("unquote: malformed".into());
                    }
                    if depth == 1 {
                        if xs.len() == 1 {
                            // 模板的值就是这个表达式的值：直接在当前续延下
                            // 求值（尾位置，不压帧）。
                            return Ok(State::Eval(xs[0].clone(), env.clone()));
                        }
                        // 多操作数 unquote 只允许出现在列表/向量模板中；那
                        // 种情形由调用方识别后走 QuasiValues，这里说明它在
                        // 其它位置出现，属语法错误。
                        return Err("unquote: multi-operand form outside list template".into());
                    }
                    // depth>1：重建 `(unquote <各操作数于 depth-1 展开>)`。
                    // 操作数本身是 depth-1 的 qq 模板，作为列表处理，其中的
                    // 内层 unquote/unquote-splicing（如 `,,x`）会自然展开。
                    m.push(ContKind::QuasiWrap {
                        tag: vs("unquote"),
                        tail: true,
                    });
                    return kick_quasi(m, &d, depth - 1, env, strip_renames);
                }
                if aux_name(env, *s)?.as_deref() == Some("quasiquote") {
                    let (xs, tail) =
                        list_to_vec(&d).ok_or_else(|| "quasiquote: circular".to_string())?;
                    if xs.len() == 1 && tail.is_nil() {
                        m.push(ContKind::QuasiWrap {
                            tag: vs("quasiquote"),
                            tail: false,
                        });
                        return kick_quasi(m, &xs[0], depth + 1, env, strip_renames);
                    }
                    return Err("quasiquote: malformed".into());
                }
            }
            if let Value::Pair(ap) = &a {
                let (aa, ad) = {
                    let b = ap.borrow();
                    (b.0.clone(), b.1.clone())
                };
                if let Value::Symbol(s) = &aa {
                    if aux_name(env, *s)?.as_deref() == Some("unquote-splicing") {
                        let (xs, tail) = list_to_vec(&ad)
                            .ok_or_else(|| "unquote-splicing: circular".to_string())?;
                        if !tail.is_nil() || xs.is_empty() {
                            return Err("unquote-splicing: malformed".into());
                        }
                        if !env.dialect().is_r6rs() && xs.len() != 1 {
                            // R5RS unquote-splicing takes exactly one operand.
                            return Err("unquote-splicing: malformed".into());
                        }
                        if depth == 1 {
                            m.push(ContKind::QuasiCar {
                                d,
                                depth,
                                env: env.clone(),
                                splice: true,
                                strip_renames,
                            });
                            if xs.len() == 1 {
                                return Ok(State::Eval(xs[0].clone(), env.clone()));
                            }
                            return eval_quasi_values(m, true, xs, env);
                        }
                        m.push(ContKind::QuasiWrap {
                            tag: vs("unquote-splicing"),
                            tail: true,
                        });
                        return kick_quasi(m, &ad, depth - 1, env, strip_renames);
                    }
                }
            }
            // 多操作数 `(unquote e1 ... en)`（n>1）出现在列表/向量模板的
            // 元素位置：各表达式的值都插入模板（等价于 splice）。
            if depth == 1 && env.dialect().is_r6rs() {
                if let Value::Pair(ap) = &a {
                    let (aa, ad) = {
                        let b = ap.borrow();
                        (b.0.clone(), b.1.clone())
                    };
                    if let Value::Symbol(s) = &aa {
                        if aux_name(env, *s)?.as_deref() == Some("unquote") {
                            let (xs, tail) =
                                list_to_vec(&ad).ok_or_else(|| "unquote: circular".to_string())?;
                            if tail.is_nil() && xs.len() > 1 {
                                m.push(ContKind::QuasiCar {
                                    d,
                                    depth,
                                    env: env.clone(),
                                    splice: true,
                                    strip_renames,
                                });
                                return eval_quasi_values(m, false, xs, env);
                            }
                        }
                    }
                }
            }
            m.push(ContKind::QuasiCar {
                d,
                depth,
                env: env.clone(),
                splice: false,
                strip_renames,
            });
            kick_quasi(m, &a, depth, env, strip_renames)
        }
        Value::Vector(items) => {
            let as_list = list_from_vec(items.borrow().clone());
            m.push(ContKind::QuasiVec);
            kick_quasi(m, &as_list, depth, env, strip_renames)
        }
        _ => Ok(State::Return(t.clone())),
    }
}

/// Push a `QuasiValues` frame for the (R6RS) multi-operand unquote form and
/// start evaluating its first operand. The frame returns the list of results
/// (`splicing` controls list concatenation) to the `QuasiCar` already on the
/// stack.
pub(super) fn eval_quasi_values(
    m: &mut Machine,
    splicing: bool,
    operands: Vec<Value>,
    env: &Rc<Env>,
) -> Result<State, EvalError> {
    let first = operands[0].clone();
    m.push(ContKind::QuasiValues {
        splicing,
        pending: operands,
        collected: Vec::new(),
        env: env.clone(),
    });
    Ok(State::Eval(first, env.clone()))
}

/// Rewrite a `quasisyntax` template into a `quasiquote`-style template:
/// identifiers are hygienically renamed, `unsyntax`/`unsyntax-splicing`
/// become `unquote`/`unquote-splicing` with their operands left untouched
/// (they are expressions), and a nested `quasisyntax` becomes `quasiquote`.
pub(super) fn quasi_rename(
    t: &Value,
    env: &Rc<Env>,
    renames: &mut std::collections::HashMap<Sym, Sym>,
    escape: bool,
) -> Result<Value, EvalError> {
    match t {
        Value::Symbol(s) => {
            // Inside an escape the ellipsis stays a literal identifier so a
            // nested macro still recognizes it.
            if escape && sym_str(*s) == "..." {
                return Ok(t.clone());
            }
            let fresh = match renames.get(s) {
                Some(f) => *f,
                None => {
                    let f = crate::value::rename_sym(*s, env);
                    renames.insert(*s, f);
                    f
                }
            };
            Ok(Value::Symbol(fresh))
        }
        Value::Vector(items) => {
            let items = items.borrow().clone();
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                out.push(quasi_rename(it, env, renames, escape)?);
            }
            Ok(Value::Vector(Rc::new(crate::value::VectorObj::new(out))))
        }
        Value::Pair(_) => {
            let (items, tail) =
                list_to_vec(t).ok_or_else(|| "quasisyntax: circular template".to_string())?;
            // `(... <template>)` escape: the subtemplate is copied with
            // ellipses literal; escapes do not nest (see `expand`).
            if !escape
                && items.len() == 2
                && tail.is_nil()
                && matches!(&items[0], Value::Symbol(s) if sym_str(*s) == "...")
            {
                return quasi_rename(&items[1], env, renames, true);
            }
            if let Some(Value::Symbol(h)) = items.first() {
                if let Some(kw) = aux_name(env, *h)? {
                    match kw.as_str() {
                        "unsyntax" | "unsyntax-splicing" => {
                            if items.len() != 2 || !tail.is_nil() {
                                return Err(format!("{}: malformed", kw).into());
                            }
                            let tag = if kw == "unsyntax" {
                                "unquote"
                            } else {
                                "unquote-splicing"
                            };
                            return Ok(vl(vec![vs(tag), items[1].clone()]));
                        }
                        "quasisyntax" => {
                            if items.len() != 2 || !tail.is_nil() {
                                return Err("quasisyntax: malformed".into());
                            }
                            let inner = quasi_rename(&items[1], env, renames, false)?;
                            return Ok(vl(vec![vs("quasiquote"), inner]));
                        }
                        _ => {}
                    }
                }
            }
            let mut out = Vec::with_capacity(items.len());
            for it in &items {
                out.push(quasi_rename(it, env, renames, escape)?);
            }
            let mut tail_v = quasi_rename(&tail, env, renames, escape)?;
            for x in out.into_iter().rev() {
                tail_v = cons(x, tail_v);
            }
            Ok(tail_v)
        }
        _ => Ok(t.clone()),
    }
}

/// Does `t` contain no `quasiquote`/`unquote`/`unquote-splicing` at all?
/// Iterative over pair/vector structure so very long templates cannot
/// overflow the Rust stack.
pub(super) fn is_quasi_constant(t: &Value, env: &Rc<Env>) -> Result<bool, EvalError> {
    let mut stack = vec![t.clone()];
    while let Some(cur) = stack.pop() {
        match cur {
            Value::Pair(p) => {
                let (a, d) = {
                    let b = p.borrow();
                    (b.0.clone(), b.1.clone())
                };
                if let Value::Symbol(s) = &a {
                    if matches!(
                        aux_name(env, *s)?.as_deref(),
                        Some("quasiquote") | Some("unquote") | Some("unquote-splicing")
                    ) {
                        return Ok(false);
                    }
                }
                stack.push(d);
                stack.push(a);
            }
            Value::Vector(items) => {
                stack.extend(items.borrow().iter().cloned());
            }
            _ => {}
        }
    }
    Ok(true)
}

pub(super) fn qq_append(spliced: &Value, rest: Value) -> Result<Value, EvalError> {
    if rest.is_nil() {
        return Ok(spliced.clone());
    }
    if spliced.is_nil() {
        return Ok(rest);
    }
    match list_to_vec(spliced) {
        Some((items, tail)) => {
            if !tail.is_nil() {
                return Err("unquote-splicing: not a list".into());
            }
            let mut out = rest;
            for x in items.into_iter().rev() {
                out = cons(x, out);
            }
            Ok(out)
        }
        None => Err("unquote-splicing: circular list".into()),
    }
}

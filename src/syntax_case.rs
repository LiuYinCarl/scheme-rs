//! R6RS `(rnrs syntax-case)` support: syntax objects, `syntax` template
//! expansion, and the syntax-object procedures.
//!
//! Hygiene reuses the rename mechanism from `syntax_rules`: an identifier
//! introduced by a template is renamed with the template's environment, so it
//! resolves to the binding visible where the macro was defined.

use std::rc::Rc;

use crate::env::{free_id_eq, lookup_var, resolve, Env, Meaning};
use crate::printer::write_to_string;
use crate::syntax_rules::MatchTree;
use crate::value::{
    cons, gensym, list_to_vec, proper_list, rename_sym, root_symbol, sym_str, Sym, SyntaxObj, Value,
};

pub const NAMES: &[&str] = &[
    "identifier?",
    "syntax?",
    "free-identifier=?",
    "bound-identifier=?",
    "syntax->datum",
    "datum->syntax",
    "generate-temporaries",
];

pub fn is_primitive(name: &str) -> bool {
    NAMES.contains(&name)
}

const ELLIPSIS: &str = "...";

type Proj = Vec<(Sym, Vec<usize>)>;

/// Expand a template in `env`: pattern variables (syntax objects bound in
/// `env` that carry a match tree) are substituted, `x ...` iterates their
/// match tree, and every other identifier is renamed with `env`.
pub fn expand_template(tmpl: &Value, env: &Rc<Env>) -> Result<Value, String> {
    let proj: Proj = Vec::new();
    let mut renames = std::collections::HashMap::new();
    expand(tmpl, env, &proj, &mut renames, false)
}

fn pattern_var(env: &Rc<Env>, s: Sym) -> Option<Rc<SyntaxObj>> {
    match lookup_var(env, s) {
        Some(loc) => match &*loc.borrow() {
            Value::Syntax(obj) if obj.multi.is_some() => Some(obj.clone()),
            _ => None,
        },
        None => None,
    }
}

/// Recursively give every identifier in `v` the lexical context of `env`
/// (used by `datum->syntax`); shared identifiers rename consistently.
fn rename_identifiers(
    v: &Value,
    env: &Rc<Env>,
    renames: &mut std::collections::HashMap<Sym, Sym>,
) -> Value {
    match v {
        Value::Symbol(s) => {
            // An identifier that is unbound in the template-id's context stays
            // as-is: that is what lets `(datum->syntax #'k 'break)` introduce
            // an identifier the surrounding template can capture. A bound
            // identifier gets the context so it resolves where the template
            // identifier was bound (e.g. a library's private binding).
            if matches!(resolve(env, *s), Meaning::Unbound) {
                return Value::Symbol(*s);
            }
            let f = match renames.get(s) {
                Some(f) => *f,
                None => {
                    let f = rename_sym(*s, env);
                    renames.insert(*s, f);
                    f
                }
            };
            Value::Symbol(f)
        }
        Value::Pair(_) => {
            if let Some((items, tail)) = list_to_vec(v) {
                let mut out: Value = rename_identifiers(&tail, env, renames);
                for it in items.iter().rev() {
                    out = cons(rename_identifiers(it, env, renames), out);
                }
                out
            } else {
                v.clone()
            }
        }
        Value::Vector(items) => {
            let items = items.borrow().clone();
            let renamed: Vec<Value> = items
                .iter()
                .map(|it| rename_identifiers(it, env, renames))
                .collect();
            Value::Vector(Rc::new(crate::value::VectorObj::new(renamed)))
        }
        other => other.clone(),
    }
}

fn expand(
    v: &Value,
    env: &Rc<Env>,
    proj: &Proj,
    renames: &mut std::collections::HashMap<Sym, Sym>,
    escape: bool,
) -> Result<Value, String> {
    match v {
        Value::Symbol(s) => {
            if let Some(obj) = pattern_var(env, *s) {
                return project(&obj, *s, proj);
            }
            // Within an escape, an ellipsis is an ordinary (but literal)
            // identifier: keep it so the generated macro still sees `...`.
            if escape && is_ellipsis(v) {
                return Ok(v.clone());
            }
            // One fresh identifier per template identifier per expansion, so
            // an introduced binding and its references agree.
            let fresh = match renames.get(s) {
                Some(f) => *f,
                None => {
                    let f = rename_sym(*s, env);
                    renames.insert(*s, f);
                    f
                }
            };
            Ok(Value::Symbol(fresh))
        }
        Value::Pair(_) => {
            let (items, tail) =
                list_to_vec(v).ok_or_else(|| "syntax: circular template".to_string())?;
            // `(<ellipsis> <template>)` escape: the subtemplate is copied with
            // ellipses having no special meaning. Escapes are not nested: a
            // `(... ...)` inside is copied literally, so a macro that builds a
            // macro can add one escaping level per nesting level.
            if !escape && items.len() == 2 && tail.is_nil() && is_ellipsis(&items[0]) {
                return expand(&items[1], env, proj, renames, true);
            }
            let mut out: Vec<Value> = Vec::new();
            let mut i = 0;
            while i < items.len() {
                if !escape && i + 1 < items.len() && is_ellipsis(&items[i + 1]) {
                    let (iter, n) = select_iter_vars(&items[i], env, proj)?;
                    for j in 0..n {
                        let mut sub = proj.clone();
                        for var in &iter {
                            if let Some(entry) = sub.iter_mut().find(|(s, _)| s == var) {
                                entry.1.push(j);
                            } else {
                                sub.push((*var, vec![j]));
                            }
                        }
                        out.push(expand(&items[i], env, &sub, renames, false)?);
                    }
                    i += 2;
                } else {
                    out.push(expand(&items[i], env, proj, renames, escape)?);
                    i += 1;
                }
            }
            let mut out_v = expand(&tail, env, proj, renames, escape)?;
            for x in out.into_iter().rev() {
                out_v = cons(x, out_v);
            }
            Ok(out_v)
        }
        Value::Vector(items) => {
            let items = items.borrow().clone();
            let as_list = crate::value::list_from_vec(items);
            let expanded = expand(&as_list, env, proj, renames, escape)?;
            let vec_items =
                proper_list(&expanded).ok_or_else(|| "syntax: bad vector template".to_string())?;
            Ok(Value::Vector(Rc::new(crate::value::VectorObj::new(
                vec_items,
            ))))
        }
        other => Ok(other.clone()),
    }
}

fn is_ellipsis(v: &Value) -> bool {
    matches!(v, Value::Symbol(s) if sym_str(*s) == ELLIPSIS)
}

/// Pick the pattern variables an ellipsis iterates and how many times.
///
/// Each variable's *effective* depth is its remaining nesting depth minus the
/// ellipses applied to it within the subtemplate. Only the variables with the
/// greatest effective depth are advanced (report §11.19 / SRFI-149): in
/// `[Var ... Var2 ...] ...` the outer ellipsis advances `Var2` (depth 2, one
/// level consumed inside) while `Var` (depth 1) is left to its inner `...`.
fn select_iter_vars(item: &Value, env: &Rc<Env>, proj: &Proj) -> Result<(Vec<Sym>, usize), String> {
    // (var, remaining depth, internal ellipses, count)
    let mut infos: Vec<(Sym, usize, usize, usize)> = Vec::new();
    collect_ell_infos(item, env, proj, 0, &mut infos)?;
    if infos.is_empty() {
        return Err("syntax: ellipsis follows a template with no repeatable variable".into());
    }
    let max = infos
        .iter()
        .map(|(_, remaining, internal, _)| remaining.saturating_sub(*internal))
        .max()
        .unwrap_or(0);
    let mut n: Option<usize> = None;
    let mut iter = Vec::new();
    for (var, remaining, internal, count) in &infos {
        if remaining.saturating_sub(*internal) != max {
            continue;
        }
        iter.push(*var);
        match n {
            None => n = Some(*count),
            Some(m) if m == *count => {}
            Some(_) => return Err("syntax: ellipsis length mismatch".into()),
        }
    }
    Ok((iter, n.unwrap()))
}

/// Walk a template item collecting its pattern variables with (remaining
/// nesting depth, ellipses applied within the item). `acc` accumulates the
/// internal ellipsis count from enclosing `(subtemplate ...)` groups.
fn collect_ell_infos(
    v: &Value,
    env: &Rc<Env>,
    proj: &Proj,
    acc: usize,
    out: &mut Vec<(Sym, usize, usize, usize)>,
) -> Result<(), String> {
    match v {
        Value::Symbol(s) => {
            let obj = match pattern_var(env, *s) {
                Some(o) => o,
                None => return Ok(()),
            };
            let path = proj
                .iter()
                .find(|(x, _)| x == s)
                .map(|(_, p)| p.clone())
                .unwrap_or_default();
            let remaining = tree_depth(&descend(&obj.multi, &path)?);
            let count = many_len(&obj.multi, &path)?;
            match out.iter_mut().find(|(x, _, _, _)| x == s) {
                Some(e) => {
                    if acc > e.2 {
                        e.2 = acc;
                    }
                }
                None => out.push((*s, remaining, acc, count)),
            }
        }
        Value::Pair(_) => {
            let (items, tail) =
                list_to_vec(v).ok_or_else(|| "syntax: circular template".to_string())?;
            let mut i = 0;
            while i < items.len() {
                let mut j = 0;
                while i + 1 + j < items.len() && is_ellipsis(&items[i + 1 + j]) {
                    j += 1;
                }
                collect_ell_infos(&items[i], env, proj, acc + j, out)?;
                i += 1 + j;
            }
            collect_ell_infos(&tail, env, proj, acc, out)?;
        }
        Value::Vector(items) => {
            for it in items.borrow().iter() {
                collect_ell_infos(it, env, proj, acc, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Number of nested `Many` levels in a match tree (its remaining nesting
/// depth at the current projection).
fn tree_depth(tree: &Rc<MatchTree>) -> usize {
    match tree.as_ref() {
        MatchTree::One(_) => 0,
        MatchTree::Many(v) => 1 + v.first().map(tree_depth).unwrap_or(0),
    }
}

fn descend(tree: &Option<Rc<MatchTree>>, path: &[usize]) -> Result<Rc<MatchTree>, String> {
    let mut cur = tree
        .clone()
        .ok_or_else(|| "syntax: missing pattern binding".to_string())?;
    for idx in path {
        match cur.as_ref() {
            MatchTree::Many(v) => {
                cur = v
                    .get(*idx)
                    .cloned()
                    .ok_or_else(|| "syntax: ellipsis index out of range".to_string())?;
            }
            MatchTree::One(_) => return Err("syntax: ellipsis depth mismatch".into()),
        }
    }
    Ok(cur)
}

fn many_len(tree: &Option<Rc<MatchTree>>, path: &[usize]) -> Result<usize, String> {
    match descend(tree, path)?.as_ref() {
        MatchTree::Many(v) => Ok(v.len()),
        MatchTree::One(_) => Err("syntax: pattern variable used without ellipsis".into()),
    }
}

fn project(obj: &Rc<SyntaxObj>, s: Sym, proj: &Proj) -> Result<Value, String> {
    let path = proj
        .iter()
        .find(|(v, _)| *v == s)
        .map(|(_, p)| p.clone())
        .unwrap_or_default();
    let node = descend(&obj.multi, &path)?;
    match node.as_ref() {
        MatchTree::One(v) => Ok(Value::Syntax(Rc::new(SyntaxObj {
            datum: v.clone(),
            env: obj.env.clone(),
            multi: Some(node.clone()),
        }))),
        MatchTree::Many(_) => Err(format!(
            "syntax: pattern variable {} used without ellipsis",
            sym_str(s)
        )),
    }
}

// ---------------------------------------------------------------------------
// Syntax-object procedures

pub fn dispatch(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "identifier?" => Ok(Value::Bool(is_identifier(&args[0]))),
        "syntax->datum" => Ok(datum_of(&args[0])),
        "syntax?" => Ok(Value::Bool(matches!(&args[0], Value::Syntax(_)))),
        "datum->syntax" => {
            let ctxt = as_syntax("datum->syntax", &args[0])?;
            // R6RS: the datum's identifiers take the lexical context of
            // `ctxt`. Attaching that context is done by renaming each
            // identifier against `ctxt`'s environment, so a `datum->syntax`
            // of `#'k` sees exactly the bindings visible where `k` was bound.
            let mut renames = std::collections::HashMap::new();
            let datum = rename_identifiers(&args[1], &ctxt.env, &mut renames);
            Ok(Value::Syntax(Rc::new(SyntaxObj {
                datum,
                env: ctxt.env.clone(),
                multi: None,
            })))
        }
        "free-identifier=?" => {
            let (s1, e1) = identifier_parts("free-identifier=?", &args[0])?;
            let (s2, e2) = identifier_parts("free-identifier=?", &args[1])?;
            Ok(Value::Bool(free_id_eq(s1, &e1, s2, &e2)))
        }
        "bound-identifier=?" => {
            let (s1, _) = identifier_parts("bound-identifier=?", &args[0])?;
            let (s2, _) = identifier_parts("bound-identifier=?", &args[1])?;
            // Identifiers introduced by a template get a fresh (renamed)
            // symbol per expansion, so symbol identity already captures the
            // "same binding marks" relation; two same-named identifiers from
            // different scopes compare unequal even though they are
            // free-identifier=?.
            Ok(Value::Bool(s1 == s2))
        }
        "generate-temporaries" => {
            // R6RS accepts a list or a syntax object wrapping one.
            let src = match &args[0] {
                Value::Syntax(s) => s.datum.clone(),
                other => other.clone(),
            };
            let items =
                proper_list(&src).ok_or_else(|| "generate-temporaries: not a list".to_string())?;
            let out: Vec<Value> = items
                .iter()
                .map(|_| {
                    let g = gensym("t");
                    Value::Syntax(Rc::new(SyntaxObj {
                        datum: Value::Symbol(g),
                        env: crate::builtins::global_env(),
                        multi: None,
                    }))
                })
                .collect();
            Ok(crate::value::list_from_vec(out))
        }
        _ => Err(format!("unbound variable: {}", name)),
    }
}

pub fn is_identifier(v: &Value) -> bool {
    match v {
        Value::Symbol(_) => true,
        Value::Syntax(s) => matches!(s.datum, Value::Symbol(_)),
        _ => false,
    }
}

/// The datum of a syntax object: nested syntax objects are stripped and
/// identifiers are un-renamed so callers see the names they wrote.
pub fn datum_of(v: &Value) -> Value {
    match v {
        Value::Syntax(s) => datum_of(&s.datum),
        Value::Symbol(s) => Value::Symbol(root_symbol(*s)),
        Value::Pair(_) => {
            if let Some((items, tail)) = list_to_vec(v) {
                let items: Vec<Value> = items.iter().map(datum_of).collect();
                let mut out = datum_of(&tail);
                for x in items.into_iter().rev() {
                    out = cons(x, out);
                }
                out
            } else {
                v.clone()
            }
        }
        Value::Vector(items) => {
            let items: Vec<Value> = items.borrow().iter().map(datum_of).collect();
            Value::Vector(Rc::new(crate::value::VectorObj::new(items)))
        }
        other => other.clone(),
    }
}

/// Like `datum_of`, but *keeps* the rename anchors: used to turn a macro
/// expansion result into a form for evaluation, where hygienically renamed
/// identifiers must still resolve at their definition site.
pub fn strip_syntax(v: &Value) -> Value {
    match v {
        Value::Syntax(s) => strip_syntax(&s.datum),
        Value::Pair(_) => {
            if let Some((items, tail)) = list_to_vec(v) {
                let items: Vec<Value> = items.iter().map(strip_syntax).collect();
                let mut out = strip_syntax(&tail);
                for x in items.into_iter().rev() {
                    out = cons(x, out);
                }
                out
            } else {
                v.clone()
            }
        }
        Value::Vector(items) => {
            let items: Vec<Value> = items.borrow().iter().map(strip_syntax).collect();
            Value::Vector(Rc::new(crate::value::VectorObj::new(items)))
        }
        other => other.clone(),
    }
}

fn as_syntax(name: &str, v: &Value) -> Result<Rc<SyntaxObj>, String> {
    match v {
        Value::Syntax(s) => Ok(s.clone()),
        _ => Err(format!(
            "{}: not a syntax object: {}",
            name,
            write_to_string(v)
        )),
    }
}

fn identifier_parts(name: &str, v: &Value) -> Result<(Sym, Rc<Env>), String> {
    match v {
        Value::Syntax(s) => match &s.datum {
            Value::Symbol(sym) => Ok((*sym, s.env.clone())),
            _ => Err(format!("{}: not an identifier", name)),
        },
        Value::Symbol(sym) => Ok((*sym, crate::builtins::global_env())),
        _ => Err(format!("{}: not an identifier", name)),
    }
}

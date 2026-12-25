//! Pretty-printer for `inspect` command values (CLI debugger).

use std::collections::HashSet;
use std::rc::Rc;

use super::{collect_cli_field_names, Colors};
use crate::printer::write_to_string;
use crate::value::{sym_str, Value};

pub(super) fn inspect_atom(colors: &Colors, v: &Value) -> String {
    let s = write_to_string(v);
    match v {
        Value::Int(_) | Value::Rational(_) | Value::Real(_) | Value::Complex(_) => {
            colors.yellow(&s)
        }
        Value::Str(_) | Value::Char(_) => colors.green(&s),
        Value::Symbol(_) => colors.cyan(&s),
        Value::Bool(_) => colors.paint("35", &s),
        _ => colors.dim(&s),
    }
}

pub(super) fn format_inspect(colors: &Colors, v: &Value) -> String {
    let mut out = String::new();
    let mut seen = HashSet::new();
    write_inspect(colors, v, 0, &mut out, &mut seen);
    out
}

fn write_inspect(
    colors: &Colors,
    v: &Value,
    depth: usize,
    out: &mut String,
    seen: &mut HashSet<usize>,
) {
    const MAX_DEPTH: usize = 6;
    const MAX_ITEMS: usize = 100;
    let indent = "  ".repeat(depth);
    let child_indent = "  ".repeat(depth + 1);
    match v {
        Value::Pair(p) => {
            let ptr = Rc::as_ptr(p) as *const () as usize;
            if seen.contains(&ptr) {
                out.push_str(&colors.dim("<cycle>"));
                return;
            }
            if depth >= MAX_DEPTH {
                out.push_str(&colors.dim("(…)"));
                return;
            }
            seen.insert(ptr);
            let mut inserted = vec![ptr];
            out.push_str(&colors.dim("(\n"));
            let mut cur = v.clone();
            let mut idx = 0usize;
            while let Value::Pair(ref q) = cur {
                let qptr = Rc::as_ptr(q) as *const () as usize;
                if qptr != ptr && seen.contains(&qptr) {
                    out.push_str(&child_indent);
                    out.push_str(&colors.dim(". <cycle>\n"));
                    break;
                }
                if qptr != ptr {
                    seen.insert(qptr);
                    inserted.push(qptr);
                }
                let (head, tail) = {
                    let b = q.borrow();
                    (b.0.clone(), b.1.clone())
                };
                out.push_str(&child_indent);
                out.push_str(&colors.dim(&format!("[{}] ", idx)));
                write_inspect(colors, &head, depth + 1, out, seen);
                out.push('\n');
                idx += 1;
                if idx >= MAX_ITEMS {
                    out.push_str(&child_indent);
                    out.push_str(&colors.dim("…\n"));
                    break;
                }
                if matches!(tail, Value::Pair(_)) {
                    cur = tail;
                } else if tail.is_nil() {
                    break;
                } else {
                    out.push_str(&child_indent);
                    out.push_str(&colors.dim(". "));
                    write_inspect(colors, &tail, depth + 1, out, seen);
                    out.push('\n');
                    break;
                }
            }
            for p in inserted {
                seen.remove(&p);
            }
            out.push_str(&indent);
            out.push(')');
        }
        Value::Vector(vec) => {
            let ptr = Rc::as_ptr(vec) as *const () as usize;
            if seen.contains(&ptr) {
                out.push_str(&colors.dim("<cycle>"));
                return;
            }
            if depth >= MAX_DEPTH {
                out.push_str(&colors.dim("#(…)"));
                return;
            }
            seen.insert(ptr);
            let items = vec.borrow().clone();
            out.push_str(&colors.dim("#(\n"));
            for (i, item) in items.iter().take(MAX_ITEMS).enumerate() {
                out.push_str(&child_indent);
                out.push_str(&colors.dim(&format!("[{}] ", i)));
                write_inspect(colors, item, depth + 1, out, seen);
                out.push('\n');
            }
            if items.len() > MAX_ITEMS {
                out.push_str(&child_indent);
                out.push_str(&colors.dim("…\n"));
            }
            seen.remove(&ptr);
            out.push_str(&indent);
            out.push(')');
        }
        Value::Values(vals) => {
            let ptr = Rc::as_ptr(vals) as *const () as usize;
            if seen.contains(&ptr) {
                out.push_str(&colors.dim("<cycle>"));
                return;
            }
            if depth >= MAX_DEPTH {
                out.push_str(&colors.dim("#<values …>"));
                return;
            }
            seen.insert(ptr);
            out.push_str(&colors.dim("#<values\n"));
            for (i, item) in vals.iter().take(MAX_ITEMS).enumerate() {
                out.push_str(&child_indent);
                out.push_str(&colors.dim(&format!("[{}] ", i)));
                write_inspect(colors, item, depth + 1, out, seen);
                out.push('\n');
            }
            seen.remove(&ptr);
            out.push_str(&indent);
            out.push('>');
        }
        Value::Record(rec) => {
            let ptr = Rc::as_ptr(rec) as *const () as usize;
            if seen.contains(&ptr) {
                out.push_str(&colors.dim("<cycle>"));
                return;
            }
            if depth >= MAX_DEPTH {
                out.push_str(&colors.dim("#<record …>"));
                return;
            }
            seen.insert(ptr);
            let rtd = rec.rtd.borrow().clone();
            let mut names = Vec::new();
            collect_cli_field_names(&rtd, &mut names);
            out.push_str(&colors.cyan(&format!("#<record {}>\n", sym_str(rtd.name))));
            let fields = rec.fields.borrow().clone();
            for (i, field) in fields.iter().enumerate() {
                out.push_str(&child_indent);
                let name = names.get(i).cloned().unwrap_or_else(|| format!("[{}]", i));
                out.push_str(&colors.cyan(&format!("{} = ", name)));
                write_inspect(colors, field, depth + 1, out, seen);
                out.push('\n');
            }
            seen.remove(&ptr);
            out.push_str(&indent);
            out.push('>');
        }
        Value::Hashtable(ht) => {
            let ptr = Rc::as_ptr(ht) as *const () as usize;
            if seen.contains(&ptr) {
                out.push_str(&colors.dim("<cycle>"));
                return;
            }
            if depth >= MAX_DEPTH {
                out.push_str(&colors.dim("#<hashtable …>"));
                return;
            }
            seen.insert(ptr);
            let entries = ht.entries.borrow().clone();
            out.push_str(&colors.cyan(&format!("#<hashtable {} entries>\n", entries.len())));
            for (k, val) in entries.iter().take(MAX_ITEMS) {
                out.push_str(&child_indent);
                out.push_str(&inspect_atom(colors, k));
                out.push_str(&colors.dim(" => "));
                write_inspect(colors, val, depth + 1, out, seen);
                out.push('\n');
            }
            if entries.len() > MAX_ITEMS {
                out.push_str(&child_indent);
                out.push_str(&colors.dim("…\n"));
            }
            seen.remove(&ptr);
            out.push_str(&indent);
            out.push('>');
        }
        _ => out.push_str(&inspect_atom(colors, v)),
    }
}

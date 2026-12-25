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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hashtable::{Hashtable, Kind};
    use crate::records::{Record, RecordType};
    use crate::value::{cons, intern, Complex, Pair, VectorObj};
    use num_bigint::BigInt;
    use num_rational::BigRational;
    use std::cell::{Cell, RefCell};

    fn int(n: i64) -> Value {
        Value::Int(BigInt::from(n))
    }

    fn string(s: &str) -> Value {
        Value::Str(Rc::new(RefCell::new(s.to_string())))
    }

    #[test]
    fn inspect_atoms_cover_types_and_colors() {
        let plain = Colors(false);
        let colored = Colors(true);
        let cases: Vec<(Value, &str)> = vec![
            (int(42), "42"),
            (
                Value::Rational(Rc::new(BigRational::new(BigInt::from(1), BigInt::from(2)))),
                "1/2",
            ),
            (Value::Real(1.5), "1.5"),
            (
                Value::Complex(Rc::new(Complex {
                    re: int(1),
                    im: int(2),
                })),
                "1+2i",
            ),
            (string("hi"), "\"hi\""),
            (Value::Char('a'), "#\\a"),
            (Value::Symbol(intern("sym")), "sym"),
            (Value::Bool(true), "#t"),
            (Value::Nil, "()"),
            (
                Value::Bytevector(Rc::new(RefCell::new(vec![1, 2, 3]))),
                "#vu8(1 2 3)",
            ),
        ];
        for (v, want) in cases {
            let out = inspect_atom(&plain, &v);
            assert_eq!(out, want);
            let colored_out = inspect_atom(&colored, &v);
            assert!(
                colored_out.contains('\x1b'),
                "colored atom missing ANSI: {:?}",
                colored_out
            );
        }
    }

    #[test]
    fn inspect_pairs_cycles_dotted_tail_and_limits() {
        let c = Colors(false);
        let list = cons(int(1), cons(int(2), Value::Nil));
        let out = format_inspect(&c, &list);
        assert!(out.starts_with("(\n"), "out: {}", out);
        assert!(out.contains("[0] 1"));
        assert!(out.contains("[1] 2"));
        assert!(out.trim_end().ends_with(')'), "out: {}", out);

        let dotted = cons(int(1), int(2));
        let out = format_inspect(&c, &dotted);
        assert!(out.contains(". 2"), "out: {}", out);

        // Car cycle: recursive head hits the root pair already in `seen`.
        let p = Rc::new(RefCell::new(Pair(Value::Nil, Value::Nil)));
        p.borrow_mut().0 = Value::Pair(p.clone());
        let out = format_inspect(&c, &Value::Pair(p));
        assert!(out.contains("<cycle>"), "out: {}", out);

        // Tail cycle back to a non-root pair in the spine.
        let p0 = Rc::new(RefCell::new(Pair(int(0), Value::Nil)));
        let p1 = Rc::new(RefCell::new(Pair(int(1), Value::Nil)));
        let p2 = Rc::new(RefCell::new(Pair(int(2), Value::Nil)));
        p0.borrow_mut().1 = Value::Pair(p1.clone());
        p1.borrow_mut().1 = Value::Pair(p2.clone());
        p2.borrow_mut().1 = Value::Pair(p1.clone());
        let out = format_inspect(&c, &Value::Pair(p0));
        assert!(out.contains(". <cycle>"), "out: {}", out);

        // Long improper-ish list triggers item truncation before 105 entries.
        let mut long = Value::Nil;
        for i in (0..105).rev() {
            long = cons(int(i), long);
        }
        let out = format_inspect(&c, &long);
        assert!(out.contains('…'), "out: {}", out);

        // Depth limit emits the pair placeholder.
        let mut nested = int(1);
        for _ in 0..8 {
            nested = cons(nested, Value::Nil);
        }
        let out = format_inspect(&c, &nested);
        assert!(out.contains("(…)"), "out: {}", out);
    }

    #[test]
    fn inspect_vectors_values_records_and_hashtables() {
        let c = Colors(false);

        // Vector: atoms, self-cycle, item truncation and depth cap.
        let v = Value::Vector(Rc::new(VectorObj::new(vec![int(1), int(2)])));
        let out = format_inspect(&c, &v);
        assert!(out.contains("#(\n"));
        assert!(out.contains("[0] 1"));
        let cyc = Rc::new(VectorObj::new(Vec::new()));
        cyc.borrow_mut().push(Value::Vector(cyc.clone()));
        let out = format_inspect(&c, &Value::Vector(cyc));
        assert!(out.contains("<cycle>"), "out: {}", out);
        let big = Value::Vector(Rc::new(VectorObj::new((0..105).map(int).collect())));
        assert!(format_inspect(&c, &big).contains('…'));
        let mut nested = int(0);
        for _ in 0..8 {
            nested = Value::Vector(Rc::new(VectorObj::new(vec![nested])));
        }
        assert!(format_inspect(&c, &nested).contains("#(…)"));

        // Values: normal expansion and depth cap.
        let vals = Value::Values(Rc::new(vec![int(1), string("x")]));
        let out = format_inspect(&c, &vals);
        assert!(out.contains("#<values\n"), "out: {}", out);
        assert!(out.contains("[0] 1"), "out: {}", out);
        let mut nested = int(0);
        for _ in 0..8 {
            nested = Value::Values(Rc::new(vec![nested]));
        }
        assert!(format_inspect(&c, &nested).contains("#<values …>"));

        // Records: inherited parent field names, child fields, cycle/depth.
        let parent_rtd = Rc::new(RecordType {
            name: intern("parent"),
            parent: None,
            uid: None,
            sealed: false,
            opaque: false,
            fields: vec![intern("x")],
            mutable: vec![false],
            cd: RefCell::new(None),
        });
        let child_rtd = Rc::new(RecordType {
            name: intern("child"),
            parent: Some(parent_rtd),
            uid: None,
            sealed: false,
            opaque: false,
            fields: vec![intern("y")],
            mutable: vec![false],
            cd: RefCell::new(None),
        });
        let rec = Value::Record(Rc::new(Record {
            rtd: RefCell::new(child_rtd.clone()),
            fields: RefCell::new(vec![int(10), int(20)]),
        }));
        let out = format_inspect(&c, &rec);
        assert!(out.contains("#<record child>"), "out: {}", out);
        assert!(out.contains("x = 10"), "out: {}", out);
        assert!(out.contains("y = 20"), "out: {}", out);

        let cyc_rec = Rc::new(Record {
            rtd: RefCell::new(child_rtd.clone()),
            fields: RefCell::new(Vec::new()),
        });
        cyc_rec
            .fields
            .borrow_mut()
            .push(Value::Record(cyc_rec.clone()));
        assert!(format_inspect(&c, &Value::Record(cyc_rec)).contains("<cycle>"));

        let mut nested = int(0);
        for _ in 0..8 {
            nested = Value::Record(Rc::new(Record {
                rtd: RefCell::new(child_rtd.clone()),
                fields: RefCell::new(vec![nested]),
            }));
        }
        assert!(format_inspect(&c, &nested).contains("#<record …>"));

        // Hashtables: entries, cycles, item truncation and depth cap.
        let ht = Rc::new(Hashtable {
            kind: Kind::Equal,
            entries: RefCell::new(vec![(int(1), int(2))]),
            mutable: Cell::new(true),
        });
        let out = format_inspect(&c, &Value::Hashtable(ht.clone()));
        assert!(out.contains("#<hashtable 1 entries>"), "out: {}", out);
        assert!(out.contains("1 => 2"), "out: {}", out);

        ht.entries
            .borrow_mut()
            .push((int(3), Value::Hashtable(ht.clone())));
        assert!(format_inspect(&c, &Value::Hashtable(ht.clone())).contains("<cycle>"));

        let big_ht = Rc::new(Hashtable {
            kind: Kind::Equal,
            entries: RefCell::new((0..105).map(|i| (int(i), int(i))).collect()),
            mutable: Cell::new(true),
        });
        assert!(format_inspect(&c, &Value::Hashtable(big_ht)).contains('…'));

        let mut nested = Value::Nil;
        for _ in 0..8 {
            let h = Rc::new(Hashtable {
                kind: Kind::Equal,
                entries: RefCell::new(vec![(int(0), nested)]),
                mutable: Cell::new(true),
            });
            nested = Value::Hashtable(h);
        }
        assert!(format_inspect(&c, &nested).contains("#<hashtable …>"));
    }
}

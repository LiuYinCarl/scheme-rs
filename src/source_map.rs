//! Source locations for debugging.
//!
//! Values in scheme-rs are interned/immediate atoms and `Rc` heap objects;
//! only heap objects have a stable identity. The reader can therefore attach
//! a source span to every list/vector it allocates in a side table keyed by
//! the object's pointer. The table holds a strong reference to the value so
//! addresses cannot be reused by a later allocation while the table lives.
//!
//! Synthetic expressions produced by macro expansion or desugaring have no
//! entry of their own; the evaluator inherits the enclosing source span for
//! them (see `debug`).

use std::collections::HashMap;
use std::rc::Rc;

use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourcePos {
    pub line: u32,
    pub col: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSpan {
    pub file: Rc<str>,
    pub start_line: u32,
    pub start_col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

impl SourceSpan {
    pub fn line(&self) -> u32 {
        self.start_line
    }
}

struct Entry {
    /// Keeps the object (and therefore its address) alive for the lifetime
    /// of the map.
    _value: Value,
    span: SourceSpan,
}

#[derive(Default)]
pub struct SourceMap {
    entries: HashMap<usize, Entry>,
}

fn object_id(v: &Value) -> Option<usize> {
    match v {
        Value::Pair(p) => Some(Rc::as_ptr(p) as *const () as usize),
        Value::Vector(p) => Some(Rc::as_ptr(p) as *const () as usize),
        _ => None,
    }
}

impl SourceMap {
    pub fn new() -> SourceMap {
        SourceMap::default()
    }

    pub fn insert(&mut self, v: &Value, span: SourceSpan) {
        if let Some(id) = object_id(v) {
            self.entries.insert(
                id,
                Entry {
                    _value: v.clone(),
                    span,
                },
            );
        }
    }

    pub fn span_of(&self, v: &Value) -> Option<&SourceSpan> {
        let id = object_id(v)?;
        self.entries.get(&id).map(|e| &e.span)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn spans(&self) -> impl Iterator<Item = &SourceSpan> {
        self.entries.values().map(|e| &e.span)
    }

    pub fn line_starts(&self) -> std::collections::HashSet<u32> {
        self.entries.values().map(|e| e.span.start_line).collect()
    }

    pub fn file_line_starts(&self, file: &str) -> std::collections::HashSet<u32> {
        self.entries
            .values()
            .filter(|e| &*e.span.file == file)
            .map(|e| e.span.start_line)
            .collect()
    }

    /// Resolve a requested breakpoint line to the requested line if it has
    /// an expression start, otherwise the next executable start line (GDB/
    /// LLDB style line sliding).
    pub fn resolve_line(&self, line: u32) -> Option<u32> {
        resolve_line_from_starts(&self.line_starts(), line)
    }
}

/// Pick `line` if present in `starts`, else the smallest start line after it.
pub fn resolve_line_from_starts(starts: &std::collections::HashSet<u32>, line: u32) -> Option<u32> {
    if starts.contains(&line) {
        Some(line)
    } else {
        starts.iter().copied().filter(|&l| l > line).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_objects_have_distinct_identity() {
        let a = crate::value::list_from_vec(vec![Value::Int(1.into())]);
        let b = crate::value::list_from_vec(vec![Value::Int(1.into())]);
        let mut map = SourceMap::new();
        map.insert(
            &a,
            SourceSpan {
                file: Rc::from("x.scm"),
                start_line: 1,
                start_col: 1,
                end_line: 1,
                end_col: 2,
            },
        );
        assert_eq!(map.span_of(&a).unwrap().start_line, 1);
        assert!(map.span_of(&b).is_none());
        // A clone of the same Rc has the same identity.
        assert_eq!(map.span_of(&a.clone()).unwrap().start_line, 1);
    }

    #[test]
    fn atoms_are_not_mapped() {
        let mut map = SourceMap::new();
        let s = Value::sym("x");
        map.insert(
            &s,
            SourceSpan {
                file: Rc::from("x.scm"),
                start_line: 1,
                start_col: 1,
                end_line: 1,
                end_col: 2,
            },
        );
        assert!(map.span_of(&s).is_none());
        assert!(map.is_empty());
    }
}

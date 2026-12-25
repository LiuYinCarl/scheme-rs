//! Stopped-context inspection API: frames, scopes, variable expansion,
//! evaluation in a frame, value previews and editing.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use num_bigint::BigInt;

use super::session::{with_suppressed, DebugSession};
use crate::dialect::Dialect;
use crate::env::Env;
use crate::error::EvalError;
use crate::eval::{Cont, ContObj, Machine, WindHook, WindList};
use crate::printer::write_to_string;
use crate::reader::{self, ReadOptions};
use crate::source_map::SourceSpan;
use crate::value::{display_name, list_to_vec, sym_str, Sym, Value};

// ---------------------------------------------------------------------------
// Stopped-context inspection API

#[derive(Clone)]
pub struct FrameInfo {
    pub id: usize,
    pub name: String,
    pub env: Rc<Env>,
    pub span: Option<SourceSpan>,
    pub tail: bool,
}

#[derive(Clone)]
pub struct WindInfo {
    pub before: String,
    pub after: String,
}

fn truncate_label(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

fn hook_label(hook: &WindHook) -> String {
    match hook {
        WindHook::Thunk(v) => match v {
            Value::Closure(c) => {
                let body = c
                    .body
                    .iter()
                    .map(write_to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                truncate_label(format!("#<procedure {}>", body), 120)
            }
            other => truncate_label(write_to_string(other), 120),
        },
        WindHook::PortEnter(sw) => {
            format!(
                "port-enter ({})",
                if sw.is_input { "input" } else { "output" }
            )
        }
        WindHook::PortLeave(sw) => {
            format!(
                "port-leave ({})",
                if sw.is_input { "input" } else { "output" }
            )
        }
    }
}

fn collect_winds(winds: &WindList) -> Vec<WindInfo> {
    let mut out = Vec::new();
    let mut cur = winds.clone();
    while let Some(node) = cur {
        out.push(WindInfo {
            before: hook_label(&node.wind.before),
            after: hook_label(&node.wind.after),
        });
        cur = node.parent.clone();
    }
    out.reverse();
    out
}

#[derive(Clone)]
pub struct ScopeInfo {
    pub name: String,
    pub variables_reference: i32,
    pub expensive: bool,
}

#[derive(Clone)]
pub struct VariableInfo {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    pub variables_reference: i32,
    pub indexed_variables: Option<usize>,
}

#[derive(Clone)]
pub struct EvaluateInfo {
    pub result: String,
    pub type_name: Option<String>,
    pub variables_reference: i32,
}

enum VarNode {
    Locals {
        env: Rc<Env>,
        #[allow(dead_code)]
        frame: usize,
    },
    Globals {
        env: Rc<Env>,
    },
    Value(Value),
}

struct VarStore {
    next: i32,
    nodes: HashMap<i32, VarNode>,
}

impl VarStore {
    fn new() -> VarStore {
        VarStore {
            next: 1,
            nodes: HashMap::new(),
        }
    }
    fn alloc(&mut self, node: VarNode) -> i32 {
        let id = self.next;
        self.next += 1;
        self.nodes.insert(id, node);
        id
    }
}

pub struct StopContext {
    pub session: Rc<DebugSession>,
    pub frames: Vec<FrameInfo>,
    pub current_expr: Value,
    winds: Vec<WindInfo>,
    cont: Option<Cont>,
    wind_list: Option<WindList>,
    vars: RefCell<VarStore>,
}

impl StopContext {
    pub(super) fn new(
        session: Rc<DebugSession>,
        frames: Vec<FrameInfo>,
        current_expr: Value,
        machine: Option<&Machine>,
    ) -> StopContext {
        let (winds, cont, wind_list) = match machine {
            Some(m) => (
                collect_winds(&m.winds),
                Some(m.cont.clone()),
                Some(m.winds.clone()),
            ),
            None => (Vec::new(), None, None),
        };
        StopContext {
            session,
            frames,
            current_expr,
            winds,
            cont,
            wind_list,
            vars: RefCell::new(VarStore::new()),
        }
    }

    pub fn winds(&self) -> &[WindInfo] {
        &self.winds
    }

    pub fn has_continuation(&self) -> bool {
        self.cont.is_some() && self.wind_list.is_some()
    }

    pub fn capture_continuation(&self) -> Result<Rc<ContObj>, EvalError> {
        match (&self.cont, &self.wind_list) {
            (Some(cont), Some(winds)) => Ok(Rc::new(ContObj {
                cont: cont.clone(),
                winds: winds.clone(),
            })),
            _ => Err("capture: no continuation available at this stop".into()),
        }
    }

    pub fn frames(&self) -> &[FrameInfo] {
        &self.frames
    }

    pub fn frame(&self, id: usize) -> Option<&FrameInfo> {
        self.frames.iter().find(|f| f.id == id)
    }

    pub fn frame_name(&self, id: usize) -> Option<&str> {
        self.frame(id).map(|f| f.name.as_str())
    }

    fn frame_env(&self, frame: Option<usize>) -> Result<Rc<Env>, EvalError> {
        match frame {
            Some(id) => Ok(self
                .frame(id)
                .ok_or_else(|| format!("invalid frameId: {}", id))?
                .env
                .clone()),
            None => Ok(self.session.root_env.clone()),
        }
    }

    /// Evaluate `expr` in the selected frame's lexical environment (or the
    /// root environment when `frame` is `None`). Debug hooks are suppressed
    /// for the duration.
    pub fn evaluate_at(&self, frame: Option<usize>, expr: &str) -> Result<Value, EvalError> {
        let env = self.frame_env(frame)?;
        self.evaluate_env(&env, expr)
    }

    /// Expand outermost syntax-rules macro uses in `expr` using the selected
    /// frame's lexical environment.
    pub fn expand_at(&self, frame: Option<usize>, expr: &str) -> Result<Value, EvalError> {
        let env = self.frame_env(frame)?;
        let forms =
            reader::read_all_strict_with(expr, ReadOptions::for_dialect(self.session.dialect))
                .map_err(|e| match e {
                    reader::ReadError::Eof => "unexpected end of input".to_string(),
                    reader::ReadError::Msg(m) => m,
                })?;
        if forms.len() != 1 {
            return Err("expand: expected exactly one expression".into());
        }
        crate::eval::macroexpand(&forms[0], &env)
    }

    /// Expand the expression at the current stop.
    pub fn expand_current(&self, frame: Option<usize>) -> Result<Value, EvalError> {
        let env = self.frame_env(frame)?;
        crate::eval::macroexpand(&self.current_expr, &env)
    }

    pub fn evaluate_env(&self, env: &Rc<Env>, expr: &str) -> Result<Value, EvalError> {
        let forms =
            reader::read_all_strict_with(expr, ReadOptions::for_dialect(self.session.dialect))
                .map_err(|e| match e {
                    reader::ReadError::Eof => "unexpected end of input".to_string(),
                    reader::ReadError::Msg(m) => m,
                })?;
        if forms.is_empty() {
            return Err("empty expression".into());
        }
        with_suppressed(env, || crate::eval::eval_program(forms, env))
    }

    pub fn scopes(&self, frame_id: usize) -> Result<Vec<ScopeInfo>, EvalError> {
        let frame = self
            .frame(frame_id)
            .ok_or_else(|| format!("invalid frameId: {}", frame_id))?;
        let mut store = self.vars.borrow_mut();
        let locals_ref = store.alloc(VarNode::Locals {
            env: frame.env.clone(),
            frame: frame_id,
        });
        let globals_ref = store.alloc(VarNode::Globals {
            env: self.session.root_env.clone(),
        });
        Ok(vec![
            ScopeInfo {
                name: "Locals".into(),
                variables_reference: locals_ref,
                expensive: false,
            },
            ScopeInfo {
                name: "Globals".into(),
                variables_reference: globals_ref,
                expensive: true,
            },
        ])
    }

    fn alloc_value(&self, v: Value) -> i32 {
        if !is_expandable(&v) {
            return 0;
        }
        self.vars.borrow_mut().alloc(VarNode::Value(v))
    }

    fn variable_from_value(&self, name: String, v: &Value) -> VariableInfo {
        VariableInfo {
            name,
            value: preview(v),
            type_name: Some(type_name(v)),
            variables_reference: self.alloc_value(v.clone()),
            indexed_variables: indexed_len(v),
        }
    }

    pub fn variables(&self, reference: i32) -> Result<Vec<VariableInfo>, EvalError> {
        let node = {
            let store = self.vars.borrow();
            match store.nodes.get(&reference) {
                Some(VarNode::Locals { env, frame }) => VarNode::Locals {
                    env: env.clone(),
                    frame: *frame,
                },
                Some(VarNode::Globals { env }) => VarNode::Globals { env: env.clone() },
                Some(VarNode::Value(v)) => VarNode::Value(v.clone()),
                None => return Err(format!("invalid variablesReference: {}", reference).into()),
            }
        };
        match node {
            VarNode::Locals { env, .. } => Ok(self.env_variables(&env, true)),
            VarNode::Globals { env } => Ok(self.env_variables(&env, false)),
            VarNode::Value(v) => Ok(self.value_variables(&v)),
        }
    }

    fn env_variables(&self, env: &Rc<Env>, chain: bool) -> Vec<VariableInfo> {
        let mut seen = HashSet::new();
        let mut bindings: Vec<(String, Rc<RefCell<Value>>)> = Vec::new();
        let mut cur = Some(env.clone());
        while let Some(e) = cur {
            // Locals are the lexical frames below the global environment;
            // the global frame is exposed separately by the Globals scope.
            if chain && Rc::ptr_eq(&e, &self.session.root_env) {
                break;
            }
            let vars = e.vars.borrow();
            let mut entries: Vec<(String, Rc<RefCell<Value>>)> = vars
                .iter()
                .map(|(s, loc)| (display_name(*s), loc.clone()))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, loc) in entries {
                if seen.insert(name.clone()) {
                    bindings.push((name, loc));
                }
            }
            if !chain {
                break;
            }
            cur = e.parent.clone();
        }
        bindings.sort_by(|a, b| a.0.cmp(&b.0));
        bindings
            .into_iter()
            .map(|(name, loc)| {
                let v = loc.borrow().clone();
                self.variable_from_value(name, &v)
            })
            .collect()
    }

    fn value_variables(&self, v: &Value) -> Vec<VariableInfo> {
        let mut out = Vec::new();
        match v {
            Value::Pair(_) => {
                let mut seen = HashSet::new();
                let mut cur = v.clone();
                let mut idx = 0usize;
                loop {
                    match cur {
                        Value::Pair(ref p) => {
                            let ptr = Rc::as_ptr(p) as *const () as usize;
                            if !seen.insert(ptr) {
                                out.push(VariableInfo {
                                    name: format!("[{}]", idx),
                                    value: "<cycle>".into(),
                                    type_name: None,
                                    variables_reference: 0,
                                    indexed_variables: None,
                                });
                                break;
                            }
                            let (head, tail) = {
                                let b = p.borrow();
                                (b.0.clone(), b.1.clone())
                            };
                            out.push(self.variable_from_value(format!("[{}]", idx), &head));
                            idx += 1;
                            if idx >= 1000 {
                                out.push(VariableInfo {
                                    name: "...".into(),
                                    value: "<list truncated>".into(),
                                    type_name: None,
                                    variables_reference: 0,
                                    indexed_variables: None,
                                });
                                break;
                            }
                            cur = tail;
                        }
                        Value::Nil => break,
                        other => {
                            out.push(self.variable_from_value(".tail".into(), &other));
                            break;
                        }
                    }
                }
            }
            Value::Vector(vec) => {
                let items: Vec<Value> = vec.borrow().clone();
                for (i, item) in items.iter().take(1000).enumerate() {
                    out.push(self.variable_from_value(format!("[{}]", i), item));
                }
            }
            Value::Bytevector(bytes) => {
                let items: Vec<u8> = bytes.borrow().clone();
                for (i, b) in items.iter().take(1000).enumerate() {
                    let val = Value::Int(BigInt::from(*b));
                    out.push(self.variable_from_value(format!("[{}]", i), &val));
                }
            }
            Value::Values(vals) => {
                for (i, item) in vals.iter().take(1000).enumerate() {
                    out.push(self.variable_from_value(format!("[{}]", i), item));
                }
            }
            Value::Record(rec) => {
                let rtd = rec.rtd.borrow().clone();
                let mut names = Vec::new();
                collect_field_names(&rtd, &mut names);
                let fields: Vec<Value> = rec.fields.borrow().clone();
                for (i, field) in fields.iter().enumerate() {
                    let name = names
                        .get(i)
                        .map(|s| sym_str(*s))
                        .unwrap_or_else(|| format!("[{}]", i));
                    out.push(self.variable_from_value(name, field));
                }
            }
            Value::Hashtable(ht) => {
                let entries: Vec<(Value, Value)> = ht.entries.borrow().clone();
                for (i, (k, v)) in entries.iter().enumerate().take(1000) {
                    let key = preview(k);
                    out.push(self.variable_from_value(format!("[{}] {}", i, key), v));
                }
            }
            _ => {}
        }
        out
    }

    pub fn set_variable(
        &self,
        reference: i32,
        name: &str,
        value_expr: &str,
    ) -> Result<VariableInfo, EvalError> {
        let new_val = parse_value(value_expr, self.session.dialect)?;
        let node = {
            let store = self.vars.borrow();
            match store.nodes.get(&reference) {
                Some(VarNode::Locals { env, frame }) => VarNode::Locals {
                    env: env.clone(),
                    frame: *frame,
                },
                Some(VarNode::Globals { env }) => VarNode::Globals { env: env.clone() },
                Some(VarNode::Value(v)) => VarNode::Value(v.clone()),
                None => return Err(format!("invalid variablesReference: {}", reference).into()),
            }
        };
        match node {
            VarNode::Locals { env, .. } => {
                let loc = find_local_location(&env, name, &self.session.root_env)
                    .ok_or_else(|| format!("no such local variable: {}", name))?;
                *loc.borrow_mut() = new_val.clone();
                Ok(self.variable_from_value(name.to_string(), &new_val))
            }
            VarNode::Globals { env } => {
                let loc = find_location(&env, name, false)
                    .ok_or_else(|| format!("no such global variable: {}", name))?;
                *loc.borrow_mut() = new_val.clone();
                Ok(self.variable_from_value(name.to_string(), &new_val))
            }
            VarNode::Value(root) => {
                assign_child(&root, name, new_val.clone())?;
                Ok(self.variable_from_value(name.to_string(), &new_val))
            }
        }
    }

    pub fn evaluate_info(
        &self,
        frame: Option<usize>,
        expr: &str,
    ) -> Result<EvaluateInfo, EvalError> {
        let v = self.evaluate_at(frame, expr)?;
        Ok(EvaluateInfo {
            result: preview(&v),
            type_name: Some(type_name(&v)),
            variables_reference: self.alloc_value(v),
        })
    }

    pub fn value_ref(&self, v: Value) -> (String, Option<String>, i32) {
        let ref_id = self.alloc_value(v.clone());
        (preview(&v), Some(type_name(&v)), ref_id)
    }

    /// Completion candidates visible at `frame` (or the root environment)
    /// whose name starts with `prefix`. Used by DAP `completions`.
    pub fn completion_candidates(&self, frame: Option<usize>, prefix: &str) -> Vec<String> {
        let env = frame
            .and_then(|id| self.frame(id))
            .map(|f| f.env.clone())
            .unwrap_or_else(|| self.session.root_env.clone());
        let mut out = HashSet::new();
        let mut cur = Some(env);
        while let Some(e) = cur {
            for s in e.vars.borrow().keys() {
                let name = display_name(*s);
                if !name.contains(' ') && name.starts_with(prefix) {
                    out.insert(name);
                }
            }
            for s in e.macros.borrow().keys() {
                let name = display_name(*s);
                if !name.contains(' ') && name.starts_with(prefix) {
                    out.insert(name);
                }
            }
            cur = e.parent.clone();
        }
        for kw in crate::env::KEYWORDS {
            if kw.starts_with(prefix) {
                out.insert((*kw).to_string());
            }
        }
        let mut v: Vec<String> = out.into_iter().collect();
        v.sort();
        v.truncate(200);
        v
    }
}

fn find_local_location(env: &Rc<Env>, name: &str, root: &Rc<Env>) -> Option<Rc<RefCell<Value>>> {
    let mut cur = Some(env.clone());
    while let Some(e) = cur {
        if Rc::ptr_eq(&e, root) {
            break;
        }
        {
            let vars = e.vars.borrow();
            for (s, loc) in vars.iter() {
                if display_name(*s) == name {
                    return Some(loc.clone());
                }
            }
        }
        cur = e.parent.clone();
    }
    None
}

fn find_location(env: &Rc<Env>, name: &str, chain: bool) -> Option<Rc<RefCell<Value>>> {
    let mut cur = Some(env.clone());
    while let Some(e) = cur {
        {
            let vars = e.vars.borrow();
            for (s, loc) in vars.iter() {
                if display_name(*s) == name {
                    return Some(loc.clone());
                }
            }
        }
        if !chain {
            break;
        }
        cur = e.parent.clone();
    }
    None
}

fn parse_value(src: &str, dialect: Dialect) -> Result<Value, EvalError> {
    let mut forms = reader::read_all_strict_with(src, ReadOptions::for_dialect(dialect)).map_err(
        |e| match e {
            reader::ReadError::Eof => "unexpected end of input".to_string(),
            reader::ReadError::Msg(m) => m,
        },
    )?;
    if forms.len() != 1 {
        return Err("expected exactly one datum".into());
    }
    Ok(forms.remove(0))
}

fn assign_child(root: &Value, name: &str, new_val: Value) -> Result<(), EvalError> {
    let idx = name
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .and_then(|s| s.parse::<usize>().ok());
    match root {
        Value::Pair(_) => {
            if let Some(i) = idx {
                let mut cur = root.clone();
                let mut n = 0;
                let mut seen = HashSet::new();
                loop {
                    match cur {
                        Value::Pair(ref p) => {
                            if !seen.insert(Rc::as_ptr(p) as *const () as usize) {
                                return Err("cannot assign into a cyclic list".into());
                            }
                            let next = {
                                let mut b = p.borrow_mut();
                                if n == i {
                                    b.0 = new_val;
                                    return Ok(());
                                }
                                b.1.clone()
                            };
                            cur = next;
                            n += 1;
                        }
                        _ => return Err(format!("index out of range: {}", name).into()),
                    }
                }
            } else if name == ".tail" {
                // Walk to the last pair of the spine and replace its cdr.
                let mut cur = root.clone();
                let mut seen = HashSet::new();
                loop {
                    match cur {
                        Value::Pair(ref p) => {
                            if !seen.insert(Rc::as_ptr(p) as *const () as usize) {
                                return Err("cannot assign into a cyclic list".into());
                            }
                            let next = p.borrow().1.clone();
                            if !matches!(next, Value::Pair(_)) {
                                p.borrow_mut().1 = new_val;
                                return Ok(());
                            }
                            cur = next;
                        }
                        _ => return Err("not a pair".into()),
                    }
                }
            } else {
                Err(format!("unknown field: {}", name).into())
            }
        }
        Value::Vector(vec) => {
            let i = idx.ok_or_else(|| format!("unknown field: {}", name))?;
            let mut b = vec.borrow_mut();
            if i >= b.len() {
                return Err(format!("index out of range: {}", name).into());
            }
            b[i] = new_val;
            Ok(())
        }
        Value::Bytevector(bytes) => {
            let i = idx.ok_or_else(|| format!("unknown field: {}", name))?;
            let n = match new_val {
                Value::Int(ref bi) => {
                    use num_traits::ToPrimitive;
                    bi.to_u8()
                        .ok_or_else(|| "value is not a byte".to_string())?
                }
                _ => return Err("value is not a byte".into()),
            };
            let mut b = bytes.borrow_mut();
            if i >= b.len() {
                return Err(format!("index out of range: {}", name).into());
            }
            b[i] = n;
            Ok(())
        }
        Value::Record(rec) => {
            let rtd = rec.rtd.borrow().clone();
            let mut names = Vec::new();
            collect_field_names(&rtd, &mut names);
            let i = idx.or_else(|| names.iter().position(|s| sym_str(*s) == name));
            let Some(i) = i else {
                return Err(format!("unknown field: {}", name).into());
            };
            let mut fields = rec.fields.borrow_mut();
            if i >= fields.len() {
                return Err(format!("index out of range: {}", name).into());
            }
            fields[i] = new_val;
            Ok(())
        }
        _ => Err("value has no expandable children".into()),
    }
}

pub fn is_expandable(v: &Value) -> bool {
    matches!(
        v,
        Value::Pair(_)
            | Value::Vector(_)
            | Value::Bytevector(_)
            | Value::Values(_)
            | Value::Record(_)
            | Value::Hashtable(_)
    )
}

fn collect_field_names(rtd: &Rc<crate::records::RecordType>, out: &mut Vec<Sym>) {
    if let Some(parent) = &rtd.parent {
        collect_field_names(parent, out);
    }
    out.extend(rtd.fields.iter().copied());
}

fn indexed_len(v: &Value) -> Option<usize> {
    match v {
        Value::Vector(vec) => Some(vec.borrow().len()),
        Value::Bytevector(b) => Some(b.borrow().len()),
        Value::Values(vals) => Some(vals.len()),
        Value::Pair(_) => list_to_vec(v).map(|(items, tail)| {
            let extra = if tail.is_nil() { 0 } else { 1 };
            items.len() + extra
        }),
        _ => None,
    }
}

fn type_name(v: &Value) -> String {
    match v {
        Value::Nil => "nil",
        Value::Bool(_) => "boolean",
        Value::Int(_) | Value::Rational(_) | Value::Real(_) | Value::Complex(_) => "number",
        Value::Char(_) => "char",
        Value::Str(_) => "string",
        Value::Symbol(_) => "symbol",
        Value::Pair(_) => "pair",
        Value::Vector(_) => "vector",
        Value::Bytevector(_) => "bytevector",
        Value::Primitive(_) | Value::Closure(_) | Value::Continuation(_) => "procedure",
        Value::Port(_) => "port",
        Value::Eof => "eof",
        Value::Unspecified => "unspecified",
        Value::Unassigned => "unassigned",
        Value::Promise(_) => "promise",
        Value::Values(_) => "values",
        Value::Env(_) => "environment",
        Value::RecordType(_) | Value::Record(_) | Value::ConstructorDescriptor(_) => "record",
        Value::Hashtable(_) => "hashtable",
        Value::Condition(_) => "condition",
        Value::Syntax(_) => "syntax",
        Value::VariableTransformer(_) => "procedure",
    }
    .into()
}

/// Short human-readable preview; bounded so huge/cyclic data does not blow
/// up the protocol frame.
fn preview(v: &Value) -> String {
    let mut out = String::new();
    write_preview(v, 0, &mut out);
    if out.chars().count() > 400 {
        let mut s: String = out.chars().take(400).collect();
        s.push('…');
        s
    } else {
        out
    }
}

fn write_preview(v: &Value, depth: usize, out: &mut String) {
    if out.chars().count() > 400 {
        return;
    }
    match v {
        Value::Pair(_) => {
            if depth >= 3 {
                out.push_str("(…)");
                return;
            }
            out.push('(');
            let mut seen = HashSet::new();
            let mut cur = v.clone();
            let mut count = 0usize;
            while let Value::Pair(ref p) = cur {
                let ptr = Rc::as_ptr(p) as *const () as usize;
                if !seen.insert(ptr) {
                    out.push('…');
                    break;
                }
                let (head, tail) = {
                    let b = p.borrow();
                    (b.0.clone(), b.1.clone())
                };
                if count > 0 {
                    out.push(' ');
                }
                write_preview(&head, depth + 1, out);
                count += 1;
                if count >= 16 {
                    out.push_str(" …");
                    break;
                }
                if matches!(tail, Value::Pair(_)) {
                    cur = tail;
                } else if tail.is_nil() {
                    break;
                } else {
                    out.push_str(" . ");
                    write_preview(&tail, depth + 1, out);
                    break;
                }
            }
            out.push(')');
        }
        Value::Vector(vec) => {
            if depth >= 3 {
                out.push_str("#(…)");
                return;
            }
            out.push_str("#(");
            let b = vec.borrow();
            for (i, item) in b.iter().take(16).enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                write_preview(item, depth + 1, out);
            }
            if b.len() > 16 {
                out.push_str(" …");
            }
            out.push(')');
        }
        _ => out.push_str(&write_to_string(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_bounded() {
        let mut v = Value::Nil;
        for i in 0..10000 {
            v = crate::value::cons(Value::Int(BigInt::from(i)), v);
        }
        let p = preview(&v);
        assert!(p.chars().count() <= 401);
        assert!(p.ends_with("…)") || p.ends_with('…') || p.len() < 500);
    }
}

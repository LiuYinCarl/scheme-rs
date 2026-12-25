//! Procedure tracing support (`trace` / `untrace` extensions).

use crate::error::EvalError;
use std::cell::RefCell;
use std::collections::HashMap;

use super::{Cont, ContKind};
use crate::printer::write_to_string;
use crate::value::Value;

/// 过程的稳定标识。闭包用创建时分配的 id（见 Closure::id）；内建过程用
/// 名字的 'static 字符串指针（稳定）。两个子空间分开，互不冲突。
#[derive(PartialEq, Eq, Hash)]
enum TraceKey {
    Closure(usize),
    Prim(usize),
}

thread_local! {
    /// 被跟踪的过程：key 为过程的稳定标识，value 为展示名。
    /// `trace`/`untrace` 是线程级调试开关，不按 Env 隔离；同一线程上的
    /// 多个环境共享这张表。
    static TRACED: RefCell<HashMap<TraceKey, String>> = RefCell::new(HashMap::new());
}

fn trace_key(proc: &Value) -> Option<TraceKey> {
    match proc {
        Value::Closure(c) => Some(TraceKey::Closure(c.id)),
        Value::Primitive(name) => Some(TraceKey::Prim(name.as_ptr() as usize)),
        _ => None,
    }
}

/// 注册跟踪一个过程（闭包或内建过程）。
pub fn trace_add(proc: &Value, label: String) -> Result<(), EvalError> {
    match trace_key(proc) {
        Some(k) => {
            TRACED.with(|t| t.borrow_mut().insert(k, label));
            Ok(())
        }
        None => Err(format!("trace: not a procedure: {}", write_to_string(proc)).into()),
    }
}

/// 取消对一个过程的跟踪；返回是否之前在跟踪。
pub fn trace_remove(proc: &Value) -> bool {
    match trace_key(proc) {
        Some(k) => TRACED.with(|t| t.borrow_mut().remove(&k).is_some()),
        None => false,
    }
}

pub fn trace_clear() {
    TRACED.with(|t| t.borrow_mut().clear());
}

pub(super) fn trace_label_of(proc: &Value) -> Option<String> {
    let k = trace_key(proc)?;
    TRACED.with(|t| t.borrow().get(&k).cloned())
}

/// 当前续延栈上的 TraceReturn 帧数 = 被跟踪调用的嵌套深度。
pub(super) fn trace_depth(cont: &Cont) -> usize {
    let mut n = 0;
    let mut cur = cont;
    while let Some(f) = cur {
        if matches!(f.kind, ContKind::TraceReturn { .. }) {
            n += 1;
        }
        cur = &f.parent;
    }
    n
}

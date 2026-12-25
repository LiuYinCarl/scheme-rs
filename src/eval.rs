//! Tree-walking evaluator with an explicit, persistent continuation stack
//! (trampoline): proper tail calls, first-class multi-shot continuations,
//! and dynamic-wind with correct re-entry semantics.
//!
//! # 设计要点（为什么这么做）
//!
//! 求值器不用 Rust 原生递归表达 Scheme 层的控制流，而是把求值压平成一个
//! 循环（trampoline）。原因是 R5RS 的两个硬性要求：
//!
//! 1. 正确的尾递归（proper tail recursion）：尾位置的过程调用必须在常数
//!    栈空间内完成。如果用 Rust 函数递归求值，Scheme 的尾调用会消耗
//!    Rust 栈，深度稍大就爆栈。
//! 2. 一等续延（call/cc，可多次重入）：捕获续延必须便宜，且捕获后不能被
//!    后续求值破坏。
//!
//! 做法：机器状态 = 当前 State + 一条显式的续延帧链表（`Cont`）。帧链表
//! 是 persistent（不可变共享）结构：被续延快照引用的帧永远不被修改。
//! run 弹帧时用 `Rc::try_unwrap` 区分——refcount==1（无快照引用，常见
//! 路径）按值取出帧数据、move 字段重建新帧，零克隆；refcount>1（帧被
//! 捕获的续延共享）整帧克隆一次后走同一逻辑。因此"捕获续延"只需保存
//! 当前栈指针（Rc 克隆，O(1)），"调用续延"只需把整根栈指针换回去；
//! 同一份续延可以被多次、交错地重入（pitfall 7.1–7.4 依赖这一点）。

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use num_bigint::BigInt;

use crate::env::{aux_name, lookup_var, resolve, Env, Meaning};
use crate::printer::write_to_string;
use crate::reader;
use crate::syntax_rules;
use crate::value::{
    cons, gensym, intern, list_from_vec, list_to_vec, proper_list, sym_str, Pair, Promise, Sym,
    Value,
};

// ---------------------------------------------------------------------------
// Continuation infrastructure

/// 续延栈：persistent 单链表，None 表示"停机"（把值返回给 run 的调用者）。
pub type Cont = Option<Rc<ContFrame>>;

pub struct ContFrame {
    pub kind: ContKind,
    pub parent: Cont,
    /// Debug location snapshot captured when this frame was pushed (only
    /// populated while a debug session is active on this thread).
    pub debug: Option<crate::debug::DebugFrame>,
}

pub struct DynWind {
    pub before: WindHook,
    pub after: WindHook,
}

/// dynamic-wind 的 before/after 钩子：多数是 Scheme 层 thunk；端口切换
/// （with-input-from-file/with-output-to-file）是原生操作，没有对应的
/// Scheme 过程可调用，用专用钩子挂在同一套 wind 机制上，从而自动获得
/// 逃逸/重入时的正确执行时机。
#[derive(Clone)]
pub enum WindHook {
    Thunk(Value),
    /// 进入动态范围：保存当前端口，切换到新端口。
    PortEnter(Rc<PortSwitch>),
    /// 离开动态范围：恢复保存的端口，并关闭新端口（close 内含 flush，
    /// 写文件不丢数据）。
    PortLeave(Rc<PortSwitch>),
}

pub struct PortSwitch {
    pub is_input: bool,
    pub new_port: Rc<crate::port::Port>,
    /// 每次进入时保存的当时端口（重入时 before 会再次执行，必须重新保存）。
    pub saved: RefCell<Option<Rc<crate::port::Port>>>,
}

/// 执行一个 wind 钩子。Scheme thunk 走 Apply；原生端口钩子直接生效，
/// 返回 Unspecified 交给续延（效果等同于一个立即返回的 thunk）。
pub fn apply_hook(hook: &WindHook) -> State {
    match hook {
        WindHook::Thunk(v) => State::Apply(v.clone(), vec![]),
        WindHook::PortEnter(sw) => {
            let saved = if sw.is_input {
                crate::port::current_input()
            } else {
                crate::port::current_output()
            };
            *sw.saved.borrow_mut() = Some(saved);
            if sw.is_input {
                crate::port::set_current_input(sw.new_port.clone());
            } else {
                crate::port::set_current_output(sw.new_port.clone());
            }
            State::Return(Value::Unspecified)
        }
        WindHook::PortLeave(sw) => {
            if let Some(saved) = sw.saved.borrow_mut().take() {
                if sw.is_input {
                    crate::port::set_current_input(saved);
                } else {
                    crate::port::set_current_output(saved);
                }
            }
            sw.new_port.close();
            State::Return(Value::Unspecified)
        }
    }
}

/// dynamic-wind 的动态环境也是 persistent 链表。每个节点记录深度，
/// 恢复续延时可以据此在 O(深度差) 内找到两条链的公共后缀。
pub struct WindNode {
    pub wind: Rc<DynWind>,
    pub parent: WindList,
    pub depth: u32,
}

pub type WindList = Option<Rc<WindNode>>;

/// 被捕获的续延 = 续延栈指针 + 当时的 dynamic-wind 链，捕获是 O(1)。
pub struct ContObj {
    pub cont: Cont,
    pub winds: WindList,
}

fn wind_depth(w: &WindList) -> u32 {
    w.as_ref().map(|n| n.depth).unwrap_or(0)
}

fn wind_push(wind: Rc<DynWind>, w: &WindList) -> WindList {
    Some(Rc::new(WindNode {
        wind,
        depth: wind_depth(w) + 1,
        parent: w.clone(),
    }))
}

fn wind_eq(a: &WindList, b: &WindList) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

/// Compute afters (innermost first) to exit and befores (outermost first) to
/// enter when moving the dynamic environment from `cur` to `tgt`.
///
/// 经典的 common-tail 算法：两条 wind 链都是从同一根（None）长出来的
/// persistent 链，必有公共后缀（共享尾部节点，可用指针相等判断）。每次
/// 弹出较深链的表头（深度相等时两边交替弹），直到两链指针相等。cur 侧
/// 弹出的节点按"由内到外"收集 after thunk；tgt 侧弹出的节点收集后反转，
/// 按"由外到内"收集 before thunk。
fn wind_diff(cur: &WindList, tgt: &WindList) -> (Vec<Rc<DynWind>>, Vec<Rc<DynWind>>) {
    let mut a = cur.clone();
    let mut b = tgt.clone();
    let mut afters = Vec::new();
    let mut befores = Vec::new();
    while !wind_eq(&a, &b) {
        let da = wind_depth(&a);
        let db = wind_depth(&b);
        if da >= db {
            let n = a.unwrap();
            afters.push(n.wind.clone());
            a = n.parent.clone();
        } else {
            let n = b.unwrap();
            befores.push(n.wind.clone());
            b = n.parent.clone();
        }
    }
    befores.reverse();
    (afters, befores)
}

/// 帧种类。derive(Clone) 服务于 resume 的双路径：弹帧时 `Rc::try_unwrap`
/// 失败（帧被捕获的续延共享）才整帧克隆，走与原地化路径相同的逻辑。
#[derive(Clone)]
pub enum ContKind {
    If {
        conseq: Value,
        alt: Option<Value>,
        env: Rc<Env>,
    },
    Begin {
        rest: Vec<Value>,
        env: Rc<Env>,
    },
    Define {
        name: Sym,
        env: Rc<Env>,
    },
    Set {
        name: Sym,
        env: Rc<Env>,
    },
    OpDone {
        operands: Vec<Value>,
        env: Rc<Env>,
    },
    ArgDone {
        proc: Value,
        collected: Vec<Value>,
        pending: Vec<Value>,
        env: Rc<Env>,
    },
    And {
        rest: Vec<Value>,
        env: Rc<Env>,
    },
    Or {
        rest: Vec<Value>,
        env: Rc<Env>,
    },
    BodyInit {
        temps: Vec<Value>,
        pending: Vec<Value>,
        locs: Rc<Vec<Rc<RefCell<Value>>>>,
        body: Vec<Value>,
        env: Rc<Env>,
        /// R6RS bodies use `letrec*` semantics (assign each init before
        /// evaluating the next); R5RS uses the batch `letrec` semantics
        /// that the pitfall suite depends on.
        sequential: bool,
    },
    DynWindBefore {
        before: WindHook,
        thunk: Value,
        after: WindHook,
    },
    DynWindBody {
        wind: Rc<DynWind>,
    },
    DynWindAfter {
        value: Value,
    },
    WindSteps {
        steps: Vec<(WindHook, WindList)>,
        value: Value,
        target: Rc<ContObj>,
    },
    Force {
        promise: Rc<RefCell<Promise>>,
    },
    Map {
        f: Value,
        lists: Vec<Value>,
        collected: Vec<Value>,
    },
    ForEach {
        f: Value,
        lists: Vec<Value>,
    },
    CallWithValues {
        consumer: Value,
    },
    Load {
        rest: Vec<Value>,
        env: Rc<Env>,
    },
    ClosePortAfter {
        port: Rc<crate::port::Port>,
    },
    /// A custom-port operation: the Scheme `read!`/`write!`/position/close
    /// procedure was applied; `temp` is the bytevector/string handed to
    /// `read!` (its first `v` units go into the port buffer).
    CustomPort {
        port: Rc<crate::port::Port>,
        op: crate::builtins::CustomOp,
        temp: Option<Value>,
    },
    GetOutputString {
        port: Rc<crate::port::Port>,
    },
    GetOutputBytevector {
        port: Rc<crate::port::Port>,
    },
    /// trace 用的透传帧：被跟踪过程返回时打印结果（缩进即调用深度）。
    TraceReturn {
        depth: usize,
    },
    /// quasiquote 模板构造：car（splice 时是 ,@ 表达式的值）已就绪，
    /// 保存它、继续构造 cdr 模板。
    QuasiCar {
        d: Value,
        depth: usize,
        env: Rc<Env>,
        splice: bool,
        strip_renames: bool,
    },
    /// quasiquote 模板构造：cdr 已就绪，与保存的 car 合并
    /// （splice 时是 qq_append，否则 cons）。
    QuasiCdr {
        head: Value,
        splice: bool,
    },
    /// quasiquote 模板构造：depth>1 的 unquote/quasiquote/unquote-splicing，
    /// 给构造结果包回标签符号。`tail` 为真时结果是 `(tag . v)`
    /// （v 已是操作数列表），否则是 `(tag v)`。
    QuasiWrap {
        tag: Value,
        tail: bool,
    },
    /// quasiquote 模板构造：`depth==1` 的多操作数 unquote / unquote-splicing。
    /// 依次求值各操作数，收集结果，最终返回一个列表（splicing 时把各列表
    /// 拼接起来）。该列表将交给栈里的 QuasiCar（splice=true）插入模板。
    QuasiValues {
        splicing: bool,
        pending: Vec<Value>,
        collected: Vec<Value>,
        env: Rc<Env>,
    },
    /// quasiquote 模板构造：列表结果转回向量（须仍是 proper list）。
    QuasiVec,
    /// `(quasisyntax T)`: 模板构造完成后把结果包成语法对象。
    QuasiSyntax {
        env: Rc<Env>,
    },
    /// R6RS procedure transformer: resume with the expanded syntax object.
    MacroExpand {
        env: Rc<Env>,
    },
    /// `(syntax-case expr (literal ...) (pattern output) ...)`: the input
    /// expression has been evaluated; match it against the clauses.
    SyntaxCase {
        literals: Vec<Sym>,
        clauses: Vec<(Value, Option<Value>, Value)>,
        env: Rc<Env>,
    },
    /// `(define-syntax name <expression>)` with a procedure transformer.
    DefineSyntaxProc {
        name: Sym,
        env: Rc<Env>,
    },
    /// A `syntax-case` clause fender was evaluated; `value` is its result.
    SyntaxFender {
        input: Value,
        use_env: Rc<Env>,
        literals: Vec<Sym>,
        clauses: Vec<(Value, Option<Value>, Value)>,
        out: Value,
        env: Rc<Env>,
    },
}

pub enum State {
    /// 待求值的表达式及其词法环境。
    Eval(Value, Rc<Env>),
    /// 一个值已经算出来，要交付给栈顶续延帧（弹帧并 resume）。
    Return(Value),
    /// 运算符与全部操作数都已求值完毕，执行一次过程应用。
    /// 进入 Apply 时驱动参数求值的那些帧已经被弹出，所以闭包应用的
    /// body 直接在调用者的续延下求值——这正是尾调用不压栈的关键。
    Apply(Value, Vec<Value>),
}

pub struct Machine {
    pub cont: Cont,
    pub winds: WindList,
    /// Current source location / lexical environment / expression, restored
    /// from continuation frames on each pop (debug sessions only).
    pub cur_span: Option<crate::source_map::SourceSpan>,
    pub cur_env: Option<Rc<Env>>,
    pub cur_expr: Option<Value>,
    /// Root environment of the evaluation this Machine is running. Routed
    /// through builtins/debug/condition code instead of a thread-local
    /// singleton, so multiple standard environments on one thread stay
    /// isolated.
    root_env: Option<Rc<Env>>,
    /// Identifies this Machine/run for the debugger's shadow call stack
    /// (top-level forms use a fresh Machine).
    pub debug_tag: u64,
}

impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}

impl Machine {
    pub fn new() -> Machine {
        Machine {
            cont: None,
            winds: None,
            cur_span: None,
            cur_env: None,
            cur_expr: None,
            root_env: None,
            debug_tag: 0,
        }
    }

    pub fn root_env(&self) -> Option<Rc<Env>> {
        self.root_env.clone()
    }

    pub fn push(&mut self, kind: ContKind) {
        let parent = self.cont.take();
        let debug = crate::debug::capture_frame(self);
        self.cont = Some(Rc::new(ContFrame {
            kind,
            parent,
            debug,
        }));
    }
}

// ---------------------------------------------------------------------------
// Main trampoline
//
// 主循环只有三件事：求值一个表达式（Eval）、把值交给续延（Return）、
// 应用一个过程（Apply）。Rust 层面没有任何随 Scheme 调用深度增长的递归，
// 所以 Scheme 的尾递归只消耗堆上的帧对象，不消耗 Rust 栈。

pub fn run(state: State) -> Result<Value, String> {
    let root_env = match &state {
        State::Eval(_, env) => Some(crate::env::root_of(env)),
        State::Apply(Value::Closure(c), _) => Some(crate::env::root_of(&c.env)),
        _ => None,
    };
    run_with_root(state, root_env)
}

pub(crate) fn run_with_root(state: State, root_env: Option<Rc<Env>>) -> Result<Value, String> {
    let mut m = Machine::new();
    m.root_env = root_env;
    let mut state = state;
    loop {
        let step = match state {
            State::Eval(expr, env) => match crate::debug::before_eval(&mut m, &expr, &env) {
                Ok(Some(next)) => Ok(next),
                Ok(None) => eval_step(&mut m, expr, env),
                Err(e) => Err(e),
            },
            State::Return(v) => match m.cont.take() {
                None => return Ok(v),
                Some(frame) => {
                    // 双路径弹帧：refcount==1 说明没有任何存活的续延快照
                    // 引用该帧（常见路径），按值取出 ContKind，resume 直接
                    // move 字段重建新帧，零克隆；否则帧被捕获的续延共享，
                    // 整帧克隆一次后走同一逻辑，快照数据永远不被修改——
                    // persistent 语义在两条路径上完全一致。
                    let (kind, debug) = match Rc::try_unwrap(frame) {
                        Ok(f) => {
                            m.cont = f.parent;
                            (f.kind, f.debug)
                        }
                        Err(f) => {
                            m.cont = f.parent.clone();
                            (f.kind.clone(), f.debug.clone())
                        }
                    };
                    if let Some(d) = debug {
                        m.cur_span = d.span;
                        m.cur_env = d.env;
                        m.cur_expr = d.expr;
                    }
                    resume(&mut m, kind, v)
                }
            },
            State::Apply(p, args) => apply(&mut m, p, args),
        };
        state = match step {
            Ok(s) => s,
            Err(e) => {
                // 求值中途出错时 Scheme 层的 dynamic-wind after thunk 无法安全
                // 执行（机器已不可继续），但原生端口钩子必须补上：否则
                // with-output-to-file/with-input-from-file 内出错后 current
                // port 仍指向出错文件（且文件不被关闭），端口状态泄漏到后续
                // 求值（REPL 的下一次输出会写进那个文件）。
                let mut w = m.winds.clone();
                while let Some(n) = w {
                    if matches!(n.wind.after, WindHook::PortLeave(_)) {
                        apply_hook(&n.wind.after);
                    }
                    w = n.parent.clone();
                }
                if crate::debug::is_abort(&e) {
                    return Err(e);
                }
                if crate::debug::parse_exit_error(&e).is_some() {
                    // `(exit code)` under a debugger unwinds to the frontend
                    // (DAP terminated/exitCode, CLI exit status) instead of
                    // killing the host adapter process.
                    return Err(e);
                }
                // Exception breakpoints with filter `all` stop before the
                // Scheme condition handler runs, so caught errors are visible.
                if crate::debug::on_exception(&m, &e, false) {
                    return Err(crate::debug::abort_error());
                }
                // Route the error to the innermost Scheme exception handler,
                // if any. A `guard` handler always escapes through its
                // continuation, so the nested evaluation returns the value of
                // the continuation the escape reached.
                let cond_env = m
                    .root_env
                    .clone()
                    .or_else(|| m.cur_env.as_ref().map(crate::env::root_of));
                if let Some(env) = cond_env.as_ref() {
                    if let Some(result) = crate::conditions::handle_runtime_error(&e, env) {
                        return result;
                    }
                }
                if crate::debug::on_exception(&m, &e, true) {
                    return Err(crate::debug::abort_error());
                }
                if !crate::debug::is_active() {
                    print_trace(&m.cont);
                }
                // The error class header has served its purpose (choosing a
                // condition type); callers and users see the plain message.
                return Err(crate::error::strip(&e).to_string());
            }
        };
    }
}

// ---------------------------------------------------------------------------
// Error trace（出错时的续延栈摘要，打到 stderr；不改变错误消息本身）

/// 过程的可读标签：内建给名字，其余给类型（闭包体可能很大，不打印）。
fn proc_label(p: &Value) -> String {
    match p {
        Value::Primitive(n) => n.to_string(),
        Value::Closure(_) => "#<procedure>".into(),
        Value::Continuation(_) => "#<continuation>".into(),
        other => {
            let s = write_to_string(other);
            // 按字符截断而非按字节：&s[..40] 在多字节字符边界上会 panic。
            if s.chars().count() > 40 {
                let prefix: String = s.chars().take(40).collect();
                format!("{}…", prefix)
            } else {
                s
            }
        }
    }
}

fn frame_label(kind: &ContKind) -> String {
    match kind {
        ContKind::If { .. } => "if".into(),
        ContKind::Begin { .. } => "begin".into(),
        ContKind::Define { name, .. } => format!("define {}", sym_str(*name)),
        ContKind::Set { name, .. } => format!("set! {}", sym_str(*name)),
        ContKind::OpDone { .. } => "combination: evaluating operator".into(),
        ContKind::ArgDone {
            proc, collected, ..
        } => format!(
            "combination: argument #{} of {}",
            collected.len() + 1,
            proc_label(proc)
        ),
        ContKind::And { .. } => "and".into(),
        ContKind::Or { .. } => "or".into(),
        ContKind::BodyInit { .. } => "let/letrec: init".into(),
        ContKind::DynWindBefore { .. } => "dynamic-wind: before".into(),
        ContKind::DynWindBody { .. } => "dynamic-wind: body".into(),
        ContKind::DynWindAfter { .. } => "dynamic-wind: after".into(),
        ContKind::WindSteps { .. } => "dynamic-wind: wind steps".into(),
        ContKind::Force { .. } => "force".into(),
        ContKind::Map { .. } => "map".into(),
        ContKind::ForEach { .. } => "for-each".into(),
        ContKind::CallWithValues { .. } => "call-with-values".into(),
        ContKind::Load { .. } => "load".into(),
        ContKind::ClosePortAfter { .. } => "port cleanup".into(),
        ContKind::CustomPort { .. } => "custom port operation".into(),
        ContKind::GetOutputString { .. } => "get-output-string".into(),
        ContKind::GetOutputBytevector { .. } => "get-output-bytevector".into(),
        ContKind::TraceReturn { .. } => "trace".into(),
        ContKind::QuasiCar { splice, .. } => {
            if *splice {
                "quasiquote: unquote-splicing".into()
            } else {
                "quasiquote: pair".into()
            }
        }
        ContKind::QuasiCdr { .. } => "quasiquote: pair rest".into(),
        ContKind::QuasiWrap { .. } => "quasiquote: nested".into(),
        ContKind::QuasiValues { .. } => "quasiquote: unquote operands".into(),
        ContKind::QuasiVec => "quasiquote: vector".into(),
        ContKind::QuasiSyntax { .. } => "quasisyntax".into(),
        ContKind::MacroExpand { .. } => "macro expansion".into(),
        ContKind::SyntaxCase { .. } => "syntax-case".into(),
        ContKind::DefineSyntaxProc { .. } => "define-syntax".into(),
        ContKind::SyntaxFender { .. } => "syntax-case fender".into(),
    }
}

/// 出错时把续延帧链（栈顶 = 最内层）打印到 stderr，最多 15 帧。
/// 走 stderr 而非 Scheme 输出端口：不影响捕获 stdout 的测试与调用方。
fn print_trace(cont: &Cont) {
    const MAX: usize = 15;
    let mut lines = Vec::new();
    let mut cur = cont;
    while let Some(f) = cur {
        lines.push(frame_label(&f.kind));
        cur = &f.parent;
    }
    if lines.is_empty() {
        return;
    }
    eprintln!("; scheme trace (innermost first):");
    for (i, line) in lines.iter().take(MAX).enumerate() {
        eprintln!(";   {}: {}", i, line);
    }
    if lines.len() > MAX {
        eprintln!(";   ... {} more frame(s)", lines.len() - MAX);
    }
}

fn eval_step(m: &mut Machine, expr: Value, env: Rc<Env>) -> Result<State, String> {
    match &expr {
        Value::Symbol(s) => match resolve(&env, *s) {
            Meaning::Var(loc) => {
                let v = loc.borrow().clone();
                if matches!(v, Value::Unassigned) {
                    if env.dialect().is_r6rs() {
                        Err(crate::error::tag(
                            "assertion",
                            format!(
                                "variable used before initialization: {}",
                                crate::value::display_name(*s)
                            ),
                        ))
                    } else {
                        // R5RS leaves the value unspecified; keep the
                        // historical #<unspecified> behavior.
                        Ok(State::Return(Value::Unspecified))
                    }
                } else {
                    Ok(State::Return(v))
                }
            }
            // R6RS identifier macros (`identifier-syntax`) are procedure
            // transformers and expand in expression position too. A plain
            // `syntax-rules` macro name used as an expression stays an error
            // (R6RS calls it a syntax violation; R5RS has no identifier
            // macros at all).
            Meaning::Macro(t) if t.procedure.is_some() => expand_macro(m, t, &expr, env),
            // A `syntax-rules` macro name is not a variable, so using it as an
            // expression is an unbound-variable (syntax) error, as before.
            Meaning::Macro(_) => Err(crate::error::tag("syntax", crate::value::unbound_msg(*s))),
            Meaning::Keyword(_) => Err(crate::error::tag(
                "syntax",
                format!("keyword used as an expression: {}", sym_str(*s)),
            )),
            Meaning::Unbound => Err(crate::error::tag("syntax", crate::value::unbound_msg(*s))),
        },
        Value::Pair(p) => {
            let head = p.borrow().0.clone();
            if let Value::Symbol(s) = &head {
                match resolve(&env, *s) {
                    Meaning::Macro(t) => expand_macro(m, t, &expr, env),
                    Meaning::Keyword(k) => special(m, k, &expr, env),
                    Meaning::Var(_) => combination(m, &expr, env),
                    Meaning::Unbound => {
                        Err(crate::error::tag("syntax", crate::value::unbound_msg(*s)))
                    }
                }
            } else {
                combination(m, &expr, env)
            }
        }
        // R6RS lex.tex §Vectors: a vector literal is the external
        // representation of a vector, not an expression; vector constants must
        // be quoted. (Bytevector literals, by contrast, are expressions.)
        Value::Vector(_) if env.dialect().is_r6rs() => Err(crate::error::tag(
            "syntax",
            "vector literal is not an expression (quote it): ".to_string()
                + &write_to_string(&expr),
        )),
        _ => Ok(State::Return(expr.clone())),
    }
}

/// Expand one macro use. Syntax-rules transformers expand statically;
/// procedure transformers (R6RS syntax-case) are applied to the use as a
/// syntax object, with a frame that evaluates the returned expansion.
fn expand_macro(
    m: &mut Machine,
    t: Rc<syntax_rules::Transformer>,
    form: &Value,
    env: Rc<Env>,
) -> Result<State, String> {
    if let Some(proc) = &t.procedure {
        let stx = Value::Syntax(Rc::new(crate::value::SyntaxObj {
            datum: form.clone(),
            env: env.clone(),
            multi: None,
        }));
        m.push(ContKind::MacroExpand { env: env.clone() });
        Ok(State::Apply(proc.clone(), vec![stx]))
    } else {
        let out =
            syntax_rules::expand(&t, form, &env).map_err(|e| crate::error::tag("syntax", e))?;
        Ok(State::Eval(out, env))
    }
}

/// Expand outermost `syntax-rules` macro uses repeatedly without evaluating.
/// Procedure transformers (`syntax-case` / identifier-syntax) need an
/// evaluator machine and are reported as unsupported by this inspection path.
pub fn macroexpand(form: &Value, env: &Rc<Env>) -> Result<Value, String> {
    let mut current = form.clone();
    for _ in 0..100 {
        let Value::Pair(p) = &current else {
            return Ok(current);
        };
        let head = p.borrow().0.clone();
        let Value::Symbol(s) = head else {
            return Ok(current);
        };
        let Meaning::Macro(t) = resolve(env, s) else {
            return Ok(current);
        };
        if t.procedure.is_some() {
            return Err(
                "expand: procedure transformers require evaluation and are not supported".into(),
            );
        }
        current =
            syntax_rules::expand(&t, &current, env).map_err(|e| crate::error::tag("syntax", e))?;
    }
    Err("expand: macro expansion exceeded 100 steps".into())
}

fn combination(m: &mut Machine, expr: &Value, env: Rc<Env>) -> Result<State, String> {
    let (mut items, rest) = match list_to_vec(expr) {
        Some(x) => x,
        None => return Err("circular form".into()),
    };
    if !rest.is_nil() {
        return Err(format!("malformed application: {}", write_to_string(expr)));
    }
    let head = items.remove(0);
    m.push(ContKind::OpDone {
        operands: items,
        env: env.clone(),
    });
    Ok(State::Eval(head, env))
}

/// Evaluate a sequence; the last form is in tail position.
///
/// 尾位置的实现方式：最后一个形式不压 Begin 帧，直接以当前续延 Eval
/// （帧被"替换"而非"叠加"），所以 begin/body/闭包体的尾调用都不耗栈。
fn seq(m: &mut Machine, forms: Vec<Value>, env: Rc<Env>) -> State {
    let mut forms = forms;
    match forms.len() {
        0 => State::Return(Value::Unspecified),
        1 => State::Eval(forms.remove(0), env),
        _ => {
            let rest = forms.split_off(1);
            m.push(ContKind::Begin {
                rest,
                env: env.clone(),
            });
            State::Eval(forms.remove(0), env)
        }
    }
}

/// resume 接收 owned ContKind（见 run 的 Return 分支）：所有字段按需
/// move，重建帧时不再克隆 collected/pending/rest 等 Vec。
fn resume(m: &mut Machine, kind: ContKind, v: Value) -> Result<State, String> {
    match kind {
        ContKind::If { conseq, alt, env } => {
            if v.is_truthy() {
                Ok(State::Eval(conseq, env))
            } else {
                match alt {
                    Some(a) => Ok(State::Eval(a, env)),
                    None => Ok(State::Return(Value::Unspecified)),
                }
            }
        }
        ContKind::Begin { rest, env } => Ok(seq(m, rest, env)),
        ContKind::Define { name, env } => {
            env.define(name, v);
            Ok(State::Return(Value::Unspecified))
        }
        ContKind::Set { name, env } => match lookup_var(&env, name) {
            Some(loc) => {
                *loc.borrow_mut() = v;
                Ok(State::Return(Value::Unspecified))
            }
            None => Err(crate::error::tag(
                "syntax",
                format!("set!: {}", crate::value::unbound_msg(name)),
            )),
        },
        ContKind::TraceReturn { depth } => {
            // 被跟踪过程返回：打印结果后原样透传给下一帧
            let line = format!("{}{}\n", "| ".repeat(depth), write_to_string(&v));
            let _ = crate::port::current_output().write_str(&line);
            Ok(State::Return(v))
        }
        ContKind::OpDone { operands, env } => {
            let proc = v;
            if operands.is_empty() {
                Ok(State::Apply(proc, vec![]))
            } else {
                let mut ops = operands;
                let first = ops.remove(0);
                m.push(ContKind::ArgDone {
                    proc,
                    collected: Vec::new(),
                    pending: ops,
                    env: env.clone(),
                });
                Ok(State::Eval(first, env))
            }
        }
        ContKind::ArgDone {
            proc,
            mut collected,
            pending,
            env,
        } => {
            collected.push(v);
            if pending.is_empty() {
                Ok(State::Apply(proc, collected))
            } else {
                let mut pend = pending;
                let next = pend.remove(0);
                m.push(ContKind::ArgDone {
                    proc,
                    collected,
                    pending: pend,
                    env: env.clone(),
                });
                Ok(State::Eval(next, env))
            }
        }
        ContKind::And { rest, env } => {
            if !v.is_truthy() {
                Ok(State::Return(Value::Bool(false)))
            } else {
                let mut r = rest;
                let next = r.remove(0);
                if r.is_empty() {
                    Ok(State::Eval(next, env))
                } else {
                    m.push(ContKind::And {
                        rest: r,
                        env: env.clone(),
                    });
                    Ok(State::Eval(next, env))
                }
            }
        }
        ContKind::Or { rest, env } => {
            if v.is_truthy() {
                Ok(State::Return(v))
            } else {
                let mut r = rest;
                let next = r.remove(0);
                if r.is_empty() {
                    Ok(State::Eval(next, env))
                } else {
                    m.push(ContKind::Or {
                        rest: r,
                        env: env.clone(),
                    });
                    Ok(State::Eval(next, env))
                }
            }
        }
        ContKind::BodyInit {
            mut temps,
            pending,
            locs,
            body,
            env,
            sequential,
        } => {
            if sequential {
                // letrec*: the just-finished init is assigned before the next
                // one is evaluated. `locs.len() - pending.len() - 1` is the
                // index of the init that produced `v`: `pending` holds the
                // inits that have not been evaluated yet.
                let idx = locs.len() - pending.len() - 1;
                *locs[idx].borrow_mut() = v;
                if pending.is_empty() {
                    return Ok(seq(m, body, env));
                }
                let mut pend = pending;
                let next = pend.remove(0);
                m.push(ContKind::BodyInit {
                    temps: Vec::new(),
                    pending: pend,
                    locs,
                    body,
                    env: env.clone(),
                    sequential: true,
                });
                return Ok(State::Eval(next, env));
            }
            temps.push(v);
            if pending.is_empty() {
                for (loc, val) in locs.iter().zip(temps) {
                    *loc.borrow_mut() = val;
                }
                Ok(seq(m, body, env))
            } else {
                let mut pend = pending;
                let next = pend.remove(0);
                m.push(ContKind::BodyInit {
                    temps,
                    pending: pend,
                    locs,
                    body,
                    env: env.clone(),
                    sequential: false,
                });
                Ok(State::Eval(next, env))
            }
        }
        ContKind::DynWindBefore {
            before,
            thunk,
            after,
        } => {
            let wind = Rc::new(DynWind { before, after });
            m.winds = wind_push(wind.clone(), &m.winds);
            m.push(ContKind::DynWindBody { wind });
            Ok(State::Apply(thunk, vec![]))
        }
        ContKind::DynWindBody { wind } => {
            // leave the dynamic extent
            if let Some(n) = &m.winds {
                // 弹出的必须正是本帧对应的 wind；不匹配说明 wind 链与续延栈
                // 已脱节（dynamic-wind 动态环境恢复的 invariant 被破坏）。
                debug_assert!(
                    Rc::ptr_eq(&n.wind, &wind),
                    "DynWindBody: winds stack out of sync"
                );
                m.winds = n.parent.clone();
            }
            m.push(ContKind::DynWindAfter { value: v });
            Ok(apply_hook(&wind.after))
        }
        ContKind::DynWindAfter { value } => Ok(State::Return(value)),
        ContKind::WindSteps {
            steps,
            value,
            target,
        } => {
            if steps.is_empty() {
                m.cont = target.cont.clone();
                m.winds = target.winds.clone();
                Ok(State::Return(value))
            } else {
                let mut steps = steps;
                let (hook, w) = steps.remove(0);
                m.winds = w;
                m.push(ContKind::WindSteps {
                    steps,
                    value,
                    target,
                });
                Ok(apply_hook(&hook))
            }
        }
        ContKind::Force { promise } => {
            // R5RS make-promise 参考实现语义：proc 的返回值就是缓存值
            // （哪怕它本身是另一个 promise——不做链式塌缩），且外层 promise
            // 一定在这里被标记 forced，保证"一个 promise 只求值一次"。
            let mut pb = promise.borrow_mut();
            pb.forced = true;
            pb.value = v.clone();
            Ok(State::Return(v))
        }
        ContKind::Map {
            f,
            lists,
            mut collected,
        } => {
            collected.push(v);
            advance_map(m, &f, &lists, collected, true)
        }
        ContKind::ForEach { f, lists } => advance_map(m, &f, &lists, vec![], false),
        ContKind::CallWithValues { consumer } => match v {
            Value::Values(xs) => Ok(State::Apply(consumer, xs.as_ref().clone())),
            _ => Ok(State::Apply(consumer, vec![v])),
        },
        ContKind::Load { rest, env } => {
            if rest.is_empty() {
                Ok(State::Return(v))
            } else {
                let mut r = rest;
                let next = r.remove(0);
                m.push(ContKind::Load {
                    rest: r,
                    env: env.clone(),
                });
                Ok(State::Eval(next, env))
            }
        }
        ContKind::ClosePortAfter { port } => {
            if port.is_custom() {
                if let Some(c) = port.custom_close_proc() {
                    // Close through the evaluator, then deliver the value.
                    m.push(ContKind::CustomPort {
                        port,
                        op: crate::builtins::CustomOp::CloseWithValue(v.clone()),
                        temp: None,
                    });
                    return Ok(State::Apply(c, vec![]));
                }
            }
            port.close();
            Ok(State::Return(v))
        }
        ContKind::CustomPort { port, op, temp } => {
            crate::builtins::custom_resume(m, port, op, &temp, &v)
        }
        ContKind::GetOutputString { port } => {
            let s = port.get_output_string()?;
            Ok(State::Return(Value::Str(Rc::new(RefCell::new(s)))))
        }
        ContKind::GetOutputBytevector { port } => {
            let b = port.get_output_bytevector()?;
            Ok(State::Return(Value::Bytevector(Rc::new(RefCell::new(b)))))
        }
        ContKind::QuasiCar {
            d,
            depth,
            env,
            splice,
            strip_renames,
        } => {
            m.push(ContKind::QuasiCdr { head: v, splice });
            kick_quasi(m, &d, depth, &env, strip_renames)
        }
        ContKind::QuasiCdr { head, splice } => {
            if splice {
                Ok(State::Return(qq_append(&head, v)?))
            } else {
                Ok(State::Return(cons(head, v)))
            }
        }
        ContKind::QuasiWrap { tag, tail } => {
            if tail {
                Ok(State::Return(cons(tag, v)))
            } else {
                Ok(State::Return(vl(vec![tag, v])))
            }
        }
        ContKind::QuasiValues {
            splicing,
            mut pending,
            mut collected,
            env,
        } => {
            collected.push(v);
            pending.remove(0);
            if let Some(next) = pending.first().cloned() {
                m.push(ContKind::QuasiValues {
                    splicing,
                    pending,
                    collected,
                    env: env.clone(),
                });
                return Ok(State::Eval(next, env));
            }
            if splicing {
                let mut out = Vec::new();
                for item in &collected {
                    let (items, tail) = list_to_vec(item)
                        .ok_or_else(|| "unquote-splicing: circular list".to_string())?;
                    if !tail.is_nil() {
                        return Err("unquote-splicing: not a list".into());
                    }
                    out.extend(items);
                }
                Ok(State::Return(list_from_vec(out)))
            } else {
                Ok(State::Return(list_from_vec(collected)))
            }
        }
        ContKind::QuasiVec => {
            let items = proper_list(&v).ok_or_else(|| "bad vector quasiquote".to_string())?;
            Ok(State::Return(Value::Vector(Rc::new(
                crate::value::VectorObj::new(items),
            ))))
        }
        ContKind::QuasiSyntax { env } => Ok(State::Return(Value::Syntax(Rc::new(
            crate::value::SyntaxObj {
                datum: v,
                env,
                multi: None,
            },
        )))),
        ContKind::MacroExpand { env } => {
            // A procedure transformer returned its expansion (a syntax
            // object); evaluate its datum *keeping* hygienic renames.
            let datum = crate::syntax_case::strip_syntax(&v);
            Ok(State::Eval(datum, env))
        }
        ContKind::SyntaxCase {
            literals,
            clauses,
            env,
        } => {
            let (input, use_env) = match &v {
                Value::Syntax(s) => (s.datum.clone(), s.env.clone()),
                other => (other.clone(), env.clone()),
            };
            try_syntax_clauses(m, &v, &input, &use_env, &literals, &clauses, &env)
        }
        ContKind::DefineSyntaxProc { name, env } => {
            let t = transformer_from_value(v, &env);
            env.define_macro(name, t);
            Ok(State::Return(Value::Unspecified))
        }
        ContKind::SyntaxFender {
            input,
            use_env,
            literals,
            clauses,
            out,
            env,
        } => {
            if v.is_truthy() {
                Ok(State::Eval(out, env))
            } else {
                let display = input.clone();
                try_syntax_clauses(m, &display, &input, &use_env, &literals, &clauses, &env)
            }
        }
    }
}

/// Try `syntax-case` clauses in order, binding pattern variables and
/// evaluating a fender when the clause has the 3-element form.
#[allow(clippy::too_many_arguments)]
fn try_syntax_clauses(
    m: &mut Machine,
    display: &Value,
    input: &Value,
    use_env: &Rc<Env>,
    literals: &[Sym],
    clauses: &[(Value, Option<Value>, Value)],
    env: &Rc<Env>,
) -> Result<State, String> {
    for (i, (pat, fender, out)) in clauses.iter().enumerate() {
        if let Some(bindings) = syntax_rules::match_pattern(pat, input, literals, env, use_env) {
            let e2 = Env::new(Some(env.clone()));
            for (name, tree) in bindings {
                let datum = match tree.as_ref() {
                    syntax_rules::MatchTree::One(v) => v.clone(),
                    syntax_rules::MatchTree::Many(_) => Value::Nil,
                };
                e2.define(
                    name,
                    Value::Syntax(Rc::new(crate::value::SyntaxObj {
                        datum,
                        env: use_env.clone(),
                        multi: Some(tree.clone()),
                    })),
                );
            }
            return match fender {
                Some(f) => {
                    let rest = clauses[i + 1..].to_vec();
                    m.push(ContKind::SyntaxFender {
                        input: input.clone(),
                        use_env: use_env.clone(),
                        literals: literals.to_vec(),
                        clauses: rest,
                        out: out.clone(),
                        env: e2.clone(),
                    });
                    Ok(State::Eval(f.clone(), e2))
                }
                None => Ok(State::Eval(out.clone(), e2)),
            };
        }
    }
    Err(crate::error::tag(
        "syntax",
        format!(
            "syntax-case: no matching clause for {}",
            write_to_string(display)
        ),
    ))
}

fn advance_map(
    m: &mut Machine,
    f: &Value,
    lists: &[Value],
    collected: Vec<Value>,
    is_map: bool,
) -> Result<State, String> {
    let name = if is_map { "map" } else { "for-each" };
    let mut new_lists = Vec::with_capacity(lists.len());
    let mut cars = Vec::with_capacity(lists.len());
    // R5RS 要求所有列表等长：任一列表先结束时，若还有列表未结束，
    // 必须报错而不是像过去那样静默截断。
    let mut saw_end = false;
    for l in lists {
        match l {
            Value::Nil => saw_end = true,
            Value::Pair(p) => {
                if saw_end {
                    return Err(crate::error::tag(
                        "assertion",
                        format!("{}: lists must have the same length", name),
                    ));
                }
                let (a, d) = {
                    let b = p.borrow();
                    (b.0.clone(), b.1.clone())
                };
                cars.push(a);
                new_lists.push(d);
            }
            _ => return Err(format!("{}: argument must be a proper list", name)),
        }
    }
    if saw_end {
        if !cars.is_empty() {
            return Err(crate::error::tag(
                "assertion",
                format!("{}: lists must have the same length", name),
            ));
        }
        return Ok(State::Return(if is_map {
            list_from_vec(collected)
        } else {
            Value::Unspecified
        }));
    }
    if is_map {
        m.push(ContKind::Map {
            f: f.clone(),
            lists: new_lists,
            collected,
        });
    } else {
        m.push(ContKind::ForEach {
            f: f.clone(),
            lists: new_lists,
        });
    }
    Ok(State::Apply(f.clone(), cars))
}

// ---------------------------------------------------------------------------
// Trace support（扩展功能，见 docs/extensions.md）

/// 过程的稳定标识。闭包用创建时分配的 id（见 Closure::id）；内建过程用
/// 名字的 'static 字符串指针（稳定）。两个子空间分开，互不冲突。
#[derive(PartialEq, Eq, Hash)]
enum TraceKey {
    Closure(usize),
    Prim(usize),
}

thread_local! {
    /// 被跟踪的过程：key 为过程的稳定标识，value 为展示名。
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
pub fn trace_add(proc: &Value, label: String) -> Result<(), String> {
    match trace_key(proc) {
        Some(k) => {
            TRACED.with(|t| t.borrow_mut().insert(k, label));
            Ok(())
        }
        None => Err(format!("trace: not a procedure: {}", write_to_string(proc))),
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

fn trace_label_of(proc: &Value) -> Option<String> {
    let k = trace_key(proc)?;
    TRACED.with(|t| t.borrow().get(&k).cloned())
}

/// 当前续延栈上的 TraceReturn 帧数 = 被跟踪调用的嵌套深度。
fn trace_depth(cont: &Cont) -> usize {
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

// ---------------------------------------------------------------------------
// Procedure application

pub fn apply(m: &mut Machine, proc: Value, args: Vec<Value>) -> Result<State, String> {
    if let Some(label) = trace_label_of(&proc) {
        let depth = trace_depth(&m.cont);
        let mut line = format!("{}({}", "| ".repeat(depth), label);
        for a in &args {
            line.push(' ');
            line.push_str(&write_to_string(a));
        }
        line.push(')');
        line.push('\n');
        let _ = crate::port::current_output().write_str(&line);
        m.push(ContKind::TraceReturn { depth });
    }
    match &proc {
        Value::Primitive(name) => crate::builtins::dispatch(m, name, args),
        Value::Closure(c) => {
            let c = c.clone();
            if args.len() < c.fixed.len() || (c.rest.is_none() && args.len() > c.fixed.len()) {
                return Err(format!(
                    "wrong number of arguments (got {}, expected {}{})",
                    args.len(),
                    c.fixed.len(),
                    if c.rest.is_some() { "+" } else { "" }
                ));
            }
            let env2 = Env::new(Some(c.env.clone()));
            for (i, name) in c.fixed.iter().enumerate() {
                env2.define_loc(*name, args[i].clone());
            }
            if let Some(r) = c.rest {
                env2.define_loc(r, list_from_vec(args[c.fixed.len()..].to_vec()));
            }
            crate::debug::on_closure_enter(m, &env2, c.id);
            let prep = prepare_body(&c.body, &env2)?;
            Ok(kick_body(m, prep))
        }
        Value::Continuation(k) => {
            // R5RS 6.4: an escape procedure accepts the same number of
            // arguments as the continuation it passes them to; multiple
            // arguments are delivered as multiple values (this is how the
            // report's own `values` definition works).
            let v = if args.len() == 1 {
                args.into_iter().next().unwrap()
            } else {
                Value::Values(Rc::new(args))
            };
            Ok(resume_continuation(m, k.clone(), v))
        }
        _ => Err(format!("not a procedure: {}", write_to_string(&proc))),
    }
}

/// Resume a captured continuation with `value`, running the dynamic-wind
/// exit/entry steps between the current and target wind chains first.
/// Shared by ordinary continuation application and the debugger's
/// `resume` command.
pub fn resume_continuation(m: &mut Machine, target: Rc<ContObj>, value: Value) -> State {
    // 恢复续延 = 整根续延栈指针换掉；但换之前要先把 dynamic-wind
    // 的"离开/进入"序列按顺序跑完：afters 由内到外、befores 由外到
    // 内。每个 thunk 求值时动态环境要处在"已离开/未进入"的中间
    // 状态，所以 steps 里为每个 thunk 记下当时的 wind 链。
    let (afters, befores) = wind_diff(&m.winds, &target.winds);
    let mut steps: Vec<(WindHook, WindList)> = Vec::new();
    let mut w = m.winds.clone();
    for dw in &afters {
        w = wind_parent(&w);
        steps.push((dw.after.clone(), w.clone()));
    }
    for dw in &befores {
        steps.push((dw.before.clone(), w.clone()));
        w = wind_push(dw.clone(), &w);
    }
    if steps.is_empty() {
        m.cont = target.cont.clone();
        m.winds = target.winds.clone();
        State::Return(value)
    } else {
        let first = steps.remove(0);
        m.push(ContKind::WindSteps {
            steps,
            value,
            target,
        });
        m.winds = first.1;
        apply_hook(&first.0)
    }
}

fn wind_parent(w: &WindList) -> WindList {
    match w {
        Some(n) => n.parent.clone(),
        None => None,
    }
}

// ---------------------------------------------------------------------------
// Internal defines / body processing

pub struct BodyPrep {
    pub defines: Vec<(Sym, Value)>,
    pub rest: Vec<Value>,
    /// Body-local environment. It is a fresh child of the environment passed
    /// to `prepare_body`, so internal definitions shadow enclosing bindings
    /// and (for R6RS) macro-expansion-time renames point at the same locations
    /// the body is later evaluated in.
    pub env: Rc<Env>,
    /// Placeholder locations for `defines`, in order, already bound in `env`.
    pub locs: Vec<Rc<RefCell<Value>>>,
}

/// Coarse identity of an identifier's denotation, used by the R6RS
/// "definition must not change a binding that was already used" check
/// (report §10, Expansion process).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Denot {
    Var(usize),
    Macro(usize),
    Keyword(Sym),
    Unbound,
}

fn denot_of(m: &Meaning) -> Denot {
    match m {
        Meaning::Var(l) => Denot::Var(Rc::as_ptr(l) as usize),
        Meaning::Macro(t) => Denot::Macro(Rc::as_ptr(t) as usize),
        Meaning::Keyword(k) => Denot::Keyword(*k),
        Meaning::Unbound => Denot::Unbound,
    }
}

/// Report §10: it is a syntax violation for a definition to bind an
/// identifier whose denotation was already used to determine the meaning of
/// an earlier (undeferred) form.
fn check_rebind(
    r6rs: bool,
    used: &std::collections::HashMap<Sym, Denot>,
    body_env: &Rc<Env>,
    name: Sym,
) -> Result<(), String> {
    if !r6rs {
        return Ok(());
    }
    if let Some(d) = used.get(&name) {
        if *d == denot_of(&resolve(body_env, name)) {
            return Err(crate::error::tag(
                "syntax",
                format!(
                    "definition of `{}` conflicts with an earlier use of its binding",
                    crate::value::display_name(name)
                ),
            ));
        }
    }
    Ok(())
}

/// Conservative free-identifier walk over a transformer expression, used to
/// decide which bindings an R6RS procedure transformer captures (report §10).
/// It understands the common binding forms; anything else is walked
/// structurally, which can only over-approximate the free set.
fn free_identifiers(expr: &Value) -> Vec<Sym> {
    fn walk(expr: &Value, bound: &mut Vec<Sym>, out: &mut Vec<Sym>) {
        match expr {
            Value::Symbol(s) => {
                if !bound.contains(s) && !out.contains(s) {
                    out.push(*s);
                }
            }
            Value::Vector(v) => {
                for it in v.borrow().iter() {
                    walk(it, bound, out);
                }
            }
            Value::Pair(_) => {
                let items = list_to_vec(expr);
                let items = match items {
                    Some((items, _)) => items,
                    None => return,
                };
                let kwname = match items.first() {
                    Some(Value::Symbol(s)) => Some(sym_str(*s)),
                    _ => None,
                };
                match kwname.as_deref() {
                    Some("quote") | Some("syntax") | Some("quasisyntax") => {}
                    Some("lambda") if items.len() >= 3 => {
                        let saved = bound.len();
                        collect_formals(&items[1], bound);
                        for b in &items[2..] {
                            walk(b, bound, out);
                        }
                        bound.truncate(saved);
                    }
                    Some("let") | Some("let*") | Some("letrec") | Some("letrec*")
                        if items.len() >= 3 =>
                    {
                        if let Some(bindings) = proper_list(&items[1]) {
                            for b in &bindings {
                                if let Some(pair) = proper_list(b) {
                                    if pair.len() == 2 {
                                        walk(&pair[1], bound, out);
                                    }
                                }
                            }
                            let saved = bound.len();
                            for b in &bindings {
                                if let Some(pair) = proper_list(b) {
                                    if let Some(Value::Symbol(n)) = pair.first() {
                                        bound.push(*n);
                                    }
                                }
                            }
                            for b in &items[2..] {
                                walk(b, bound, out);
                            }
                            bound.truncate(saved);
                        }
                    }
                    Some("define") | Some("define-syntax") if items.len() >= 2 => {
                        let saved = bound.len();
                        match &items[1] {
                            Value::Symbol(n) => bound.push(*n),
                            Value::Pair(_) => {
                                // (define (f . args) body ...)
                                if let Some(mut inner) = proper_list(&items[1]) {
                                    if !inner.is_empty() {
                                        if let Value::Symbol(n) = inner.remove(0) {
                                            bound.push(n);
                                        }
                                        for a in &inner {
                                            collect_formals(a, bound);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        for b in &items[2..] {
                            walk(b, bound, out);
                        }
                        bound.truncate(saved);
                    }
                    _ => {
                        for it in &items {
                            walk(it, bound, out);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn collect_formals(formals: &Value, bound: &mut Vec<Sym>) {
        match formals {
            Value::Symbol(s) => bound.push(*s),
            Value::Pair(_) => {
                if let Some(items) = proper_list(formals) {
                    for it in &items {
                        collect_formals(it, bound);
                    }
                } else if let Some((items, tail)) = list_to_vec(formals) {
                    for it in &items {
                        collect_formals(it, bound);
                    }
                    if let Value::Symbol(s) = tail {
                        bound.push(s);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut bound = Vec::new();
    walk(expr, &mut bound, &mut out);
    out
}

/// Scan the front of a body: splice `begin`s, expand macro uses, process
/// `define-syntax`, collect internal `define`s.
pub fn prepare_body(forms: &[Value], env: &Rc<Env>) -> Result<BodyPrep, String> {
    let mut forms: Vec<Value> = forms.to_vec();
    let mut defines: Vec<(Sym, Value)> = Vec::new();
    let r6rs = env.dialect().is_r6rs();
    // Body-local environment: an internal `define` shadows an enclosing
    // keyword/macro for the *following* forms, and macro-expansion-time
    // renames resolve against the same locations the body runs in.
    let body_env = Env::new(Some(env.clone()));
    let mut locs: Vec<Rc<RefCell<Value>>> = Vec::new();
    let mut used: std::collections::HashMap<Sym, Denot> = std::collections::HashMap::new();
    let mut i = 0;
    while i < forms.len() {
        let f = forms[i].clone();
        let mut action_taken = false;
        if let Value::Pair(p) = &f {
            let head = p.borrow().0.clone();
            if let Value::Symbol(s) = head {
                let meaning = resolve(&body_env, s);
                if r6rs {
                    used.entry(s).or_insert_with(|| denot_of(&meaning));
                }
                match meaning {
                    Meaning::Macro(t) => {
                        if t.procedure.is_some() {
                            // Procedure transformers need the machine; leave
                            // the form for runtime evaluation.
                            break;
                        }
                        forms[i] = syntax_rules::expand(&t, &f, &body_env)
                            .map_err(|e| crate::error::tag("syntax", e))?;
                        action_taken = true;
                    }
                    Meaning::Keyword(k) => {
                        let name = sym_str(k);
                        let cdr = p.borrow().1.clone();
                        match name.as_str() {
                            "begin" => {
                                let (items, rest) = list_to_vec(&cdr)
                                    .ok_or_else(|| "begin: circular".to_string())?;
                                if !rest.is_nil() {
                                    return Err("begin: malformed".into());
                                }
                                forms.splice(i..=i, items);
                                action_taken = true;
                            }
                            "define" => {
                                let (items, _) = list_to_vec(&cdr)
                                    .ok_or_else(|| "define: circular".to_string())?;
                                let (n, rhs) = parse_define(&items)?;
                                check_rebind(r6rs, &used, &body_env, n)?;
                                // Subsequent forms see `n` as a variable, not
                                // as an enclosing macro/keyword.
                                locs.push(body_env.define_loc(n, Value::Unassigned));
                                defines.push((n, rhs));
                                i += 1;
                                action_taken = true;
                            }
                            "define-syntax" => {
                                let (items, _) = list_to_vec(&cdr)
                                    .ok_or_else(|| "define-syntax: circular".to_string())?;
                                if let Some(Value::Symbol(n)) = items.first() {
                                    check_rebind(r6rs, &used, &body_env, *n)?;
                                }
                                if items.len() != 2 {
                                    return Err("define-syntax: malformed".into());
                                }
                                if is_syntax_rules_spec(&items[1]) {
                                    do_define_syntax(&items, &body_env)?;
                                } else {
                                    // Procedure transformer: evaluate the
                                    // expression at expansion time and record
                                    // the identifiers it captures, so a later
                                    // definition that would change their
                                    // meaning is caught (report §10).
                                    let name = match &items[0] {
                                        Value::Symbol(s) => *s,
                                        _ => {
                                            return Err(
                                                "define-syntax: name must be identifier".into()
                                            )
                                        }
                                    };
                                    crate::syntax_case::check_patvar_context(&items[1], &body_env)?;
                                    let proc =
                                        run(State::Eval(items[1].clone(), body_env.clone()))?;
                                    let t = transformer_from_value(proc, &body_env);
                                    if r6rs {
                                        for f in free_identifiers(&items[1]) {
                                            used.entry(f).or_insert_with(|| {
                                                denot_of(&resolve(&body_env, f))
                                            });
                                        }
                                    }
                                    body_env.define_macro(name, t);
                                }
                                forms.remove(i);
                                action_taken = true;
                            }
                            "define-values" => {
                                // Replace with its `begin` desugaring; the
                                // next iteration splices that, so the inner
                                // `define`s are collected as real internal
                                // definitions (and thus get letrec* in R6RS).
                                let (items, rest) = list_to_vec(&cdr)
                                    .ok_or_else(|| "define-values: circular".to_string())?;
                                if !rest.is_nil() {
                                    return Err("define-values: malformed".into());
                                }
                                let d = desugar_define_values(&items, &body_env)?;
                                forms.splice(i..=i, std::iter::once(d));
                                action_taken = true;
                            }
                            "define-record-type" => {
                                // Like define-values: expand and splice so the
                                // generated definitions become real internal
                                // definitions.
                                let (items, rest) = list_to_vec(&cdr)
                                    .ok_or_else(|| "define-record-type: circular".to_string())?;
                                if !rest.is_nil() {
                                    return Err("define-record-type: malformed".into());
                                }
                                let d =
                                    crate::records::expand_define_record_type(&items, &body_env)?;
                                forms.splice(i..=i, std::iter::once(d));
                                action_taken = true;
                            }
                            "define-enumeration" => {
                                let (items, rest) = list_to_vec(&cdr)
                                    .ok_or_else(|| "define-enumeration: circular".to_string())?;
                                if !rest.is_nil() {
                                    return Err("define-enumeration: malformed".into());
                                }
                                let d = desugar_define_enumeration(&items, &body_env)?;
                                forms.splice(i..=i, std::iter::once(d));
                                action_taken = true;
                            }
                            "define-condition-type" => {
                                let (items, rest) = list_to_vec(&cdr)
                                    .ok_or_else(|| "define-condition-type: circular".to_string())?;
                                if !rest.is_nil() {
                                    return Err("define-condition-type: malformed".into());
                                }
                                let d = desugar_define_condition_type(&items, &body_env)?;
                                forms.splice(i..=i, std::iter::once(d));
                                action_taken = true;
                            }
                            "let-syntax" | "letrec-syntax" => {
                                let (items, _) = list_to_vec(&cdr)
                                    .ok_or_else(|| "let-syntax: circular".to_string())?;
                                let bindings =
                                    items.first().and_then(proper_list).unwrap_or_default();
                                if bindings.is_empty() {
                                    // no new scope: splice the body
                                    forms.splice(i..=i, items[1..].iter().cloned());
                                    action_taken = true;
                                } else if r6rs {
                                    if let Some(replacement) = splice_definition_context_let_syntax(
                                        &name, &bindings, &items, &body_env,
                                    )? {
                                        forms.splice(i..=i, replacement);
                                        action_taken = true;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        if !action_taken {
            break;
        }
    }
    forms.drain(..i.min(forms.len()));
    Ok(BodyPrep {
        defines,
        rest: forms,
        env: body_env,
        locs,
    })
}

pub fn kick_body(m: &mut Machine, prep: BodyPrep) -> State {
    let env = prep.env;
    if prep.defines.is_empty() {
        return seq(m, prep.rest, env);
    }
    // 内部 define 采用 letrec 语义：先把所有名字绑到未指定的 location，
    // 再依次求值各右值，最后统一写回（BodyInit 的 batch 赋值）。统一写回
    // 与 desugar_letrec 的 temps+assign 同理——pitfall 1.1/1.2 要求重入
    // 初始化表达式的续延时能看到后写的值。
    let locs = prep.locs;
    let mut rhss: Vec<Value> = prep.defines.into_iter().map(|(_, r)| r).collect();
    let first = rhss.remove(0);
    // R6RS bodies give internal definitions letrec* semantics; R5RS keeps the
    // batch assignment that the pitfall suite depends on.
    let sequential = env.dialect().is_r6rs();
    m.push(ContKind::BodyInit {
        temps: Vec::new(),
        pending: rhss,
        locs: Rc::new(locs),
        body: prep.rest,
        env: env.clone(),
        sequential,
    });
    State::Eval(first, env)
}

/// Parse the cdr of a `define` form into (name, value-expression),
/// handling the procedure-definition sugar (including currying).
pub fn parse_define(items: &[Value]) -> Result<(Sym, Value), String> {
    if items.is_empty() {
        return Err("define: malformed".into());
    }
    match &items[0] {
        Value::Symbol(s) => {
            // (define x) 无右值是给交互式 REPL 的宽松行为（先声明名字、
            // 之后再 set!），予以保留；但多于一个表达式过去会被静默丢弃，
            // 属于明确的用法错误，必须报出来。
            if items.len() > 2 {
                return Err("define: too many expressions".into());
            }
            let expr = if items.len() == 2 {
                items[1].clone()
            } else {
                Value::Unspecified
            };
            Ok((*s, expr))
        }
        Value::Pair(_) => {
            // (define (f . args) body...) with possible currying
            let mut body: Vec<Value> = items[1..].to_vec();
            let mut target = items[0].clone();
            loop {
                match target {
                    Value::Pair(p) => {
                        let (name, largs) = {
                            let b = p.borrow();
                            (b.0.clone(), b.1.clone())
                        };
                        let mut lam = vec![Value::sym("lambda"), largs];
                        lam.extend(body);
                        body = vec![list_from_vec(lam)];
                        target = name;
                    }
                    Value::Symbol(s) => return Ok((s, body.into_iter().next().unwrap())),
                    _ => return Err("define: malformed".into()),
                }
            }
        }
        _ => Err("define: malformed".into()),
    }
}

fn do_define_syntax(items: &[Value], env: &Rc<Env>) -> Result<(), String> {
    if items.len() != 2 {
        return Err("define-syntax: malformed".into());
    }
    let name = match &items[0] {
        Value::Symbol(s) => *s,
        _ => return Err("define-syntax: name must be identifier".into()),
    };
    let t = syntax_rules::parse_transformer(&items[1], env)
        .map_err(|e| crate::error::tag("syntax", e))?;
    env.define_macro(name, t);
    Ok(())
}

/// Wrap an evaluated transformer expression (`lambda` or
/// `make-variable-transformer`) into a [`syntax_rules::Transformer`].
fn transformer_from_value(v: Value, def_env: &Rc<Env>) -> Rc<syntax_rules::Transformer> {
    match v {
        Value::VariableTransformer(inner) => {
            syntax_rules::procedure_transformer((*inner).clone(), def_env, true)
        }
        other => syntax_rules::procedure_transformer(other, def_env, false),
    }
}

/// Build a transformer from a `define-syntax`/`let-syntax` right-hand side:
/// either a `(syntax-rules ...)` form or an R6RS expression evaluating to a
/// procedure / variable transformer.
fn make_transformer(
    spec: &Value,
    def_env: &Rc<Env>,
) -> Result<Rc<syntax_rules::Transformer>, String> {
    if is_syntax_rules_spec(spec) {
        syntax_rules::parse_transformer(spec, def_env).map_err(|e| crate::error::tag("syntax", e))
    } else {
        crate::syntax_case::check_patvar_context(spec, def_env)?;
        let proc = run(State::Eval(spec.clone(), def_env.clone()))?;
        Ok(transformer_from_value(proc, def_env))
    }
}

/// R6RS: a `let-syntax`/`letrec-syntax` in a definition context gives its
/// inner definitions the same region as the enclosing body. Pre-expand the
/// inner body with the keyword bindings visible; if it yields internal
/// definitions, return the forms to splice into the enclosing body (an
/// expression-context let-syntax stays for the runtime path).
fn splice_definition_context_let_syntax(
    kw: &str,
    bindings: &[Value],
    items: &[Value],
    body_env: &Rc<Env>,
) -> Result<Option<Vec<Value>>, String> {
    let rec = kw == "letrec-syntax";
    let e2 = Env::new(Some(body_env.clone()));
    for b in bindings {
        let pair = proper_list(b).ok_or_else(|| format!("{}: bad binding", kw))?;
        if pair.len() != 2 {
            return Err(format!("{}: bad binding", kw));
        }
        let name = match &pair[0] {
            Value::Symbol(s) => *s,
            _ => return Err(format!("{}: name must be identifier", kw)),
        };
        let def_env = if rec { e2.clone() } else { body_env.clone() };
        let t = make_transformer(&pair[1], &def_env)?;
        e2.define_macro(name, t);
    }
    let inner = prepare_body(&items[1..], &e2)?;
    if inner.defines.is_empty() {
        return Ok(None);
    }
    let mut replacement: Vec<Value> = inner
        .defines
        .iter()
        .map(|(n, r)| vl(vec![vs("define"), Value::Symbol(*n), r.clone()]))
        .collect();
    replacement.extend(inner.rest);
    Ok(Some(replacement))
}

/// `(syntax-rules ...)` (possibly reached through a renamed identifier).
fn is_syntax_rules_spec(v: &Value) -> bool {
    matches!(v, Value::Pair(p)
        if matches!(&p.borrow().0, Value::Symbol(s) if sym_str(crate::value::root_symbol(*s)) == "syntax-rules"))
}

/// R6RS forbids redefining a binding imported from a library. The standard
/// environment is an implicit `(import (rnrs))`, so its names are protected
/// in R6RS mode (R5RS keeps the historical "redefinition mutates the binding"
/// behavior).
fn forbid_redefining_standard(env: &Rc<Env>, name: Sym, what: &str) -> Result<(), String> {
    // R6RS forbids redefining an *imported* binding. `Env::is_standard_name`
    // says the name belongs to a standard library; requiring that it is also
    // actually reachable here lets a library exclude it via `(except ...)`
    // and then define its own (r6rs-more's `Check issue 18`).
    if env.dialect().is_r6rs()
        && !env.is_library()
        && env.is_standard_name(name)
        && !matches!(resolve(env, name), Meaning::Unbound)
    {
        return Err(crate::error::tag(
            "syntax",
            format!(
                "{}: cannot redefine imported binding: {}",
                what,
                sym_str(name)
            ),
        ));
    }
    Ok(())
}

/// `(with-syntax ((pattern expr) ...) body ...)` is nested `syntax-case`.
fn desugar_with_syntax(args: &[Value], env: &Rc<Env>) -> Result<Value, String> {
    if args.is_empty() {
        return Err("with-syntax: malformed".into());
    }
    let bindings = proper_list(&args[0]).ok_or_else(|| "with-syntax: bad bindings".to_string())?;
    let body = args[1..].to_vec();
    // Report §11.19: `(with-syntax ((p e) ...) body ...)` is
    // `(syntax-case (list e ...) () ((p ...) (let () body ...)))`.
    // `let`/`syntax-case`/`list` are referenced hygienically: a library may
    // rebind `let` (chez-srfi's `(srfi :5 let)` does).
    let mut patterns = Vec::with_capacity(bindings.len());
    let mut exprs = vec![core_ref("list", env)];
    for b in &bindings {
        let p = proper_list(b).ok_or_else(|| "with-syntax: bad binding".to_string())?;
        if p.len() != 2 {
            return Err("with-syntax: bad binding".into());
        }
        patterns.push(p[0].clone());
        exprs.push(p[1].clone());
    }
    let output = vl(vec![core_kw("let"), Value::Nil]).append_body(body);
    Ok(vl(vec![
        core_kw("syntax-case"),
        list_from_vec(exprs),
        Value::Nil,
        vl(vec![list_from_vec(patterns), output]),
    ]))
}

/// R6RS `identifier-syntax` (11.19): expands to a procedure transformer (the
/// two-operand form wraps it in `make-variable-transformer` so `set!` is
/// handled).
fn desugar_identifier_syntax(args: &[Value], env: &Rc<Env>) -> Result<Value, String> {
    let x = gensym("stx");
    let id = gensym("id");
    let rest = gensym("rest");
    match args.len() {
        1 => {
            let e = args[0].clone();
            let reference = vl(vec![
                Value::Symbol(id),
                vl(vec![
                    core_ref("identifier?", env),
                    vl(vec![vs("syntax"), Value::Symbol(id)]),
                ]),
                vl(vec![vs("syntax"), e.clone()]),
            ]);
            let operator = vl(vec![
                vl(vec![vs("_"), Value::Symbol(rest), vs("...")]),
                vl(vec![
                    vs("syntax"),
                    vl(vec![e, Value::Symbol(rest), vs("...")]),
                ]),
            ]);
            let sc = vl(vec![
                vs("syntax-case"),
                Value::Symbol(x),
                Value::Nil,
                reference,
                operator,
            ]);
            Ok(vl(vec![vs("lambda"), vl(vec![Value::Symbol(x)]), sc]))
        }
        2 => {
            let spec1 = proper_list(&args[0])
                .ok_or_else(|| "identifier-syntax: bad reference spec".to_string())?;
            if spec1.len() != 2 {
                return Err("identifier-syntax: bad reference spec".into());
            }
            let user_id = spec1[0].clone();
            let exp1 = spec1[1].clone();
            let spec2 = proper_list(&args[1])
                .ok_or_else(|| "identifier-syntax: bad set! spec".to_string())?;
            if spec2.len() != 2 {
                return Err("identifier-syntax: bad set! spec".into());
            }
            let set_pat = proper_list(&spec2[0])
                .ok_or_else(|| "identifier-syntax: bad set! pattern".to_string())?;
            if set_pat.len() != 3 {
                return Err("identifier-syntax: bad set! pattern".into());
            }
            let exp2 = spec2[1].clone();
            let set_clause = vl(vec![
                vl(vec![vs("set!"), set_pat[1].clone(), set_pat[2].clone()]),
                vl(vec![vs("syntax"), exp2]),
            ]);
            let operator = vl(vec![
                vl(vec![user_id, Value::Symbol(rest), vs("...")]),
                vl(vec![
                    vs("syntax"),
                    vl(vec![exp1.clone(), Value::Symbol(rest), vs("...")]),
                ]),
            ]);
            let reference = vl(vec![
                Value::Symbol(id),
                vl(vec![
                    core_ref("identifier?", env),
                    vl(vec![vs("syntax"), Value::Symbol(id)]),
                ]),
                vl(vec![vs("syntax"), exp1]),
            ]);
            let sc = vl(vec![
                vs("syntax-case"),
                Value::Symbol(x),
                vl(vec![vs("set!")]),
                set_clause,
                operator,
                reference,
            ]);
            let lam = vl(vec![vs("lambda"), vl(vec![Value::Symbol(x)]), sc]);
            Ok(vl(vec![core_ref("make-variable-transformer", env), lam]))
        }
        _ => Err("identifier-syntax: malformed".into()),
    }
}

// ---------------------------------------------------------------------------
// Special forms

/// All errors raised while expanding/dispatching a special form are syntax
/// violations (R6RS 11.18); errors already classified by the callee keep
/// their tag.
fn special(m: &mut Machine, kw: Sym, expr: &Value, env: Rc<Env>) -> Result<State, String> {
    special_inner(m, kw, expr, env).map_err(|e| {
        if crate::error::kind(&e).is_empty() {
            crate::error::tag("syntax", e)
        } else {
            e
        }
    })
}

fn special_inner(m: &mut Machine, kw: Sym, expr: &Value, env: Rc<Env>) -> Result<State, String> {
    let cdr = match expr {
        Value::Pair(p) => p.borrow().1.clone(),
        _ => unreachable!(),
    };
    let (args, rest) = list_to_vec(&cdr).ok_or_else(|| "circular form".to_string())?;
    if !rest.is_nil() {
        return Err(format!("malformed special form: {}", write_to_string(expr)));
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
                return Err(format!("{}: needs a test and a body", name));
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
            "syntax",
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
                )),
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
                        ))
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
                return Err(format!("{}: malformed", name));
            }
            match &args[0] {
                Value::Symbol(s) => Ok(State::Return(Value::Symbol(*s))),
                other => Err(format!(
                    "{}: expected a symbol, got {}",
                    name,
                    write_to_string(other)
                )),
            }
        }
        other => Err(format!("unknown special form: {}", other)),
    }
}

fn parse_params(v: &Value) -> Result<(Vec<Sym>, Option<Sym>), String> {
    let (items, rest) = list_to_vec(v).ok_or_else(|| "lambda: circular params".to_string())?;
    let mut fixed: Vec<Sym> = Vec::new();
    for it in items {
        match it {
            Value::Symbol(s) => {
                if fixed.contains(&s) {
                    return Err(format!("lambda: duplicate parameter: {}", sym_str(s)));
                }
                fixed.push(s);
            }
            _ => return Err("lambda: parameter must be identifier".into()),
        }
    }
    let rest = match rest {
        Value::Nil => None,
        Value::Symbol(s) => {
            if fixed.contains(&s) {
                return Err(format!("lambda: duplicate parameter: {}", sym_str(s)));
            }
            Some(s)
        }
        _ => return Err("lambda: bad rest parameter".into()),
    };
    Ok((fixed, rest))
}

fn let_syntax(
    m: &mut Machine,
    args: &[Value],
    env: Rc<Env>,
    is_rec: bool,
) -> Result<State, String> {
    if args.is_empty() {
        return Err("let-syntax: malformed".into());
    }
    let bindings = proper_list(&args[0]).ok_or_else(|| "let-syntax: bad bindings".to_string())?;
    if bindings.is_empty() {
        // empty bindings: no new scope
        let prep = prepare_body(&args[1..], &env)?;
        return Ok(kick_body(m, prep));
    }
    let e2 = Env::new(Some(env.clone()));
    for b in bindings {
        let pair = proper_list(&b).ok_or_else(|| "let-syntax: bad binding".to_string())?;
        if pair.len() != 2 {
            return Err("let-syntax: bad binding".into());
        }
        let name = match &pair[0] {
            Value::Symbol(s) => *s,
            _ => return Err("let-syntax: name must be identifier".into()),
        };
        let def_env = if is_rec { e2.clone() } else { env.clone() };
        let t = make_transformer(&pair[1], &def_env)?;
        e2.define_macro(name, t);
    }
    let prep = prepare_body(&args[1..], &e2)?;
    Ok(kick_body(m, prep))
}

// ---------------------------------------------------------------------------
// Derived form desugaring

fn vl(items: Vec<Value>) -> Value {
    list_from_vec(items)
}

fn vs(s: &str) -> Value {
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
fn core_kw(name: &str) -> Value {
    let orig = intern(name);
    let fresh = gensym(name);
    crate::value::register_rename(fresh, orig, Env::new(None));
    Value::Symbol(fresh)
}

fn parse_bindings(v: &Value) -> Result<(Vec<Sym>, Vec<Value>), String> {
    const WANT: &str = "expected (name value)";
    let bs = proper_list(v)
        .ok_or_else(|| format!("bad binding list: {} ({})", write_to_string(v), WANT))?;
    let mut vars = Vec::new();
    let mut inits = Vec::new();
    for b in bs {
        let pair = proper_list(&b)
            .ok_or_else(|| format!("bad binding: {} ({})", write_to_string(&b), WANT))?;
        if pair.len() != 2 {
            return Err(format!("bad binding: {} ({})", write_to_string(&b), WANT));
        }
        match &pair[0] {
            Value::Symbol(s) => {
                // R5RS：同一批绑定里名字重复是错误（let/letrec/named let
                // 都经过这里；let* 不走本函数，其嵌套语义允许重名）。
                if vars.contains(s) {
                    return Err(format!("duplicate binding name: {}", sym_str(*s)));
                }
                vars.push(*s);
            }
            _ => {
                return Err(format!(
                    "binding name must be identifier: {}",
                    write_to_string(&pair[0])
                ))
            }
        }
        inits.push(pair[1].clone());
    }
    Ok((vars, inits))
}

fn make_lambda(params: Vec<Value>, body: Vec<Value>) -> Value {
    let mut l = vec![vs("lambda"), list_from_vec(params)];
    l.extend(body);
    list_from_vec(l)
}

fn make_lambda_value(formals: Value, body: Vec<Value>) -> Value {
    let mut l = vec![vs("lambda"), formals];
    l.extend(body);
    list_from_vec(l)
}

/// Build a possibly-improper list from `items` with `tail`.
fn list_with_tail(items: Vec<Value>, tail: Value) -> Value {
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
fn fresh_formals(formals: &Value) -> Result<(Value, Vec<(Sym, Sym)>), String> {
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
fn desugar_let_values(args: &[Value], sequential: bool, env: &Rc<Env>) -> Result<Value, String> {
    let name = if sequential {
        "let*-values"
    } else {
        "let-values"
    };
    if args.is_empty() {
        return Err(format!("{}: malformed", name));
    }
    let bindings = proper_list(&args[0]).ok_or_else(|| format!("{}: bad bindings", name))?;
    let body = args[1..].to_vec();
    if body.is_empty() {
        return Err(format!("{}: missing body", name));
    }
    let mut parsed: Vec<(Value, Value)> = Vec::new();
    for b in &bindings {
        let p = proper_list(b).ok_or_else(|| format!("{}: bad binding", name))?;
        if p.len() != 2 {
            return Err(format!("{}: bad binding", name));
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
fn desugar_define_values(args: &[Value], env: &Rc<Env>) -> Result<Value, String> {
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
fn desugar_case_lambda(args: &[Value], env: &Rc<Env>) -> Result<Value, String> {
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
fn desugar_define_enumeration(args: &[Value], env: &Rc<Env>) -> Result<Value, String> {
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
fn desugar_guard(args: &[Value], env: &Rc<Env>) -> Result<Value, String> {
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
fn desugar_define_condition_type(args: &[Value], env: &Rc<Env>) -> Result<Value, String> {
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

fn as_identifier(what: &str, v: &Value) -> Result<Sym, String> {
    match v {
        Value::Symbol(s) => Ok(*s),
        _ => Err(format!(
            "{}: expected an identifier, got {}",
            what,
            write_to_string(v)
        )),
    }
}

fn desugar_let(args: &[Value]) -> Result<Value, String> {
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

fn desugar_letstar(args: &[Value]) -> Result<Value, String> {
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

trait AppendBody {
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

fn desugar_letrec(args: &[Value]) -> Result<Value, String> {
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
fn desugar_letrec_star(args: &[Value]) -> Result<Value, String> {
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

fn desugar_do(args: &[Value]) -> Result<Value, String> {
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

fn desugar_cond(clauses: &[Value], env: &Rc<Env>) -> Result<Value, String> {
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

fn desugar_case(key: &Value, clauses: &[Value], env: &Rc<Env>) -> Result<Value, String> {
    let g = gensym("key");
    let inner = case_chain(&Value::Symbol(g), clauses, env)?;
    Ok(vl(vec![
        vs("let"),
        vl(vec![vl(vec![Value::Symbol(g), key.clone()])]),
        inner,
    ]))
}

fn case_chain(k: &Value, clauses: &[Value], env: &Rc<Env>) -> Result<Value, String> {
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
                "syntax",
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

// ---------------------------------------------------------------------------
// Quasiquote
//
// 模板构造被压平成求值机帧（QuasiCar/QuasiCdr/QuasiWrap/QuasiVec），
// depth==1 的 unquote/unquote-splicing 表达式在**当前机器的续延之下**求值，
// 而不是在 cont/winds 为空的独立 Machine 里嵌套 run。因此其中 call/cc
// 捕获的续延天然包含模板重建帧与外层 dynamic-wind 节点：重入时模板构造
// 随续延恢复而重做（值回填进模板），逃逸也正常触发 dynamic-wind 的
// after/before。模板只是数据时 kick 直接返回 State::Return，不压帧。

fn has_renamed_symbol(v: &Value) -> bool {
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

fn kick_quasi(
    m: &mut Machine,
    t: &Value,
    depth: usize,
    env: &Rc<Env>,
    strip_renames: bool,
) -> Result<State, String> {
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
fn eval_quasi_values(
    m: &mut Machine,
    splicing: bool,
    operands: Vec<Value>,
    env: &Rc<Env>,
) -> Result<State, String> {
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
fn quasi_rename(
    t: &Value,
    env: &Rc<Env>,
    renames: &mut std::collections::HashMap<Sym, Sym>,
    escape: bool,
) -> Result<Value, String> {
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
                                return Err(format!("{}: malformed", kw));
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
fn is_quasi_constant(t: &Value, env: &Rc<Env>) -> Result<bool, String> {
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

fn qq_append(spliced: &Value, rest: Value) -> Result<Value, String> {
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

// ---------------------------------------------------------------------------
// Top-level driver

/// Evaluate a sequence of top-level forms, splicing top-level `begin`s and
/// expanding top-level macro uses.
pub fn eval_program(forms: Vec<Value>, env: &Rc<Env>) -> Result<Value, String> {
    let mut queue: VecDeque<Value> = forms.into();
    let mut last = Value::Unspecified;
    'top: while let Some(mut f) = queue.pop_front() {
        loop {
            let mut done = true;
            if let Value::Pair(p) = &f {
                let head = p.borrow().0.clone();
                if let Value::Symbol(s) = head {
                    match resolve(env, s) {
                        Meaning::Macro(t) => {
                            if t.procedure.is_none() {
                                f = syntax_rules::expand(&t, &f, env)
                                    .map_err(|e| crate::error::tag("syntax", e))?;
                                done = false;
                            }
                        }
                        Meaning::Keyword(k) if sym_str(k) == "begin" => {
                            let cdr = p.borrow().1.clone();
                            let (items, rest) =
                                list_to_vec(&cdr).ok_or_else(|| "begin: circular".to_string())?;
                            if !rest.is_nil() {
                                return Err("begin: malformed".into());
                            }
                            for x in items.into_iter().rev() {
                                queue.push_front(x);
                            }
                            continue 'top;
                        }
                        // R6RS: a top-level `let-syntax`/`letrec-syntax` is a
                        // definition; its body is spliced into the enclosing
                        // body, so definitions it produces land at top level
                        // (scheme-libraries' `SRFI-23-error->R6RS` relies on
                        // this to define library exports).
                        Meaning::Keyword(k)
                            if matches!(sym_str(k).as_str(), "let-syntax" | "letrec-syntax") =>
                        {
                            let cdr = p.borrow().1.clone();
                            let items = proper_list(&cdr)
                                .ok_or_else(|| "let-syntax: malformed".to_string())?;
                            if items.is_empty() {
                                return Err("let-syntax: malformed".into());
                            }
                            let bindings = proper_list(&items[0])
                                .ok_or_else(|| "let-syntax: bad bindings".to_string())?;
                            let rec = sym_str(k) == "letrec-syntax";
                            // The keywords are visible only in the body, so
                            // bind them in a child env; expand the body there
                            // (definitions get the enclosing body's region) and
                            // re-queue the resulting definitions for the top
                            // level.
                            let e2 = Env::new(Some(env.clone()));
                            for b in &bindings {
                                let pair = proper_list(b)
                                    .ok_or_else(|| "let-syntax: bad binding".to_string())?;
                                if pair.len() != 2 {
                                    return Err("let-syntax: bad binding".into());
                                }
                                let name = match &pair[0] {
                                    Value::Symbol(s) => *s,
                                    _ => return Err("let-syntax: name must be identifier".into()),
                                };
                                let def_env = if rec { e2.clone() } else { env.clone() };
                                let t = make_transformer(&pair[1], &def_env)?;
                                e2.define_macro(name, t);
                            }
                            let prep = prepare_body(&items[1..], &e2)?;
                            if prep.defines.is_empty() {
                                // Expression context: leave the let-syntax for
                                // the runtime, which evaluates its body in a
                                // fresh scope.
                                break;
                            }
                            let mut forms: Vec<Value> = prep
                                .defines
                                .iter()
                                .map(|(n, rhs)| {
                                    vl(vec![vs("define"), Value::Symbol(*n), rhs.clone()])
                                })
                                .collect();
                            forms.extend(prep.rest);
                            for x in forms.into_iter().rev() {
                                queue.push_front(x);
                            }
                            continue 'top;
                        }
                        _ => {}
                    }
                }
            }
            if done {
                break;
            }
        }
        last = run(State::Eval(f, env.clone()))?;
    }
    Ok(last)
}

pub fn eval_str(s: &str, env: &Rc<Env>) -> Result<Value, String> {
    let (dialect, forms) = reader::read_program(s, env.dialect()).map_err(|e| match e {
        reader::ReadError::Eof => "unexpected end of input".to_string(),
        reader::ReadError::Msg(m) => m,
    })?;
    if dialect != env.dialect() {
        env.set_dialect(dialect);
    }
    eval_program(forms, env)
}

/// Start a map/for-each: evaluate (f car...) with a frame collecting results.
///
/// Thin pub wrapper over advance_map for the call site in builtins.rs.
pub fn kick_map(
    m: &mut Machine,
    f: Value,
    lists: Vec<Value>,
    is_map: bool,
) -> Result<State, String> {
    // Syntax objects are transparent to the list procedures: a macro may pass
    // `#'(...)` where `map`/`for-each` expect a list.
    let lists: Vec<Value> = lists
        .into_iter()
        .map(|l| match l {
            Value::Syntax(s) => s.datum.clone(),
            other => other,
        })
        .collect();
    advance_map(m, &f, &lists, vec![], is_map)
}

/// Construct a Pair value (used by builtins).
pub fn make_pair(a: Value, d: Value) -> Value {
    Value::Pair(Rc::new(RefCell::new(Pair(a, d))))
}

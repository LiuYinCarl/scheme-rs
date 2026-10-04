//! Core value representation, symbol interning, renaming table (for hygiene).
//!
//! # 设计要点
//!
//! - Pair/String/Vector 用 `Rc<RefCell<...>>`：R5RS 有 `set-car!`、
//!   `string-set!`、`vector-set!` 等变更操作，且同一个对象可以被任意多个
//!   位置共享（`eq?` 比较的就是"是不是同一个对象"）。Rc 提供共享所有权，
//!   RefCell 提供可变性；`eq?` 对这类值就是 `Rc::ptr_eq`。
//! - 符号全部 intern 成 u32（`Sym`）：同名符号共享同一个 id，于是 `eq?`
//!   就是整数比较，环境查找也可以用整数做哈希键。
//! - gensym / rename 表服务于宏卫生：syntax-rules 展开时把模板引入的
//!   标识符替换成新鲜符号（名字里带空格，reader 永远读不出来，不会与
//!   用户符号冲突），并在此登记 (原符号, 定义处环境)，供 env.rs 解析时
//!   回退使用。
//!
//! # 已知的代价取舍（如实记录，暂不改实现）
//!
//! - interner 双份存储：每个符号名在 `map` 的 key 和 `names` 里各存一
//!   份；`sym_str` 每次调用都克隆出一个新 `String`。符号总量小、
//!   `sym_str` 集中在错误与打印路径，换来的是实现简单；若成为热点可改
//!   为返回 `Rc<str>` 或加缓存。
//! - `RENAMES` 表与 gensym 计数器只增不删：宏展开产生的 fresh 符号及
//!   其 (原符号, 定义环境) 登记终身驻留，长会话 REPL 会缓慢涨内存。
//!   正确回收需要追踪展开产物的存活，复杂度不抵当前收益。

use num_bigint::BigInt;
use num_rational::BigRational;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::env::Env;

/// Interned symbol id.
pub type Sym = u32;

struct Interner {
    map: HashMap<String, Sym>,
    names: Vec<String>,
}

impl Interner {
    fn new() -> Self {
        Interner {
            map: HashMap::new(),
            names: Vec::new(),
        }
    }
}

thread_local! {
    static INTERNER: RefCell<Interner> = RefCell::new(Interner::new());
    static RENAMES: RefCell<HashMap<Sym, (Sym, Rc<Env>)>> = RefCell::new(HashMap::new());
    static GENSYM: RefCell<u64> = const { RefCell::new(0) };
}

pub fn intern(s: &str) -> Sym {
    INTERNER.with(|i| {
        let mut i = i.borrow_mut();
        if let Some(&id) = i.map.get(s) {
            return id;
        }
        let id = i.names.len() as Sym;
        i.names.push(s.to_string());
        i.map.insert(s.to_string(), id);
        id
    })
}

pub fn sym_str(s: Sym) -> String {
    INTERNER.with(|i| i.borrow().names[s as usize].clone())
}

/// Fresh, un-parseable symbol (contains a space and a dot).
pub fn gensym(prefix: &str) -> Sym {
    GENSYM.with(|g| {
        let mut g = g.borrow_mut();
        *g += 1;
        intern(&format!(" {}.{}", prefix, *g))
    })
}

/// Create a fresh renamed identifier standing for `orig` resolved in `env`.
///
/// 卫生机制的核心：模板里自由出现的标识符（非模式变量）会被换成这里
/// 生成的 fresh 符号，并记住它"原本是谁、在哪个环境里解释"。
pub fn rename_sym(orig: Sym, env: &Rc<Env>) -> Sym {
    let fresh = gensym(&sym_str(orig));
    RENAMES.with(|r| r.borrow_mut().insert(fresh, (orig, env.clone())));
    fresh
}

/// Register `fresh` as an alias for `orig` resolved in `env`. Used when a
/// library imports/renames a builtin keyword (`(rename (rnrs) (let l))`).
pub fn register_rename(fresh: Sym, orig: Sym, env: Rc<Env>) {
    RENAMES.with(|r| r.borrow_mut().insert(fresh, (orig, env)));
}

pub fn get_rename(s: Sym) -> Option<(Sym, Rc<Env>)> {
    RENAMES.with(|r| r.borrow().get(&s).cloned())
}

/// Human-readable name for error messages: follows the rename chain back to
/// the original identifier (renames come from hygienic macro expansion).
/// 纯显示用途：链异常长时（上限即 env.rs 的 MAX_RENAME_CHAIN，同一常
/// 量）就截断显示当前名字，不报错——语义判定请走 aux_name，那里触顶会
/// 显式报错。
pub fn display_name(s: Sym) -> String {
    let mut cur = s;
    for _ in 0..crate::env::MAX_RENAME_CHAIN {
        match get_rename(cur) {
            Some((orig, _)) => cur = orig,
            None => break,
        }
    }
    sym_str(cur)
}

/// Follow the rename chain to the original identifier (used by
/// `syntax->datum` to present user-visible names).
pub fn root_symbol(s: Sym) -> Sym {
    let mut cur = s;
    for _ in 0..crate::env::MAX_RENAME_CHAIN {
        match get_rename(cur) {
            Some((orig, _)) => cur = orig,
            None => break,
        }
    }
    cur
}

/// Error text for an unbound variable, unwrapping hygienic renames.
pub fn unbound_msg(s: Sym) -> String {
    let shown = display_name(s);
    if shown == sym_str(s) {
        format!("unbound variable: {}", shown)
    } else {
        format!(
            "unbound variable: {} (introduced by a macro template)",
            shown
        )
    }
}

pub struct Pair(pub Value, pub Value);

/// Complex number: two real components (`Int`/`Rational`/`Real`), never
/// nested. R6RS distinguishes `-2.5+0i` (real) from `-2.5+0.0i` (a complex
/// with an inexact zero imaginary part), so an *exact* zero imaginary part is
/// canonicalized away but an inexact one is kept.
pub struct Complex {
    pub re: Value,
    pub im: Value,
}

/// A syntax object (R6RS `(rnrs syntax-case)`): a datum together with the
/// lexical context it was read/created in. `datum` holds the *renamed* form
/// (see `syntax_rules`), so evaluating it keeps hygienic references; `multi`
/// carries the pattern-match tree when the object is a `syntax-case` pattern
/// variable, which is what `syntax` templates iterate over for `...`.
pub struct SyntaxObj {
    pub datum: Value,
    pub env: Rc<Env>,
    pub multi: Option<Rc<crate::syntax_rules::MatchTree>>,
}

impl Drop for Pair {
    /// 长 cdr 链（如 10 万元素的表）按默认方式 drop 会沿链递归，深度
    /// 足以撑爆 Rust 栈。这里改为迭代拆链：逐个把后继节点的 cdr 换成
    /// Nil 再释放，递归深度恒为 1。深层 car 树仍可能递归（实践中罕见）。
    fn drop(&mut self) {
        let mut cur = std::mem::replace(&mut self.1, Value::Nil);
        while let Value::Pair(rc) = cur {
            match Rc::try_unwrap(rc) {
                Ok(cell) => {
                    cur = std::mem::replace(&mut cell.into_inner().1, Value::Nil);
                }
                Err(_) => break,
            }
        }
    }
}

pub struct Closure {
    /// 稳定标识：创建时从全局递增计数器分配，终身不变。
    /// trace 等功能用它做 key——不能用 Rc 指针，闭包释放后地址会被
    /// 新闭包复用，残留登记会误伤不相干的闭包。
    pub id: usize,
    pub fixed: Vec<Sym>,
    pub rest: Option<Sym>,
    pub body: Rc<Vec<Value>>,
    pub env: Rc<Env>,
}

thread_local! {
    static CLOSURE_ID: Cell<usize> = const { Cell::new(0) };
}

impl Closure {
    pub fn new(fixed: Vec<Sym>, rest: Option<Sym>, body: Rc<Vec<Value>>, env: Rc<Env>) -> Closure {
        let id = CLOSURE_ID.with(|c| {
            let id = c.get();
            c.set(id + 1);
            id
        });
        Closure {
            id,
            fixed,
            rest,
            body,
            env,
        }
    }
}

/// 重入检测不在此计数：force 时（builtins.rs）改数当前续延链上本
/// promise 的 Force 帧数——求值报错或 call/cc 逃逸时帧随机器丢弃，
/// 计数天然不泄漏。R5RS 的 make-promise 参考实现允许有进展的重入
/// （count 示例），`(delay (force p))` 这种无进展自引用由帧数上限
/// （MAX_FORCE_DEPTH）变成错误。
pub struct Promise {
    pub forced: bool,
    pub value: Value,
    pub expr: Value,
    pub env: Rc<Env>,
}

/// force 重入深度上限：正常代码（含 R5RS 自引用示例）只需要几层，
/// 超过即视为无进展的自引用死循环。
pub const MAX_FORCE_DEPTH: u32 = 10_000;

/// A vector's heap cell. `mutable` is false for vectors that came from a
/// literal (`quote` of a vector datum in R6RS); `vector-set!` must reject
/// mutation of those with an `&assertion` (report §11.13).
pub struct VectorObj {
    items: RefCell<Vec<Value>>,
    mutable: std::cell::Cell<bool>,
}

impl VectorObj {
    pub fn new(items: Vec<Value>) -> Self {
        Self {
            items: RefCell::new(items),
            mutable: std::cell::Cell::new(true),
        }
    }
    /// Inherent `borrow`/`borrow_mut` so existing `.borrow()` call sites keep
    /// working after the representation change.
    pub fn borrow(&self) -> std::cell::Ref<'_, Vec<Value>> {
        self.items.borrow()
    }
    pub fn borrow_mut(&self) -> std::cell::RefMut<'_, Vec<Value>> {
        self.items.borrow_mut()
    }
    pub fn is_mutable(&self) -> bool {
        self.mutable.get()
    }
    /// Mark this vector immutable (`quote`d constants in R6RS).
    pub fn freeze(&self) {
        self.mutable.set(false);
    }
}

/// Recursively mark every vector reachable from `v` as immutable (used by
/// R6RS `quote`: constants are immutable).
pub fn freeze_literals(v: &Value) {
    let mut stack = vec![v.clone()];
    let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
    while let Some(cur) = stack.pop() {
        match cur {
            Value::Vector(vec) => {
                if !seen.insert(Rc::as_ptr(&vec) as usize) {
                    continue;
                }
                vec.freeze();
                for it in vec.borrow().iter() {
                    stack.push(it.clone());
                }
            }
            Value::Pair(p) => {
                if !seen.insert(Rc::as_ptr(&p) as usize) {
                    continue;
                }
                let b = p.borrow();
                stack.push(b.0.clone());
                stack.push(b.1.clone());
            }
            _ => {}
        }
    }
}

#[derive(Clone)]
pub enum Value {
    Nil,
    Bool(bool),
    Int(BigInt),
    Rational(Rc<BigRational>),
    Real(f64),
    Complex(Rc<Complex>),
    Char(char),
    Str(Rc<RefCell<String>>),
    Symbol(Sym),
    Pair(Rc<RefCell<Pair>>),
    Vector(Rc<VectorObj>),
    Bytevector(Rc<RefCell<Vec<u8>>>),
    Primitive(&'static str),
    Closure(Rc<Closure>),
    Continuation(Rc<crate::eval::ContObj>),
    Port(Rc<crate::port::Port>),
    Eof,
    Unspecified,
    /// Internal marker for a letrec/body binding that has not been
    /// initialized yet; referencing it raises `&assertion` (R6RS 11.4.6).
    Unassigned,
    Promise(Rc<RefCell<Promise>>),
    Values(Rc<Vec<Value>>),
    Env(Rc<Env>),
    RecordType(Rc<crate::records::RecordType>),
    Record(Rc<crate::records::Record>),
    ConstructorDescriptor(Rc<crate::records::ConstructorDescriptor>),
    Hashtable(Rc<crate::hashtable::Hashtable>),
    /// A compound condition: a list of simple conditions (records). A simple
    /// condition is just the record itself.
    Condition(Rc<RefCell<Vec<Value>>>),
    Syntax(Rc<SyntaxObj>),
    /// `(make-variable-transformer proc)`: a procedure transformer that is
    /// also invoked for `(set! id val)` forms.
    VariableTransformer(Rc<Value>),
}

impl Value {
    pub fn sym(s: &str) -> Value {
        Value::Symbol(intern(s))
    }
    pub fn is_truthy(&self) -> bool {
        !matches!(self, Value::Bool(false))
    }
    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }
}

pub fn cons(a: Value, d: Value) -> Value {
    Value::Pair(Rc::new(RefCell::new(Pair(a, d))))
}

pub fn list_from_vec(v: Vec<Value>) -> Value {
    let mut out = Value::Nil;
    for x in v.into_iter().rev() {
        out = cons(x, out);
    }
    out
}

/// Convert a (possibly improper) list to (items, tail). Cycles produce None.
pub fn list_to_vec(v: &Value) -> Option<(Vec<Value>, Value)> {
    let mut items = Vec::new();
    let mut cur = v.clone();
    let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
    loop {
        match cur {
            Value::Nil => return Some((items, Value::Nil)),
            Value::Pair(p) => {
                if !seen.insert(Rc::as_ptr(&p) as usize) {
                    return None; // cycle
                }
                let (a, d) = {
                    let b = p.borrow();
                    (b.0.clone(), b.1.clone())
                };
                items.push(a);
                cur = d;
            }
            other => return Some((items, other)),
        }
    }
}

/// Proper list only; None on improper or circular.
pub fn proper_list(v: &Value) -> Option<Vec<Value>> {
    match list_to_vec(v) {
        Some((items, Value::Nil)) => Some(items),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Equality

fn num_eqv(a: &Value, b: &Value) -> bool {
    use Value::*;
    match (a, b) {
        (Int(x), Int(y)) => x == y,
        (Int(x), Rational(y)) | (Rational(y), Int(x)) => {
            // Rational 恒为约分形式：整数比较只需看分母是否为 1 再比分子，
            // 避免每次克隆 BigInt 构造 BigRational。
            y.is_integer() && y.numer() == x
        }
        (Rational(x), Rational(y)) => x == y,
        // R6RS: `eqv?`/`eq?` distinguish +0.0 from -0.0.
        (Real(x), Real(y)) => x == y && x.is_sign_negative() == y.is_sign_negative(),
        (Complex(x), Complex(y)) => num_eqv(&x.re, &y.re) && num_eqv(&x.im, &y.im),
        (Complex(x), _) => num_eqv(&x.re, b) && crate::number::is_exact_zero(&x.im),
        (_, Complex(y)) => num_eqv(a, &y.re) && crate::number::is_exact_zero(&y.im),
        _ => false,
    }
}

pub fn scm_eq(a: &Value, b: &Value) -> bool {
    use Value::*;
    match (a, b) {
        (Nil, Nil) => true,
        (Bool(x), Bool(y)) => x == y,
        (Symbol(x), Symbol(y)) => x == y,
        (Char(x), Char(y)) => x == y,
        (Int(_), _) | (Rational(_), _) | (Real(_), _) | (Complex(_), _) => num_eqv(a, b),
        (Str(x), Str(y)) => Rc::ptr_eq(x, y),
        (Pair(x), Pair(y)) => Rc::ptr_eq(x, y),
        (Vector(x), Vector(y)) => Rc::ptr_eq(x, y),
        (Bytevector(x), Bytevector(y)) => Rc::ptr_eq(x, y),
        (Primitive(x), Primitive(y)) => x == y,
        (Closure(x), Closure(y)) => Rc::ptr_eq(x, y),
        (Continuation(x), Continuation(y)) => Rc::ptr_eq(x, y),
        (Port(x), Port(y)) => Rc::ptr_eq(x, y),
        (Eof, Eof) => true,
        (Unspecified, Unspecified) => true,
        (Unassigned, Unassigned) => true,
        (Promise(x), Promise(y)) => Rc::ptr_eq(x, y),
        (Env(x), Env(y)) => Rc::ptr_eq(x, y),
        (RecordType(x), RecordType(y)) => Rc::ptr_eq(x, y),
        (Record(x), Record(y)) => Rc::ptr_eq(x, y),
        (ConstructorDescriptor(x), ConstructorDescriptor(y)) => Rc::ptr_eq(x, y),
        (Hashtable(x), Hashtable(y)) => Rc::ptr_eq(x, y),
        (Condition(x), Condition(y)) => Rc::ptr_eq(x, y),
        (Syntax(x), Syntax(y)) => Rc::ptr_eq(x, y),
        (VariableTransformer(x), VariableTransformer(y)) => Rc::ptr_eq(x, y),
        _ => false,
    }
}

pub fn scm_eqv(a: &Value, b: &Value) -> bool {
    use Value::*;
    match (a, b) {
        (Int(_), _) | (Rational(_), _) | (Real(_), _) => num_eqv(a, b),
        // R5RS §6.1：同一 string 对象（same location）eqv? 为 #t；不同
        // 对象即使内容相同也是 #f——即 identity，与 eq? 一致。
        (Str(x), Str(y)) => Rc::ptr_eq(x, y),
        _ => scm_eq(a, b),
    }
}

/// 结构相等（R5RS/R6RS equal?），环形结构按**共归纳**判定回边：一对
/// 已在当前比较路径上的节点视为相等（"假设相等"），这满足 R6RS 对
/// 环形结构的例子（1-环与 3-环若无限展开相同即 equal?）。
///
/// 两处已知的代价（如实记录，暂未改实现）：
/// - 仅 cdr 方向做了迭代；car 方向仍是递归且深度无界，深嵌套的 car 树
///   可能撑爆 Rust 栈（实践中罕见）。
/// - visited 是"当前递归路径"语义，离开路径即移除；因此对全共享 DAG
///   （无环但大量共享子结构）同一子树会被反复比较，最坏是指数复杂度。
///   全局记忆化可解，但与环的路径语义有冲突，需要更谨慎的设计。
pub fn scm_equal(a: &Value, b: &Value) -> bool {
    let mut visited: HashSet<(usize, usize)> = HashSet::new();
    equal_go(a, b, &mut visited)
}

/// visited 是"当前递归路径上"的节点对集合：进入一对节点前插入 (ptr_a,
/// ptr_b)，离开后删除。若比较中再次遇到同一对，说明遇到环，按共归纳假设
/// 返回 true。路径外（已比较完）的对会被移除，因此 DAG 共享结构每次都会
/// 如实比较，不会误判。
fn equal_go(a: &Value, b: &Value, visited: &mut HashSet<(usize, usize)>) -> bool {
    use Value::*;
    if scm_eqv(a, b) {
        return true;
    }
    match (a, b) {
        (Pair(x), Pair(y)) => {
            // cdr 方向改为迭代（与 Pair::drop 同理：长表的链长可达几十万，
            // 递归会撑爆 Rust 栈）；仅 car 方向保留递归，其深度受限于数据
            // 的嵌套层级。迭代中沿途节点一直留在 visited 里（等价于递归版
            // 的"当前路径"），退出循环时统一移除。
            let mut chain: Vec<(usize, usize)> = Vec::new();
            let mut cur = (Rc::clone(x), Rc::clone(y));
            let r = loop {
                if Rc::ptr_eq(&cur.0, &cur.1) {
                    break true;
                }
                let (px, py) = (Rc::as_ptr(&cur.0) as usize, Rc::as_ptr(&cur.1) as usize);
                if visited.contains(&(px, py)) {
                    break true; // 环：共归纳假设相等
                }
                visited.insert((px, py));
                chain.push((px, py));
                let (xa, xd, ya, yd) = {
                    let (bx, by) = (cur.0.borrow(), cur.1.borrow());
                    (bx.0.clone(), bx.1.clone(), by.0.clone(), by.1.clone())
                };
                if !equal_go(&xa, &ya, visited) {
                    break false;
                }
                match (xd, yd) {
                    (Pair(nx), Pair(ny)) => cur = (nx, ny),
                    (da, db) => break equal_go(&da, &db, visited),
                }
            };
            for p in chain {
                visited.remove(&p);
            }
            r
        }
        (Str(x), Str(y)) => *x.borrow() == *y.borrow(),
        (Bytevector(x), Bytevector(y)) => *x.borrow() == *y.borrow(),
        (Vector(x), Vector(y)) => {
            let (px, py) = (Rc::as_ptr(x) as usize, Rc::as_ptr(y) as usize);
            if visited.contains(&(px, py)) {
                return true; // 环：共归纳假设相等
            }
            if x.borrow().len() != y.borrow().len() {
                return false;
            }
            visited.insert((px, py));
            let r = {
                let (bx, by) = (x.borrow(), y.borrow());
                bx.iter()
                    .zip(by.iter())
                    .all(|(u, v)| equal_go(u, v, visited))
            };
            visited.remove(&(px, py));
            r
        }
        _ => false,
    }
}

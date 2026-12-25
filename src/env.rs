//! Environments: frames mapping symbols to *locations* (Rc<RefCell<Value>>),
//! plus a macro namespace per frame, plus rename-aware resolution for hygiene.
//!
//! # 设计要点
//!
//! 环境存的是 location（值的盒子），不是值本身。这是 letrec + call/cc
//! 正确性的关键：当初始化表达式捕获的续延被重入、而变量又被 `set!`
//! 改过之后，重入者必须通过同一个 location 看到**后写**的值
//! （pitfall 1.1/1.2 就是卡这个；存值的话续延看到的会是旧拷贝）。
//!
//! 每帧有两个命名空间：普通变量（vars）和宏（macros）。同一帧内二者
//! 互斥——后定义者生效：define 清掉同帧同名宏绑定，define_macro 清掉
//! 同帧同名变量绑定。跨帧则是遮蔽关系：局部 `(define foo +)` 可以盖住
//! 外层的同名宏，局部宏也可以盖住外层变量；`resolve` 逐帧先查 vars 再
//! 查 macros，都没命中才回退到内建关键字（见 is_keyword）。
//!
//! 卫生重命名的解析策略：沿环境链找不到 fresh 符号时，查 rename 表，
//! 回到 (原符号, 定义处环境) 重新解析——这样模板引入的 `+`、`if` 等
//! 始终按宏定义处的绑定解释，不会被使用处的局部绑定捕获。

use crate::error::EvalError;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use crate::dialect::Dialect;
use crate::syntax_rules::Transformer;
use crate::value::{get_rename, Sym, Value};

pub struct Env {
    /// 变量命名空间：符号 → location。字段 pub 仅因个别调用方（如 repl）
    /// 需要直接读取；任何**变更**都应走 define/define_loc，以维持"同帧
    /// vars/macros 互斥"的不变量（直接 insert 不会清同名宏绑定）。
    pub vars: RefCell<HashMap<Sym, Rc<RefCell<Value>>>>,
    /// 宏命名空间。变更应走 define_macro（会清掉同帧同名变量绑定）。
    pub macros: RefCell<HashMap<Sym, Rc<Transformer>>>,
    pub parent: Option<Rc<Env>>,
    /// Language dialect of the program this environment belongs to. Copied
    /// from the parent at creation, so every frame agrees; only the root is
    /// ever changed (by `eval_str` seeing a `#!r6rs` directive, or the CLI).
    dialect: Cell<Dialect>,
    /// True for the top-level environment of a `library` body. The R6RS
    /// "cannot redefine an imported binding" rule is relaxed there so that
    /// libraries can shadow standard bindings (the corpora — and Ypsilon they
    /// come from — rely on this, e.g. an alternate `define-values`).
    library: Cell<bool>,
    /// Weak link back to the standard root environment this frame belongs to
    /// (if any). Threading this explicitly avoids the old thread-local
    /// "latest standard_env" singleton that broke multiple environments on
    /// one thread. Isolated library/loader environments install the caller's
    /// standard root explicitly.
    std_root: RefCell<Option<Weak<Env>>>,
    /// Names bound by the standard environment, used by R6RS's
    /// "cannot redefine an imported binding" check. Stored on the standard
    /// root so multiple environments do not overwrite each other.
    standard_names: RefCell<HashSet<Sym>>,
    /// Per-root library registry, disk-loading stack and extra search dirs.
    /// Frames use the state of their `std_root`, so separate standard
    /// environments do not share libraries or search paths.
    pub(crate) library_ctx: RefCell<crate::library::LibraryContext>,
}

impl Env {
    pub fn new(parent: Option<Rc<Env>>) -> Rc<Env> {
        let dialect = parent.as_ref().map(|p| p.dialect.get()).unwrap_or_default();
        let std_root = parent.as_ref().and_then(|p| p.std_root.borrow().clone());
        Rc::new(Env {
            vars: RefCell::new(HashMap::new()),
            macros: RefCell::new(HashMap::new()),
            parent,
            dialect: Cell::new(dialect),
            library: Cell::new(false),
            std_root: RefCell::new(std_root),
            standard_names: RefCell::new(HashSet::new()),
            library_ctx: RefCell::new(crate::library::LibraryContext::default()),
        })
    }

    /// Mark this root environment as a standard environment root.
    pub fn mark_standard_root(self: &Rc<Self>) {
        *self.std_root.borrow_mut() = Some(Rc::downgrade(self));
    }

    /// Associate an isolated root (library/loader environment) with the
    /// standard environment it was built from.
    pub fn set_standard_root(&self, root: &Rc<Env>) {
        *self.std_root.borrow_mut() = Some(Rc::downgrade(root));
    }

    pub fn standard_root(&self) -> Option<Rc<Env>> {
        self.std_root.borrow().as_ref().and_then(Weak::upgrade)
    }

    pub fn set_standard_names(&self, names: impl IntoIterator<Item = Sym>) {
        *self.standard_names.borrow_mut() = names.into_iter().collect();
    }

    pub fn is_standard_name(&self, s: Sym) -> bool {
        if self.standard_names.borrow().contains(&s) {
            return true;
        }
        self.standard_root()
            .is_some_and(|root| root.standard_names.borrow().contains(&s))
    }

    pub fn dialect(&self) -> Dialect {
        self.dialect.get()
    }

    /// Set the dialect of *this* frame. Callers should only do this on a
    /// root environment, before evaluating the program.
    pub fn set_dialect(&self, d: Dialect) {
        self.dialect.set(d);
    }

    /// Mark this (root) environment as a library body's top level.
    pub fn set_library(&self) {
        self.library.set(true);
    }

    pub fn is_library(&self) -> bool {
        self.library.get()
    }

    /// Define (or redefine) in *this* frame. Redefinition updates the same
    /// location so existing closures observe the new value.
    ///
    /// 变量与宏两个命名空间在同帧内互斥：后定义者生效。define 一个变量时
    /// 清掉同帧同名宏绑定（对称地 define_macro 清变量），于是 resolve 的
    /// "先查 vars 再查 macros" 顺序不会观察到过期绑定，顺序本身无需调整。
    pub fn define(&self, s: Sym, v: Value) {
        self.macros.borrow_mut().remove(&s);
        let mut vars = self.vars.borrow_mut();
        if let Some(loc) = vars.get(&s) {
            *loc.borrow_mut() = v;
        } else {
            vars.insert(s, Rc::new(RefCell::new(v)));
        }
    }

    /// Define in *this* frame with a freshly allocated location, returning it.
    ///
    /// 前提：**仅用于全新帧**（调用方保证同帧尚无同名绑定）。与 define
    /// 不同，它不做互斥维护（不清同帧同名宏绑定），且同名 location 已存在
    /// 时是整体替换而非原地更新——已捕获旧 location 的闭包将看不到新值。
    pub fn define_loc(&self, s: Sym, v: Value) -> Rc<RefCell<Value>> {
        let loc = Rc::new(RefCell::new(v));
        self.vars.borrow_mut().insert(s, loc.clone());
        loc
    }

    pub fn define_macro(&self, s: Sym, t: Rc<Transformer>) {
        self.vars.borrow_mut().remove(&s);
        self.macros.borrow_mut().insert(s, t);
    }

    /// Bind `s` as an alias of an existing location (library imports). The
    /// shared location keeps library-internal mutation visible to importers.
    pub fn define_alias(&self, s: Sym, loc: Rc<RefCell<Value>>) {
        self.macros.borrow_mut().remove(&s);
        self.vars.borrow_mut().insert(s, loc);
    }
}

/// Walk parent links to the root environment (`Env::new(None)`).
pub fn root_of(env: &Rc<Env>) -> Rc<Env> {
    let mut cur = env.clone();
    while let Some(parent) = &cur.parent {
        cur = parent.clone();
    }
    cur
}

pub enum Meaning {
    Var(Rc<RefCell<Value>>),
    Macro(Rc<Transformer>),
    Keyword(Sym),
    Unbound,
}

/// 内建特殊形式关键字表。pub 供 REPL 补全等复用；判定入口是 is_keyword。
pub const KEYWORDS: &[&str] = &[
    "quote",
    "lambda",
    "if",
    "define",
    "set!",
    "begin",
    "cond",
    "case",
    "and",
    "or",
    "let",
    "let*",
    "letrec",
    "letrec*",
    "let-values",
    "let*-values",
    "define-values",
    "when",
    "unless",
    "case-lambda",
    "assert",
    "import",
    "library",
    "define-record-type",
    "define-enumeration",
    "define-condition-type",
    "guard",
    "syntax",
    "quasisyntax",
    "unsyntax",
    "unsyntax-splicing",
    "syntax-case",
    "with-syntax",
    "identifier-syntax",
    "file-options",
    "buffer-mode",
    "eol-style",
    "error-handling-mode",
    "do",
    "delay",
    "quasiquote",
    "define-syntax",
    "let-syntax",
    "letrec-syntax",
    // R6RS `(endianness big|little)`; a harmless extension in R5RS mode.
    "endianness",
];

pub fn is_keyword(s: Sym) -> bool {
    KEYWORDS.contains(&crate::value::sym_str(s).as_str())
}

/// Look up a variable location, following renames for hygienic identifiers.
pub fn lookup_var(env: &Rc<Env>, s: Sym) -> Option<Rc<RefCell<Value>>> {
    let (mut env, mut s) = (env.clone(), s);
    // rename 回退改迭代：链长即宏展开嵌套深度，递归会在失控的宏上撑爆
    // Rust 栈。上限 MAX_RENAME_CHAIN，与 aux_name 一致。
    for _ in 0..MAX_RENAME_CHAIN {
        let mut e = env.clone();
        loop {
            if let Some(l) = e.vars.borrow().get(&s) {
                return Some(l.clone());
            }
            match &e.parent {
                Some(p) => e = p.clone(),
                None => break,
            }
        }
        match get_rename(s) {
            Some((orig, denv)) => {
                env = denv;
                s = orig;
            }
            None => return None,
        }
    }
    // 链长触顶（宏展开失控）：此处无错误通道，退化为未命中，由调用方报
    // unbound；需要显式链长报错的语义判定走 aux_name（文案见那里）。
    None
}

pub fn lookup_macro(env: &Rc<Env>, s: Sym) -> Option<Rc<Transformer>> {
    let (mut env, mut s) = (env.clone(), s);
    for _ in 0..MAX_RENAME_CHAIN {
        let mut e = env.clone();
        loop {
            if let Some(t) = e.macros.borrow().get(&s) {
                return Some(t.clone());
            }
            match &e.parent {
                Some(p) => e = p.clone(),
                None => break,
            }
        }
        match get_rename(s) {
            Some((orig, denv)) => {
                env = denv;
                s = orig;
            }
            None => return None,
        }
    }
    // 触顶退化同 lookup_var。
    None
}

/// Resolve an identifier to its meaning: variable, macro, builtin keyword, or
/// unbound. Variable/macro bindings shadow keywords.
pub fn resolve(env: &Rc<Env>, s: Sym) -> Meaning {
    let (mut env, mut s) = (env.clone(), s);
    for _ in 0..MAX_RENAME_CHAIN {
        let mut e = env.clone();
        loop {
            if let Some(l) = e.vars.borrow().get(&s) {
                return Meaning::Var(l.clone());
            }
            if let Some(t) = e.macros.borrow().get(&s) {
                return Meaning::Macro(t.clone());
            }
            match &e.parent {
                Some(p) => e = p.clone(),
                None => break,
            }
        }
        match get_rename(s) {
            Some((orig, denv)) => {
                env = denv;
                s = orig;
            }
            None => break,
        }
    }
    // rename 链触顶时同样落到这里：按最后到达的名字判定（退化说明见
    // lookup_var）。
    if is_keyword(s) {
        Meaning::Keyword(s)
    } else {
        Meaning::Unbound
    }
}

/// free-identifier=? : do two identifiers refer to the same binding?
pub fn free_id_eq(s1: Sym, env1: &Rc<Env>, s2: Sym, env2: &Rc<Env>) -> bool {
    let m1 = resolve(env1, s1);
    let m2 = resolve(env2, s2);
    match (&m1, &m2) {
        (Meaning::Var(a), Meaning::Var(b)) => Rc::ptr_eq(a, b),
        (Meaning::Macro(a), Meaning::Macro(b)) => Rc::ptr_eq(a, b),
        (Meaning::Keyword(a), Meaning::Keyword(b)) => a == b,
        // Unbound identifiers are free-identifier=? when they have the same
        // symbolic name, ignoring hygienic renames.
        (Meaning::Unbound, Meaning::Unbound) => {
            crate::value::root_symbol(s1) == crate::value::root_symbol(s2)
        }
        _ => false,
    }
}

/// rename 链长度上限。链是严格无环的（每环都是新 gensym），长度即宏
/// 展开的嵌套深度；触顶说明宏递归过深，必须显式报错——静默返回中间名
/// 会让 else/=>/unquote 的判定悄悄出错。
pub(crate) const MAX_RENAME_CHAIN: usize = 1000;

/// Resolve an identifier to its "auxiliary syntax" name, following renames.
/// Returns None if the identifier is bound (shadowed) and thus no longer
/// refers to auxiliary syntax (e.g. a locally bound `else`, `=>`, `unquote`).
pub fn aux_name(env: &Rc<Env>, s: Sym) -> Result<Option<String>, EvalError> {
    // bound anywhere in the current chain?
    let mut e = env.clone();
    loop {
        if e.vars.borrow().contains_key(&s) || e.macros.borrow().contains_key(&s) {
            return Ok(None);
        }
        match &e.parent {
            Some(p) => e = p.clone(),
            None => break,
        }
    }
    // follow the rename chain to the original identifier
    let mut cur = s;
    for _ in 0..MAX_RENAME_CHAIN {
        match get_rename(cur) {
            Some((orig, denv)) => {
                if lookup_var(&denv, orig).is_some() || lookup_macro(&denv, orig).is_some() {
                    return Ok(None); // bound at the macro definition site
                }
                cur = orig;
            }
            None => return Ok(Some(crate::value::sym_str(cur))),
        }
    }
    Err(format!(
        "rename chain for `{}` exceeds {} links: macro expansion too deep?",
        crate::value::sym_str(s),
        MAX_RENAME_CHAIN
    )
    .into())
}

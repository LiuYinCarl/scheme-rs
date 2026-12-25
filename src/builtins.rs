//! Builtin procedures.
//!
//! 内建过程以 `Value::Primitive(&'static str)` 绑定进全局环境，应用时按
//! 名字分派。大多数是纯函数（返回 `State::Return`）；需要驱动求值器的
//! （map/for-each/apply/call/cc/dynamic-wind/force/call-with-values 等）
//! 通过往 Machine 上压续延帧、返回 `State::Apply`/`State::Eval` 来完成，
//! 因此它们同样享受尾调用与续延语义（map 因而是 call/cc 安全的）。

use crate::error::{ErrorKind, EvalError};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use num_bigint::BigInt;

use crate::dialect::Dialect;
use crate::env::{lookup_var, Env};
use crate::eval::{ContKind, Machine, State};
use crate::number::{self};
use crate::port::{self, Port};
use crate::printer::{display_to_string, write_to_string};
use crate::reader::{self, CharSource};
use crate::value::{
    cons, intern, list_from_vec, list_to_vec, proper_list, scm_eq, scm_equal, scm_eqv, sym_str,
    Closure, Pair, Value,
};

mod bytevector;

use bytevector::{want_bytevector, want_octet};

thread_local! {
    /// random 的 xorshift64* 状态（扩展功能，见 docs/extensions.md）。
    /// 与 `runtime` 的计时起点一样属于线程级进程状态，不随 Env 隔离。
    static RNG_STATE: Cell<u64> = const { Cell::new(0x9E37_79B9_7F4A_7C15) };
    /// runtime 的计时起点（首次调用时初始化）
    static T0: RefCell<Option<Instant>> = const { RefCell::new(None) };
    /// require 已加载的模块（按全局环境区分）：同一环境里重复 require
    /// 直接跳过、不重复求值模块文件；新环境（Weak 失效）重新加载。
    static LOADED_MODULES: RefCell<Vec<(std::rc::Weak<Env>, String)>> =
        const { RefCell::new(Vec::new()) };
}

/// Standard root environment of the current evaluation Machine. Used by
/// builtins that need the interaction/global environment (`load`, `require`,
/// `read` dialect, `environment`, trace lookup, ...).
fn evaluator_env(m: &Machine) -> Result<Rc<Env>, EvalError> {
    let root = m
        .root_env()
        .ok_or_else(|| "internal error: evaluator has no root environment".to_string())?;
    Ok(root.standard_root().unwrap_or(root))
}

/// xorshift64*：无依赖的小 PRNG，(random-seed n) 可复现。
fn next_rand() -> u64 {
    RNG_STATE.with(|s| {
        let mut x = s.get();
        if x == 0 {
            x = 0x9E37_79B9_7F4A_7C15;
        }
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        s.set(x);
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    })
}

fn runtime_start() -> Instant {
    T0.with(|t| *t.borrow_mut().get_or_insert_with(Instant::now))
}

pub const PRIMITIVES: &[&str] = &[
    // numbers
    "+",
    "-",
    "*",
    "/",
    "=",
    "<",
    ">",
    "<=",
    ">=",
    "quotient",
    "remainder",
    "modulo",
    "gcd",
    "lcm",
    "numerator",
    "denominator",
    "floor",
    "ceiling",
    "truncate",
    "round",
    "rationalize",
    "expt",
    "sqrt",
    "abs",
    "max",
    "min",
    "exact->inexact",
    "inexact->exact",
    "number->string",
    "string->number",
    "zero?",
    "positive?",
    "negative?",
    "odd?",
    "even?",
    "exact?",
    "inexact?",
    "number?",
    "complex?",
    "real?",
    "rational?",
    "integer?",
    "real-valued?",
    "rational-valued?",
    "integer-valued?",
    "finite?",
    "infinite?",
    "nan?",
    "make-rectangular",
    "make-polar",
    "real-part",
    "imag-part",
    "magnitude",
    "angle",
    "exact",
    "inexact",
    "div",
    "mod",
    "div0",
    "mod0",
    "div-and-mod",
    "div0-and-mod0",
    "exact-integer-sqrt",
    "exp",
    "log",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    // equivalence
    "eq?",
    "eqv?",
    "equal?",
    "boolean=?",
    "symbol=?",
    // pairs and lists
    "cons",
    "car",
    "cdr",
    "set-car!",
    "set-cdr!",
    "null?",
    "pair?",
    "list?",
    "list",
    "length",
    "append",
    "reverse",
    "list-tail",
    "list-ref",
    "memq",
    "memv",
    "member",
    "assq",
    "assv",
    "assoc",
    // symbols
    "symbol?",
    "symbol->string",
    "string->symbol",
    // chars
    "char?",
    "char=?",
    "char<?",
    "char>?",
    "char<=?",
    "char>=?",
    "char-ci=?",
    "char-ci<?",
    "char-ci>?",
    "char-ci<=?",
    "char-ci>=?",
    "char-alphabetic?",
    "char-numeric?",
    "char-whitespace?",
    "char-upper-case?",
    "char-lower-case?",
    "char->integer",
    "integer->char",
    "char-upcase",
    "char-downcase",
    "char-titlecase",
    "char-foldcase",
    "char-title-case?",
    "char-general-category",
    // strings
    "string?",
    "make-string",
    "string",
    "string-length",
    "string-ref",
    "string-set!",
    "string=?",
    "string-ci=?",
    "string<?",
    "string>?",
    "string<=?",
    "string>=?",
    "string-ci<?",
    "string-ci>?",
    "string-ci<=?",
    "string-ci>=?",
    "substring",
    "string-append",
    "string->list",
    "list->string",
    "string-copy",
    "string-fill!",
    "string-upcase",
    "string-downcase",
    "string-titlecase",
    "string-foldcase",
    "string-normalize-nfd",
    "string-normalize-nfc",
    "string-normalize-nfkd",
    "string-normalize-nfkc",
    // vectors
    "vector?",
    "make-vector",
    "vector",
    "vector-length",
    "vector-ref",
    "vector-set!",
    "vector->list",
    "list->vector",
    "vector-fill!",
    // bytevectors (R6RS 11.9)
    "native-endianness",
    "bytevector?",
    "make-bytevector",
    "bytevector",
    "bytevector-length",
    "bytevector=?",
    "bytevector-fill!",
    "bytevector-copy!",
    "bytevector-copy",
    "bytevector-u8-ref",
    "bytevector-s8-ref",
    "bytevector-u8-set!",
    "bytevector-s8-set!",
    "bytevector-uint-ref",
    "bytevector-sint-ref",
    "bytevector-uint-set!",
    "bytevector-sint-set!",
    "bytevector->u8-list",
    "u8-list->bytevector",
    "bytevector->uint-list",
    "bytevector->sint-list",
    "uint-list->bytevector",
    "sint-list->bytevector",
    "bytevector-u16-ref",
    "bytevector-s16-ref",
    "bytevector-u16-set!",
    "bytevector-s16-set!",
    "bytevector-u16-native-ref",
    "bytevector-s16-native-ref",
    "bytevector-u16-native-set!",
    "bytevector-s16-native-set!",
    "bytevector-u32-ref",
    "bytevector-s32-ref",
    "bytevector-u32-set!",
    "bytevector-s32-set!",
    "bytevector-u32-native-ref",
    "bytevector-s32-native-ref",
    "bytevector-u32-native-set!",
    "bytevector-s32-native-set!",
    "bytevector-u64-ref",
    "bytevector-s64-ref",
    "bytevector-u64-set!",
    "bytevector-s64-set!",
    "bytevector-u64-native-ref",
    "bytevector-s64-native-ref",
    "bytevector-u64-native-set!",
    "bytevector-s64-native-set!",
    "bytevector-ieee-single-ref",
    "bytevector-ieee-single-set!",
    "bytevector-ieee-single-native-ref",
    "bytevector-ieee-single-native-set!",
    "bytevector-ieee-double-ref",
    "bytevector-ieee-double-set!",
    "bytevector-ieee-double-native-ref",
    "bytevector-ieee-double-native-set!",
    "string->utf8",
    "string->utf16",
    "string->utf32",
    "utf8->string",
    "utf16->string",
    "utf32->string",
    // control
    "procedure?",
    "apply",
    "map",
    "for-each",
    "force",
    "call-with-current-continuation",
    "call/cc",
    "values",
    "call-with-values",
    "dynamic-wind",
    "eval",
    "environment",
    "scheme-report-environment",
    "null-environment",
    "interaction-environment",
    // io
    "input-port?",
    "output-port?",
    "current-input-port",
    "current-output-port",
    "open-input-file",
    "open-output-file",
    "close-input-port",
    "close-output-port",
    "read",
    "get-datum",
    "open-string-input-port",
    "get-char",
    "lookahead-char",
    "get-u8",
    "lookahead-u8",
    "put-char",
    "put-u8",
    "put-string",
    "put-bytevector",
    "get-string-n",
    "get-bytevector-n",
    "port-eof?",
    "flush-output-port",
    "close-port",
    "call-with-port",
    "port?",
    "eof-object",
    "open-bytevector-input-port",
    "open-bytevector-output-port",
    "get-output-bytevector",
    "open-file-input-port",
    "open-file-output-port",
    "open-file-input/output-port",
    "make-custom-binary-input-port",
    "make-custom-textual-input-port",
    "make-custom-binary-output-port",
    "make-custom-textual-output-port",
    "make-custom-binary-input/output-port",
    "make-custom-textual-input/output-port",
    "transcoded-port",
    "port-transcoder",
    "make-transcoder",
    "transcoder?",
    "native-transcoder",
    "transcoder-codec",
    "transcoder-eol-style",
    "transcoder-error-handling-mode",
    "utf-8-codec",
    "utf-16-codec",
    "latin-1-codec",
    "native-eol-style",
    "buffer-mode?",
    "output-port-buffer-mode",
    "string->bytevector",
    "bytevector->string",
    "standard-input-port",
    "standard-output-port",
    "standard-error-port",
    "current-error-port",
    "get-line",
    "get-string-all",
    "get-string-n!",
    "get-bytevector-all",
    "get-bytevector-some",
    "put-datum",
    "call-with-string-output-port",
    "call-with-bytevector-output-port",
    "port-has-port-position?",
    "port-has-set-port-position!?",
    "port-position",
    "set-port-position!",
    "textual-port?",
    "binary-port?",
    "%%bytevector-port-extract",
    "read-char",
    "peek-char",
    "eof-object?",
    "char-ready?",
    "write",
    "display",
    "newline",
    "write-char",
    "load",
    "call-with-input-file",
    "call-with-output-file",
    "with-input-from-file",
    "with-output-to-file",
    "open-input-string",
    "open-output-string",
    "get-output-string",
    "call-with-output-string",
    "open-string-output-port",
    "%%string-port-extract",
    "flush-output",
    "error",
    // misc
    "not",
    "boolean?",
    "unspecified?",
    "make-variable-transformer",
    // extensions（非 R5RS，见 docs/extensions.md）
    "runtime",
    "current-milliseconds",
    "random",
    "random-seed",
    "cd",
    "current-directory",
    "file-exists?",
    "delete-file",
    // (rnrs programs)
    "command-line",
    "exit",
    "pretty-print",
    "trace",
    "untrace",
    "require",
];

/// caar..cddddr：c 与 r 之间 2-4 个 a/d 的全部 28 个组合（静态表，
/// 避免每次 standard_env() 都 Box::leak 一批字符串）。
const CXR_NAMES: &[&str] = &[
    "caar", "cdar", "cadr", "cddr", //
    "caaar", "cdaar", "cadar", "cddar", "caadr", "cdadr", "caddr", "cdddr", //
    "caaaar", "cdaaar", "cadaar", "cddaar", "caadar", "cdadar", "caddar", "cdddar", //
    "caaadr", "cdaadr", "cadadr", "cddadr", "caaddr", "cdaddr", "cadddr", "cddddr",
];

pub fn standard_env() -> Rc<Env> {
    standard_env_with(Dialect::R5rs)
}

/// Build a fresh standard environment for the given language dialect.
///
/// The dialect lives on the root `Env`; `eval_str`, the CLI and the R6RS test
/// harness all go through here so the reader sees the right lexical rules.
pub fn standard_env_with(dialect: Dialect) -> Rc<Env> {
    let env = Env::new(None);
    env.set_dialect(dialect);
    for name in PRIMITIVES {
        env.define(intern(name), Value::Primitive(name));
    }
    // caar..cddddr (all 28 combinations of 2-4 a/d letters)
    for name in CXR_NAMES {
        env.define(intern(name), Value::Primitive(name));
    }
    // R6RS arithmetic libraries (fixnums / flonums / bitwise).
    for name in crate::rnrs_arith::NAMES {
        env.define(intern(name), Value::Primitive(name));
    }
    for name in crate::records::NAMES {
        env.define(intern(name), Value::Primitive(name));
    }
    for name in crate::hashtable::NAMES {
        env.define(intern(name), Value::Primitive(name));
    }
    for name in crate::conditions::NAMES {
        env.define(intern(name), Value::Primitive(name));
    }
    for name in crate::syntax_case::NAMES {
        env.define(intern(name), Value::Primitive(name));
    }
    // Mark the root before evaluating the embedded Scheme prelude so that
    // derived forms/helpers thread their standard environment explicitly.
    env.mark_standard_root();
    crate::records::reset();
    crate::prelude::install(&env);
    crate::library::install_standard_libraries(&env);
    env
}

// ---------------------------------------------------------------------------
// Argument helpers

// 扩展模块库（纯 Scheme，src/libs/*.scm，磁盘加载，不内嵌）：
// 用户 `(require '名字)` 主动加载，不加载就不占用全局环境里的名字，
// 避免与用户自定义函数冲突。修改 lib 下的 .scm 文件直接生效，无需
// 重新编译。见 docs/extensions.md。

/// 标准库搜索目录，按优先级：
/// 1. 可执行文件旁的 lib/（release 包布局：scheme-rs 与 lib/ 同级）
/// 2. 当前目录的 lib/
/// 3. 当前目录的 src/libs/（仓库内 cargo run / cargo test 的开发布局）
fn module_search_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("lib"));
        }
    }
    dirs.push(std::path::PathBuf::from("lib"));
    dirs.push(std::path::PathBuf::from("src/libs"));
    dirs
}

/// 在搜索路径里找 <名字>.scm 并读入；找不到时报错并列出可用模块。
fn load_module(module: &str) -> Result<String, EvalError> {
    let file = format!("{}.scm", module);
    for dir in module_search_dirs() {
        let p = dir.join(&file);
        if p.is_file() {
            return Ok(std::fs::read_to_string(&p)
                .map_err(|e| format!("require: {}: {}", p.display(), e))?);
        }
    }
    let mut available: Vec<String> = Vec::new();
    for dir in module_search_dirs() {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|s| s.to_str()) == Some("scm") {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        available.push(stem.to_string());
                    }
                }
            }
        }
    }
    available.sort();
    available.dedup();
    if available.is_empty() {
        let searched: Vec<String> = module_search_dirs()
            .iter()
            .map(|d| d.display().to_string())
            .collect();
        Err(format!(
            "require: unknown module: {} (未找到标准库目录，搜索过: {})",
            module,
            searched.join(", ")
        )
        .into())
    } else {
        Err(format!(
            "require: unknown module: {} (可用: {})",
            module,
            available.join(" ")
        )
        .into())
    }
}

/// Errors caused by a bad call (wrong arity or argument type) map to the
/// R6RS `&assertion` condition type.
fn assert_err(msg: impl Into<String>) -> EvalError {
    crate::error::tag(ErrorKind::Assertion, msg)
}

/// R6RS transcoders are represented as the `native-transcoder` symbol or a
/// `(transcoder <codec> ...)` list.
fn is_transcoder(v: &Value) -> bool {
    match v {
        Value::Symbol(s) => matches!(
            sym_str(*s).as_str(),
            "native-transcoder" | "utf-8-codec" | "utf-16-codec" | "latin-1-codec"
        ),
        Value::Pair(p) => matches!(&p.borrow().0, Value::Symbol(s) if sym_str(*s) == "transcoder"),
        _ => false,
    }
}

/// Codec symbol name behind a transcoder value (defaults to UTF-8).
fn transcoder_codec(v: &Value) -> String {
    match v {
        Value::Pair(_) => proper_list(v)
            .and_then(|l| l.get(1).cloned())
            .and_then(|c| match c {
                Value::Symbol(s) => Some(sym_str(s)),
                _ => None,
            })
            .unwrap_or_else(|| "utf-8-codec".to_string()),
        Value::Symbol(s) => sym_str(*s),
        _ => "utf-8-codec".to_string(),
    }
}

pub(crate) fn arity(name: &str, args: &[Value], n: usize) -> Result<(), EvalError> {
    if args.len() != n {
        Err(assert_err(format!(
            "{}: expected {} args, got {}",
            name,
            n,
            args.len()
        )))
    } else {
        Ok(())
    }
}

/// 参数个数需在 [lo, hi] 区间内；hi 传 usize::MAX 表示"至少 lo 个"。
/// 措辞与 arity() 一致。
pub(crate) fn arity_range(
    name: &str,
    args: &[Value],
    lo: usize,
    hi: usize,
) -> Result<(), EvalError> {
    if args.len() < lo || args.len() > hi {
        let want = if hi == usize::MAX {
            format!("at least {}", lo)
        } else if lo == hi {
            lo.to_string()
        } else {
            format!("{} to {}", lo, hi)
        };
        Err(assert_err(format!(
            "{}: expected {} args, got {}",
            name,
            want,
            args.len()
        )))
    } else {
        Ok(())
    }
}

fn want_pair(name: &str, v: &Value) -> Result<Rc<RefCell<Pair>>, EvalError> {
    match v {
        Value::Pair(p) => Ok(p.clone()),
        _ => Err(assert_err(format!(
            "{}: not a pair: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_str(name: &str, v: &Value) -> Result<Rc<RefCell<String>>, EvalError> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        _ => Err(assert_err(format!(
            "{}: not a string: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_char(name: &str, v: &Value) -> Result<char, EvalError> {
    match v {
        Value::Char(c) => Ok(*c),
        _ => Err(assert_err(format!(
            "{}: not a char: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_usize(name: &str, v: &Value) -> Result<usize, EvalError> {
    want_usize_as(name, "bad index", v)
}

/// 转 usize；what 是失败措辞（"bad index"/"bad length"/"bad code point" 等），
/// 让调用点报出与语义相符的错误。
fn want_usize_as(name: &str, what: &str, v: &Value) -> Result<usize, EvalError> {
    match v {
        Value::Int(i) => num_traits::ToPrimitive::to_usize(i)
            .ok_or_else(|| assert_err(format!("{}: {}: {}", name, what, i))),
        _ => Err(assert_err(format!(
            "{}: not an integer: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_radix(name: &str, v: &Value) -> Result<u32, EvalError> {
    let n = want_usize(name, v)?;
    if !(2..=36).contains(&n) {
        return Err(assert_err(format!(
            "{}: radix out of range (2-36): {}",
            name, n
        )));
    }
    Ok(n as u32)
}

fn want_vec(name: &str, v: &Value) -> Result<Rc<crate::value::VectorObj>, EvalError> {
    match v {
        Value::Vector(x) => Ok(x.clone()),
        _ => Err(assert_err(format!(
            "{}: not a vector: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_port_in(name: &str, v: &Value) -> Result<Rc<Port>, EvalError> {
    match v {
        Value::Port(p) if p.input => Ok(p.clone()),
        _ => Err(assert_err(format!("{}: not an input port", name))),
    }
}

fn want_port_out(name: &str, v: &Value) -> Result<Rc<Port>, EvalError> {
    match v {
        Value::Port(p) if p.output => Ok(p.clone()),
        _ => Err(assert_err(format!("{}: not an output port", name))),
    }
}

/// What to do when a custom-port procedure returns (R6RS §8.2.7). Fill ops
/// copy the units `read!` returned into the port buffer and re-dispatch.
#[derive(Clone)]
pub enum CustomOp {
    U8 {
        consume: bool,
    },
    Char {
        consume: bool,
    },
    String {
        want: usize,
        all: bool,
    },
    Bytes {
        want: usize,
        all: bool,
    },
    /// `get-string-n!`: splice buffered chars into `target` at
    /// `start + copied` until `remaining` is satisfied or eof.
    StringN {
        target: Value,
        start: usize,
        remaining: usize,
        copied: usize,
    },
    Eof,
    /// A `write!` call: the result is ignored.
    Write,
    GetPos,
    SetPos,
    Close,
    /// `call-with-port` on a custom port: close, then return the body value.
    CloseWithValue(Value),
}

/// Apply a custom port's `write!` with `(obj start count)`; the frame
/// discards the result and yields unspecified.
fn custom_write_step(
    m: &mut Machine,
    p: Rc<Port>,
    obj: Value,
    start: usize,
    count: usize,
) -> Result<State, EvalError> {
    let Some(w) = p.custom_write_proc() else {
        return Err(assert_err("custom port: no write! procedure"));
    };
    m.push(ContKind::CustomPort {
        port: p,
        op: CustomOp::Write,
        temp: None,
    });
    Ok(State::Apply(
        w,
        vec![
            obj,
            Value::Int(num_bigint::BigInt::from(start)),
            Value::Int(num_bigint::BigInt::from(count)),
        ],
    ))
}

fn is_procedure_value(v: &Value) -> bool {
    matches!(
        v,
        Value::Closure(_)
            | Value::Primitive(_)
            | Value::Continuation(_)
            | Value::VariableTransformer(_)
    )
}

/// Answer a custom-port read from the buffer when possible; `None` means
/// another `read!` call is needed. May consume buffered units (and splice
/// into the target string for `StringN`).
fn custom_answer(p: &Rc<Port>, op: &mut CustomOp) -> Option<State> {
    match op {
        CustomOp::U8 { consume } => {
            let b = if *consume {
                p.custom_pop_byte()
            } else {
                p.custom_peek_byte()
            };
            match b {
                Some(b) => Some(State::Return(Value::Int(num_bigint::BigInt::from(b)))),
                None if p.custom_is_eof() => Some(State::Return(Value::Eof)),
                _ => None,
            }
        }
        CustomOp::Char { consume } => {
            let c = if *consume {
                p.custom_pop_char()
            } else {
                p.custom_peek_char()
            };
            match c {
                Some(c) => Some(State::Return(Value::Char(c))),
                None if p.custom_is_eof() => Some(State::Return(Value::Eof)),
                _ => None,
            }
        }
        CustomOp::String { want, all } => {
            let have = p.custom_buffered_chars();
            let done = if *all {
                p.custom_is_eof()
            } else {
                have >= *want || p.custom_is_eof()
            };
            if !done {
                return None;
            }
            let n = if *all { have } else { (*want).min(have) };
            if n == 0 {
                Some(State::Return(Value::Eof))
            } else {
                let taken: String = p.custom_take_chars(n).into_iter().collect();
                Some(State::Return(make_string(taken)))
            }
        }
        CustomOp::Bytes { want, all } => {
            let have = p.custom_buffered_bytes();
            let done = if *all {
                p.custom_is_eof()
            } else {
                have >= *want || p.custom_is_eof()
            };
            if !done {
                return None;
            }
            let n = if *all { have } else { (*want).min(have) };
            if n == 0 {
                Some(State::Return(Value::Eof))
            } else {
                let taken = p.custom_take_bytes(n);
                Some(State::Return(Value::Bytevector(Rc::new(RefCell::new(
                    taken,
                )))))
            }
        }
        CustomOp::StringN {
            target,
            start,
            remaining,
            copied,
        } => {
            let have = p.custom_buffered_chars();
            if have == 0 && !p.custom_is_eof() {
                return None;
            }
            let take = have.min(*remaining);
            let taken = p.custom_take_chars(take);
            if !taken.is_empty() {
                if let Value::Str(s) = target {
                    let mut chars: Vec<char> = s.borrow().chars().collect();
                    let at = (*start + *copied).min(chars.len());
                    for (i, c) in taken.iter().enumerate() {
                        if at + i < chars.len() {
                            chars[at + i] = *c;
                        }
                    }
                    *s.borrow_mut() = chars.into_iter().collect();
                }
                *copied += taken.len();
                *remaining -= taken.len();
            }
            if *remaining == 0 {
                Some(State::Return(Value::Int(num_bigint::BigInt::from(*copied))))
            } else if p.custom_is_eof() {
                if *copied == 0 {
                    Some(State::Return(Value::Eof))
                } else {
                    Some(State::Return(Value::Int(num_bigint::BigInt::from(*copied))))
                }
            } else {
                None
            }
        }
        CustomOp::Eof => {
            if p.custom_buffered_bytes() + p.custom_buffered_chars() > 0 {
                Some(State::Return(boolv(false)))
            } else if p.custom_is_eof() {
                Some(State::Return(boolv(true)))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Drive a custom-port read: answer from the buffer, or apply the port's
/// `read!` procedure (pushing a [`ContKind::CustomPort`] frame).
pub fn custom_read_step(
    m: &mut Machine,
    p: Rc<Port>,
    mut op: CustomOp,
) -> Result<State, EvalError> {
    if let Some(st) = custom_answer(&p, &mut op) {
        return Ok(st);
    }
    // The port kind decides what one `read!` fills: bytes or characters.
    let textual = !p.is_binary();
    let Some(proc) = p.custom_read_proc() else {
        return Err(assert_err("custom port: no read! procedure"));
    };
    let temp = if textual {
        make_string("\u{0}".repeat(64))
    } else {
        Value::Bytevector(Rc::new(RefCell::new(vec![0u8; 64])))
    };
    m.push(ContKind::CustomPort {
        port: p,
        op,
        temp: Some(temp.clone()),
    });
    Ok(State::Apply(
        proc,
        vec![
            temp,
            Value::Int(num_bigint::BigInt::from(0)),
            Value::Int(num_bigint::BigInt::from(64)),
        ],
    ))
}

/// A custom-port procedure returned `v`: fill the buffer (for read ops) and
/// continue the operation.
pub fn custom_resume(
    m: &mut Machine,
    p: Rc<Port>,
    op: CustomOp,
    temp: &Option<Value>,
    v: &Value,
) -> Result<State, EvalError> {
    match op {
        CustomOp::Write => ret(Value::Unspecified),
        CustomOp::GetPos => match v {
            Value::Int(i) if *i >= num_bigint::BigInt::from(0) => ret(v.clone()),
            _ => Err(assert_err("custom port: get-position returned a bad value")),
        },
        CustomOp::SetPos => ret(Value::Unspecified),
        CustomOp::Close => {
            p.close();
            ret(Value::Unspecified)
        }
        CustomOp::CloseWithValue(prev) => {
            p.close();
            ret(prev.clone())
        }
        fill_op => {
            let n = match v {
                Value::Int(i) if *i >= num_bigint::BigInt::from(0) => match i.try_into() {
                    Ok(n) => n,
                    Err(_) => return Err(assert_err("custom port: bad read! count")),
                },
                _ => return Err(assert_err("custom port: bad read! count")),
            };
            let temp_v = temp.clone().unwrap_or(Value::Bool(false));
            p.custom_fill(&temp_v, n);
            custom_read_step(m, p, fill_op)
        }
    }
}

/// Wrap a port-level decoding/encoding failure into the R6RS `&i/o-*`
/// condition tag. `bad_char` carries the unencodable character for
/// `&i/o-encoding` when known.
fn io_kind_error_str(msg: &str, who: &str) -> EvalError {
    let (kind, text) = if msg.starts_with("decoding error") {
        (ErrorKind::IoDecoding, msg.to_string())
    } else if msg.starts_with("encoding error") {
        // Recover the unencodable character from the message so the
        // `&i/o-encoding` condition carries it.
        if let Some(c) = extract_char_from_encoding_error(msg) {
            crate::conditions::set_io_data(vec![Value::Bool(false), Value::Char(c)]);
        }
        (ErrorKind::IoEncoding, format!("{}: {}", who, msg))
    } else {
        (ErrorKind::Io, format!("{}: {}", who, msg))
    };
    crate::error::tag(kind, text)
}

/// `encode_str` errors read "encoding error: character #\\λ cannot be
/// encoded by ..."; pull the character back out of that text.
fn extract_char_from_encoding_error(msg: &str) -> Option<char> {
    let rest = msg.strip_prefix("encoding error: character ")?;
    let written = rest.split(" cannot be encoded").next()?;
    let mut src = crate::reader::StrSource::new(written);
    match crate::reader::read_datum(&mut src) {
        Ok(Value::Char(c)) => Some(c),
        _ => None,
    }
}

fn io_kind_error(p: &Rc<Port>, msg: &str, who: &str, bad_char: Option<Value>) -> EvalError {
    let mut data = vec![Value::Port(p.clone())];
    if let Some(c) = bad_char {
        data.push(c);
    }
    crate::conditions::set_io_data(data);
    io_kind_error_str(msg, who)
}

/// Read the boolean flags of a `(file-options ...)` enum-set record:
/// `[no-create, no-fail, no-truncate]`.
fn file_options_flags(name: &str, v: &Value) -> Result<[bool; 3], EvalError> {
    let mut flags = [false; 3];
    let members = match v {
        Value::Record(r) => r.fields.borrow().get(1).cloned(),
        _ => None,
    };
    let members =
        members.ok_or_else(|| assert_err(format!("{}: not a file-options object", name)))?;
    for m in crate::value::proper_list(&members).unwrap_or_default() {
        if let Value::Symbol(s) = m {
            match sym_str(s).as_str() {
                "no-create" => flags[0] = true,
                "no-fail" => flags[1] = true,
                "no-truncate" => flags[2] = true,
                _ => {}
            }
        }
    }
    Ok(flags)
}

/// Same classification for errors already rendered as text by the Port
/// constructors.
fn io_file_error_from_str(op: &str, path: &str, msg: &str) -> EvalError {
    let kind = if msg.contains("No such file")
        || msg.contains("no such file")
        || msg.contains("os error 2")
    {
        ErrorKind::IoFileDoesNotExist
    } else if msg.contains("Permission denied")
        || msg.contains("os error 13")
        || msg.contains("Access is denied")
    {
        ErrorKind::IoFileProtection
    } else {
        ErrorKind::Io
    };
    crate::conditions::set_io_data(vec![make_string(path.to_string())]);
    crate::error::tag(kind, format!("{}: {}", op, msg))
}

fn ret(v: Value) -> Result<State, EvalError> {
    Ok(State::Return(v))
}

fn boolv(b: bool) -> Value {
    Value::Bool(b)
}

fn make_string(s: String) -> Value {
    Value::Str(Rc::new(RefCell::new(s)))
}

/// char/string 比较谓词共用：suffix 是 "=?"/"<?"/">?"/"<=?"/">=?"。
fn cmp_ord(suffix: &str, ord: std::cmp::Ordering) -> bool {
    use std::cmp::Ordering::*;
    match suffix {
        "=?" => ord == Equal,
        "<?" => ord == Less,
        ">?" => ord == Greater,
        "<=?" => ord != Greater,
        ">=?" => ord != Less,
        _ => unreachable!(),
    }
}

// ---------------------------------------------------------------------------
// Dispatch

mod dispatch;

pub use dispatch::dispatch;

struct PortSource(Rc<Port>);

impl CharSource for PortSource {
    fn peek_char(&mut self) -> Option<char> {
        self.0.peek_char()
    }
    fn next_char(&mut self) -> Option<char> {
        self.0.read_char()
    }
}

/// Generic caar..cddddr (2-4 letters between c and r).
fn cxr_dispatch(name: &str, args: &[Value]) -> Result<State, EvalError> {
    let bytes = name.as_bytes();
    let n = bytes.len();
    if (4..=6).contains(&n)
        && bytes[0] == b'c'
        && bytes[n - 1] == b'r'
        && bytes[1..n - 1].iter().all(|b| *b == b'a' || *b == b'd')
    {
        arity(name, args, 1)?;
        let mut v = args[0].clone();
        for b in bytes[1..n - 1].iter().rev() {
            let p = want_pair(name, &v)?;
            v = if *b == b'a' {
                p.borrow().0.clone()
            } else {
                p.borrow().1.clone()
            };
        }
        ret(v)
    } else {
        Err(format!("unbound variable: {}", name).into())
    }
}

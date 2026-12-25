//! Builtin procedures.
//!
//! 内建过程以 `Value::Primitive(&'static str)` 绑定进全局环境，应用时按
//! 名字分派。大多数是纯函数（返回 `State::Return`）；需要驱动求值器的
//! （map/for-each/apply/call/cc/dynamic-wind/force/call-with-values 等）
//! 通过往 Machine 上压续延帧、返回 `State::Apply`/`State::Eval` 来完成，
//! 因此它们同样享受尾调用与续延语义（map 因而是 call/cc 安全的）。

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive};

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

thread_local! {
    /// random 的 xorshift64* 状态（扩展功能，见 docs/extensions.md）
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
fn evaluator_env(m: &Machine) -> Result<Rc<Env>, String> {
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
fn load_module(module: &str) -> Result<String, String> {
    let file = format!("{}.scm", module);
    for dir in module_search_dirs() {
        let p = dir.join(&file);
        if p.is_file() {
            return std::fs::read_to_string(&p)
                .map_err(|e| format!("require: {}: {}", p.display(), e));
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
        ))
    } else {
        Err(format!(
            "require: unknown module: {} (可用: {})",
            module,
            available.join(" ")
        ))
    }
}

/// Errors caused by a bad call (wrong arity or argument type) map to the
/// R6RS `&assertion` condition type.
fn assert_err(msg: impl Into<String>) -> String {
    crate::error::tag("assertion", msg)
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

pub(crate) fn arity(name: &str, args: &[Value], n: usize) -> Result<(), String> {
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
pub(crate) fn arity_range(name: &str, args: &[Value], lo: usize, hi: usize) -> Result<(), String> {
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

fn want_pair(name: &str, v: &Value) -> Result<Rc<RefCell<Pair>>, String> {
    match v {
        Value::Pair(p) => Ok(p.clone()),
        _ => Err(assert_err(format!(
            "{}: not a pair: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_str(name: &str, v: &Value) -> Result<Rc<RefCell<String>>, String> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        _ => Err(assert_err(format!(
            "{}: not a string: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_char(name: &str, v: &Value) -> Result<char, String> {
    match v {
        Value::Char(c) => Ok(*c),
        _ => Err(assert_err(format!(
            "{}: not a char: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_usize(name: &str, v: &Value) -> Result<usize, String> {
    want_usize_as(name, "bad index", v)
}

/// 转 usize；what 是失败措辞（"bad index"/"bad length"/"bad code point" 等），
/// 让调用点报出与语义相符的错误。
fn want_usize_as(name: &str, what: &str, v: &Value) -> Result<usize, String> {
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

fn want_radix(name: &str, v: &Value) -> Result<u32, String> {
    let n = want_usize(name, v)?;
    if !(2..=36).contains(&n) {
        return Err(assert_err(format!(
            "{}: radix out of range (2-36): {}",
            name, n
        )));
    }
    Ok(n as u32)
}

fn want_vec(name: &str, v: &Value) -> Result<Rc<crate::value::VectorObj>, String> {
    match v {
        Value::Vector(x) => Ok(x.clone()),
        _ => Err(assert_err(format!(
            "{}: not a vector: {}",
            name,
            write_to_string(v)
        ))),
    }
}

fn want_port_in(name: &str, v: &Value) -> Result<Rc<Port>, String> {
    match v {
        Value::Port(p) if p.input => Ok(p.clone()),
        _ => Err(assert_err(format!("{}: not an input port", name))),
    }
}

fn want_port_out(name: &str, v: &Value) -> Result<Rc<Port>, String> {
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
) -> Result<State, String> {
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
pub fn custom_read_step(m: &mut Machine, p: Rc<Port>, mut op: CustomOp) -> Result<State, String> {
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
) -> Result<State, String> {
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
fn io_kind_error_str(msg: &str, who: &str) -> String {
    let (kind, text) = if msg.starts_with("decoding error") {
        ("i/o-decoding", msg.to_string())
    } else if msg.starts_with("encoding error") {
        // Recover the unencodable character from the message so the
        // `&i/o-encoding` condition carries it.
        if let Some(c) = extract_char_from_encoding_error(msg) {
            crate::conditions::set_io_data(vec![Value::Bool(false), Value::Char(c)]);
        }
        ("i/o-encoding", format!("{}: {}", who, msg))
    } else {
        ("i/o", format!("{}: {}", who, msg))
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

fn io_kind_error(p: &Rc<Port>, msg: &str, who: &str, bad_char: Option<Value>) -> String {
    let mut data = vec![Value::Port(p.clone())];
    if let Some(c) = bad_char {
        data.push(c);
    }
    crate::conditions::set_io_data(data);
    io_kind_error_str(msg, who)
}

/// Read the boolean flags of a `(file-options ...)` enum-set record:
/// `[no-create, no-fail, no-truncate]`.
fn file_options_flags(name: &str, v: &Value) -> Result<[bool; 3], String> {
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
fn io_file_error_from_str(op: &str, path: &str, msg: &str) -> String {
    let kind = if msg.contains("No such file")
        || msg.contains("no such file")
        || msg.contains("os error 2")
    {
        "i/o-file-does-not-exist"
    } else if msg.contains("Permission denied")
        || msg.contains("os error 13")
        || msg.contains("Access is denied")
    {
        "i/o-file-protection"
    } else {
        "i/o"
    };
    crate::conditions::set_io_data(vec![make_string(path.to_string())]);
    crate::error::tag(kind, format!("{}: {}", op, msg))
}

fn ret(v: Value) -> Result<State, String> {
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

pub fn dispatch(m: &mut Machine, name: &str, args: Vec<Value>) -> Result<State, String> {
    match name {
        // ---- numbers
        "+" => ret(number::add(&args)?),
        "-" => ret(number::sub(&args)?),
        "*" => ret(number::mul(&args)?),
        "/" => ret(number::div(&args)?),
        "=" | "<" | ">" | "<=" | ">=" => ret(number::compare(name, &args)?),
        "quotient" => {
            arity(name, &args, 2)?;
            ret(number::quotient(&args)?)
        }
        "remainder" => {
            arity(name, &args, 2)?;
            ret(number::remainder(&args)?)
        }
        "modulo" => {
            arity(name, &args, 2)?;
            ret(number::modulo(&args)?)
        }
        "gcd" => ret(number::gcd(&args)?),
        "lcm" => ret(number::lcm(&args)?),
        "numerator" => {
            arity(name, &args, 1)?;
            ret(number::numerator(&args[0])?)
        }
        "denominator" => {
            arity(name, &args, 1)?;
            ret(number::denominator(&args[0])?)
        }
        "floor" => {
            arity(name, &args, 1)?;
            ret(number::floor_op(&args[0])?)
        }
        "ceiling" => {
            arity(name, &args, 1)?;
            ret(number::ceiling_op(&args[0])?)
        }
        "truncate" => {
            arity(name, &args, 1)?;
            ret(number::truncate_op(&args[0])?)
        }
        "round" => {
            arity(name, &args, 1)?;
            ret(number::round_op(&args[0])?)
        }
        "rationalize" => {
            arity(name, &args, 2)?;
            ret(number::rationalize(&args[0], &args[1])?)
        }
        "expt" => {
            arity(name, &args, 2)?;
            ret(number::expt(&args)?)
        }
        "sqrt" => {
            arity(name, &args, 1)?;
            ret(number::sqrt_op(&args[0])?)
        }
        "abs" => {
            arity(name, &args, 1)?;
            ret(number::abs_op(&args[0])?)
        }
        "max" => ret(number::max_min(true, &args)?),
        "min" => ret(number::max_min(false, &args)?),
        "exp" => {
            arity(name, &args, 1)?;
            ret(number::exp_op(&args[0])?)
        }
        "log" => {
            arity(name, &args, 1)?;
            ret(number::log_op(&args[0])?)
        }
        "sin" | "cos" | "tan" | "asin" | "acos" => {
            arity(name, &args, 1)?;
            let x = number::to_f64(&args[0])?;
            let f = match name {
                "sin" => x.sin(),
                "cos" => x.cos(),
                "tan" => x.tan(),
                "asin" => x.asin(),
                _ => x.acos(),
            };
            ret(Value::Real(f))
        }
        "make-rectangular" => {
            arity(name, &args, 2)?;
            ret(number::make_rectangular(&args[0], &args[1])?)
        }
        "make-polar" => {
            arity(name, &args, 2)?;
            ret(number::make_polar(&args[0], &args[1])?)
        }
        "real-part" => {
            arity(name, &args, 1)?;
            ret(number::real_part(&args[0])?)
        }
        "imag-part" => {
            arity(name, &args, 1)?;
            ret(number::imag_part(&args[0])?)
        }
        "magnitude" => {
            arity(name, &args, 1)?;
            ret(number::magnitude(&args[0])?)
        }
        "angle" => {
            arity(name, &args, 1)?;
            ret(number::angle(&args[0])?)
        }
        "div" => {
            arity(name, &args, 2)?;
            ret(number::div_op(&args)?)
        }
        "mod" => {
            arity(name, &args, 2)?;
            ret(number::mod_op(&args)?)
        }
        "div0" => {
            arity(name, &args, 2)?;
            ret(number::div0_mod0(&args, "div0")?.0)
        }
        "mod0" => {
            arity(name, &args, 2)?;
            ret(number::div0_mod0(&args, "mod0")?.1)
        }
        "div-and-mod" => {
            arity(name, &args, 2)?;
            let (d, m) = (number::div_op(&args)?, number::mod_op(&args)?);
            ret(Value::Values(Rc::new(vec![d, m])))
        }
        "div0-and-mod0" => {
            arity(name, &args, 2)?;
            let (d, m) = number::div0_mod0(&args, "div0-and-mod0")?;
            ret(Value::Values(Rc::new(vec![d, m])))
        }
        "exact-integer-sqrt" => {
            arity(name, &args, 1)?;
            let (s, r) = number::exact_integer_sqrt(&args[0])?;
            ret(Value::Values(Rc::new(vec![s, r])))
        }
        "exact" => {
            arity(name, &args, 1)?;
            ret(number::inexact_to_exact(&args[0])?)
        }
        "inexact" => {
            arity(name, &args, 1)?;
            ret(number::exact_to_inexact(&args[0])?)
        }
        "atan" => {
            arity_range(name, &args, 1, 2)?;
            if args.len() == 2 {
                let y = number::to_f64(&args[0])?;
                let x = number::to_f64(&args[1])?;
                ret(Value::Real(y.atan2(x)))
            } else {
                let x = number::to_f64(&args[0])?;
                ret(Value::Real(x.atan()))
            }
        }
        "exact->inexact" => {
            arity(name, &args, 1)?;
            ret(number::exact_to_inexact(&args[0])?)
        }
        "inexact->exact" => {
            arity(name, &args, 1)?;
            ret(number::inexact_to_exact(&args[0])?)
        }
        "number->string" => {
            arity_range(name, &args, 1, 2)?;
            let radix = if args.len() == 2 {
                want_radix(name, &args[1])?
            } else {
                10
            };
            ret(make_string(number::number_to_string(&args[0], radix)?))
        }
        "string->number" => {
            arity_range(name, &args, 1, 2)?;
            let s = want_str(name, &args[0])?;
            let radix = if args.len() == 2 {
                want_radix(name, &args[1])?
            } else {
                10
            };
            let v = number::parse_number_radix(&s.borrow(), radix);
            ret(match v {
                Some(v) => v,
                None => Value::Bool(false),
            })
        }
        "zero?" | "positive?" | "negative?" | "odd?" | "even?" | "exact?" | "inexact?"
        | "number?" | "complex?" | "real?" | "rational?" | "integer?" | "real-valued?"
        | "rational-valued?" | "integer-valued?" | "finite?" | "infinite?" | "nan?" => {
            arity(name, &args, 1)?;
            let v = &args[0];
            let b = match name {
                "number?" | "complex?" => number::is_number(v),
                "real?" => number::is_real(v),
                "rational?" => number::is_rational(v),
                "integer?" => number::is_integer(v),
                "real-valued?" => number::is_real_valued(v),
                "rational-valued?" => number::is_rational_valued(v),
                "integer-valued?" => number::is_integer_valued(v),
                "finite?" => number::finite_p(v),
                "infinite?" => number::infinite_p(v),
                "nan?" => number::nan_p(v),
                "exact?" => number::is_exact(v),
                "inexact?" => number::is_inexact(v),
                "zero?" => {
                    number::want_num(name, v)?;
                    number::compare("=", &[v.clone(), Value::Int(num_bigint::BigInt::from(0))])?
                        .is_truthy()
                }
                "positive?" => {
                    number::want_num(name, v)?;
                    number::compare(">", &[v.clone(), Value::Int(num_bigint::BigInt::from(0))])?
                        .is_truthy()
                }
                "negative?" => {
                    number::want_num(name, v)?;
                    number::compare("<", &[v.clone(), Value::Int(num_bigint::BigInt::from(0))])?
                        .is_truthy()
                }
                "odd?" => {
                    let (i, _) = number::want_integer(name, v)?;
                    i % 2 != num_bigint::BigInt::from(0)
                }
                "even?" => {
                    let (i, _) = number::want_integer(name, v)?;
                    i % 2 == num_bigint::BigInt::from(0)
                }
                _ => unreachable!(),
            };
            ret(boolv(b))
        }

        // ---- equivalence
        "eq?" => {
            arity(name, &args, 2)?;
            ret(boolv(scm_eq(&args[0], &args[1])))
        }
        "eqv?" => {
            arity(name, &args, 2)?;
            ret(boolv(scm_eqv(&args[0], &args[1])))
        }
        "equal?" => {
            arity(name, &args, 2)?;
            ret(boolv(scm_equal(&args[0], &args[1])))
        }
        "boolean=?" => {
            if args.len() < 2 {
                return Err("boolean=?: needs at least two arguments".into());
            }
            let first = match &args[0] {
                Value::Bool(b) => *b,
                other => {
                    return Err(assert_err(format!(
                        "boolean=?: not a boolean: {}",
                        write_to_string(other)
                    )))
                }
            };
            for a in &args[1..] {
                match a {
                    Value::Bool(b) => {
                        if *b != first {
                            return ret(Value::Bool(false));
                        }
                    }
                    other => {
                        return Err(assert_err(format!(
                            "boolean=?: not a boolean: {}",
                            write_to_string(other)
                        )))
                    }
                }
            }
            ret(Value::Bool(true))
        }
        "symbol=?" => {
            if args.len() < 2 {
                return Err("symbol=?: needs at least two arguments".into());
            }
            let first = match &args[0] {
                Value::Symbol(s) => *s,
                other => {
                    return Err(assert_err(format!(
                        "symbol=?: not a symbol: {}",
                        write_to_string(other)
                    )))
                }
            };
            for a in &args[1..] {
                match a {
                    Value::Symbol(s) => {
                        if *s != first {
                            return ret(Value::Bool(false));
                        }
                    }
                    other => {
                        return Err(assert_err(format!(
                            "symbol=?: not a symbol: {}",
                            write_to_string(other)
                        )))
                    }
                }
            }
            ret(Value::Bool(true))
        }

        // ---- pairs / lists
        "cons" => {
            arity(name, &args, 2)?;
            ret(cons(args[0].clone(), args[1].clone()))
        }
        "car" => {
            arity(name, &args, 1)?;
            let p = want_pair(name, &args[0])?;
            let v = p.borrow().0.clone();
            ret(v)
        }
        "cdr" => {
            arity(name, &args, 1)?;
            let p = want_pair(name, &args[0])?;
            let v = p.borrow().1.clone();
            ret(v)
        }
        "set-car!" => {
            arity(name, &args, 2)?;
            let p = want_pair(name, &args[0])?;
            p.borrow_mut().0 = args[1].clone();
            ret(Value::Unspecified)
        }
        "set-cdr!" => {
            arity(name, &args, 2)?;
            let p = want_pair(name, &args[0])?;
            p.borrow_mut().1 = args[1].clone();
            ret(Value::Unspecified)
        }
        "null?" => {
            arity(name, &args, 1)?;
            ret(boolv(args[0].is_nil()))
        }
        "pair?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Pair(_))))
        }
        "list?" => {
            arity(name, &args, 1)?;
            ret(boolv(proper_list(&args[0]).is_some()))
        }
        "list" => ret(list_from_vec(args)),
        "length" => {
            arity(name, &args, 1)?;
            match proper_list(&args[0]) {
                Some(v) => ret(Value::Int(num_bigint::BigInt::from(v.len()))),
                None => Err("length: improper or circular list".into()),
            }
        }
        "append" => {
            if args.is_empty() {
                return ret(Value::Nil);
            }
            let mut result = args.last().unwrap().clone();
            for l in args[..args.len() - 1].iter().rev() {
                match list_to_vec(l) {
                    Some((items, tail)) => {
                        if !tail.is_nil() {
                            return Err("append: not a list".into());
                        }
                        for x in items.into_iter().rev() {
                            result = cons(x, result);
                        }
                    }
                    None => return Err("append: circular list".into()),
                }
            }
            ret(result)
        }
        "reverse" => {
            arity(name, &args, 1)?;
            match proper_list(&args[0]) {
                Some(v) => {
                    let mut out = Value::Nil;
                    for x in v {
                        out = cons(x, out);
                    }
                    ret(out)
                }
                None => Err("reverse: improper or circular list".into()),
            }
        }
        "list-tail" => {
            arity(name, &args, 2)?;
            let k = want_usize(name, &args[1])?;
            let mut cur = args[0].clone();
            for _ in 0..k {
                match cur {
                    Value::Pair(p) => cur = p.borrow().1.clone(),
                    _ => return Err("list-tail: index out of range".into()),
                }
            }
            ret(cur)
        }
        "list-ref" => {
            arity(name, &args, 2)?;
            let k = want_usize(name, &args[1])?;
            let mut cur = args[0].clone();
            for _ in 0..k {
                match cur {
                    Value::Pair(p) => cur = p.borrow().1.clone(),
                    _ => return Err("list-ref: index out of range".into()),
                }
            }
            match cur {
                Value::Pair(p) => ret(p.borrow().0.clone()),
                _ => Err("list-ref: index out of range".into()),
            }
        }
        "memq" | "memv" | "member" => {
            arity(name, &args, 2)?;
            let mut cur = args[1].clone();
            let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
            loop {
                match cur {
                    Value::Pair(p) => {
                        if !seen.insert(Rc::as_ptr(&p) as usize) {
                            return Err(format!("{}: circular list", name));
                        }
                        let (a, d) = {
                            let b = p.borrow();
                            (b.0.clone(), b.1.clone())
                        };
                        let hit = match name {
                            "memq" => scm_eq(&args[0], &a),
                            "memv" => scm_eqv(&args[0], &a),
                            _ => scm_equal(&args[0], &a),
                        };
                        if hit {
                            return ret(Value::Pair(p.clone()));
                        }
                        cur = d;
                    }
                    Value::Nil => return ret(Value::Bool(false)),
                    _ => return Err(assert_err(format!("{}: improper list", name))),
                }
            }
        }
        "assq" | "assv" | "assoc" => {
            arity(name, &args, 2)?;
            let mut cur = args[1].clone();
            let mut seen: std::collections::HashSet<usize> = std::collections::HashSet::new();
            loop {
                match cur {
                    Value::Pair(p) => {
                        if !seen.insert(Rc::as_ptr(&p) as usize) {
                            return Err(format!("{}: circular list", name));
                        }
                        let (a, d) = {
                            let b = p.borrow();
                            (b.0.clone(), b.1.clone())
                        };
                        if let Value::Pair(entry) = &a {
                            let key = entry.borrow().0.clone();
                            let hit = match name {
                                "assq" => scm_eq(&args[0], &key),
                                "assv" => scm_eqv(&args[0], &key),
                                _ => scm_equal(&args[0], &key),
                            };
                            if hit {
                                return ret(a);
                            }
                        }
                        cur = d;
                    }
                    Value::Nil => return ret(Value::Bool(false)),
                    _ => return Err(assert_err(format!("{}: improper list", name))),
                }
            }
        }

        // ---- symbols
        "symbol?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Symbol(_))))
        }
        "symbol->string" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Symbol(s) => ret(make_string(sym_str(*s))),
                _ => Err("symbol->string: not a symbol".into()),
            }
        }
        "string->symbol" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            ret(Value::Symbol(intern(&t)))
        }

        // ---- chars
        "char?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Char(_))))
        }
        "char=?" | "char<?" | "char>?" | "char<=?" | "char>=?" | "char-ci=?" | "char-ci<?"
        | "char-ci>?" | "char-ci<=?" | "char-ci>=?" => {
            if args.len() < 2 {
                return ret(Value::Bool(true));
            }
            let ci = name.starts_with("char-ci");
            let suffix = name
                .trim_start_matches("char-ci")
                .trim_start_matches("char");
            let mut result = true;
            for w in args.windows(2) {
                let a = want_char(name, &w[0])?;
                let b = want_char(name, &w[1])?;
                let ord = if ci {
                    crate::unicode::char_foldcase(a).cmp(&crate::unicode::char_foldcase(b))
                } else {
                    a.cmp(&b)
                };
                result = result && cmp_ord(suffix, ord);
            }
            ret(boolv(result))
        }
        "char-alphabetic?" | "char-numeric?" | "char-whitespace?" | "char-upper-case?"
        | "char-lower-case?" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            let b = match name {
                "char-alphabetic?" => c.is_alphabetic(),
                "char-numeric?" => c.is_numeric(),
                "char-whitespace?" => c.is_whitespace(),
                // R6RS: Lu / Ll general categories, not the derived
                // Uppercase/Lowercase properties (U+00AA is Lo).
                "char-upper-case?" => crate::unicode::general_category(c) == "Lu",
                _ => crate::unicode::general_category(c) == "Ll",
            };
            ret(boolv(b))
        }
        "char->integer" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Int(num_bigint::BigInt::from(c as u32)))
        }
        "integer->char" => {
            arity(name, &args, 1)?;
            let n = want_usize_as(name, "bad code point", &args[0])?;
            match u32::try_from(n).ok().and_then(char::from_u32) {
                Some(c) => ret(Value::Char(c)),
                None => Err(assert_err("integer->char: bad code point")),
            }
        }
        "char-upcase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_upcase(c)))
        }
        "char-downcase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_downcase(c)))
        }
        "char-titlecase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_titlecase(c)))
        }
        "char-foldcase" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Char(crate::unicode::char_foldcase(c)))
        }
        "char-title-case?" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(boolv(crate::unicode::is_title_case(c)))
        }
        "char-general-category" => {
            arity(name, &args, 1)?;
            let c = want_char(name, &args[0])?;
            ret(Value::Symbol(intern(crate::unicode::general_category(c))))
        }

        // ---- strings
        "string?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Str(_))))
        }
        "make-string" => {
            arity_range(name, &args, 1, 2)?;
            let k = want_usize_as(name, "bad length", &args[0])?;
            let fill = if args.len() == 2 {
                want_char(name, &args[1])?
            } else {
                ' '
            };
            ret(make_string(std::iter::repeat_n(fill, k).collect()))
        }
        "string" => {
            let mut s = String::new();
            for a in &args {
                s.push(want_char(name, a)?);
            }
            ret(make_string(s))
        }
        "string-length" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let n = s.borrow().chars().count();
            ret(Value::Int(num_bigint::BigInt::from(n)))
        }
        "string-ref" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let c = s.borrow().chars().nth(k);
            match c {
                Some(c) => ret(Value::Char(c)),
                None => Err("string-ref: index out of range".into()),
            }
        }
        "string-set!" => {
            arity(name, &args, 3)?;
            let s = want_str(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let c = want_char(name, &args[2])?;
            let mut chars: Vec<char> = s.borrow().chars().collect();
            if k >= chars.len() {
                return Err("string-set!: index out of range".into());
            }
            chars[k] = c;
            *s.borrow_mut() = chars.into_iter().collect();
            ret(Value::Unspecified)
        }
        "string=?" | "string-ci=?" | "string<?" | "string>?" | "string<=?" | "string>=?"
        | "string-ci<?" | "string-ci>?" | "string-ci<=?" | "string-ci>=?" => {
            if args.len() < 2 {
                return ret(Value::Bool(true));
            }
            let ci = name.starts_with("string-ci");
            let suffix = name
                .trim_start_matches("string-ci")
                .trim_start_matches("string");
            let mut result = true;
            for w in args.windows(2) {
                let sa = want_str(name, &w[0])?;
                let sb = want_str(name, &w[1])?;
                let ord = if ci {
                    crate::unicode::string_foldcase(&sa.borrow())
                        .cmp(&crate::unicode::string_foldcase(&sb.borrow()))
                } else {
                    sa.borrow().as_str().cmp(sb.borrow().as_str())
                };
                result = result && cmp_ord(suffix, ord);
            }
            ret(boolv(result))
        }
        "string-upcase"
        | "string-downcase"
        | "string-titlecase"
        | "string-foldcase"
        | "string-normalize-nfd"
        | "string-normalize-nfc"
        | "string-normalize-nfkd"
        | "string-normalize-nfkc" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            let out = match name {
                "string-upcase" => crate::unicode::string_upcase(&t),
                "string-downcase" => crate::unicode::string_downcase(&t),
                "string-titlecase" => crate::unicode::string_titlecase(&t),
                "string-foldcase" => crate::unicode::string_foldcase(&t),
                "string-normalize-nfd" => crate::unicode::normalize("nfd", &t),
                "string-normalize-nfc" => crate::unicode::normalize("nfc", &t),
                "string-normalize-nfkd" => crate::unicode::normalize("nfkd", &t),
                _ => crate::unicode::normalize("nfkc", &t),
            };
            ret(make_string(out))
        }
        "substring" => {
            arity(name, &args, 3)?;
            let s = want_str(name, &args[0])?;
            let start = want_usize(name, &args[1])?;
            let end = want_usize(name, &args[2])?;
            let chars: Vec<char> = s.borrow().chars().collect();
            if end > chars.len() || start > end {
                return Err("substring: bad range".into());
            }
            ret(make_string(chars[start..end].iter().collect()))
        }
        "string-append" => {
            let mut out = String::new();
            for a in &args {
                out.push_str(&want_str(name, a)?.borrow());
            }
            ret(make_string(out))
        }
        "string->list" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let chars: Vec<Value> = s.borrow().chars().map(Value::Char).collect();
            ret(list_from_vec(chars))
        }
        "list->string" => {
            arity(name, &args, 1)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| "list->string: not a list".to_string())?;
            let mut s = String::new();
            for it in items {
                s.push(want_char(name, &it)?);
            }
            ret(make_string(s))
        }
        "string-copy" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let c = s.borrow().clone();
            ret(make_string(c))
        }
        "string-fill!" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let c = want_char(name, &args[1])?;
            let n = s.borrow().chars().count();
            *s.borrow_mut() = std::iter::repeat_n(c, n).collect();
            ret(Value::Unspecified)
        }

        // ---- vectors
        "vector?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Vector(_))))
        }
        "make-vector" => {
            arity_range(name, &args, 1, 2)?;
            let k = want_usize_as(name, "length", &args[0])?;
            let fill = if args.len() == 2 {
                args[1].clone()
            } else {
                Value::Int(num_bigint::BigInt::from(0))
            };
            ret(Value::Vector(Rc::new(crate::value::VectorObj::new(
                vec![fill; k],
            ))))
        }
        "vector" => ret(Value::Vector(Rc::new(crate::value::VectorObj::new(args)))),
        "vector-length" => {
            arity(name, &args, 1)?;
            let v = want_vec(name, &args[0])?;
            let n = v.borrow().len();
            ret(Value::Int(num_bigint::BigInt::from(n)))
        }
        "vector-ref" => {
            arity(name, &args, 2)?;
            let v = want_vec(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let x = v.borrow().get(k).cloned();
            match x {
                Some(x) => ret(x),
                None => Err("vector-ref: index out of range".into()),
            }
        }
        "vector-set!" => {
            arity(name, &args, 3)?;
            let v = want_vec(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            if !v.is_mutable() {
                return Err(assert_err(
                    "vector-set!: immutable vector (literal)".to_string(),
                ));
            }
            let mut b = v.borrow_mut();
            if k >= b.len() {
                return Err("vector-set!: index out of range".into());
            }
            b[k] = args[2].clone();
            ret(Value::Unspecified)
        }
        "vector->list" => {
            arity(name, &args, 1)?;
            let v = want_vec(name, &args[0])?;
            let items = v.borrow().clone();
            ret(list_from_vec(items))
        }
        "list->vector" => {
            arity(name, &args, 1)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| "list->vector: not a list".to_string())?;
            ret(Value::Vector(Rc::new(crate::value::VectorObj::new(items))))
        }
        "vector-fill!" => {
            arity(name, &args, 2)?;
            let v = want_vec(name, &args[0])?;
            if !v.is_mutable() {
                return Err(assert_err(
                    "vector-fill!: immutable vector (literal)".to_string(),
                ));
            }
            for x in v.borrow_mut().iter_mut() {
                *x = args[1].clone();
            }
            ret(Value::Unspecified)
        }

        // ---- control
        "procedure?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(
                args[0],
                Value::Primitive(_) | Value::Closure(_) | Value::Continuation(_)
            )))
        }
        "apply" => {
            arity_range(name, &args, 2, usize::MAX)?;
            let proc = args[0].clone();
            let mut call_args: Vec<Value> = args[1..args.len() - 1].to_vec();
            match list_to_vec(args.last().unwrap()) {
                Some((items, tail)) => {
                    if !tail.is_nil() {
                        return Err("apply: last argument not a list".into());
                    }
                    call_args.extend(items);
                }
                None => return Err("apply: circular list".into()),
            }
            Ok(State::Apply(proc, call_args))
        }
        "map" | "for-each" => {
            arity_range(name, &args, 2, usize::MAX)?;
            let f = args[0].clone();
            let lists: Vec<Value> = args[1..].to_vec();
            crate::eval::kick_map(m, f, lists, name == "map")
        }
        "force" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Promise(p) => {
                    if p.borrow().forced {
                        ret(p.borrow().value.clone())
                    } else {
                        // R5RS 允许 forcing 中重入（参考实现的 count 示例），
                        // 但深度超限即无进展自引用，报错终止。重入深度数当前
                        // 续延链上本 promise 的 Force 帧，而不是存在 Promise 里
                        // 的持久计数：求值报错或 call/cc 逃逸时帧随机器一起被
                        // 丢弃，计数不会泄漏成误报。
                        let mut depth = 0u32;
                        let mut cur = &m.cont;
                        while let Some(frame) = cur {
                            if let ContKind::Force { promise } = &frame.kind {
                                if Rc::ptr_eq(promise, p) {
                                    depth += 1;
                                    if depth >= crate::value::MAX_FORCE_DEPTH {
                                        return Err(
                                            "force: re-entrant promise (forcing in progress)"
                                                .into(),
                                        );
                                    }
                                }
                            }
                            cur = &frame.parent;
                        }
                        let (expr, env) = {
                            let b = p.borrow();
                            (b.expr.clone(), b.env.clone())
                        };
                        m.push(ContKind::Force { promise: p.clone() });
                        Ok(State::Eval(expr, env))
                    }
                }
                other => ret(other.clone()),
            }
        }
        "call-with-current-continuation" | "call/cc" => {
            arity(name, &args, 1)?;
            let k = Value::Continuation(Rc::new(crate::eval::ContObj {
                cont: m.cont.clone(),
                winds: m.winds.clone(),
            }));
            Ok(State::Apply(args[0].clone(), vec![k]))
        }
        "values" => {
            if args.len() == 1 {
                ret(args.into_iter().next().unwrap())
            } else {
                ret(Value::Values(Rc::new(args)))
            }
        }
        "call-with-values" => {
            arity(name, &args, 2)?;
            let consumer = args[1].clone();
            m.push(ContKind::CallWithValues { consumer });
            Ok(State::Apply(args[0].clone(), vec![]))
        }
        "dynamic-wind" => {
            arity(name, &args, 3)?;
            let before = crate::eval::WindHook::Thunk(args[0].clone());
            m.push(ContKind::DynWindBefore {
                before: before.clone(),
                thunk: args[1].clone(),
                after: crate::eval::WindHook::Thunk(args[2].clone()),
            });
            Ok(crate::eval::apply_hook(&before))
        }
        "eval" => {
            arity(name, &args, 2)?;
            let env = match &args[1] {
                Value::Env(e) => e.clone(),
                _ => return Err("eval: not an environment specifier".into()),
            };
            // 在当前续延下求值（尾位置，不压帧）：被 eval 的表达式里 call/cc
            // 捕获的续延包含调用点的续延栈与 dynamic-wind 节点，不再被
            // 嵌套 run 截断。
            // R6RS `eval` accepts a syntax object; evaluate its datum keeping
            // hygienic renames.
            let expr = match &args[0] {
                Value::Syntax(_) => crate::syntax_case::strip_syntax(&args[0]),
                other => other.clone(),
            };
            Ok(State::Eval(expr, env))
        }
        "scheme-report-environment" | "null-environment" => {
            // R5RS 要求带版本号参数；返回完整交互环境是文档已承认的偏差
            arity(name, &args, 1)?;
            ret(Value::Env(evaluator_env(m)?))
        }
        "environment" => {
            // (rnrs eval) `environment`: the arguments are import specifiers.
            // Like the library system in general, all standard libraries
            // re-export the whole standard environment, so the returned
            // environment is the global one.
            if args
                .iter()
                .any(|a| !matches!(a, Value::Pair(_) | Value::Nil))
            {
                return Err(assert_err(
                    "environment: expected a list of import specifiers".to_string(),
                ));
            }
            ret(Value::Env(evaluator_env(m)?))
        }
        "interaction-environment" => {
            arity(name, &args, 0)?;
            ret(Value::Env(evaluator_env(m)?))
        }

        // ---- io
        "input-port?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(&args[0], Value::Port(p) if p.input)))
        }
        "output-port?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(&args[0], Value::Port(p) if p.output)))
        }
        "current-input-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(port::current_input()))
        }
        "current-output-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(port::current_output()))
        }
        "open-input-file" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            ret(Value::Port(Port::open_input_file(&path)?))
        }
        "open-output-file" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            ret(Value::Port(Port::open_output_file(&path)?))
        }
        "close-input-port" => {
            arity(name, &args, 1)?;
            want_port_in(name, &args[0])?.close();
            ret(Value::Unspecified)
        }
        "close-output-port" => {
            arity(name, &args, 1)?;
            want_port_out(name, &args[0])?.close();
            ret(Value::Unspecified)
        }
        "read" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("read: port is closed".into());
            }
            let mut src = PortSource(p);
            let opts = reader::ReadOptions::for_dialect(evaluator_env(m)?.dialect());
            match reader::read_datum_with(&mut src, opts) {
                Ok(v) => ret(v),
                Err(reader::ReadError::Eof) => ret(Value::Eof),
                Err(reader::ReadError::Msg(m)) => {
                    Err(crate::error::tag("lexical", format!("read: {}", m)))
                }
            }
        }
        // R6RS (rnrs io ports): like `read`, but raises a &lexical condition.
        "get-datum" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("get-datum: port is closed".into());
            }
            let mut src = PortSource(p);
            let opts = reader::ReadOptions::for_dialect(evaluator_env(m)?.dialect());
            match reader::read_datum_with(&mut src, opts) {
                Ok(v) => ret(v),
                Err(reader::ReadError::Eof) => ret(Value::Eof),
                Err(reader::ReadError::Msg(m)) => {
                    Err(crate::error::tag("lexical", format!("get-datum: {}", m)))
                }
            }
        }
        "read-char" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("read-char: port is closed".into());
            }
            match p.read_char() {
                Some(c) => ret(Value::Char(c)),
                None => ret(Value::Eof),
            }
        }
        "peek-char" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("peek-char: port is closed".into());
            }
            match p.peek_char() {
                Some(c) => ret(Value::Char(c)),
                None => ret(Value::Eof),
            }
        }
        "eof-object" => {
            arity(name, &args, 0)?;
            ret(Value::Eof)
        }
        "eof-object?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Eof)))
        }
        "port?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(&args[0], Value::Port(_))))
        }
        "char-ready?" => {
            arity_range(name, &args, 0, 1)?;
            let _p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            ret(Value::Bool(true))
        }
        "write" | "display" => {
            arity_range(name, &args, 1, 2)?;
            let p = if args.len() >= 2 {
                want_port_out(name, &args[1])?
            } else {
                port::current_output()
            };
            let s = if name == "write" {
                write_to_string(&args[0])
            } else {
                display_to_string(&args[0])
            };
            if p.is_custom() {
                let n = s.chars().count();
                return custom_write_step(m, p, make_string(s), 0, n);
            }
            p.write_str(&s)?;
            ret(Value::Unspecified)
        }
        "newline" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_output()
            } else {
                want_port_out(name, &args[0])?
            };
            if p.is_custom() {
                return custom_write_step(m, p, make_string("\n".to_string()), 0, 1);
            }
            p.write_str("\n")?;
            ret(Value::Unspecified)
        }
        "write-char" => {
            arity_range(name, &args, 1, 2)?;
            let c = want_char(name, &args[0])?;
            let p = if args.len() >= 2 {
                want_port_out(name, &args[1])?
            } else {
                port::current_output()
            };
            if p.is_custom() {
                return custom_write_step(m, p, make_string(c.to_string()), 0, 1);
            }
            p.write_str(&c.to_string())?;
            ret(Value::Unspecified)
        }
        "load" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let content =
                std::fs::read_to_string(&path).map_err(|e| format!("load: {}: {}", path, e))?;
            let env = evaluator_env(m)?;
            let (dialect, forms) =
                reader::read_program(&content, env.dialect()).map_err(|e| match e {
                    reader::ReadError::Eof => "load: unexpected end of input".to_string(),
                    reader::ReadError::Msg(m) => format!("load: {}", m),
                })?;
            if dialect != env.dialect() {
                env.set_dialect(dialect);
            }
            if forms.is_empty() {
                return ret(Value::Unspecified);
            }
            let mut f = forms;
            let first = f.remove(0);
            m.push(ContKind::Load {
                rest: f,
                env: env.clone(),
            });
            Ok(State::Eval(first, env))
        }
        "call-with-input-file" | "call-with-output-file" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let p = if name == "call-with-input-file" {
                Port::open_input_file(&path)?
            } else {
                Port::open_output_file(&path)?
            };
            m.push(ContKind::ClosePortAfter { port: p.clone() });
            Ok(State::Apply(args[1].clone(), vec![Value::Port(p)]))
        }
        "with-input-from-file" | "with-output-to-file" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let is_input = name == "with-input-from-file";
            let new_port = if is_input {
                Port::open_input_file(&path)?
            } else {
                Port::open_output_file(&path)?
            };
            // 端口切换挂在 dynamic-wind 机制上：before 保存并切换端口，
            // after 恢复并关闭（close 内含 flush）。正常返回、call/cc
            // 逃逸、重入三种情况都会以正确时机执行 before/after——不像
            // 普通续延帧那样在逃逸时被丢弃而泄漏端口状态。
            let switch = Rc::new(crate::eval::PortSwitch {
                is_input,
                new_port,
                saved: RefCell::new(None),
            });
            let before = crate::eval::WindHook::PortEnter(switch.clone());
            m.push(ContKind::DynWindBefore {
                before: before.clone(),
                thunk: args[1].clone(),
                after: crate::eval::WindHook::PortLeave(switch),
            });
            Ok(crate::eval::apply_hook(&before))
        }
        "open-input-string" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            ret(Value::Port(Port::open_input_string(&t)))
        }
        "open-string-input-port" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            ret(Value::Port(Port::open_input_string(&t)))
        }
        // ---- R6RS (rnrs io ports)
        "get-char" | "lookahead-char" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_binary() {
                return Err(assert_err(format!("{}: not a textual port", name)));
            }
            if p.is_custom() {
                return custom_read_step(
                    m,
                    p,
                    CustomOp::Char {
                        consume: name == "get-char",
                    },
                );
            }
            let r = if name == "get-char" {
                p.read_char_checked()
            } else {
                p.peek_char_checked()
            };
            match r {
                Ok(Some(c)) => ret(Value::Char(c)),
                Ok(None) => ret(Value::Eof),
                Err(m) => Err(io_kind_error(&p, &m, name, None)),
            }
        }
        "get-u8" | "lookahead-u8" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if !p.is_binary() {
                return Err(assert_err(format!("{}: not a binary port", name)));
            }
            if p.is_custom() {
                return custom_read_step(
                    m,
                    p,
                    CustomOp::U8 {
                        consume: name == "get-u8",
                    },
                );
            }
            let b = if name == "get-u8" {
                p.read_u8()
            } else {
                p.peek_u8()
            };
            ret(match b {
                Some(b) => Value::Int(num_bigint::BigInt::from(b)),
                None => Value::Eof,
            })
        }
        "put-char" => {
            // R6RS: (put-char port char)
            arity(name, &args, 2)?;
            let p = want_port_out(name, &args[0])?;
            if p.is_binary() {
                return Err(assert_err(format!("{}: not a textual port", name)));
            }
            let c = want_char(name, &args[1])?;
            if p.is_custom() {
                return custom_write_step(m, p, make_string(c.to_string()), 0, 1);
            }
            if let Err(m) = p.write_str(&c.to_string()) {
                return Err(io_kind_error(&p, &m, name, Some(Value::Char(c))));
            }
            ret(Value::Unspecified)
        }
        "put-u8" => {
            // R6RS: (put-u8 port byte)
            arity(name, &args, 2)?;
            let p = want_port_out(name, &args[0])?;
            if !p.is_binary() {
                return Err(assert_err(format!("{}: not a binary port", name)));
            }
            let b = want_octet(name, &args[1])?;
            if p.is_custom() {
                return custom_write_step(
                    m,
                    p,
                    Value::Bytevector(Rc::new(RefCell::new(vec![b]))),
                    0,
                    1,
                );
            }
            p.write_u8(b)?;
            ret(Value::Unspecified)
        }
        "put-string" => {
            // R6RS: (put-string port string [start [count]])
            arity_range(name, &args, 2, 4)?;
            let p = want_port_out(name, &args[0])?;
            if p.is_binary() {
                return Err(assert_err(format!("{}: not a textual port", name)));
            }
            let s = want_str(name, &args[1])?;
            let t = s.borrow().clone();
            let chars: Vec<char> = t.chars().collect();
            let start = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                0
            };
            let count = if args.len() >= 4 {
                want_usize(name, &args[3])?
            } else {
                chars.len().saturating_sub(start)
            };
            if start > chars.len() || count > chars.len() - start {
                return Err(assert_err("put-string: range out of bounds"));
            }
            if p.is_custom() {
                return custom_write_step(m, p, args[1].clone(), start, count);
            }
            let out: String = chars[start..start + count].iter().collect();
            if let Err(m) = p.write_str(&out) {
                return Err(io_kind_error(&p, &m, name, None));
            }
            ret(Value::Unspecified)
        }
        "put-bytevector" => {
            // R6RS: (put-bytevector port bytevector [start [count]])
            arity_range(name, &args, 2, 4)?;
            let p = want_port_out(name, &args[0])?;
            if !p.is_binary() {
                return Err(assert_err(format!("{}: not a binary port", name)));
            }
            let bv = want_bytevector(name, &args[1])?;
            let bytes = bv.borrow().clone();
            let start = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                0
            };
            let count = if args.len() >= 4 {
                want_usize(name, &args[3])?
            } else {
                bytes.len().saturating_sub(start)
            };
            if start > bytes.len() || count > bytes.len() - start {
                return Err(assert_err("put-bytevector: range out of bounds"));
            }
            if p.is_custom() {
                return custom_write_step(m, p, args[1].clone(), start, count);
            }
            p.write_bytes(&bytes[start..start + count])?;
            ret(Value::Unspecified)
        }
        "get-string-n" => {
            arity(name, &args, 2)?;
            let p = want_port_in(name, &args[0])?;
            let n = want_usize(name, &args[1])?;
            if p.is_custom() {
                if p.is_binary() {
                    return Err(assert_err(format!("{}: not a textual port", name)));
                }
                return custom_read_step(
                    m,
                    p,
                    CustomOp::String {
                        want: n,
                        all: false,
                    },
                );
            }
            let mut out = String::new();
            for _ in 0..n {
                match p.read_char_checked() {
                    Ok(Some(c)) => out.push(c),
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if out.is_empty() && n > 0 {
                ret(Value::Eof)
            } else {
                ret(make_string(out))
            }
        }
        "get-bytevector-n" => {
            arity(name, &args, 2)?;
            let p = want_port_in(name, &args[0])?;
            let n = want_usize(name, &args[1])?;
            if p.is_custom() {
                if !p.is_binary() {
                    return Err(assert_err(format!("{}: not a binary port", name)));
                }
                return custom_read_step(
                    m,
                    p,
                    CustomOp::Bytes {
                        want: n,
                        all: false,
                    },
                );
            }
            let mut out = Vec::new();
            for _ in 0..n {
                match p.read_u8() {
                    Some(b) => out.push(b),
                    None => break,
                }
            }
            if out.is_empty() && n > 0 {
                ret(Value::Eof)
            } else {
                ret(Value::Bytevector(Rc::new(RefCell::new(out))))
            }
        }
        "get-line" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            let mut out = String::new();
            loop {
                match p.read_char_checked() {
                    Ok(Some('\n')) => break,
                    Ok(Some(c)) => out.push(c),
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if out.is_empty() && p.peek_char().is_none() {
                ret(Value::Eof)
            } else {
                ret(make_string(out))
            }
        }
        "get-string-all" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            if p.is_custom() {
                if p.is_binary() {
                    return Err(assert_err(format!("{}: not a textual port", name)));
                }
                return custom_read_step(m, p, CustomOp::String { want: 0, all: true });
            }
            let mut out = String::new();
            loop {
                match p.read_char_checked() {
                    Ok(Some(c)) => out.push(c),
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if out.is_empty() {
                ret(Value::Eof)
            } else {
                ret(make_string(out))
            }
        }
        "get-string-n!" => {
            arity(name, &args, 4)?;
            let p = want_port_in(name, &args[0])?;
            let s = want_str(name, &args[1])?;
            let start = want_usize(name, &args[2])?;
            let count = want_usize(name, &args[3])?;
            if p.is_custom() {
                if p.is_binary() {
                    return Err(assert_err(format!("{}: not a textual port", name)));
                }
                if start > s.borrow().chars().count() {
                    return Err(assert_err("get-string-n!: start out of range"));
                }
                return custom_read_step(
                    m,
                    p,
                    CustomOp::StringN {
                        target: args[1].clone(),
                        start,
                        remaining: count,
                        copied: 0,
                    },
                );
            }
            let mut chars: Vec<char> = s.borrow().chars().collect();
            if start > chars.len() {
                return Err(assert_err("get-string-n!: start out of range"));
            }
            let mut n = 0;
            while n < count && start + n < chars.len() {
                match p.read_char_checked() {
                    Ok(Some(c)) => {
                        chars[start + n] = c;
                        n += 1;
                    }
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if n == 0 {
                ret(Value::Eof)
            } else {
                *s.borrow_mut() = chars.into_iter().collect();
                ret(Value::Int(BigInt::from(n)))
            }
        }
        "get-bytevector-all" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            if p.is_custom() {
                if !p.is_binary() {
                    return Err(assert_err(format!("{}: not a binary port", name)));
                }
                return custom_read_step(m, p, CustomOp::Bytes { want: 0, all: true });
            }
            let mut out = Vec::new();
            while let Some(b) = p.read_u8() {
                out.push(b);
            }
            if out.is_empty() {
                ret(Value::Eof)
            } else {
                ret(Value::Bytevector(Rc::new(RefCell::new(out))))
            }
        }
        "get-bytevector-some" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            if p.is_custom() {
                if !p.is_binary() {
                    return Err(assert_err(format!("{}: not a binary port", name)));
                }
                return custom_read_step(m, p, CustomOp::U8 { consume: true });
            }
            match p.read_u8() {
                Some(b) => ret(Value::Bytevector(Rc::new(RefCell::new(vec![b])))),
                None => ret(Value::Eof),
            }
        }
        "put-datum" => {
            arity(name, &args, 2)?;
            let p = want_port_out(name, &args[0])?;
            let s = write_to_string(&args[1]);
            if p.is_custom() {
                let n = s.chars().count();
                return custom_write_step(m, p, make_string(s), 0, n);
            }
            p.write_str(&s)?;
            ret(Value::Unspecified)
        }
        "standard-input-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::stdin()))
        }
        "standard-output-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::stdout()))
        }
        "standard-error-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::stderr()))
        }
        "current-error-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(port::current_error()))
        }
        "native-eol-style" => {
            arity(name, &args, 0)?;
            ret(Value::Symbol(intern(match crate::port::NATIVE_EOL {
                crate::port::EolStyle::Lf => "lf",
                crate::port::EolStyle::Cr => "cr",
                crate::port::EolStyle::CrLf => "crlf",
                crate::port::EolStyle::Nel => "nel",
                crate::port::EolStyle::CrNel => "crnel",
                crate::port::EolStyle::Ls => "ls",
                crate::port::EolStyle::None => "none",
            })))
        }
        "buffer-mode?" => {
            arity(name, &args, 1)?;
            let ok = matches!(&args[0], Value::Symbol(s)
                if matches!(sym_str(*s).as_str(), "none" | "line" | "block"));
            ret(boolv(ok))
        }
        "output-port-buffer-mode" => {
            arity(name, &args, 1)?;
            let _ = want_port_out(name, &args[0])?;
            ret(Value::Symbol(intern("block")))
        }
        "call-with-string-output-port" => {
            arity(name, &args, 1)?;
            let p = Port::open_output_string();
            m.push(ContKind::GetOutputString { port: p.clone() });
            Ok(State::Apply(args[0].clone(), vec![Value::Port(p)]))
        }
        "call-with-bytevector-output-port" => {
            arity(name, &args, 1)?;
            let p = Port::open_bytevector_output();
            m.push(ContKind::GetOutputBytevector { port: p.clone() });
            Ok(State::Apply(args[0].clone(), vec![Value::Port(p)]))
        }
        "string->bytevector" | "bytevector->string" => {
            arity(name, &args, 2)?;
            let tc = match port::parse_transcoder(&args[1]) {
                Some(tc) => tc,
                None => return Err(assert_err(format!("{}: not a transcoder", name))),
            };
            if name == "string->bytevector" {
                let s = want_str(name, &args[0])?.borrow().clone();
                let bytes = port::encode_str(&s, &tc).map_err(|m| io_kind_error_str(&m, name))?;
                ret(Value::Bytevector(Rc::new(RefCell::new(bytes))))
            } else {
                let b = want_bytevector(name, &args[0])?;
                let bv = b.borrow().clone();
                let s =
                    port::transcode_to_string(&bv, &tc).map_err(|m| io_kind_error_str(&m, name))?;
                ret(make_string(s))
            }
        }
        "transcoder-codec" => {
            arity(name, &args, 1)?;
            ret(Value::Symbol(intern(&transcoder_codec(&args[0]))))
        }
        "transcoder-eol-style" => {
            arity(name, &args, 1)?;
            let eol = match &args[0] {
                Value::Pair(_) => proper_list(&args[0])
                    .and_then(|l| l.get(2).cloned())
                    .unwrap_or_else(|| Value::Symbol(intern("none"))),
                _ => Value::Symbol(intern("none")),
            };
            ret(eol)
        }
        "transcoder-error-handling-mode" => {
            arity(name, &args, 1)?;
            let m = match &args[0] {
                Value::Pair(_) => proper_list(&args[0])
                    .and_then(|l| l.get(3).cloned())
                    .unwrap_or_else(|| Value::Symbol(intern("replace"))),
                _ => Value::Symbol(intern("replace")),
            };
            ret(m)
        }
        "port-has-port-position?" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => {
                    return Err(assert_err(
                        "port-has-port-position?: not a port".to_string(),
                    ))
                }
            };
            ret(boolv(p.has_port_position() || p.custom_has_get_position()))
        }
        "port-has-set-port-position!?" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => {
                    return Err(assert_err(
                        "port-has-set-port-position!?: not a port".to_string(),
                    ))
                }
            };
            ret(boolv(
                p.has_set_port_position() || p.custom_has_set_position(),
            ))
        }
        "port-position" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("port-position: not a port".to_string())),
            };
            if p.is_custom() {
                let Some(g) = p.custom_get_position_proc() else {
                    return Err(assert_err("port-position: not supported for this port"));
                };
                m.push(ContKind::CustomPort {
                    port: p,
                    op: CustomOp::GetPos,
                    temp: None,
                });
                return Ok(State::Apply(g, vec![]));
            }
            ret(Value::Int(BigInt::from(p.port_position()?)))
        }
        "set-port-position!" => {
            arity(name, &args, 2)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("set-port-position!: not a port".to_string())),
            };
            let k = want_usize(name, &args[1])?;
            if p.is_custom() {
                let Some(sp) = p.custom_set_position_proc() else {
                    return Err(assert_err(
                        "set-port-position!: not supported for this port",
                    ));
                };
                m.push(ContKind::CustomPort {
                    port: p,
                    op: CustomOp::SetPos,
                    temp: None,
                });
                return Ok(State::Apply(sp, vec![args[1].clone()]));
            }
            p.set_port_position(k)?;
            ret(Value::Unspecified)
        }
        "port-eof?" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_custom() {
                return custom_read_step(m, p, CustomOp::Eof);
            }
            ret(boolv(
                p.peek_char_checked().ok().flatten().is_none() && p.peek_u8().is_none(),
            ))
        }
        "flush-output-port" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_output()
            } else {
                want_port_out(name, &args[0])?
            };
            // Custom ports write through to `write!` immediately.
            if p.is_custom() {
                return ret(Value::Unspecified);
            }
            p.flush()?;
            ret(Value::Unspecified)
        }
        "close-port" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("close-port: not a port")),
            };
            if p.is_custom() {
                match p.custom_close_proc() {
                    Some(c) => {
                        m.push(ContKind::CustomPort {
                            port: p,
                            op: CustomOp::Close,
                            temp: None,
                        });
                        return Ok(State::Apply(c, vec![]));
                    }
                    None => {
                        p.close();
                        return ret(Value::Unspecified);
                    }
                }
            }
            p.close();
            ret(Value::Unspecified)
        }
        "call-with-port" => {
            arity(name, &args, 2)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("call-with-port: not a port")),
            };
            m.push(ContKind::ClosePortAfter { port: p.clone() });
            Ok(State::Apply(args[1].clone(), vec![Value::Port(p)]))
        }
        "open-bytevector-input-port" => {
            arity_range(name, &args, 1, 2)?;
            let bv = want_bytevector(name, &args[0])?;
            let bytes = bv.borrow().clone();
            let p = Port::open_bytevector_input(bytes);
            if args.len() == 2 {
                *p.transcoder.borrow_mut() = Some(args[1].clone());
            }
            ret(Value::Port(p))
        }
        "open-bytevector-output-port" => {
            arity_range(name, &args, 0, 1)?;
            let p = Port::open_bytevector_output();
            if let Some(t) = args.first() {
                *p.transcoder.borrow_mut() = Some(t.clone());
            }
            let extract = Value::Closure(Rc::new(Closure::new(
                Vec::new(),
                None,
                Rc::new(vec![list_from_vec(vec![
                    Value::sym("%%bytevector-port-extract"),
                    Value::Port(p.clone()),
                ])]),
                evaluator_env(m)?,
            )));
            ret(Value::Values(Rc::new(vec![Value::Port(p), extract])))
        }
        "%%bytevector-port-extract" => {
            arity(name, &args, 1)?;
            let p = want_port_out(name, &args[0])?;
            ret(Value::Bytevector(Rc::new(RefCell::new(
                p.get_output_bytevector()?,
            ))))
        }
        "get-output-bytevector" => {
            arity(name, &args, 1)?;
            let p = want_port_out(name, &args[0])?;
            ret(Value::Bytevector(Rc::new(RefCell::new(
                p.get_output_bytevector()?,
            ))))
        }
        "open-file-input-port" => {
            arity_range(name, &args, 1, 4)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            // file-options / buffer-mode have no effect on input ports.
            let p = Port::open_input_file(&path)
                .map_err(|e| io_file_error_from_str(name, &path, &e))?;
            if args.len() == 4 {
                *p.transcoder.borrow_mut() = Some(args[3].clone());
            }
            ret(Value::Port(p))
        }
        "open-file-output-port" | "open-file-input/output-port" => {
            arity_range(name, &args, 1, 4)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let flags = if args.len() >= 2 {
                file_options_flags(name, &args[1])?
            } else {
                [false; 3]
            };
            let exists = std::path::Path::new(&path).exists();
            // Report §8.2.2: by default an existing file raises
            // &i/o-file-already-exists; no-create/no-fail inhibit it;
            // no-truncate keeps existing content.
            let truncate = if !exists {
                if flags[0] {
                    crate::conditions::set_io_data(vec![make_string(path.clone())]);
                    return Err(crate::error::tag(
                        "i/o-file-does-not-exist",
                        format!("{}: no such file: {}", name, path),
                    ));
                }
                true
            } else {
                if !flags[0] && !flags[1] {
                    crate::conditions::set_io_data(vec![make_string(path.clone())]);
                    return Err(crate::error::tag(
                        "i/o-file-already-exists",
                        format!("{}: file already exists: {}", name, path),
                    ));
                }
                !flags[2]
            };
            let p = if name == "open-file-output-port" {
                Port::open_output_file_opts(&path, truncate)
            } else {
                Port::open_file_input_output_opts(&path, truncate)
            }
            .map_err(|e| io_file_error_from_str(name, &path, &e))?;
            if args.len() == 4 {
                *p.transcoder.borrow_mut() = Some(args[3].clone());
            }
            ret(Value::Port(p))
        }
        "make-custom-binary-input-port" | "make-custom-textual-input-port" => {
            arity_range(name, &args, 2, 5)?;
            let _ = want_str(name, &args[0])?;
            if !is_procedure_value(&args[1]) {
                return Err(assert_err(format!("{}: read! must be a procedure", name)));
            }
            let opt = |i: usize| -> Result<Option<Value>, String> {
                match args.get(i) {
                    None | Some(Value::Bool(false)) => Ok(None),
                    Some(p) if is_procedure_value(p) => Ok(Some(p.clone())),
                    Some(other) => Err(assert_err(format!(
                        "{}: expected a procedure or #f, got {}",
                        name,
                        write_to_string(other)
                    ))),
                }
            };
            let get_pos = opt(2)?;
            let set_pos = opt(3)?;
            let close = opt(4)?;
            ret(Value::Port(Port::custom_port(
                name.contains("binary"),
                true,
                false,
                Some(args[1].clone()),
                None,
                get_pos,
                set_pos,
                close,
            )))
        }
        "make-custom-binary-output-port" | "make-custom-textual-output-port" => {
            arity_range(name, &args, 2, 5)?;
            let _ = want_str(name, &args[0])?;
            if !is_procedure_value(&args[1]) {
                return Err(assert_err(format!("{}: write! must be a procedure", name)));
            }
            let opt = |i: usize| -> Result<Option<Value>, String> {
                match args.get(i) {
                    None | Some(Value::Bool(false)) => Ok(None),
                    Some(p) if is_procedure_value(p) => Ok(Some(p.clone())),
                    Some(other) => Err(assert_err(format!(
                        "{}: expected a procedure or #f, got {}",
                        name,
                        write_to_string(other)
                    ))),
                }
            };
            let get_pos = opt(2)?;
            let set_pos = opt(3)?;
            let close = opt(4)?;
            ret(Value::Port(Port::custom_port(
                name.contains("binary"),
                false,
                true,
                None,
                Some(args[1].clone()),
                get_pos,
                set_pos,
                close,
            )))
        }
        "make-custom-binary-input/output-port" | "make-custom-textual-input/output-port" => {
            arity_range(name, &args, 3, 6)?;
            let _ = want_str(name, &args[0])?;
            if !is_procedure_value(&args[1]) {
                return Err(assert_err(format!("{}: read! must be a procedure", name)));
            }
            if !is_procedure_value(&args[2]) {
                return Err(assert_err(format!("{}: write! must be a procedure", name)));
            }
            let opt = |i: usize| -> Result<Option<Value>, String> {
                match args.get(i) {
                    None | Some(Value::Bool(false)) => Ok(None),
                    Some(p) if is_procedure_value(p) => Ok(Some(p.clone())),
                    Some(other) => Err(assert_err(format!(
                        "{}: expected a procedure or #f, got {}",
                        name,
                        write_to_string(other)
                    ))),
                }
            };
            let get_pos = opt(3)?;
            let set_pos = opt(4)?;
            let close = opt(5)?;
            ret(Value::Port(Port::custom_port(
                name.contains("binary"),
                true,
                true,
                Some(args[1].clone()),
                Some(args[2].clone()),
                get_pos,
                set_pos,
                close,
            )))
        }
        "transcoded-port" => {
            arity(name, &args, 2)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("transcoded-port: not a port")),
            };
            // R6RS: the first argument must be a binary port.
            if !p.is_binary() {
                return Err(assert_err("transcoded-port: not a binary port"));
            }
            *p.transcoder.borrow_mut() = Some(args[1].clone());
            ret(Value::Port(p))
        }
        "port-transcoder" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("port-transcoder: not a port")),
            };
            let t = p.transcoder.borrow().clone();
            ret(t.unwrap_or(Value::Bool(false)))
        }
        "make-transcoder" => {
            arity_range(name, &args, 1, 3)?;
            if !matches!(&args[0], Value::Symbol(s) if crate::port::codec_symbol_valid(&sym_str(*s)))
            {
                return Err(assert_err("make-transcoder: not a codec"));
            }
            if let Some(a) = args.get(1) {
                if !matches!(a, Value::Symbol(s) if crate::port::eol_symbol_valid(&sym_str(*s))) {
                    return Err(assert_err("make-transcoder: not an eol-style"));
                }
            }
            if let Some(a) = args.get(2) {
                if !matches!(a,
                    Value::Symbol(s) if crate::port::err_mode_symbol_valid(&sym_str(*s)))
                {
                    return Err(assert_err("make-transcoder: not an error-handling-mode"));
                }
            }
            let mut items = vec![Value::sym("transcoder")];
            items.extend(args.iter().cloned());
            // Defaults per report: native eol style, replace error mode.
            // Stored explicitly so the accessors report them.
            if args.len() < 2 {
                items.push(Value::Symbol(intern("lf")));
            }
            if args.len() < 3 {
                items.push(Value::Symbol(intern("replace")));
            }
            ret(list_from_vec(items))
        }
        "transcoder?" => {
            arity(name, &args, 1)?;
            ret(boolv(is_transcoder(&args[0])))
        }
        "native-transcoder" => {
            arity(name, &args, 0)?;
            ret(Value::Symbol(intern("native-transcoder")))
        }
        "utf-8-codec" | "utf-16-codec" | "latin-1-codec" => {
            arity(name, &args, 0)?;
            ret(Value::Symbol(intern(name)))
        }
        "textual-port?" | "binary-port?" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return ret(Value::Bool(false)),
            };
            let binary = p.is_binary();
            ret(boolv(if name == "binary-port?" {
                binary
            } else {
                !binary
            }))
        }
        "open-output-string" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::open_output_string()))
        }
        "get-output-string" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Port(p) => ret(make_string(p.get_output_string()?)),
                _ => Err("get-output-string: not a port".into()),
            }
        }
        "call-with-output-string" => {
            arity(name, &args, 1)?;
            let p = Port::open_output_string();
            m.push(ContKind::GetOutputString { port: p.clone() });
            Ok(State::Apply(args[0].clone(), vec![Value::Port(p)]))
        }
        "open-string-output-port" => {
            arity(name, &args, 0)?;
            let p = Port::open_output_string();
            let extract = Value::Closure(Rc::new(Closure::new(
                Vec::new(),
                None,
                Rc::new(vec![list_from_vec(vec![
                    Value::sym("%%string-port-extract"),
                    Value::Port(p.clone()),
                ])]),
                evaluator_env(m)?,
            )));
            ret(Value::Values(Rc::new(vec![Value::Port(p), extract])))
        }
        "%%string-port-extract" => {
            arity(name, &args, 1)?;
            let p = want_port_out(name, &args[0])?;
            ret(make_string(p.take_output_string()?))
        }
        "flush-output" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_output()
            } else {
                want_port_out(name, &args[0])?
            };
            p.flush()?;
            ret(Value::Unspecified)
        }
        "error" => {
            let mut msg = String::from("error:");
            for a in &args {
                msg.push(' ');
                msg.push_str(&display_to_string(a));
            }
            Err(msg)
        }

        // ---- misc
        "not" => {
            arity(name, &args, 1)?;
            ret(boolv(!args[0].is_truthy()))
        }
        "boolean?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Bool(_))))
        }
        "unspecified?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Unspecified)))
        }
        "make-variable-transformer" => {
            arity(name, &args, 1)?;
            ret(Value::VariableTransformer(Rc::new(args[0].clone())))
        }

        // ---- extensions（非 R5RS，见 docs/extensions.md）
        "runtime" => {
            arity(name, &args, 0)?;
            ret(Value::Int(num_bigint::BigInt::from(
                runtime_start().elapsed().as_millis() as u64,
            )))
        }
        "current-milliseconds" => {
            arity(name, &args, 0)?;
            let ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_millis() as u64;
            ret(Value::Int(num_bigint::BigInt::from(ms)))
        }
        "random" => match args.len() {
            // (random)   → [0, 1) 浮点
            0 => ret(Value::Real((next_rand() >> 11) as f64 / 9007199254740992.0)),
            // (random n) → [0, n) 精确整数，n 为正整数
            1 => match &args[0] {
                Value::Int(n) if *n > num_bigint::BigInt::from(0) => {
                    ret(Value::Int(num_bigint::BigInt::from(next_rand()) % n))
                }
                other => Err(format!(
                    "random: not a positive exact integer: {}",
                    write_to_string(other)
                )),
            },
            _ => Err(format!("random: expected 0 or 1 args, got {}", args.len())),
        },
        "random-seed" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Int(n) => {
                    let x = num_traits::ToPrimitive::to_i128(n)
                        .ok_or_else(|| format!("random-seed: seed out of range: {}", n))?;
                    let s = x as u64;
                    RNG_STATE.with(|r| r.set(if s == 0 { 1 } else { s }));
                    ret(Value::Unspecified)
                }
                other => Err(format!(
                    "random-seed: not an integer: {}",
                    write_to_string(other)
                )),
            }
        }
        "cd" => {
            arity(name, &args, 1)?;
            let path = want_str(name, &args[0])?.borrow().clone();
            std::env::set_current_dir(&path).map_err(|e| format!("cd: {}: {}", path, e))?;
            ret(Value::Unspecified)
        }
        "current-directory" => {
            arity(name, &args, 0)?;
            let p = std::env::current_dir().map_err(|e| format!("current-directory: {}", e))?;
            ret(make_string(p.to_string_lossy().into_owned()))
        }
        "file-exists?" => {
            arity(name, &args, 1)?;
            let path = want_str(name, &args[0])?;
            let exists = std::path::Path::new(&*path.borrow()).exists();
            ret(boolv(exists))
        }
        "delete-file" => {
            arity(name, &args, 1)?;
            let path = want_str(name, &args[0])?.borrow().clone();
            std::fs::remove_file(&path).map_err(|e| format!("delete-file: {}: {}", path, e))?;
            ret(Value::Unspecified)
        }
        "command-line" => {
            arity(name, &args, 0)?;
            let items: Vec<Value> = std::env::args().map(make_string).collect();
            ret(list_from_vec(items))
        }
        "exit" => {
            arity_range(name, &args, 0, 1)?;
            let code = match args.first() {
                None => 0,
                Some(Value::Bool(false)) => 1,
                Some(Value::Int(i)) => i.to_string().parse::<i32>().unwrap_or(0),
                Some(_) => 0,
            };
            if crate::debug::has_session() || crate::attach::has_attach() {
                return Err(crate::debug::exit_error(code));
            }
            std::process::exit(code);
        }
        "pretty-print" => {
            arity_range(name, &args, 1, 2)?;
            let p = if args.len() >= 2 {
                want_port_out(name, &args[1])?
            } else {
                port::current_output()
            };
            p.write_str(&crate::printer::pretty_to_string(&args[0]))?;
            ret(Value::Unspecified)
        }
        // (require '名字)：从磁盘加载扩展模块到全局环境（见 docs/extensions.md）
        "require" => {
            arity(name, &args, 1)?;
            let module = match &args[0] {
                Value::Symbol(s) => sym_str(*s),
                _ => {
                    return Err(format!(
                        "require: not a symbol: {} (用法: (require 'list))",
                        write_to_string(&args[0])
                    ))
                }
            };
            // 模块名会拼成文件路径，拒绝路径穿越
            if module.contains('/') || module.contains('\\') || module.contains("..") {
                return Err(format!("require: invalid module name: {}", module));
            }
            let env = evaluator_env(m)?;
            // 记忆化：本环境已加载过的模块直接跳过，不重复求值文件
            if LOADED_MODULES.with(|l| {
                l.borrow()
                    .iter()
                    .any(|(e, m)| *m == module && e.upgrade().is_some_and(|e| Rc::ptr_eq(&e, &env)))
            }) {
                return ret(Value::Unspecified);
            }
            let src = load_module(&module)?;
            let mut forms =
                reader::read_all_strict_with(&src, reader::ReadOptions::for_dialect(env.dialect()))
                    .map_err(|e| match e {
                        reader::ReadError::Eof => format!("require: {}: unexpected eof", module),
                        reader::ReadError::Msg(m) => format!("require: {}: {}", module, m),
                    })?;
            // 读入并解析成功即标记已加载（求值是 trampoline 异步完成的，
            // dispatch 里拿不到求值结果；同时让自引用 require 立即终止）。
            // 顺带清理已失效环境的条目。
            LOADED_MODULES.with(|l| {
                let mut l = l.borrow_mut();
                l.retain(|(e, _)| e.strong_count() > 0);
                l.push((Rc::downgrade(&env), module.clone()));
            });
            if forms.is_empty() {
                return ret(Value::Unspecified);
            }
            let first = forms.remove(0);
            m.push(ContKind::Load {
                rest: forms,
                env: env.clone(),
            });
            Ok(State::Eval(first, env))
        }
        // trace/untrace 接受符号（在全局环境解析，并用作展示名）或过程对象
        "trace" | "untrace" => {
            if args.is_empty() {
                if name == "untrace" {
                    crate::eval::trace_clear();
                    return ret(Value::Unspecified);
                }
                return Err("trace: expected at least 1 args, got 0".into());
            }
            for a in &args {
                let (proc, label) = match a {
                    Value::Symbol(s) => {
                        let v = lookup_var(&evaluator_env(m)?, *s)
                            .map(|loc| loc.borrow().clone())
                            .ok_or_else(|| crate::value::unbound_msg(*s))?;
                        (v, sym_str(*s))
                    }
                    other => (other.clone(), write_to_string(other)),
                };
                if name == "trace" {
                    crate::eval::trace_add(&proc, label)?;
                } else {
                    crate::eval::trace_remove(&proc);
                }
            }
            ret(Value::Unspecified)
        }

        other if crate::rnrs_arith::is_primitive(other) => {
            ret(crate::rnrs_arith::dispatch(other, &args)?)
        }
        other if crate::records::is_primitive(other) => {
            ret(crate::records::dispatch(other, &args)?)
        }
        other if crate::hashtable::is_primitive(other) => {
            ret(crate::hashtable::dispatch(other, &args)?)
        }
        other if crate::conditions::is_primitive(other) => {
            ret(crate::conditions::dispatch(other, &args)?)
        }
        other if crate::syntax_case::is_primitive(other) => {
            let env = evaluator_env(m)?;
            ret(crate::syntax_case::dispatch_with_env(other, &args, &env)?)
        }
        other if is_bytevector_primitive(other) => ret(bytevector_dispatch(other, &args)?),
        other => cxr_dispatch(other, &args),
    }
}

fn is_bytevector_primitive(name: &str) -> bool {
    matches!(
        name,
        "native-endianness"
            | "make-bytevector"
            | "bytevector"
            | "u8-list->bytevector"
            | "uint-list->bytevector"
            | "sint-list->bytevector"
    ) || name.starts_with("bytevector")
        || matches!(
            name,
            "string->utf8"
                | "utf8->string"
                | "string->utf16"
                | "utf16->string"
                | "string->utf32"
                | "utf32->string"
        )
}

// ---------------------------------------------------------------------------
// Bytevectors (R6RS 11.9)

fn want_bytevector(name: &str, v: &Value) -> Result<Rc<RefCell<Vec<u8>>>, String> {
    match v {
        Value::Bytevector(b) => Ok(b.clone()),
        _ => Err(format!(
            "{}: not a bytevector: {}",
            name,
            write_to_string(v)
        )),
    }
}

fn want_octet(name: &str, v: &Value) -> Result<u8, String> {
    match v {
        Value::Int(i) => i
            .to_u8()
            .ok_or_else(|| format!("{}: not an octet: {}", name, write_to_string(v))),
        _ => Err(format!("{}: not an octet: {}", name, write_to_string(v))),
    }
}

/// `make-bytevector`'s fill is an octet written in either sign convention:
/// R6RS 11.9 allows [-128, 255].
fn want_fill_octet(name: &str, v: &Value) -> Result<u8, String> {
    match v {
        Value::Int(i) => match i.to_i16() {
            Some(n) if (-128..=255).contains(&n) => Ok((n & 0xff) as u8),
            _ => Err(format!(
                "{}: fill not in [-128, 255]: {}",
                name,
                write_to_string(v)
            )),
        },
        _ => Err(format!("{}: not an octet: {}", name, write_to_string(v))),
    }
}

fn want_exact_int(name: &str, v: &Value) -> Result<BigInt, String> {
    match v {
        Value::Int(i) => Ok(i.clone()),
        _ => Err(format!(
            "{}: not an exact integer: {}",
            name,
            write_to_string(v)
        )),
    }
}

/// `true` means little-endian. R6RS endianness objects are represented as the
/// symbols `little` / `big` (the `(endianness ...)` form yields them).
fn want_endianness(name: &str, v: &Value) -> Result<bool, String> {
    match v {
        Value::Symbol(s) => match sym_str(*s).as_str() {
            "little" => Ok(true),
            "big" => Ok(false),
            other => Err(format!("{}: unknown endianness: {}", name, other)),
        },
        _ => Err(format!(
            "{}: not an endianness: {}",
            name,
            write_to_string(v)
        )),
    }
}

fn want_size(name: &str, v: &Value) -> Result<usize, String> {
    let n = want_usize(name, v)?;
    if n == 0 {
        return Err(format!("{}: size must be positive", name));
    }
    Ok(n)
}

fn want_range(name: &str, bv: &[u8], k: usize, size: usize) -> Result<(), String> {
    if k.checked_add(size).map(|e| e <= bv.len()).unwrap_or(false) {
        Ok(())
    } else {
        Err(format!(
            "{}: range [{}, {}) out of bounds for bytevector of length {}",
            name,
            k,
            k.saturating_add(size),
            bv.len()
        ))
    }
}

fn bv_uint(bytes: &[u8], little: bool) -> BigInt {
    let mut n = BigInt::from(0u32);
    if little {
        for &b in bytes.iter().rev() {
            n = n * BigInt::from(256u32) + BigInt::from(b);
        }
    } else {
        for &b in bytes {
            n = n * BigInt::from(256u32) + BigInt::from(b);
        }
    }
    n
}

fn bv_sint(bytes: &[u8], little: bool) -> BigInt {
    let n = bv_uint(bytes, little);
    let bits = 8 * bytes.len();
    let half = BigInt::from(1u32) << (bits - 1);
    if n >= half {
        n - (BigInt::from(1u32) << bits)
    } else {
        n
    }
}

fn uint_to_bv(name: &str, n: &BigInt, size: usize, little: bool) -> Result<Vec<u8>, String> {
    if n.is_negative() {
        return Err(format!("{}: negative value: {}", name, n));
    }
    if n.bits() > (size as u64) * 8 {
        return Err(format!(
            "{}: value {} does not fit in {} byte(s)",
            name, n, size
        ));
    }
    let mut out = vec![0u8; size];
    let mut x = n.clone();
    let mask = BigInt::from(0xffu32);
    for i in 0..size {
        let byte = (&x & &mask).to_u8().unwrap_or(0);
        out[if little { i } else { size - 1 - i }] = byte;
        x >>= 8;
    }
    Ok(out)
}

fn sint_to_bv(name: &str, n: &BigInt, size: usize, little: bool) -> Result<Vec<u8>, String> {
    let bits = (size as u64) * 8;
    let half = BigInt::from(1u32) << (bits - 1);
    let min = -&half;
    let max = &half - BigInt::from(1u32);
    if n < &min || n > &max {
        return Err(format!(
            "{}: value {} does not fit in {} signed byte(s)",
            name, n, size
        ));
    }
    let unsigned = if n.is_negative() {
        n + (BigInt::from(1u32) << bits)
    } else {
        n.clone()
    };
    uint_to_bv(name, &unsigned, size, little)
}

fn fixed_ref(
    name: &str,
    args: &[Value],
    size: usize,
    signed: bool,
    native: bool,
) -> Result<Value, String> {
    let (k, little) = if native {
        arity(name, args, 2)?;
        (want_usize(name, &args[1])?, cfg!(target_endian = "little"))
    } else {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            want_endianness(name, &args[2])?,
        )
    };
    let b = want_bytevector(name, &args[0])?;
    let bv = b.borrow();
    want_range(name, &bv, k, size)?;
    let chunk = &bv[k..k + size];
    Ok(Value::Int(if signed {
        bv_sint(chunk, little)
    } else {
        bv_uint(chunk, little)
    }))
}

fn fixed_set(
    name: &str,
    args: &[Value],
    size: usize,
    signed: bool,
    native: bool,
) -> Result<Value, String> {
    let (k, n_arg, little) = if native {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            cfg!(target_endian = "little"),
        )
    } else {
        arity(name, args, 4)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            want_endianness(name, &args[3])?,
        )
    };
    let n = want_exact_int(name, n_arg)?;
    let bytes = if signed {
        sint_to_bv(name, &n, size, little)?
    } else {
        uint_to_bv(name, &n, size, little)?
    };
    let b = want_bytevector(name, &args[0])?;
    {
        let mut bv = b.borrow_mut();
        want_range(name, &bv, k, size)?;
        bv[k..k + size].copy_from_slice(&bytes);
    }
    Ok(Value::Unspecified)
}

/// IEEE-754 single/double reference (`native` picks the host byte order).
fn ieee_ref(name: &str, args: &[Value], size: usize, native: bool) -> Result<Value, String> {
    let (k, little) = if native {
        arity(name, args, 2)?;
        (want_usize(name, &args[1])?, cfg!(target_endian = "little"))
    } else {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            want_endianness(name, &args[2])?,
        )
    };
    let b = want_bytevector(name, &args[0])?;
    let bv = b.borrow();
    want_range(name, &bv, k, size)?;
    let chunk = &bv[k..k + size];
    let x = if size == 4 {
        let mut a = [0u8; 4];
        a.copy_from_slice(chunk);
        (if little {
            f32::from_le_bytes(a)
        } else {
            f32::from_be_bytes(a)
        }) as f64
    } else {
        let mut a = [0u8; 8];
        a.copy_from_slice(chunk);
        if little {
            f64::from_le_bytes(a)
        } else {
            f64::from_be_bytes(a)
        }
    };
    Ok(Value::Real(x))
}

fn ieee_set(name: &str, args: &[Value], size: usize, native: bool) -> Result<Value, String> {
    let (k, x, little) = if native {
        arity(name, args, 3)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            cfg!(target_endian = "little"),
        )
    } else {
        arity(name, args, 4)?;
        (
            want_usize(name, &args[1])?,
            &args[2],
            want_endianness(name, &args[3])?,
        )
    };
    let v = number::to_f64(x)?;
    let bytes: Vec<u8> = if size == 4 {
        let f = v as f32;
        if little {
            f.to_le_bytes().to_vec()
        } else {
            f.to_be_bytes().to_vec()
        }
    } else if little {
        v.to_le_bytes().to_vec()
    } else {
        v.to_be_bytes().to_vec()
    };
    let b = want_bytevector(name, &args[0])?;
    {
        let mut bv = b.borrow_mut();
        want_range(name, &bv, k, size)?;
        bv[k..k + size].copy_from_slice(&bytes);
    }
    Ok(Value::Unspecified)
}

fn bytevector_dispatch(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "native-endianness" => {
            arity(name, args, 0)?;
            Ok(Value::Symbol(intern(if cfg!(target_endian = "little") {
                "little"
            } else {
                "big"
            })))
        }
        "bytevector?" => {
            arity(name, args, 1)?;
            Ok(Value::Bool(matches!(&args[0], Value::Bytevector(_))))
        }
        "make-bytevector" => {
            arity_range(name, args, 1, 2)?;
            let k = want_usize(name, &args[0])?;
            let fill = if args.len() == 2 {
                want_fill_octet(name, &args[1])?
            } else {
                0
            };
            Ok(Value::Bytevector(Rc::new(RefCell::new(vec![fill; k]))))
        }
        "bytevector" => {
            let mut v = Vec::with_capacity(args.len());
            for a in args {
                v.push(want_octet(name, a)?);
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(v))))
        }
        "bytevector-length" => {
            arity(name, args, 1)?;
            let b = want_bytevector(name, &args[0])?;
            let len = b.borrow().len();
            Ok(Value::Int(BigInt::from(len)))
        }
        "bytevector=?" => {
            arity(name, args, 2)?;
            let a = want_bytevector(name, &args[0])?;
            let b = want_bytevector(name, &args[1])?;
            let equal = {
                let av = a.borrow();
                let bv = b.borrow();
                *av == *bv
            };
            Ok(Value::Bool(equal))
        }
        "bytevector-fill!" => {
            arity_range(name, args, 2, 4)?;
            let b = want_bytevector(name, &args[0])?;
            let fill = want_octet(name, &args[1])?;
            let len = b.borrow().len();
            let start = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                0
            };
            let end = if args.len() >= 4 {
                want_usize(name, &args[3])?
            } else {
                len
            };
            if start > end || end > len {
                return Err(format!("{}: bad range [{}, {})", name, start, end));
            }
            b.borrow_mut()[start..end].fill(fill);
            Ok(Value::Unspecified)
        }
        "bytevector-copy!" => {
            arity(name, args, 5)?;
            let src = want_bytevector(name, &args[0])?;
            let sstart = want_usize(name, &args[1])?;
            let tgt = want_bytevector(name, &args[2])?;
            let tstart = want_usize(name, &args[3])?;
            let count = want_usize(name, &args[4])?;
            {
                let sv = src.borrow();
                want_range(name, &sv, sstart, count)?;
            }
            {
                let tv = tgt.borrow();
                want_range(name, &tv, tstart, count)?;
            }
            // A snapshot handles overlapping ranges and the src == tgt case.
            let tmp: Vec<u8> = {
                let sv = src.borrow();
                sv[sstart..sstart + count].to_vec()
            };
            tgt.borrow_mut()[tstart..tstart + count].copy_from_slice(&tmp);
            Ok(Value::Unspecified)
        }
        "bytevector-copy" => {
            arity_range(name, args, 1, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let len = b.borrow().len();
            let start = if args.len() >= 2 {
                want_usize(name, &args[1])?
            } else {
                0
            };
            let end = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                len
            };
            if start > end || end > len {
                return Err(format!("{}: bad range [{}, {})", name, start, end));
            }
            let out = b.borrow()[start..end].to_vec();
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "bytevector-u8-ref" => {
            arity(name, args, 2)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let bv = b.borrow();
            want_range(name, &bv, k, 1)?;
            Ok(Value::Int(BigInt::from(bv[k])))
        }
        "bytevector-s8-ref" => {
            arity(name, args, 2)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let bv = b.borrow();
            want_range(name, &bv, k, 1)?;
            Ok(Value::Int(BigInt::from(bv[k] as i8)))
        }
        "bytevector-u8-set!" => {
            arity(name, args, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let v = want_octet(name, &args[2])?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, 1)?;
                bv[k] = v;
            }
            Ok(Value::Unspecified)
        }
        "bytevector-s8-set!" => {
            arity(name, args, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let v = want_exact_int(name, &args[2])?;
            let v = v
                .to_i8()
                .ok_or_else(|| format!("{}: not a signed octet: {}", name, v))?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, 1)?;
                bv[k] = v as u8;
            }
            Ok(Value::Unspecified)
        }
        "bytevector-uint-ref" => {
            arity(name, args, 4)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let little = want_endianness(name, &args[2])?;
            let size = want_size(name, &args[3])?;
            let bv = b.borrow();
            want_range(name, &bv, k, size)?;
            Ok(Value::Int(bv_uint(&bv[k..k + size], little)))
        }
        "bytevector-sint-ref" => {
            arity(name, args, 4)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let little = want_endianness(name, &args[2])?;
            let size = want_size(name, &args[3])?;
            let bv = b.borrow();
            want_range(name, &bv, k, size)?;
            Ok(Value::Int(bv_sint(&bv[k..k + size], little)))
        }
        "bytevector-uint-set!" => {
            arity(name, args, 5)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let n = want_exact_int(name, &args[2])?;
            let little = want_endianness(name, &args[3])?;
            let size = want_size(name, &args[4])?;
            let bytes = uint_to_bv(name, &n, size, little)?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, size)?;
                bv[k..k + size].copy_from_slice(&bytes);
            }
            Ok(Value::Unspecified)
        }
        "bytevector-sint-set!" => {
            arity(name, args, 5)?;
            let b = want_bytevector(name, &args[0])?;
            let k = want_usize(name, &args[1])?;
            let n = want_exact_int(name, &args[2])?;
            let little = want_endianness(name, &args[3])?;
            let size = want_size(name, &args[4])?;
            let bytes = sint_to_bv(name, &n, size, little)?;
            {
                let mut bv = b.borrow_mut();
                want_range(name, &bv, k, size)?;
                bv[k..k + size].copy_from_slice(&bytes);
            }
            Ok(Value::Unspecified)
        }
        "bytevector->u8-list" => {
            arity(name, args, 1)?;
            let b = want_bytevector(name, &args[0])?;
            let items: Vec<Value> = b
                .borrow()
                .iter()
                .map(|&x| Value::Int(BigInt::from(x)))
                .collect();
            Ok(list_from_vec(items))
        }
        "u8-list->bytevector" => {
            arity(name, args, 1)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| format!("{}: not a proper list", name))?;
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(want_octet(name, &it)?);
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "bytevector->uint-list" | "bytevector->sint-list" => {
            arity(name, args, 3)?;
            let signed = name == "bytevector->sint-list";
            let b = want_bytevector(name, &args[0])?;
            let little = want_endianness(name, &args[1])?;
            let size = want_size(name, &args[2])?;
            let bv = b.borrow();
            if bv.len() % size != 0 {
                return Err(format!(
                    "{}: bytevector length {} is not a multiple of {}",
                    name,
                    bv.len(),
                    size
                ));
            }
            let items: Vec<Value> = bv
                .chunks(size)
                .map(|c| {
                    Value::Int(if signed {
                        bv_sint(c, little)
                    } else {
                        bv_uint(c, little)
                    })
                })
                .collect();
            Ok(list_from_vec(items))
        }
        "uint-list->bytevector" | "sint-list->bytevector" => {
            arity(name, args, 3)?;
            let items =
                proper_list(&args[0]).ok_or_else(|| format!("{}: not a proper list", name))?;
            let little = want_endianness(name, &args[1])?;
            let size = want_size(name, &args[2])?;
            let signed = name == "sint-list->bytevector";
            let mut out = Vec::with_capacity(items.len() * size);
            for it in items {
                let n = want_exact_int(name, &it)?;
                let bytes = if signed {
                    sint_to_bv(name, &n, size, little)?
                } else {
                    uint_to_bv(name, &n, size, little)?
                };
                out.extend_from_slice(&bytes);
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "bytevector-u16-ref" => fixed_ref(name, args, 2, false, false),
        "bytevector-s16-ref" => fixed_ref(name, args, 2, true, false),
        "bytevector-u16-set!" => fixed_set(name, args, 2, false, false),
        "bytevector-s16-set!" => fixed_set(name, args, 2, true, false),
        "bytevector-u16-native-ref" => fixed_ref(name, args, 2, false, true),
        "bytevector-s16-native-ref" => fixed_ref(name, args, 2, true, true),
        "bytevector-u16-native-set!" => fixed_set(name, args, 2, false, true),
        "bytevector-s16-native-set!" => fixed_set(name, args, 2, true, true),
        "bytevector-u32-ref" => fixed_ref(name, args, 4, false, false),
        "bytevector-s32-ref" => fixed_ref(name, args, 4, true, false),
        "bytevector-u32-set!" => fixed_set(name, args, 4, false, false),
        "bytevector-s32-set!" => fixed_set(name, args, 4, true, false),
        "bytevector-u32-native-ref" => fixed_ref(name, args, 4, false, true),
        "bytevector-s32-native-ref" => fixed_ref(name, args, 4, true, true),
        "bytevector-u32-native-set!" => fixed_set(name, args, 4, false, true),
        "bytevector-s32-native-set!" => fixed_set(name, args, 4, true, true),
        "bytevector-u64-ref" => fixed_ref(name, args, 8, false, false),
        "bytevector-s64-ref" => fixed_ref(name, args, 8, true, false),
        "bytevector-u64-set!" => fixed_set(name, args, 8, false, false),
        "bytevector-s64-set!" => fixed_set(name, args, 8, true, false),
        "bytevector-u64-native-ref" => fixed_ref(name, args, 8, false, true),
        "bytevector-s64-native-ref" => fixed_ref(name, args, 8, true, true),
        "bytevector-u64-native-set!" => fixed_set(name, args, 8, false, true),
        "bytevector-s64-native-set!" => fixed_set(name, args, 8, true, true),
        "bytevector-ieee-single-ref" => ieee_ref(name, args, 4, false),
        "bytevector-ieee-single-native-ref" => ieee_ref(name, args, 4, true),
        "bytevector-ieee-double-ref" => ieee_ref(name, args, 8, false),
        "bytevector-ieee-double-native-ref" => ieee_ref(name, args, 8, true),
        "bytevector-ieee-single-set!" => ieee_set(name, args, 4, false),
        "bytevector-ieee-single-native-set!" => ieee_set(name, args, 4, true),
        "bytevector-ieee-double-set!" => ieee_set(name, args, 8, false),
        "bytevector-ieee-double-native-set!" => ieee_set(name, args, 8, true),
        "string->utf8" => {
            arity(name, args, 1)?;
            let s = want_str(name, &args[0])?.borrow().clone();
            Ok(Value::Bytevector(Rc::new(RefCell::new(s.into_bytes()))))
        }
        "utf8->string" => {
            arity(name, args, 1)?;
            let b = want_bytevector(name, &args[0])?;
            let bv = b.borrow();
            Ok(make_string(String::from_utf8_lossy(&bv).into_owned()))
        }
        "string->utf16" | "string->utf32" => {
            arity_range(name, args, 1, 2)?;
            let s = want_str(name, &args[0])?.borrow().clone();
            let little = if args.len() == 2 {
                want_endianness(name, &args[1])?
            } else {
                false
            };
            let mut out = Vec::new();
            if name == "string->utf16" {
                for u in s.encode_utf16() {
                    out.extend_from_slice(&if little {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    });
                }
            } else {
                for c in s.chars() {
                    let u = c as u32;
                    out.extend_from_slice(&if little {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    });
                }
            }
            Ok(Value::Bytevector(Rc::new(RefCell::new(out))))
        }
        "utf16->string" => {
            arity_range(name, args, 2, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let bv = b.borrow().clone();
            let mut little = want_endianness(name, &args[1])?;
            let mandatory = args.len() == 3 && !matches!(&args[2], Value::Bool(false));
            // Optional BOM decides the byte order when it is not mandatory.
            let mut start = 0;
            if !mandatory && bv.len() >= 2 {
                if bv[0] == 0xFE && bv[1] == 0xFF {
                    little = false;
                    start = 2;
                } else if bv[0] == 0xFF && bv[1] == 0xFE {
                    little = true;
                    start = 2;
                }
            }
            if (bv.len() - start) % 2 != 0 {
                return Err(format!("{}: odd byte count", name));
            }
            let units: Vec<u16> = bv[start..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| {
                    if little {
                        u16::from_le_bytes([c[0], c[1]])
                    } else {
                        u16::from_be_bytes([c[0], c[1]])
                    }
                })
                .collect();
            Ok(make_string(String::from_utf16_lossy(&units)))
        }
        "utf32->string" => {
            arity_range(name, args, 2, 3)?;
            let b = want_bytevector(name, &args[0])?;
            let bv = b.borrow().clone();
            let mut little = want_endianness(name, &args[1])?;
            let mandatory = args.len() == 3 && !matches!(&args[2], Value::Bool(false));
            let mut start = 0;
            if !mandatory && bv.len() >= 4 {
                if bv[0] == 0x00 && bv[1] == 0x00 && bv[2] == 0xFE && bv[3] == 0xFF {
                    little = false;
                    start = 4;
                } else if bv[0] == 0xFF && bv[1] == 0xFE && bv[2] == 0x00 && bv[3] == 0x00 {
                    little = true;
                    start = 4;
                }
            }
            if (bv.len() - start) % 4 != 0 {
                return Err(format!("{}: byte count not a multiple of 4", name));
            }
            let mut s = String::new();
            for c in bv[start..].as_chunks::<4>().0 {
                let u = if little {
                    u32::from_le_bytes([c[0], c[1], c[2], c[3]])
                } else {
                    u32::from_be_bytes([c[0], c[1], c[2], c[3]])
                };
                s.push(char::from_u32(u).unwrap_or('\u{FFFD}'));
            }
            Ok(make_string(s))
        }
        _ => Err(format!("unbound variable: {}", name)),
    }
}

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
fn cxr_dispatch(name: &str, args: &[Value]) -> Result<State, String> {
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
        Err(format!("unbound variable: {}", name))
    }
}

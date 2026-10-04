//! Jupyter 风格的交互式 REPL。
//!
//! 特性：`In [n]:` / `Out[n]:` 计数提示符、多行编辑（Validator 判定输入
//! 完整性，括号未闭合时回车在同一缓冲内续行，可跨行修改，历史按整个输入
//! 召回）、ANSI 颜色（非 TTY 自动关闭）、语法高亮（注释/字符串/数字/特殊
//! 形式/已绑定符号，默认开启，`--no-highlight` 关闭）、rustyline 提供的
//! Tab 补全（内建过程 + 全局环境中用户 define 的符号 + 特殊形式，动态
//! 读取）、历史记录持久化、Ctrl-C 丢弃当前输入不退出、Ctrl-D / `(exit)`
//! 退出。
//!
//! 文件执行模式不走这里（见 main.rs）。

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::rc::Rc;

use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{Context, Editor, Helper};

use crate::dialect::Dialect;
use crate::env::{resolve, Env, Meaning};
use crate::eval;
use crate::number;
use crate::printer::write_to_string;
use crate::reader::{self, ReadError};
use crate::value::{intern, list_from_vec, list_to_vec, sym_str, Sym, Value};

// ---------------------------------------------------------------------------
// 纯逻辑部分（可单元测试）

/// 一段输入文本的状态：能否直接求值，还是需要续行。
pub enum InputStatus {
    /// 可以求值（含解析出的全部 datum）。
    Complete(Vec<Value>),
    /// datum 未写完（括号/字符串未闭合），需要续行。
    Incomplete,
    /// 词法错误，应当报告并丢弃。
    Error(String),
}

pub fn check_input(src: &str) -> InputStatus {
    check_input_with(src, Dialect::R5rs)
}

/// `check_input` for the REPL's current dialect.
pub fn check_input_with(src: &str, dialect: Dialect) -> InputStatus {
    match reader::read_all_strict_with(src, reader::ReadOptions::for_dialect(dialect)) {
        Ok(forms) => InputStatus::Complete(forms),
        Err(ReadError::Eof) => InputStatus::Incomplete,
        Err(ReadError::Msg(m)) => InputStatus::Error(m),
    }
}

/// rustyline Validator 的判定逻辑：只有完整输入才放行；括号未闭合时回车
/// 在同一缓冲内续行（多行编辑，可跨行修改，历史按整个输入召回）；
/// 词法错误提示但不放行，可直接继续编辑修正（Ctrl-C 丢弃）。
#[cfg(test)]
fn validate_input(src: &str) -> ValidationResult {
    validate_input_with(src, Dialect::R5rs)
}

fn validate_input_with(src: &str, dialect: Dialect) -> ValidationResult {
    if src.trim().is_empty() {
        return ValidationResult::Valid(None);
    }
    match reader::read_all_strict_with(src, reader::ReadOptions::for_dialect(dialect)) {
        Ok(_) => ValidationResult::Valid(None),
        Err(ReadError::Eof) => ValidationResult::Incomplete,
        Err(ReadError::Msg(m)) => ValidationResult::Invalid(Some(format!("read error: {}", m))),
    }
}

/// `(exit)` 是 REPL 内建的退出指令（不经过求值器）。
fn is_exit_form(v: &Value) -> bool {
    if let Value::Pair(p) = v {
        let b = p.borrow();
        matches!(&b.0, Value::Symbol(s) if sym_str(*s) == "exit") && b.1.is_nil()
    } else {
        false
    }
}

/// 识别顶层 `(load "path")` 形式，返回其中的路径字符串。
fn load_path_of(v: &Value) -> Option<String> {
    let (items, tail) = list_to_vec(v)?;
    if items.len() == 2 && tail.is_nil() {
        if let (Value::Symbol(s), Value::Str(path)) = (&items[0], &items[1]) {
            if sym_str(*s) == "load" {
                return Some(path.borrow().clone());
            }
        }
    }
    None
}

/// 识别顶层 `(time expr)` 形式，返回待计时的内部表达式。
fn time_form_of(v: &Value) -> Option<Value> {
    let (items, tail) = list_to_vec(v)?;
    if items.len() == 2 && tail.is_nil() {
        if let Value::Symbol(s) = &items[0] {
            if sym_str(*s) == "time" {
                return Some(items[1].clone());
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// (view ...)：REPL 层的代码查看指令（高亮打印，不求值）

/// view 的三种目标：全部定义 / 文件 / 单个定义。
pub enum ViewReq {
    All,
    File(String),
    Name(Sym),
}

/// 识别 `(view)` / `(view "path")` / `(view 'name)`。
fn view_form_of(v: &Value) -> Option<ViewReq> {
    let (items, tail) = list_to_vec(v)?;
    if !tail.is_nil() {
        return None;
    }
    match &items.first() {
        Some(Value::Symbol(s)) if sym_str(*s) == "view" => {}
        _ => return None,
    }
    match items.len() {
        1 => Some(ViewReq::All),
        2 => match &items[1] {
            Value::Str(path) => Some(ViewReq::File(path.borrow().clone())),
            // (view 'name)
            Value::Pair(_) => {
                let (q, qtail) = list_to_vec(&items[1])?;
                if q.len() == 2 && qtail.is_nil() {
                    if let (Value::Symbol(qm), Value::Symbol(name)) = (&q[0], &q[1]) {
                        if sym_str(*qm) == "quote" {
                            return Some(ViewReq::Name(*name));
                        }
                    }
                }
                None
            }
            _ => None,
        },
        _ => None,
    }
}

/// 提取顶层 define/define-syntax 定义的名字。
fn defined_name(f: &Value) -> Option<Sym> {
    let (items, tail) = list_to_vec(f)?;
    if items.len() < 2 || !tail.is_nil() {
        return None;
    }
    match &items[0] {
        Value::Symbol(s) if matches!(sym_str(*s).as_str(), "define" | "define-syntax") => {}
        _ => return None,
    }
    match &items[1] {
        // (define name ...)
        Value::Symbol(s) => Some(*s),
        // (define (name args...) ...)
        Value::Pair(p) => match &p.borrow().0 {
            Value::Symbol(s) => Some(*s),
            _ => None,
        },
        _ => None,
    }
}

/// 高亮打印一段源码；非 TTY 原样输出。
fn print_highlighted(src: &str, env: &Rc<Env>, colors: Colors) {
    for line in src.lines() {
        if colors.0 {
            println!("{}", highlight_line(line, env));
        } else {
            println!("{}", line);
        }
    }
}

/// 执行 (view ...)。defs 是本会话求值成功的顶层定义（名字, pretty-print 文本）。
fn handle_view(req: ViewReq, defs: &[(Sym, String)], env: &Rc<Env>, colors: Colors) {
    match req {
        ViewReq::File(path) => match std::fs::read_to_string(&path) {
            Ok(content) => print_highlighted(content.trim_end(), env, colors),
            Err(e) => println!("{}", colors.error(&format!("Error: view: {}: {}", path, e))),
        },
        ViewReq::All => {
            for (_, src) in defs {
                print_highlighted(src, env, colors);
            }
            // require 的模块函数等：有绑定但没记录源码，列名字附注
            let extra = untracked_names(env, defs);
            if defs.is_empty() && extra.is_empty() {
                println!("; no definitions yet");
            } else if !extra.is_empty() {
                println!("; also defined (source not recorded): {}", extra.join(" "));
            }
        }
        ViewReq::Name(name) => {
            let mut found = false;
            for (n2, src) in defs {
                if *n2 == name {
                    print_highlighted(src, env, colors);
                    found = true;
                }
            }
            if !found {
                if matches!(resolve(env, name), Meaning::Var(_) | Meaning::Macro(_)) {
                    println!("; no recorded source for {}", sym_str(name));
                } else {
                    println!("; no definition for {}", sym_str(name));
                }
            }
        }
    }
}

/// 全局环境里有绑定但 (view) 未记录源码的名字（require 的模块函数等）。
fn untracked_names(env: &Rc<Env>, defs: &[(Sym, String)]) -> Vec<String> {
    let mut root = env.clone();
    while let Some(p) = root.parent.clone() {
        root = p;
    }
    let tracked: HashSet<Sym> = defs.iter().map(|(d, _)| *d).collect();
    let mut out: Vec<String> = Vec::new();
    for (s, loc) in root.vars.borrow().iter() {
        let name = sym_str(*s);
        if name.contains(' ') {
            continue; // 宏展开产生的重命名符号
        }
        if matches!(&*loc.borrow(), Value::Primitive(_)) {
            continue; // 内建过程
        }
        if tracked.contains(s) {
            continue;
        }
        out.push(name);
    }
    out.sort();
    out
}

/// 顶层 load 成功后，把文件里的顶层 define 也纳入 (view) 记录。
fn record_file_defs(path: &str, dialect: Dialect, defs: &mut Vec<(Sym, String)>) {
    let Ok(content) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(forms) =
        reader::read_all_strict_with(&content, reader::ReadOptions::for_dialect(dialect))
    else {
        return;
    };
    for f in &forms {
        if let Some(name) = defined_name(f) {
            let src = crate::printer::pretty_to_string(f);
            defs.retain(|(n2, _)| *n2 != name);
            defs.push((name, src));
        }
    }
}

// ---------------------------------------------------------------------------
// (unload "path") / (reload "path")：命名空间回滚
//
// 只回滚绑定表：load 前快照被覆盖的旧绑定，unload 时删除新绑定、恢复旧
// 绑定（变量与宏两张表都处理）。文件里的副作用（set! 已有变量、I/O）无法
// 撤销——与 Clojure tools.namespace 的 refresh 语义一致，见
// docs/extensions.md。

/// 一次顶层 load 的快照：文件定义的名字 + 它们覆盖前的旧绑定。
/// 注意必须存值的克隆而不是 location 的 Rc：define 重定义是原地更新同一
/// 个 location，存 Rc 的话快照会跟着 load 一起被改掉。
struct LoadRecord {
    names: Vec<Sym>,
    saved_vars: Vec<(Sym, Option<Value>)>,
    saved_macros: Vec<(Sym, Option<Rc<crate::syntax_rules::Transformer>>)>,
}

fn global_root(env: &Rc<Env>) -> Rc<Env> {
    let mut root = env.clone();
    while let Some(p) = root.parent.clone() {
        root = p;
    }
    root
}

/// 识别 `(unload "path")` / `(reload "path")`，返回 (是否 reload, 路径)。
fn unload_form_of(v: &Value) -> Option<(bool, String)> {
    let (items, tail) = list_to_vec(v)?;
    if items.len() == 2 && tail.is_nil() {
        if let (Value::Symbol(s), Value::Str(path)) = (&items[0], &items[1]) {
            match sym_str(*s).as_str() {
                "unload" => return Some((false, path.borrow().clone())),
                "reload" => return Some((true, path.borrow().clone())),
                _ => {}
            }
        }
    }
    None
}

/// 文件里顶层 define/define-syntax 的名字（解析失败按空表处理）。
fn file_define_names(path: &str, dialect: Dialect) -> Vec<Sym> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(forms) =
        reader::read_all_strict_with(&content, reader::ReadOptions::for_dialect(dialect))
    else {
        return Vec::new();
    };
    forms.iter().filter_map(defined_name).collect()
}

/// load 前快照这些名字的现有绑定（变量/宏两张表，存值克隆）。
fn snapshot_bindings(env: &Rc<Env>, names: Vec<Sym>) -> LoadRecord {
    let root = global_root(env);
    let saved_vars = names
        .iter()
        .map(|n| {
            (
                *n,
                root.vars.borrow().get(n).map(|loc| loc.borrow().clone()),
            )
        })
        .collect();
    let saved_macros = names
        .iter()
        .map(|n| (*n, root.macros.borrow().get(n).cloned()))
        .collect();
    LoadRecord {
        names,
        saved_vars,
        saved_macros,
    }
}

/// 回滚一次 load：删除新绑定、恢复旧绑定，并清掉 (view) 的记录。
fn unload_file(
    path: &str,
    env: &Rc<Env>,
    loads: &mut HashMap<String, LoadRecord>,
    defs: &mut Vec<(Sym, String)>,
) -> Result<usize, String> {
    let Some(rec) = loads.remove(path) else {
        return Err(format!("unload: {} 没有加载记录", path));
    };
    let root = global_root(env);
    for (name, old) in rec.saved_vars {
        match old {
            Some(v) => {
                root.vars
                    .borrow_mut()
                    .insert(name, Rc::new(RefCell::new(v)));
            }
            None => {
                root.vars.borrow_mut().remove(&name);
            }
        }
    }
    for (name, old) in rec.saved_macros {
        match old {
            Some(t) => {
                root.macros.borrow_mut().insert(name, t);
            }
            None => {
                root.macros.borrow_mut().remove(&name);
            }
        }
    }
    let n = rec.names.len();
    defs.retain(|(d, _)| !rec.names.contains(d));
    Ok(n)
}

/// 补全词表：全局环境里的变量与宏（过滤掉宏展开产生的重命名符号，
/// 它们的名字带空格、用户敲不出来），加上内建特殊形式关键字。
pub fn completion_words(env: &Rc<Env>) -> Vec<String> {
    // 走到根帧（全局环境），REPL 的 define 都落在那里。
    let mut root = env.clone();
    while let Some(p) = root.parent.clone() {
        root = p;
    }
    let mut words: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut collect = |s: Sym| {
        let name = sym_str(s);
        if !name.contains(' ') && seen.insert(name.clone()) {
            words.push(name);
        }
    };
    for s in root.vars.borrow().keys() {
        collect(*s);
    }
    for s in root.macros.borrow().keys() {
        collect(*s);
    }
    // 内建特殊形式关键字直接复用 env.rs 的 KEYWORDS（与 is_keyword 同一张表），
    // 另补 KEYWORDS 不覆盖的语法关键字 unquote/else/=>。
    for kw in crate::env::KEYWORDS
        .iter()
        .chain(["unquote", "else", "=>"].iter())
    {
        collect(crate::value::intern(kw));
    }
    words.sort();
    words
}

/// 找到一行中光标前的"当前词元"起点（补全替换区间用）。
pub fn token_start(line: &str, pos: usize) -> usize {
    line[..pos]
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '\'' | '`' | ',' | '"'))
        .map(|i| i + 1)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 颜色（非 TTY 自动关闭）

#[derive(Clone, Copy)]
struct Colors(bool);

impl Colors {
    fn paint(&self, code: &str, s: &str) -> String {
        if self.0 {
            format!("\x1b[{}m{}\x1b[0m", code, s)
        } else {
            s.to_string()
        }
    }
    fn in_prompt(&self, n: usize) -> String {
        self.paint("1;32", &format!("In [{}]:", n)) + " "
    }
    fn cont_prompt(&self, n: usize) -> String {
        // 与 "In [n]: " 等宽右对齐
        let width = format!("In [{}]: ", n).len();
        self.paint("32", &format!("{:>width$}", "....:", width = width - 1)) + " "
    }
    fn out_tag(&self, n: usize) -> String {
        self.paint("1;36", &format!("Out[{}]:", n)) + " "
    }
    fn error(&self, msg: &str) -> String {
        self.paint("1;31", msg)
    }
    fn result(&self, v: &Value) -> String {
        let s = write_to_string(v);
        match v {
            // 字符串/字符用黄色，与其它 datum 区分
            Value::Str(_) | Value::Char(_) => self.paint("33", &s),
            _ => s,
        }
    }
}

// ---------------------------------------------------------------------------
// 语法高亮（仅交互模式；可用 --no-highlight 关闭）
//
// 逐字符扫描输入行并插入 ANSI 颜色。词法刻意与 reader 解耦：高亮只是
// 视觉提示，即使个别 token 判错也不影响求值。

const HL_RESET: &str = "\x1b[0m";

fn hl_paint(out: &mut String, code: &str, s: &str) {
    out.push_str("\x1b[");
    out.push_str(code);
    out.push('m');
    out.push_str(s);
    out.push_str(HL_RESET);
}

/// 高亮一行源码。配色：注释/括号 灰、字符串 绿、数字/布尔/字符 黄、
/// 特殊形式 品红、已绑定符号 青、quote 系列 品红。
fn highlight_line(line: &str, env: &Rc<Env>) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ';' => {
                hl_paint(&mut out, "90", &chars[i..].iter().collect::<String>());
                break;
            }
            '"' => {
                let start = i;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1; // 跳过转义字符
                    }
                    i += 1;
                }
                if i < chars.len() {
                    i += 1; // 收尾引号
                }
                hl_paint(&mut out, "32", &chars[start..i].iter().collect::<String>());
            }
            '(' | ')' => {
                hl_paint(&mut out, "90", &c.to_string());
                i += 1;
            }
            '\'' | '`' | ',' => {
                hl_paint(&mut out, "35", &c.to_string());
                i += 1;
            }
            c if c.is_whitespace() => {
                out.push(c);
                i += 1;
            }
            _ => {
                let start = i;
                while i < chars.len()
                    && !chars[i].is_whitespace()
                    && !matches!(chars[i], '(' | ')' | ';' | '"' | '\'' | '`' | ',')
                {
                    i += 1;
                }
                let tok: String = chars[start..i].iter().collect();
                highlight_token(&mut out, &tok, env);
            }
        }
    }
    out
}

fn highlight_token(out: &mut String, tok: &str, env: &Rc<Env>) {
    if number::parse_number(tok).is_some() || tok == "#t" || tok == "#f" {
        hl_paint(out, "33", tok); // 数字、布尔
        return;
    }
    if tok.starts_with("#\\") {
        hl_paint(out, "33", tok); // 字符字面量
        return;
    }
    // reader 会把标识符折叠为小写，查环境前保持一致
    let sym = intern(&tok.to_lowercase());
    if is_repl_command(sym) {
        hl_paint(out, "35", tok); // REPL 层伪指令按特殊形式配色
        return;
    }
    // 与求值器同一套解析逻辑（resolve 逐帧先查变量再查宏，最后内建关键字）
    match resolve(env, sym) {
        Meaning::Macro(_) | Meaning::Keyword(_) => hl_paint(out, "35", tok), // 特殊形式/宏
        Meaning::Var(_) => hl_paint(out, "36", tok), // 已绑定符号（内建过程/用户定义）
        Meaning::Unbound => out.push_str(tok),
    }
}

/// REPL 层伪指令（不经求值器）：hint/高亮把它们当作已解析，避免误报。
const REPL_COMMANDS: &[&str] = &["time", "view", "exit", "unload", "reload"];

fn is_repl_command(s: Sym) -> bool {
    REPL_COMMANDS.iter().any(|c| sym_str(s) == *c)
}

// ---------------------------------------------------------------------------
// rustyline 补全器

struct SchemeHelper {
    env: Rc<Env>,
    highlight: bool,
    hint: bool,
}

impl Completer for SchemeHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let start = token_start(line, pos);
        let prefix = &line[start..pos];
        let mut out = Vec::new();
        if !prefix.is_empty() {
            for w in completion_words(&self.env) {
                if w.starts_with(prefix) && w != prefix {
                    out.push(Pair {
                        display: w.clone(),
                        replacement: w,
                    });
                }
            }
        }
        Ok((start, out))
    }
}

impl Hinter for SchemeHelper {
    type Hint = String;

    /// 实时错误提示：词法错误 + 顶层未绑定符号。未闭合属正常输入过程，
    /// 不打扰。光标后灰色文字，不改文本本身。（--no-hint 关闭）
    fn hint(&self, line: &str, _pos: usize, _ctx: &Context) -> Option<String> {
        if !self.hint || line.trim().is_empty() {
            return None;
        }
        let opts = reader::ReadOptions::for_dialect(self.env.dialect());
        match reader::read_all_strict_with(line, opts) {
            Err(ReadError::Msg(m)) => Some(format!("  read error: {}", m)),
            Err(ReadError::Eof) => None,
            Ok(forms) => unbound_hint(&forms, &self.env),
        }
    }
}

/// 顶层裸符号或顶层组合的头符号，如果既不是特殊形式/宏也不是全局变量，
/// 求值必然报 unbound variable——提前提示。这是精确检查：顶层头位置的
/// 符号只能在全局环境解析，不涉及局部作用域。不递归进 body（lambda/let
/// 内部的局部绑定需要完整静态分析，不做）。同一输入里前面 define 的名字
/// 视为已定义，避免误报。
fn unbound_hint(forms: &[Value], env: &Rc<Env>) -> Option<String> {
    let defined_here: Vec<Sym> = forms.iter().filter_map(defined_name).collect();
    for f in forms {
        let sym = match f {
            Value::Symbol(s) => Some(*s),
            Value::Pair(p) => match &p.borrow().0 {
                Value::Symbol(s) => Some(*s),
                _ => None,
            },
            _ => None,
        };
        if let Some(s) = sym {
            // REPL 层伪指令（time/view/exit）不经求值器，豁免检查
            let known = !matches!(resolve(env, s), Meaning::Unbound)
                || defined_here.contains(&s)
                || is_repl_command(s);
            if !known {
                return Some(format!("  unbound variable: {}", sym_str(s)));
            }
        }
    }
    None
}
impl Highlighter for SchemeHelper {
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        if self.highlight {
            Cow::Owned(highlight_line(line, &self.env))
        } else {
            Cow::Borrowed(line)
        }
    }
    fn highlight_char(&self, _line: &str, _pos: usize, _forced: bool) -> bool {
        self.highlight
    }
    // 错误提示用暗灰色，与正文区分
    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[90m{}\x1b[0m", hint))
    }
}
impl Validator for SchemeHelper {
    fn validate(&self, ctx: &mut ValidationContext) -> rustyline::Result<ValidationResult> {
        Ok(validate_input_with(ctx.input(), self.env.dialect()))
    }
}
impl Helper for SchemeHelper {}

fn history_file() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("scheme-rs").join("history"));
        }
    }
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".scheme-rs_history"))
}

// ---------------------------------------------------------------------------
// 求值与打印

/// 兜底：解释器内部的任何 panic 都降级为普通错误，REPL 不退出。
/// panic hook（见 run）会在 stderr 留下位置信息，便于报告 bug。
/// 文件执行模式（main.rs）也复用同一层兜底。
pub fn catch_internal<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|p| {
        let msg = if let Some(s) = p.downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = p.downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".into()
        };
        format!("internal error (this is a bug, please report): {}", msg)
    })
}

/// 求值一个完整输入里的全部 datum；返回最后一个非 unspecified 的结果。
/// 出错时打印（红色）并中止本单元剩余 datum，与 Jupyter 单元行为一致。
/// defs 累积本会话求值成功的顶层 define/define-syntax，供 (view) 使用；
/// loads 记录顶层 load 的绑定快照，供 (unload)/(reload) 回滚。
/// 返回 true 表示求值到 (exit)：主循环应当 break（走统一收尾路径，
/// 如保存历史），而不是在这里直接退出进程。
fn eval_forms(
    forms: &[Value],
    env: &Rc<Env>,
    colors: Colors,
    n: usize,
    defs: &mut Vec<(Sym, String)>,
    loads: &mut HashMap<String, LoadRecord>,
) -> bool {
    let mut last: Option<Value> = None;
    for f in forms {
        // (exit) 是 REPL 内建退出指令（不经求值器）：逐条求值到它时才退出，
        // 之前的 form 照常求值，之后的不再执行
        if is_exit_form(f) {
            println!("bye~");
            return true;
        }
        // REPL 层的 (view ...)：高亮查看代码，不求值
        if let Some(req) = view_form_of(f) {
            handle_view(req, defs, env, colors);
            continue;
        }
        // REPL 层的 (unload "path") / (reload "path")：回滚/重载一次 load
        if let Some((is_reload, path)) = unload_form_of(f) {
            if !is_reload {
                match unload_file(&path, env, loads, defs) {
                    Ok(n) => println!("; unloaded {} ({} definitions)", path, n),
                    Err(e) => println!(
                        "{}",
                        colors.error(&format!("Error: {}", crate::error::strip(&e)))
                    ),
                }
                continue;
            }
            // reload：先回滚旧绑定（没有记录也能直接加载），再走正常 load
            let _ = unload_file(&path, env, loads, defs);
            let names = file_define_names(&path, env.dialect());
            let snap = snapshot_bindings(env, names);
            let load_form = list_from_vec(vec![
                Value::sym("load"),
                Value::Str(Rc::new(RefCell::new(path.clone()))),
            ]);
            match catch_internal(|| eval::eval_program(vec![load_form], env)) {
                Ok(Ok(_)) => {
                    println!("; reloaded {}", path);
                    record_file_defs(&path, env.dialect(), defs);
                    loads.insert(path, snap);
                }
                Ok(Err(e)) | Err(e) => {
                    // 即使中途出错也保留快照，之后仍可 unload 回滚部分定义
                    loads.insert(path, snap);
                    println!(
                        "{}",
                        colors.error(&format!("Error: {}", crate::error::strip(&e)))
                    );
                    return false;
                }
            }
            continue;
        }
        // REPL 层的 (time expr)：只包裹顶层表达式计时，不是求值器的特殊形式
        let (target, timing) = match time_form_of(f) {
            Some(inner) => (inner, true),
            None => (f.clone(), false),
        };
        // 顶层 load 的绑定快照必须在求值前（旧绑定随后就被覆盖了）。
        // 检测对象是实际求值的 target：(time (load "x")) 的内层也是 load。
        let pending = load_path_of(&target).map(|p| {
            (
                p.clone(),
                snapshot_bindings(env, file_define_names(&p, env.dialect())),
            )
        });
        let t0 = std::time::Instant::now();
        match catch_internal(|| eval::eval_program(vec![target], env)) {
            Ok(Ok(v)) => {
                if timing {
                    println!("; time: {:.3} ms", t0.elapsed().as_secs_f64() * 1000.0);
                }
                // 顶层 load 成功时打印确认；文件里的 define 纳入 (view) 记录，
                // 绑定快照入 loads 供 unload/reload 回滚
                if let Some((path, snap)) = pending {
                    println!("; loaded {}", path);
                    record_file_defs(&path, env.dialect(), defs);
                    loads.insert(path, snap);
                }
                // 记录顶层定义（重定义同名则更新），供 (view) 查看
                if let Some(name) = defined_name(f) {
                    let src = crate::printer::pretty_to_string(f);
                    defs.retain(|(n2, _)| *n2 != name);
                    defs.push((name, src));
                }
                if !matches!(v, Value::Unspecified) {
                    last = Some(v);
                }
            }
            Ok(Err(e)) | Err(e) => {
                // load 中途出错：也保留快照，之后可 unload 回滚部分定义
                if let Some((path, snap)) = pending {
                    loads.insert(path, snap);
                }
                println!(
                    "{}",
                    colors.error(&format!("Error: {}", crate::error::strip(&e)))
                );
                return false;
            }
        }
    }
    if let Some(v) = last {
        println!("{}{}", colors.out_tag(n), colors.result(&v));
    }
    false
}

fn print_banner() {
    println!(
        "scheme-rs {} — R5RS Scheme interpreter",
        env!("CARGO_PKG_VERSION")
    );
    println!("exit: (exit) or Ctrl-D; Ctrl-C clears the current input");
}

// ---------------------------------------------------------------------------
// 主入口

pub fn run(env: &Rc<Env>, highlight: bool, hint: bool) {
    // panic 会被 catch_internal 降级为普通错误；hook 只留一行位置信息，
    // 替换默认的 "thread 'main' panicked" 长输出（看起来像崩溃）
    std::panic::set_hook(Box::new(|info| {
        if let Some(loc) = info.location() {
            eprintln!(
                "note: internal panic at {} (this is a bug, please report)",
                loc
            );
        }
    }));
    if std::io::stdin().is_terminal() {
        run_interactive(env, highlight, hint);
    } else {
        // 管道/重定向：无颜色、无行编辑，逐行读取
        run_plain(env);
    }
}

fn run_interactive(env: &Rc<Env>, highlight: bool, hint: bool) {
    let colors = Colors(true);
    print_banner();
    let helper = SchemeHelper {
        env: env.clone(),
        highlight,
        hint,
    };
    let mut rl = match Editor::new() {
        Ok(mut e) => {
            e.set_helper(Some(helper));
            e
        }
        Err(_) => {
            run_plain(env);
            return;
        }
    };
    let hist = history_file();
    if let Some(p) = &hist {
        let _ = rl.load_history(p);
    }

    let mut n = 1usize;
    let mut defs: Vec<(Sym, String)> = Vec::new(); // 本会话的定义，供 (view)
    let mut loads: HashMap<String, LoadRecord> = HashMap::new(); // load 快照，供 (unload)/(reload)
                                                                 // Validator 保证 readline 返回时输入已是完整 datum（括号未闭合时回车
                                                                 // 在同一缓冲内续行，多行整体编辑、整体进历史）
    loop {
        let prompt = colors.in_prompt(n);
        match rl.readline(&prompt) {
            Ok(line) => {
                if line.trim().is_empty() {
                    continue;
                }
                let _ = rl.add_history_entry(line.as_str());
                let status = match catch_internal(|| check_input_with(&line, env.dialect())) {
                    Ok(s) => s,
                    Err(e) => InputStatus::Error(e),
                };
                match status {
                    InputStatus::Complete(forms) => {
                        // (exit)：break 后走下面统一的 save_history 收尾
                        if eval_forms(&forms, env, colors, n, &mut defs, &mut loads) {
                            break;
                        }
                        n += 1;
                    }
                    // Validator 已拦截这两类，理论上到不了；兜底报告即可
                    InputStatus::Incomplete => {
                        println!("{}", colors.error("Read error: unexpected eof"));
                    }
                    InputStatus::Error(m) => {
                        println!("{}", colors.error(&format!("Read error: {}", m)));
                    }
                }
            }
            Err(ReadlineError::Interrupted) => {
                // Ctrl-C：丢弃当前输入，不退出
                println!("^C");
                continue;
            }
            Err(ReadlineError::Eof) => break,
            Err(_) => break,
        }
    }
    if let Some(p) = &hist {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = rl.save_history(p);
    }
}

/// 非 TTY 退化模式：保留 Jupyter 风格提示与续行判断，无颜色无行编辑。
/// 提示符打到 stderr，避免污染管道里的 stdout 数据（Out[n]: 结果仍在 stdout）。
fn run_plain(env: &Rc<Env>) {
    use std::io::Write as _;
    let colors = Colors(false);
    let stdin = std::io::stdin();
    let mut n = 1usize;
    let mut buffer = String::new();
    let mut defs: Vec<(Sym, String)> = Vec::new(); // 本会话的定义，供 (view)
    let mut loads: HashMap<String, LoadRecord> = HashMap::new(); // load 快照，供 (unload)/(reload)
    loop {
        if buffer.is_empty() {
            eprint!("{}", colors.in_prompt(n));
        } else {
            eprint!("{}", colors.cont_prompt(n));
        }
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        match stdin.read_line(&mut line) {
            Ok(0) => {
                eprintln!();
                return;
            }
            Ok(_) => {
                buffer.push_str(&line);
                let status = match catch_internal(|| check_input_with(&buffer, env.dialect())) {
                    Ok(s) => s,
                    Err(e) => InputStatus::Error(e),
                };
                match status {
                    InputStatus::Incomplete => {}
                    InputStatus::Error(m) => {
                        eprintln!("{}", colors.error(&format!("Read error: {}", m)));
                        buffer.clear();
                    }
                    InputStatus::Complete(forms) => {
                        buffer.clear();
                        if eval_forms(&forms, env, colors, n, &mut defs, &mut loads) {
                            return;
                        }
                        n += 1;
                    }
                }
            }
            Err(_) => return,
        }
    }
}

// ---------------------------------------------------------------------------
// 测试

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::standard_env;

    fn complete(src: &str) -> bool {
        matches!(check_input(src), InputStatus::Complete(_))
    }

    #[test]
    fn input_completeness() {
        assert!(complete("(+ 1 2)"));
        assert!(complete("(+ 1 2) (display 3)"));
        assert!(complete("; just a comment\n"));
        assert!(complete(""));
        assert!(matches!(check_input("(+ 1"), InputStatus::Incomplete));
        assert!(matches!(check_input("'"), InputStatus::Incomplete));
        assert!(matches!(check_input("\"abc"), InputStatus::Incomplete));
        assert!(matches!(check_input("#(1 2"), InputStatus::Incomplete));
        assert!(matches!(check_input("(a . )"), InputStatus::Error(_)));
        assert!(matches!(check_input("(a ."), InputStatus::Incomplete));
        // 注释结尾不算不完整
        assert!(complete("(+ 1 2) ; trailing"));
    }

    #[test]
    fn completion_word_list() {
        let env = standard_env();
        let words = completion_words(&env);
        assert!(words.contains(&"car".to_string()));
        assert!(words.contains(&"define".to_string()));
        assert!(words.contains(&"call/cc".to_string()));
        // 用户 define 的符号动态出现
        crate::eval::eval_str("(define my-thing 42)", &env).unwrap();
        let words2 = completion_words(&env);
        assert!(words2.contains(&"my-thing".to_string()));
        // 不含重命名符号（名字带空格）
        assert!(words2.iter().all(|w| !w.contains(' ')));
    }

    #[test]
    fn token_start_positions() {
        assert_eq!(token_start("(car", 4), 1);
        assert_eq!(token_start("(map car", 8), 5);
        assert_eq!(token_start("ca", 2), 0);
        assert_eq!(token_start("(quote ab", 9), 7);
    }

    fn strip_ansi(s: &str) -> String {
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c == '\x1b' {
                for c2 in it.by_ref() {
                    if c2 == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn highlight_line_colors() {
        let env = standard_env();
        crate::eval::eval_str("(define my-var 1)", &env).unwrap();
        let s = highlight_line("(define my-var \"s\" 42 #t #\\a) ; tail", &env);
        assert!(s.contains("\x1b[90m(\x1b[0m")); // 括号灰
        assert!(s.contains("\x1b[35mdefine\x1b[0m")); // 特殊形式品红
        assert!(s.contains("\x1b[36mmy-var\x1b[0m")); // 已绑定符号青
        assert!(s.contains("\x1b[32m\"s\"\x1b[0m")); // 字符串绿
        assert!(s.contains("\x1b[33m42\x1b[0m")); // 数字黄
        assert!(s.contains("\x1b[33m#t\x1b[0m")); // 布尔黄
        assert!(s.contains("\x1b[33m#\\a\x1b[0m")); // 字符黄
        assert!(s.contains("\x1b[90m; tail\x1b[0m")); // 注释灰
    }

    #[test]
    fn validator_multiline_editing() {
        // 完整输入放行
        assert!(matches!(
            validate_input("(+ 1 2)"),
            ValidationResult::Valid(None)
        ));
        assert!(matches!(
            validate_input("  "),
            ValidationResult::Valid(None)
        ));
        assert!(matches!(
            validate_input("(define (f x)\n  (f x))"),
            ValidationResult::Valid(None)
        ));
        // 未闭合 → 回车续行（同一缓冲多行编辑）
        assert!(matches!(
            validate_input("(+ 1"),
            ValidationResult::Incomplete
        ));
        assert!(matches!(
            validate_input("\"abc"),
            ValidationResult::Incomplete
        ));
        // 词法错误 → 提示并可继续编辑修正
        assert!(matches!(
            validate_input("(a . )"),
            ValidationResult::Invalid(_)
        ));
    }

    #[test]
    fn unbound_symbol_hint() {
        let env = standard_env();
        let read = |s: &str| reader::read_all_strict(s).unwrap();
        // 顶层裸符号未绑定 → 提示
        assert_eq!(
            unbound_hint(&read("(+ 1 2) fdfd"), &env).as_deref(),
            Some("  unbound variable: fdfd")
        );
        // 顶层组合头未绑定 → 提示
        assert_eq!(
            unbound_hint(&read("(nosuch 1 2)"), &env).as_deref(),
            Some("  unbound variable: nosuch")
        );
        // 已绑定 / 关键字 / 宏 不提示
        assert!(unbound_hint(&read("(car '(1)) car define"), &env).is_none());
        // 同一输入里先 define 后使用，不误报
        assert!(unbound_hint(&read("(define (f x) x) (f 1)"), &env).is_none());
        // quote 的头是 quote（关键字），不误报
        assert!(unbound_hint(&read("'fdfd"), &env).is_none());
        // REPL 层伪指令（view/time/exit）不误报
        assert!(unbound_hint(&read("(view) (time (+ 1 2)) (exit)"), &env).is_none());
    }

    #[test]
    fn unload_snapshot_rollback() {
        let env = standard_env();
        let mut loads = HashMap::new();
        let mut defs = Vec::new();
        let eval = |s: &str| {
            crate::eval::eval_str(s, &env)
                .map(|v| write_to_string(&v))
                .unwrap_or_else(|e| format!("ERROR: {}", crate::error::strip(&e)))
        };
        eval("(define (f x) (* x 2)) (define g 1)");
        // 模拟 load 前的快照（h 此时未定义）
        let names = vec![intern("f"), intern("g"), intern("h")];
        loads.insert("m".to_string(), snapshot_bindings(&env, names));
        // 模拟 load：重定义 f、g，新定义 h
        eval("(define (f x) (* x 3)) (define g 2) (define h 5)");
        assert_eq!(eval("(list (f 10) g h)"), "(30 2 5)");
        // unload：f、g 恢复旧值，h 被移除
        assert_eq!(unload_file("m", &env, &mut loads, &mut defs), Ok(3));
        assert_eq!(eval("(list (f 10) g)"), "(20 1)");
        assert!(eval("h").starts_with("ERROR: unbound variable"));
        // 重复 unload 报错
        assert!(unload_file("m", &env, &mut loads, &mut defs).is_err());
    }

    #[test]
    fn view_and_define_parsing() {
        let read = |s: &str| match check_input(s) {
            InputStatus::Complete(f) => f,
            _ => panic!("read failed: {}", s),
        };
        // view_form_of
        assert!(matches!(
            view_form_of(&read("(view)")[0]),
            Some(ViewReq::All)
        ));
        assert!(
            matches!(view_form_of(&read("(view \"a.scm\")")[0]), Some(ViewReq::File(p)) if p == "a.scm")
        );
        assert!(
            matches!(view_form_of(&read("(view 'fact)")[0]), Some(ViewReq::Name(n)) if sym_str(n) == "fact")
        );
        assert!(view_form_of(&read("(view 1 2)")[0]).is_none());
        assert!(view_form_of(&read("(vi-ew)")[0]).is_none());
        // defined_name
        assert!(matches!(defined_name(&read("(define x 1)")[0]), Some(n) if sym_str(n) == "x"));
        assert!(matches!(defined_name(&read("(define (f a) a)")[0]), Some(n) if sym_str(n) == "f"));
        assert!(
            matches!(defined_name(&read("(define-syntax m (syntax-rules () ((_ x) x)))")[0]), Some(n) if sym_str(n) == "m")
        );
        assert!(defined_name(&read("(+ 1 2)")[0]).is_none());
        assert!(defined_name(&read("(define)")[0]).is_none());
    }

    #[test]
    fn highlight_line_is_lossless() {
        // 去掉 ANSI 序列后必须还原原文（高亮不破坏内容）
        let env = standard_env();
        for line in [
            "(+ 1 2) (car '(a . b))",
            "(define (f x) ; mid\n  (f (- x 1)))",
            "\"unclosed string",
            "（全角 eqv? 1.0)",
            "",
        ] {
            assert_eq!(strip_ansi(&highlight_line(line, &env)), line);
        }
    }

    #[test]
    fn exit_form_detection() {
        let read = |s: &str| reader::read_all_strict(s).unwrap();
        assert!(is_exit_form(&read("(exit)")[0]));
        assert!(!is_exit_form(&read("(exit 1)")[0]));
        assert!(!is_exit_form(&read("exit")[0]));
        assert!(!is_exit_form(&read("(display 1)")[0]));
    }

    #[test]
    fn exit_form_stops_evaluation_in_order() {
        let env = standard_env();
        let mut defs = Vec::new();
        let mut loads = HashMap::new();
        // (exit) 之前的 form 照常求值，之后的不执行；返回退出标志而不是退出进程
        let forms = reader::read_all_strict("(define exit-test-x 1) (exit) (define exit-test-y 2)")
            .unwrap();
        assert!(eval_forms(
            &forms,
            &env,
            Colors(false),
            1,
            &mut defs,
            &mut loads
        ));
        assert_eq!(
            write_to_string(&crate::eval::eval_str("exit-test-x", &env).unwrap()),
            "1"
        );
        assert!(crate::eval::eval_str("exit-test-y", &env).is_err());
        // 不含 (exit) 时返回 false，求值继续
        let forms = reader::read_all_strict("(+ 1 2)").unwrap();
        assert!(!eval_forms(
            &forms,
            &env,
            Colors(false),
            1,
            &mut defs,
            &mut loads
        ));
    }

    #[test]
    fn time_load_records_snapshot() {
        // (time (load "x")) 的快照要基于内层 load 检测，否则 unload 找不到记录
        std::fs::create_dir_all("target/tmp").unwrap();
        let path = "target/tmp/repl-time-load-test.scm";
        std::fs::write(path, "(define tl-snap-x 42)").unwrap();
        let env = standard_env();
        let mut defs = Vec::new();
        let mut loads = HashMap::new();
        let forms = reader::read_all_strict(&format!("(time (load \"{}\"))", path)).unwrap();
        assert!(!eval_forms(
            &forms,
            &env,
            Colors(false),
            1,
            &mut defs,
            &mut loads
        ));
        // 快照已记录，绑定生效，且 (unload) 能回滚
        assert!(loads.contains_key(path));
        assert_eq!(
            write_to_string(&crate::eval::eval_str("tl-snap-x", &env).unwrap()),
            "42"
        );
        assert_eq!(unload_file(path, &env, &mut loads, &mut defs), Ok(1));
        assert!(crate::eval::eval_str("tl-snap-x", &env).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn completion_keywords_from_env() {
        let env = standard_env();
        let words = completion_words(&env);
        // KEYWORDS 里的内建关键字（与 env.rs 同一张表，不重复硬编码）
        for kw in crate::env::KEYWORDS {
            assert!(words.contains(&kw.to_string()), "missing keyword {}", kw);
        }
        // KEYWORDS 之外的补充语法关键字
        for kw in ["unquote", "else", "=>"] {
            assert!(words.contains(&kw.to_string()), "missing {}", kw);
        }
        // 无重复项（HashSet 去重）
        let mut sorted = words.clone();
        sorted.dedup();
        assert_eq!(words, sorted);
    }

    #[test]
    fn untracked_names_excludes_recorded_defs() {
        let env = standard_env();
        crate::eval::eval_str("(define tracked-x 1) (define untracked-y 2)", &env).unwrap();
        let defs = vec![(intern("tracked-x"), "(define tracked-x 1)".to_string())];
        let names = untracked_names(&env, &defs);
        assert!(names.contains(&"untracked-y".to_string()));
        assert!(!names.contains(&"tracked-x".to_string()));
        // 内建过程不出现
        assert!(!names.contains(&"car".to_string()));
    }

    #[test]
    fn highlight_boolean_exact_match() {
        let env = standard_env();
        let s = highlight_line("#t #f", &env);
        assert!(s.contains("\x1b[33m#t\x1b[0m"));
        assert!(s.contains("\x1b[33m#f\x1b[0m"));
        // #tfoo / #falsehood 是未绑定符号，不能漆成布尔
        assert_eq!(highlight_line("#tfoo", &env), "#tfoo");
        assert_eq!(highlight_line("#falsehood", &env), "#falsehood");
    }
}

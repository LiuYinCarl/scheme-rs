//! Interactive terminal debugger (the standalone program's CLI mode).
//!
//! Startup stops at the program entry; the user sets breakpoints / steps with
//! commands modelled on SLIME/SLDB, Gambit and GDB habits. The prompt is a
//! rustyline editor with command completion, inline hints, syntax colours,
//! multi-line Scheme input and persistent history (same look and feel as
//! `src/repl.rs`); a bare Scheme expression is evaluated in the selected
//! frame.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::DefaultHistory;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{Context, Editor, Helper};

use crate::builtins;
use crate::debug::{
    self, Breakpoint, DebugFrontend, DebugSession, FunctionBreakpoint, ResumeAction, StopContext,
    StopReason,
};
use crate::dialect::Dialect;
use crate::env::{resolve, Env, Meaning, KEYWORDS};
use crate::eval::{self, ContObj};
use crate::printer::{pretty_to_string, write_to_string};
use crate::reader;
use crate::value::{display_name, sym_str, Value};

// ---------------------------------------------------------------------------
// Command table and pure parsing (unit-testable without a terminal)

pub struct CmdSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub args: &'static str,
    pub desc: &'static str,
}

impl CmdSpec {
    fn names(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.name).chain(self.aliases.iter().copied())
    }
}

pub const COMMANDS: &[CmdSpec] = &[
    CmdSpec {
        name: "help",
        aliases: &["h", "?"],
        args: "[COMMAND]",
        desc: "show help, or details for one command",
    },
    CmdSpec {
        name: "continue",
        aliases: &["c"],
        args: "",
        desc: "resume execution until a breakpoint or program exit",
    },
    CmdSpec {
        name: "next",
        aliases: &["n"],
        args: "",
        desc: "step over the current expression (run calls to completion)",
    },
    CmdSpec {
        name: "step",
        aliases: &["s"],
        args: "",
        desc: "step into the next evaluated expression / procedure call",
    },
    CmdSpec {
        name: "step-expr",
        aliases: &["sx"],
        args: "",
        desc: "step to the next evaluated expression (including subexpressions)",
    },
    CmdSpec {
        name: "finish",
        aliases: &["o"],
        args: "",
        desc: "continue until the current procedure returns to its caller",
    },
    CmdSpec {
        name: "until",
        aliases: &["adv"],
        args: "[LINE]",
        desc: "run until LINE (temporary breakpoint), or return from frame with no LINE",
    },
    CmdSpec {
        name: "up",
        aliases: &["u"],
        args: "",
        desc: "select the caller frame (frame N+1)",
    },
    CmdSpec {
        name: "down",
        aliases: &["dn"],
        args: "",
        desc: "select the callee frame (frame N-1)",
    },
    CmdSpec {
        name: "break",
        aliases: &["b"],
        args: "LINE|NAME [if EXPR]",
        desc: "set a (conditional) line or function breakpoint",
    },
    CmdSpec {
        name: "tbreak",
        aliases: &["tb"],
        args: "LINE [if EXPR]",
        desc: "temporary breakpoint: removed after its first hit",
    },
    CmdSpec {
        name: "dprintf",
        aliases: &["dp"],
        args: "LINE FMT",
        desc: "print FMT at LINE without stopping ({EXPR} interpolation)",
    },
    CmdSpec {
        name: "condition",
        aliases: &["cond"],
        args: "ID [EXPR]",
        desc: "set or clear the condition of breakpoint ID",
    },
    CmdSpec {
        name: "enable",
        aliases: &["en"],
        args: "ID",
        desc: "enable breakpoint ID",
    },
    CmdSpec {
        name: "disable",
        aliases: &["dis"],
        args: "ID",
        desc: "disable breakpoint ID",
    },
    CmdSpec {
        name: "delete",
        aliases: &["d"],
        args: "[ID|LINE]",
        desc: "delete a breakpoint by id/line, or all with no argument",
    },
    CmdSpec {
        name: "calls",
        aliases: &[],
        args: "[N]",
        desc: "show recent closure calls with tail-call markers",
    },
    CmdSpec {
        name: "capture",
        aliases: &[],
        args: "[NAME]",
        desc: "capture the current continuation for later resume",
    },
    CmdSpec {
        name: "resume",
        aliases: &[],
        args: "NAME VALUE",
        desc: "resume a captured continuation, delivering VALUE at the capture point",
    },
    CmdSpec {
        name: "info",
        aliases: &["i"],
        args: "breakpoints|locals|globals|frame|stack|display",
        desc: "show breakpoints, locals, globals, frame, stack or displays",
    },
    CmdSpec {
        name: "ignore",
        aliases: &["ig"],
        args: "ID [COUNT]",
        desc: "ignore the next COUNT hits of breakpoint ID (0 clears)",
    },
    CmdSpec {
        name: "backtrace",
        aliases: &["bt"],
        args: "",
        desc: "show the Scheme call stack",
    },
    CmdSpec {
        name: "frame",
        aliases: &["f"],
        args: "N",
        desc: "select frame N (0 = innermost) for evaluation/locals",
    },
    CmdSpec {
        name: "list",
        aliases: &["l", "li"],
        args: "[LINE|-]",
        desc: "show source around LINE, continue listing, or go back with -",
    },
    CmdSpec {
        name: "longlist",
        aliases: &["ll"],
        args: "[LINE]",
        desc: "show a wider source window around LINE or the current line",
    },
    CmdSpec {
        name: "locals",
        aliases: &["lo", "ls"],
        args: "",
        desc: "show lexical variables of the selected frame",
    },
    CmdSpec {
        name: "globals",
        aliases: &["g"],
        args: "",
        desc: "show global bindings",
    },
    CmdSpec {
        name: "print",
        aliases: &["p"],
        args: "EXPR",
        desc: "evaluate EXPR in the selected frame and print the result",
    },
    CmdSpec {
        name: "pp",
        aliases: &["pretty-print"],
        args: "EXPR",
        desc: "evaluate EXPR and pretty-print the result",
    },
    CmdSpec {
        name: "eval",
        aliases: &["e"],
        args: "EXPR",
        desc: "evaluate EXPR in the selected frame",
    },
    CmdSpec {
        name: "expand",
        aliases: &["ex"],
        args: "[EXPR]",
        desc: "expand outermost macros in EXPR (default: current expression)",
    },
    CmdSpec {
        name: "inspect",
        aliases: &["ins"],
        args: "EXPR",
        desc: "evaluate EXPR and pretty-print its nested structure",
    },
    CmdSpec {
        name: "display",
        aliases: &["disp"],
        args: "EXPR",
        desc: "evaluate EXPR and show it at every stop",
    },
    CmdSpec {
        name: "undisplay",
        aliases: &["undisp"],
        args: "[N]",
        desc: "remove display expression N, or all with no argument",
    },
    CmdSpec {
        name: "where",
        aliases: &["w"],
        args: "",
        desc: "show the current source location and frame",
    },
    CmdSpec {
        name: "winds",
        aliases: &["wind"],
        args: "",
        desc: "show the active dynamic-wind chain",
    },
    CmdSpec {
        name: "run",
        aliases: &["r"],
        args: "",
        desc: "restart the program (breakpoints are kept)",
    },
    CmdSpec {
        name: "quit",
        aliases: &["q"],
        args: "",
        desc: "leave the debugger",
    },
];

fn is_command_name(name: &str) -> bool {
    COMMANDS.iter().any(|c| c.names().any(|n| n == name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DebugCommand {
    Help(Option<String>),
    Continue,
    Next,
    StepIn,
    StepExpr,
    Finish,
    Until(Option<u32>),
    Up,
    Down,
    Break {
        line: u32,
        condition: Option<String>,
    },
    FuncBreak {
        name: String,
        condition: Option<String>,
    },
    Condition {
        id: i64,
        condition: Option<String>,
    },
    Ignore {
        id: i64,
        count: u32,
    },
    Enable(i64),
    Disable(i64),
    TBreak {
        line: u32,
        condition: Option<String>,
    },
    Dprintf {
        line: u32,
        format: String,
    },
    Delete(Option<String>),
    Calls(Option<usize>),
    Capture(Option<String>),
    Resume {
        name: String,
        value: String,
    },
    InfoBreakpoints,
    InfoDisplay,
    Backtrace,
    Frame(usize),
    Locals,
    Globals,
    Print(String),
    PrettyPrint(String),
    Eval(String),
    Expand(Option<String>),
    Inspect(String),
    Display(String),
    Undisplay(Option<i64>),
    List(Option<u32>),
    ListPrev,
    LongList(Option<u32>),
    Where,
    Winds,
    Run,
    Quit,
    Expr(String),
}

/// Parse one debugger input line. Unknown first words are treated as a
/// Scheme expression evaluated in the selected frame.
pub fn parse_command(line: &str) -> Result<DebugCommand, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(DebugCommand::Expr(String::new()));
    }
    let (word, rest) = match trimmed.split_once(char::is_whitespace) {
        Some((w, r)) => (w, r.trim()),
        None => (trimmed, ""),
    };
    let cmd = word.strip_prefix(':').unwrap_or(word).to_ascii_lowercase();
    match cmd.as_str() {
        "h" | "help" | "?" => Ok(DebugCommand::Help(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        })),
        "c" | "continue" => Ok(DebugCommand::Continue),
        "n" | "next" => Ok(DebugCommand::Next),
        "s" | "step" => Ok(DebugCommand::StepIn),
        "sx" | "step-expr" => Ok(DebugCommand::StepExpr),
        "o" | "finish" => Ok(DebugCommand::Finish),
        "adv" | "until" => {
            if rest.is_empty() {
                Ok(DebugCommand::Until(None))
            } else {
                let line_no: u32 = rest
                    .parse()
                    .map_err(|_| format!("until: invalid line number: {}", rest))?;
                Ok(DebugCommand::Until(Some(line_no)))
            }
        }
        "u" | "up" => Ok(DebugCommand::Up),
        "dn" | "down" => Ok(DebugCommand::Down),
        "b" | "break" => {
            let (target, condition) = parse_break_target("break", rest)?;
            if target.starts_with(|c: char| c.is_ascii_digit()) {
                let line_no = parse_line_no("break", &target)?;
                Ok(DebugCommand::Break {
                    line: line_no,
                    condition,
                })
            } else {
                Ok(DebugCommand::FuncBreak {
                    name: target,
                    condition,
                })
            }
        }
        "tb" | "tbreak" => {
            let (target, condition) = parse_break_target("tbreak", rest)?;
            let line_no = parse_line_no("tbreak", &target)?;
            Ok(DebugCommand::TBreak {
                line: line_no,
                condition,
            })
        }
        "cond" | "condition" => {
            if rest.is_empty() {
                return Err("condition: expected ID [EXPR]".into());
            }
            let (id_part, expr) = match rest.split_once(char::is_whitespace) {
                Some((id, e)) => (id, e.trim()),
                None => (rest, ""),
            };
            let id: i64 = id_part
                .parse()
                .map_err(|_| format!("condition: invalid breakpoint id: {}", id_part))?;
            Ok(DebugCommand::Condition {
                id,
                condition: if expr.is_empty() {
                    None
                } else {
                    Some(expr.to_string())
                },
            })
        }
        "ig" | "ignore" => {
            if rest.is_empty() {
                return Err("ignore: expected ID [COUNT]".into());
            }
            let (id_part, count_part) = match rest.split_once(char::is_whitespace) {
                Some((id, c)) => (id, c.trim()),
                None => (rest, ""),
            };
            let id: i64 = id_part
                .parse()
                .map_err(|_| format!("ignore: invalid breakpoint id: {}", id_part))?;
            let count: u32 = if count_part.is_empty() {
                0
            } else {
                count_part
                    .parse()
                    .map_err(|_| format!("ignore: invalid count: {}", count_part))?
            };
            Ok(DebugCommand::Ignore { id, count })
        }
        "en" | "enable" => {
            let id: i64 = rest
                .parse()
                .map_err(|_| format!("enable: invalid breakpoint id: {}", rest))?;
            Ok(DebugCommand::Enable(id))
        }
        "dis" | "disable" => {
            let id: i64 = rest
                .parse()
                .map_err(|_| format!("disable: invalid breakpoint id: {}", rest))?;
            Ok(DebugCommand::Disable(id))
        }
        "dp" | "dprintf" => {
            if rest.is_empty() {
                return Err("dprintf: expected LINE FMT".into());
            }
            let (line_part, fmt) = match rest.split_once(char::is_whitespace) {
                Some((l, f)) => (l, f.trim()),
                None => (rest, ""),
            };
            let line_no: u32 = line_part
                .parse()
                .map_err(|_| format!("dprintf: invalid line number: {}", line_part))?;
            if line_no == 0 {
                return Err("dprintf: line numbers start at 1".into());
            }
            if fmt.is_empty() {
                return Err("dprintf: expected a format string".into());
            }
            Ok(DebugCommand::Dprintf {
                line: line_no,
                format: fmt.to_string(),
            })
        }
        "d" | "delete" => Ok(DebugCommand::Delete(if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        })),
        "calls" => {
            if rest.is_empty() {
                Ok(DebugCommand::Calls(None))
            } else {
                let n: usize = rest
                    .parse()
                    .map_err(|_| format!("calls: invalid count: {}", rest))?;
                if n == 0 {
                    return Err("calls: count must be positive".into());
                }
                Ok(DebugCommand::Calls(Some(n)))
            }
        }
        "capture" => {
            if rest.contains(char::is_whitespace) {
                return Err("capture: expected a single name".into());
            }
            Ok(DebugCommand::Capture(if rest.is_empty() {
                None
            } else {
                Some(rest.to_string())
            }))
        }
        "resume" => {
            let (name, value) = rest
                .split_once(char::is_whitespace)
                .ok_or_else(|| "resume: expected NAME VALUE".to_string())?;
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() || value.is_empty() {
                return Err("resume: expected NAME VALUE".into());
            }
            Ok(DebugCommand::Resume {
                name: name.to_string(),
                value: value.to_string(),
            })
        }
        "i" | "info" => {
            let sub = rest.to_ascii_lowercase();
            match sub.as_str() {
                "" | "break" | "b" | "breakpoints" | "breakpoint" => {
                    Ok(DebugCommand::InfoBreakpoints)
                }
                "display" | "displays" | "disp" => Ok(DebugCommand::InfoDisplay),
                "locals" | "lo" | "ls" | "local" => Ok(DebugCommand::Locals),
                "globals" | "g" | "global" => Ok(DebugCommand::Globals),
                "frame" | "where" => Ok(DebugCommand::Where),
                "stack" | "backtrace" | "bt" => Ok(DebugCommand::Backtrace),
                _ => Err(format!("info: unknown topic: {}", rest)),
            }
        }
        "bt" | "backtrace" => Ok(DebugCommand::Backtrace),
        "f" | "frame" => {
            let n: usize = rest
                .parse()
                .map_err(|_| format!("frame: expected a frame number, got: {}", rest))?;
            Ok(DebugCommand::Frame(n))
        }
        "lo" | "ls" | "locals" => Ok(DebugCommand::Locals),
        "g" | "globals" => Ok(DebugCommand::Globals),
        "p" | "print" => {
            if rest.is_empty() {
                Err("print: expected an expression".into())
            } else {
                Ok(DebugCommand::Print(rest.to_string()))
            }
        }
        "pp" | "pretty-print" => {
            if rest.is_empty() {
                Err("pp: expected an expression".into())
            } else {
                Ok(DebugCommand::PrettyPrint(rest.to_string()))
            }
        }
        "e" | "eval" => {
            if rest.is_empty() {
                Err("eval: expected an expression".into())
            } else {
                Ok(DebugCommand::Eval(rest.to_string()))
            }
        }
        "ex" | "expand" => Ok(DebugCommand::Expand(if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        })),
        "ins" | "inspect" => {
            if rest.is_empty() {
                Err("inspect: expected an expression".into())
            } else {
                Ok(DebugCommand::Inspect(rest.to_string()))
            }
        }
        "disp" | "display" => {
            if rest.is_empty() {
                Err("display: expected an expression".into())
            } else {
                Ok(DebugCommand::Display(rest.to_string()))
            }
        }
        "undisp" | "undisplay" => {
            if rest.is_empty() {
                Ok(DebugCommand::Undisplay(None))
            } else {
                let id: i64 = rest
                    .parse()
                    .map_err(|_| format!("undisplay: invalid display number: {}", rest))?;
                Ok(DebugCommand::Undisplay(Some(id)))
            }
        }
        "l" | "li" | "list" => {
            if rest.is_empty() {
                Ok(DebugCommand::List(None))
            } else if rest == "-" || rest == "prev" {
                Ok(DebugCommand::ListPrev)
            } else {
                let line_no: u32 = rest
                    .parse()
                    .map_err(|_| format!("list: invalid line number: {}", rest))?;
                Ok(DebugCommand::List(Some(line_no)))
            }
        }
        "ll" | "longlist" => {
            if rest.is_empty() {
                Ok(DebugCommand::LongList(None))
            } else {
                let line_no = parse_line_no("longlist", rest)?;
                Ok(DebugCommand::LongList(Some(line_no)))
            }
        }
        "w" | "where" => Ok(DebugCommand::Where),
        "wind" | "winds" => Ok(DebugCommand::Winds),
        "r" | "run" => Ok(DebugCommand::Run),
        "q" | "quit" => Ok(DebugCommand::Quit),
        _ => Ok(DebugCommand::Expr(trimmed.to_string())),
    }
}

fn parse_break_target(cmd: &str, rest: &str) -> Result<(String, Option<String>), String> {
    if rest.is_empty() {
        return Err(format!("{}: expected LINE|NAME [if EXPR]", cmd));
    }
    let lower = rest.to_ascii_lowercase();
    let mut target = rest.trim();
    let mut condition = None;
    if let Some(idx) = find_if_keyword(&lower) {
        target = rest[..idx].trim();
        condition = Some(rest[idx + 2..].trim().to_string());
    }
    if target.is_empty() || target.contains(char::is_whitespace) {
        return Err(format!("{}: invalid breakpoint target: {}", cmd, target));
    }
    if condition.as_deref() == Some("") {
        return Err(format!("{}: missing condition after if", cmd));
    }
    Ok((target.to_string(), condition))
}

fn parse_line_no(cmd: &str, target: &str) -> Result<u32, String> {
    let line_no: u32 = target
        .parse()
        .map_err(|_| format!("{}: invalid line number: {}", cmd, target))?;
    if line_no == 0 {
        return Err(format!("{}: line numbers start at 1", cmd));
    }
    Ok(line_no)
}

/// Find whitespace-delimited `if` after the line number in a break command.
fn find_if_keyword(lower_rest: &str) -> Option<usize> {
    // rest starts with the line number; scan for a whitespace-delimited
    // ASCII "if" keyword. Work on bytes so arbitrary Unicode in a malformed
    // break argument cannot make a byte slice land inside a multi-byte
    // character.
    let bytes = lower_rest.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'i' && bytes[i + 1] == b'f' {
            let before_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let after_ok = i + 2 == bytes.len() || bytes[i + 2].is_ascii_whitespace();
            if before_ok && after_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Completion / hints / highlighting (pure helpers)

/// Visible Scheme symbols for completion: environment bindings plus core
/// keywords.
pub fn scheme_completion_words(env: Option<&Rc<Env>>) -> Vec<String> {
    let mut out = HashSet::new();
    if let Some(env) = env {
        let mut cur = Some(env.clone());
        while let Some(e) = cur {
            for s in e.vars.borrow().keys() {
                let name = display_name(*s);
                if !name.contains(' ') {
                    out.insert(name);
                }
            }
            for s in e.macros.borrow().keys() {
                let name = display_name(*s);
                if !name.contains(' ') {
                    out.insert(name);
                }
            }
            cur = e.parent.clone();
        }
    }
    for kw in KEYWORDS {
        out.insert((*kw).to_string());
    }
    let mut v: Vec<String> = out.into_iter().collect();
    v.sort();
    v
}

const INFO_TOPICS: &[&str] = &[
    "breakpoints",
    "locals",
    "globals",
    "frame",
    "stack",
    "display",
];

pub fn hint_for_input(line: &str) -> Option<String> {
    if line.trim().is_empty() || line.contains('\n') {
        return None;
    }
    let leading = line.len() - line.trim_start().len();
    let t = &line[leading..];
    if let Some((first, rest)) = t.split_once(char::is_whitespace) {
        let rest_trim = rest.trim_start();
        if matches!(first.strip_prefix(':').unwrap_or(first), "info" | "i")
            && !rest_trim.contains(char::is_whitespace)
            && rest_trim != "breakpoints"
        {
            for topic in INFO_TOPICS {
                if let Some(rem) = topic.strip_prefix(rest_trim) {
                    if !rem.is_empty() {
                        return Some(rem.to_string());
                    }
                }
            }
        }
        return None;
    }
    let (colon, prefix) = match t.strip_prefix(':') {
        Some(p) => (true, p),
        None => (false, t),
    };
    for spec in COMMANDS {
        for name in spec.names() {
            if let Some(rest) = name.strip_prefix(prefix) {
                let mut hint = rest.to_string();
                if !spec.args.is_empty() {
                    hint.push(' ');
                    hint.push_str(spec.args);
                }
                if hint.is_empty() {
                    hint = format!("  — {}", spec.desc);
                }
                return Some(hint);
            }
        }
    }
    let _ = colon;
    None
}

pub fn completions_for(line: &str, pos: usize, env: Option<&Rc<Env>>) -> (usize, Vec<String>) {
    let pos = pos.min(line.len());
    let start = crate::repl::token_start(line, pos);
    let prefix = &line[start..pos];
    if prefix.is_empty() {
        return (start, Vec::new());
    }
    let before = &line[..start];
    let at_start = before.trim().is_empty();
    let first_word = line
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut out = Vec::new();
    if at_start {
        for spec in COMMANDS {
            for name in spec.names() {
                if name.starts_with(prefix) && name != prefix {
                    out.push(name.to_string());
                }
            }
        }
    } else if matches!(first_word.as_str(), "info" | "i") && before.trim() == first_word {
        for word in INFO_TOPICS {
            if word.starts_with(prefix) && *word != prefix {
                out.push((*word).to_string());
            }
        }
    }
    for w in scheme_completion_words(env) {
        if w.starts_with(prefix) && w != prefix && !out.contains(&w) {
            out.push(w);
        }
    }
    (start, out)
}

fn hl_paint(out: &mut String, code: &str, s: &str) {
    out.push_str("\x1b[");
    out.push_str(code);
    out.push('m');
    out.push_str(s);
    out.push_str("\x1b[0m");
}

fn highlight_debug_line(line: &str, env: Option<&Rc<Env>>) -> String {
    let trimmed = line.trim_start();
    let leading_len = line.len() - trimmed.len();
    if trimmed.is_empty() {
        return line.to_string();
    }
    let first = trimmed.split_whitespace().next().unwrap_or("");
    if is_command_name(first.strip_prefix(':').unwrap_or(first)) || trimmed.starts_with(':') {
        let mut out = String::new();
        out.push_str(&line[..leading_len]);
        // Paint only the command word cyan; leave arguments plain.
        let word_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        hl_paint(&mut out, "1;36", &trimmed[..word_end]);
        out.push_str(&trimmed[word_end..]);
        return out;
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ';' => {
                let rest: String = chars[i..].iter().collect();
                hl_paint(&mut out, "90", &rest);
                break;
            }
            '"' => {
                let start = i;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i < chars.len() {
                    i += 1;
                }
                let s: String = chars[start..i.min(chars.len())].iter().collect();
                hl_paint(&mut out, "32", &s);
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
                if crate::number::parse_number(&tok).is_some()
                    || tok == "#t"
                    || tok == "#f"
                    || tok.starts_with("#\\")
                {
                    hl_paint(&mut out, "33", &tok);
                } else if let Some(env) = env {
                    // Same convention as the scheme-rs REPL: keywords/macros
                    // magenta, bound variables/procedures cyan, unbound plain.
                    let folded = if env.dialect().folds_case() {
                        tok.to_lowercase()
                    } else {
                        tok.clone()
                    };
                    let sym = crate::value::intern(&folded);
                    match resolve(env, sym) {
                        Meaning::Keyword(_) | Meaning::Macro(_) => hl_paint(&mut out, "35", &tok),
                        Meaning::Var(_) => hl_paint(&mut out, "36", &tok),
                        Meaning::Unbound => out.push_str(&tok),
                    }
                } else if KEYWORDS.contains(&tok.to_lowercase().as_str()) {
                    hl_paint(&mut out, "35", &tok);
                } else {
                    out.push_str(&tok);
                }
            }
        }
    }
    out
}

fn history_file() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("scheme-rs-dap").join("history"));
        }
    }
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".scheme-rs-dap_history"))
}

struct DebugHelper {
    highlight: bool,
    hint: bool,
    dialect: Dialect,
    env: Rc<RefCell<Option<Rc<Env>>>>,
}

impl Completer for DebugHelper {
    type Candidate = Pair;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &Context,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let env = self.env.borrow().clone();
        let (start, words) = completions_for(line, pos, env.as_ref());
        let pairs = words
            .into_iter()
            .map(|w| Pair {
                display: w.clone(),
                replacement: w,
            })
            .collect();
        Ok((start, pairs))
    }
}

impl Hinter for DebugHelper {
    type Hint = String;

    fn hint(&self, line: &str, _pos: usize, _ctx: &Context) -> Option<String> {
        if !self.hint {
            return None;
        }
        hint_for_input(line)
    }
}

impl Highlighter for DebugHelper {
    fn highlight<'l>(&self, line: &'l str, _pos: usize) -> Cow<'l, str> {
        if self.highlight {
            let env = self.env.borrow().clone();
            Cow::Owned(highlight_debug_line(line, env.as_ref()))
        } else {
            Cow::Borrowed(line)
        }
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[90m{}\x1b[0m", hint))
    }

    fn highlight_char(&self, _line: &str, _pos: usize, _forced: bool) -> bool {
        self.highlight
    }
}

impl Validator for DebugHelper {
    fn validate(&self, ctx: &mut ValidationContext) -> rustyline::Result<ValidationResult> {
        let input = ctx.input();
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Ok(ValidationResult::Valid(None));
        }
        let first = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let cmd_first = first.strip_prefix(':').unwrap_or(&first);
        if is_command_name(cmd_first) || trimmed.starts_with(':') {
            return Ok(ValidationResult::Valid(None));
        }
        match crate::repl::check_input_with(input, self.dialect) {
            crate::repl::InputStatus::Complete(_) => Ok(ValidationResult::Valid(None)),
            crate::repl::InputStatus::Incomplete => Ok(ValidationResult::Incomplete),
            crate::repl::InputStatus::Error(m) => Ok(ValidationResult::Invalid(Some(format!(
                "read error: {}",
                m
            )))),
        }
    }
}

impl Helper for DebugHelper {}

// ---------------------------------------------------------------------------
// Frontend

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
    fn cyan(&self, s: &str) -> String {
        self.paint("36", s)
    }
    fn green(&self, s: &str) -> String {
        self.paint("32", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    fn red(&self, s: &str) -> String {
        self.paint("31", s)
    }
    fn dim(&self, s: &str) -> String {
        self.paint("90", s)
    }
    fn bold_cyan(&self, s: &str) -> String {
        self.paint("1;36", s)
    }
}

fn collect_cli_field_names(rtd: &Rc<crate::records::RecordType>, out: &mut Vec<String>) {
    if let Some(parent) = &rtd.parent {
        collect_cli_field_names(parent, out);
    }
    for s in &rtd.fields {
        out.push(sym_str(*s));
    }
}

struct CliFrontend {
    file: String,
    source_lines: Vec<String>,
    line_starts: Rc<HashSet<u32>>,
    breakpoints: Rc<RefCell<Vec<Breakpoint>>>,
    function_breakpoints: Rc<RefCell<Vec<FunctionBreakpoint>>>,
    next_id: Rc<Cell<i64>>,
    restart: Rc<Cell<bool>>,
    selected: usize,
    editor: Option<Editor<DebugHelper, DefaultHistory>>,
    env_slot: Rc<RefCell<Option<Rc<Env>>>>,
    stop_no: usize,
    colors: Colors,
    temp_ids: HashSet<i64>,
    displays: Vec<(i64, String)>,
    next_display_id: i64,
    list_last: Option<(u32, u32)>,
    captures: HashMap<String, Rc<ContObj>>,
    next_capture_id: usize,
}

enum Flow {
    Loop,
    Resume(ResumeAction),
}

impl CliFrontend {
    #[allow(clippy::too_many_arguments)]
    fn new(
        file: String,
        source: &str,
        line_starts: HashSet<u32>,
        dialect: Dialect,
        breakpoints: Rc<RefCell<Vec<Breakpoint>>>,
        function_breakpoints: Rc<RefCell<Vec<FunctionBreakpoint>>>,
        next_id: Rc<Cell<i64>>,
        restart: Rc<Cell<bool>>,
        highlight: bool,
        hint: bool,
        color: bool,
    ) -> CliFrontend {
        let source_lines: Vec<String> = source.lines().map(|l| l.to_string()).collect();
        let env_slot: Rc<RefCell<Option<Rc<Env>>>> = Rc::new(RefCell::new(None));
        let colors = Colors(
            color && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        );
        let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
        let editor = if interactive {
            let mut ed: Editor<DebugHelper, DefaultHistory> = match Editor::new() {
                Ok(e) => e,
                Err(_) => {
                    return CliFrontend::without_editor(
                        file,
                        source_lines,
                        line_starts,
                        breakpoints,
                        function_breakpoints,
                        next_id,
                        restart,
                        env_slot,
                        colors,
                    )
                }
            };
            ed.set_helper(Some(DebugHelper {
                highlight,
                hint,
                dialect,
                env: env_slot.clone(),
            }));
            if let Some(h) = history_file() {
                if let Some(parent) = h.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = ed.load_history(&h);
            }
            Some(ed)
        } else {
            None
        };
        CliFrontend {
            file,
            source_lines,
            line_starts: Rc::new(line_starts),
            breakpoints,
            function_breakpoints,
            next_id,
            restart,
            selected: 0,
            editor,
            env_slot,
            stop_no: 0,
            colors,
            temp_ids: HashSet::new(),
            displays: Vec::new(),
            next_display_id: 1,
            list_last: None,
            captures: HashMap::new(),
            next_capture_id: 1,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn without_editor(
        file: String,
        source_lines: Vec<String>,
        line_starts: HashSet<u32>,
        breakpoints: Rc<RefCell<Vec<Breakpoint>>>,
        function_breakpoints: Rc<RefCell<Vec<FunctionBreakpoint>>>,
        next_id: Rc<Cell<i64>>,
        restart: Rc<Cell<bool>>,
        env_slot: Rc<RefCell<Option<Rc<Env>>>>,
        colors: Colors,
    ) -> CliFrontend {
        CliFrontend {
            file,
            source_lines,
            line_starts: Rc::new(line_starts),
            breakpoints,
            function_breakpoints,
            next_id,
            restart,
            selected: 0,
            editor: None,
            env_slot,
            stop_no: 0,
            colors,
            temp_ids: HashSet::new(),
            displays: Vec::new(),
            next_display_id: 1,
            list_last: None,
            captures: HashMap::new(),
            next_capture_id: 1,
        }
    }

    fn save_history(&mut self) {
        if let (Some(ed), Some(h)) = (self.editor.as_mut(), history_file()) {
            let _ = ed.save_history(&h);
        }
    }

    fn selected_env(&self, ctx: &StopContext) -> Option<Rc<Env>> {
        ctx.frame(self.selected)
            .map(|f| f.env.clone())
            .or_else(|| ctx.frames().first().map(|f| f.env.clone()))
    }

    fn readline(&mut self, ctx: &StopContext) -> Option<String> {
        let env = self.selected_env(ctx);
        *self.env_slot.borrow_mut() = env;
        let prompt = if self.colors.0 {
            format!(
                "{} ",
                self.colors
                    .paint("1;32", &format!("(dbg {})", self.stop_no))
            )
        } else {
            format!("(dbg {}) ", self.stop_no)
        };
        if let Some(ed) = self.editor.as_mut() {
            match ed.readline(&prompt) {
                Ok(line) => {
                    if !line.trim().is_empty() {
                        let _ = ed.add_history_entry(line.as_str());
                    }
                    Some(line)
                }
                Err(ReadlineError::Interrupted) => {
                    println!("^C");
                    Some(String::new())
                }
                Err(ReadlineError::Eof) => None,
                Err(e) => {
                    eprintln!("debugger input error: {}", e);
                    None
                }
            }
        } else {
            print!("{}", prompt);
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            match std::io::stdin().read_line(&mut line) {
                Ok(0) => None,
                Ok(_) => Some(line.trim_end_matches(['\n', '\r']).to_string()),
                Err(_) => None,
            }
        }
    }

    fn location_text(&self, span: Option<&crate::source_map::SourceSpan>) -> String {
        match span {
            Some(s) => format!("{}:{}:{}", s.file, s.start_line, s.start_col),
            None => "<unknown location>".into(),
        }
    }

    fn show_current(&self, ctx: &StopContext) {
        let Some(frame) = ctx.frame(self.selected).or_else(|| ctx.frames().first()) else {
            return;
        };
        let span = frame.span.as_ref();
        let line = span.map(|s| s.start_line).unwrap_or(0);
        println!("  {}", self.colors.cyan(&self.location_text(span)));
        if line > 0 {
            if let Some(text) = self.source_lines.get((line - 1) as usize) {
                let shown = if self.colors.0 {
                    highlight_debug_line(text, Some(&frame.env))
                } else {
                    text.to_string()
                };
                println!("  {}: {}", self.colors.green(&line.to_string()), shown);
            }
        }
        let expr = write_to_string(&ctx.current_expr);
        let short: String = expr.chars().take(160).collect();
        println!("  {} {}", self.colors.dim("current:"), short);
    }

    fn print_display_value(&self, ctx: &StopContext, id: i64, expr: &str, frame: usize) {
        let id_s = self.colors.yellow(&id.to_string());
        let expr_s = self.colors.cyan(expr);
        match ctx.evaluate_at(Some(frame), expr) {
            Ok(v) => println!("{}: {} = {}", id_s, expr_s, write_to_string(&v)),
            Err(e) => println!(
                "{}: {} = {}",
                id_s,
                expr_s,
                self.colors.red(&format!("<error: {}>", e))
            ),
        }
    }

    fn print_displays(&self, ctx: &StopContext) {
        for (id, expr) in &self.displays {
            self.print_display_value(ctx, *id, expr, self.selected);
        }
    }

    fn resolve_break_line(&self, line: u32) -> u32 {
        match crate::source_map::resolve_line_from_starts(&self.line_starts, line) {
            Some(resolved) => {
                if resolved != line {
                    println!(
                        "{}",
                        self.colors.dim(&format!(
                            "no expression starts at line {}; using line {}",
                            line, resolved
                        ))
                    );
                }
                resolved
            }
            None => {
                println!(
                    "{}",
                    self.colors.yellow(&format!(
                        "warning: no expression at or after line {} (breakpoint may not be hit)",
                        line
                    ))
                );
                line
            }
        }
    }

    fn add_breakpoint(
        &mut self,
        ctx: &StopContext,
        line: u32,
        condition: Option<String>,
        log_message: Option<String>,
        temporary: bool,
    ) -> (i64, u32) {
        let resolved = self.resolve_break_line(line);
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        self.breakpoints.borrow_mut().push(Breakpoint {
            id,
            file: self.file.clone(),
            line: resolved,
            condition,
            hit_condition: None,
            log_message,
            enabled: true,
            hits: 0,
            ignore: 0,
        });
        if temporary {
            self.temp_ids.insert(id);
        }
        self.sync_breakpoints(ctx);
        (id, resolved)
    }

    fn add_function_breakpoint(
        &mut self,
        ctx: &StopContext,
        name: String,
        condition: Option<String>,
    ) -> i64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        self.function_breakpoints
            .borrow_mut()
            .push(FunctionBreakpoint {
                id,
                name,
                condition,
                hit_condition: None,
                log_message: None,
                enabled: true,
                hits: 0,
                ignore: 0,
            });
        self.sync_breakpoints(ctx);
        id
    }

    fn print_stop(&mut self, ctx: &StopContext, reason: &StopReason) {
        self.stop_no += 1;
        match reason {
            StopReason::Entry => println!("{}", self.colors.bold_cyan("Stopped at entry.")),
            StopReason::Breakpoint(ids) => {
                let temp_hit: Vec<i64> = ids
                    .iter()
                    .copied()
                    .filter(|id| self.temp_ids.contains(id))
                    .collect();
                let text = if !temp_hit.is_empty() {
                    let list: Vec<String> = temp_hit.iter().map(|i| i.to_string()).collect();
                    format!("Temporary breakpoint {} hit.", list.join(", "))
                } else {
                    let list: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
                    format!("Breakpoint {} hit.", list.join(", "))
                };
                println!("{}", self.colors.yellow(&text));
                if !temp_hit.is_empty() {
                    for id in &temp_hit {
                        self.temp_ids.remove(id);
                    }
                    self.breakpoints
                        .borrow_mut()
                        .retain(|b| !temp_hit.contains(&b.id));
                    self.function_breakpoints
                        .borrow_mut()
                        .retain(|b| !temp_hit.contains(&b.id));
                    self.sync_breakpoints(ctx);
                }
            }
            // GDB-style: stepping only shows the new location/expression.
            StopReason::Step => {}
            StopReason::Pause => println!("{}", self.colors.bold_cyan("Paused.")),
            StopReason::Exception(msg) => println!(
                "{}",
                self.colors
                    .red(&format!("Stopped on uncaught exception: {}", msg))
            ),
        }
        self.show_current(ctx);
        self.print_displays(ctx);
    }

    fn print_help(&self) {
        println!("Commands (prefix with ':' if preferred; a bare Scheme expression is evaluated in the selected frame):");
        for spec in COMMANDS {
            let mut names = spec.name.to_string();
            for a in spec.aliases {
                names.push_str(", ");
                names.push_str(a);
            }
            let args = if spec.args.is_empty() {
                String::new()
            } else {
                format!(" {}", spec.args)
            };
            println!(
                "  {:<18} {:<24} {}",
                self.colors.cyan(&names),
                self.colors.dim(&format!("{}{}", spec.name, args)),
                spec.desc
            );
        }
    }

    fn print_command_help(&self, topic: &str) -> Result<(), String> {
        let topic = topic.trim().to_ascii_lowercase();
        let Some(spec) = COMMANDS
            .iter()
            .find(|c| c.names().any(|n| n == topic.as_str()))
        else {
            return Err(format!("help: unknown command: {}", topic));
        };
        let names: Vec<&str> = spec.names().collect();
        println!("{}", self.colors.cyan(&names.join(", ")));
        println!("  {}", spec.desc);
        if !spec.args.is_empty() {
            println!("  usage: {} {}", spec.name, spec.args);
        }
        Ok(())
    }

    fn sync_breakpoints(&self, ctx: &StopContext) {
        ctx.session
            .set_breakpoints(self.breakpoints.borrow().clone());
        ctx.session
            .set_function_breakpoints(self.function_breakpoints.borrow().clone());
    }

    fn exec(&mut self, ctx: &mut StopContext, cmd: DebugCommand) -> Result<Flow, String> {
        match cmd {
            DebugCommand::Help(topic) => {
                if let Some(topic) = topic {
                    self.print_command_help(&topic)?;
                } else {
                    self.print_help();
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Continue => {
                println!("{}", self.colors.cyan("Continuing."));
                Ok(Flow::Resume(ResumeAction::Continue))
            }
            DebugCommand::Next => Ok(Flow::Resume(ResumeAction::Next)),
            DebugCommand::StepIn => Ok(Flow::Resume(ResumeAction::StepIn)),
            DebugCommand::StepExpr => Ok(Flow::Resume(ResumeAction::StepExpr)),
            DebugCommand::Finish => Ok(Flow::Resume(ResumeAction::StepOut)),
            DebugCommand::Until(line) => match line {
                None => Ok(Flow::Resume(ResumeAction::StepOut)),
                Some(line) => {
                    let cur_line = ctx
                        .frame(self.selected)
                        .and_then(|f| f.span.as_ref())
                        .map(|s| s.start_line);
                    if cur_line == Some(line) {
                        return Ok(Flow::Resume(ResumeAction::Next));
                    }
                    let (id, actual) = self.add_breakpoint(ctx, line, None, None, true);
                    println!(
                        "{}",
                        self.colors.yellow(&format!(
                            "Temporary breakpoint {} at {}:{}",
                            id, self.file, actual
                        ))
                    );
                    Ok(Flow::Resume(ResumeAction::Continue))
                }
            },
            DebugCommand::Up => {
                if self.selected + 1 >= ctx.frames().len() {
                    println!("Already at outermost frame.");
                } else {
                    self.selected += 1;
                    if let Some(f) = ctx.frame(self.selected) {
                        println!(
                            "Selected frame #{} ({})",
                            self.selected,
                            self.colors.cyan(&f.name)
                        );
                    }
                    self.show_current(ctx);
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Down => {
                if self.selected == 0 {
                    println!("Already at innermost frame.");
                } else {
                    self.selected -= 1;
                    if let Some(f) = ctx.frame(self.selected) {
                        println!(
                            "Selected frame #{} ({})",
                            self.selected,
                            self.colors.cyan(&f.name)
                        );
                    }
                    self.show_current(ctx);
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Break { line, condition } => {
                let (id, actual) = self.add_breakpoint(ctx, line, condition, None, false);
                println!(
                    "{}",
                    self.colors
                        .yellow(&format!("Breakpoint {} at {}:{}", id, self.file, actual))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::FuncBreak { name, condition } => {
                let id = self.add_function_breakpoint(ctx, name.clone(), condition);
                println!(
                    "{}",
                    self.colors
                        .yellow(&format!("Breakpoint {} at function {}", id, name))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::Condition { id, condition } => {
                let mut changed = false;
                for bp in self.breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.condition = condition.clone();
                        changed = true;
                    }
                }
                for bp in self.function_breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.condition = condition.clone();
                        changed = true;
                    }
                }
                if !changed {
                    return Err(format!("condition: no breakpoint with id {}", id));
                }
                self.sync_breakpoints(ctx);
                match condition {
                    Some(c) => println!("Condition of breakpoint {} set to: {}", id, c),
                    None => println!("Condition of breakpoint {} cleared.", id),
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Ignore { id, count } => {
                if !ctx.session.set_ignore(id, count) {
                    return Err(format!("ignore: no breakpoint with id {}", id));
                }
                if count == 0 {
                    println!("Ignore count of breakpoint {} cleared.", id);
                } else {
                    println!("Breakpoint {} will ignore the next {} hit(s).", id, count);
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Enable(id) | DebugCommand::Disable(id) => {
                let enable = matches!(cmd, DebugCommand::Enable(_));
                let mut changed = false;
                for bp in self.breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.enabled = enable;
                        changed = true;
                    }
                }
                for bp in self.function_breakpoints.borrow_mut().iter_mut() {
                    if bp.id == id {
                        bp.enabled = enable;
                        changed = true;
                    }
                }
                if !changed {
                    return Err(format!(
                        "{}: no breakpoint with id {}",
                        if enable { "enable" } else { "disable" },
                        id
                    ));
                }
                self.sync_breakpoints(ctx);
                println!(
                    "Breakpoint {} {}.",
                    id,
                    if enable { "enabled" } else { "disabled" }
                );
                Ok(Flow::Loop)
            }
            DebugCommand::TBreak { line, condition } => {
                let (id, actual) = self.add_breakpoint(ctx, line, condition, None, true);
                println!(
                    "{}",
                    self.colors.yellow(&format!(
                        "Temporary breakpoint {} at {}:{}",
                        id, self.file, actual
                    ))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::Dprintf { line, format } => {
                let (id, actual) =
                    self.add_breakpoint(ctx, line, None, Some(format.clone()), false);
                println!(
                    "{}",
                    self.colors.yellow(&format!(
                        "Logpoint {} at {}:{}: {}",
                        id, self.file, actual, format
                    ))
                );
                Ok(Flow::Loop)
            }
            DebugCommand::Delete(arg) => {
                let mut bps = self.breakpoints.borrow_mut();
                match arg {
                    None => {
                        let n = bps.len() + self.function_breakpoints.borrow().len();
                        bps.clear();
                        self.function_breakpoints.borrow_mut().clear();
                        drop(bps);
                        self.temp_ids.clear();
                        self.sync_breakpoints(ctx);
                        println!("Deleted {} breakpoint(s).", n);
                    }
                    Some(s) => {
                        let before = bps.len();
                        let mut removed = 0usize;
                        if let Ok(id) = s.parse::<i64>() {
                            bps.retain(|b| b.id != id);
                            removed += before - bps.len();
                            let fbefore = self.function_breakpoints.borrow().len();
                            self.function_breakpoints
                                .borrow_mut()
                                .retain(|b| b.id != id);
                            removed += fbefore - self.function_breakpoints.borrow().len();
                            if removed == 0 {
                                // Fall back to treating a numeric argument as a line.
                                if let Ok(line) = s.parse::<u32>() {
                                    bps.retain(|b| b.line != line);
                                    removed = before - bps.len();
                                }
                            }
                        } else if let Ok(line) = s.parse::<u32>() {
                            bps.retain(|b| b.line != line);
                            removed = before - bps.len();
                        } else {
                            return Err(format!("delete: expected id or line, got: {}", s));
                        }
                        let mut kept: HashSet<i64> = bps.iter().map(|b| b.id).collect();
                        kept.extend(self.function_breakpoints.borrow().iter().map(|b| b.id));
                        self.temp_ids.retain(|id| kept.contains(id));
                        drop(bps);
                        if removed > 0 {
                            self.sync_breakpoints(ctx);
                            println!("Deleted {} breakpoint(s).", removed);
                        } else {
                            println!("No matching breakpoint.");
                        }
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Calls(count) => {
                let records = ctx.session.call_history_snapshot(Some(count.unwrap_or(20)));
                if records.is_empty() {
                    println!("No calls recorded yet.");
                } else {
                    println!("Call history (last {} call(s)):", records.len());
                    let last = records.len() - 1;
                    for (i, rec) in records.iter().enumerate() {
                        let mark = if i == last { ">" } else { " " };
                        let loc = match &rec.span {
                            Some(s) => format!(" at {}:{}:{}", s.file, s.start_line, s.start_col),
                            None => String::new(),
                        };
                        let tail = if rec.tail { " (tail call)" } else { "" };
                        println!(
                            "{} {} {}{}{}",
                            self.colors.yellow(mark),
                            self.colors.dim(&format!("[{}]", i + 1)),
                            self.colors.cyan(&rec.name),
                            self.colors.dim(&loc),
                            self.colors.dim(tail)
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Capture(name) => {
                let name = match name {
                    Some(n) => n,
                    None => {
                        let n = format!("k{}", self.next_capture_id);
                        self.next_capture_id += 1;
                        n
                    }
                };
                let cont = ctx.capture_continuation()?;
                let loc = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| format!("{}:{}:{}", s.file, s.start_line, s.start_col))
                    .unwrap_or_else(|| "<unknown location>".into());
                self.captures.insert(name.clone(), cont);
                println!("Captured continuation '{}' at {}.", name, loc);
                Ok(Flow::Loop)
            }
            DebugCommand::Resume { name, value } => {
                let Some(target) = self.captures.get(&name).cloned() else {
                    return Err(format!("resume: unknown continuation '{}'", name));
                };
                if !ctx.has_continuation() {
                    return Err("resume: no continuation available at this stop".into());
                }
                let value = ctx.evaluate_at(Some(self.selected), &value)?;
                println!(
                    "Resuming continuation '{}' with {}.",
                    name,
                    write_to_string(&value)
                );
                ctx.session.schedule_jump(target, value);
                Ok(Flow::Resume(ResumeAction::Jump))
            }
            DebugCommand::InfoBreakpoints => {
                let bps = ctx.session.breakpoints_snapshot();
                let fn_bps = ctx.session.function_breakpoints_snapshot();
                if bps.is_empty() && fn_bps.is_empty() {
                    println!("No breakpoints.");
                } else {
                    for b in bps {
                        let cond = b
                            .condition
                            .as_deref()
                            .map(|c| format!(" if {}", c))
                            .unwrap_or_default();
                        let hit = b
                            .hit_condition
                            .as_deref()
                            .map(|h| format!(" hit{}", h))
                            .unwrap_or_default();
                        let tail = b
                            .log_message
                            .as_deref()
                            .map(|m| format!(" log={:?}", m))
                            .unwrap_or_default();
                        let ign = if b.ignore > 0 {
                            format!(" ignore={}", b.ignore)
                        } else {
                            String::new()
                        };
                        let off = if b.enabled { "" } else { " disabled" };
                        println!(
                            "{}: {}{}{} (hits: {})",
                            self.colors.yellow(&b.id.to_string()),
                            self.colors.cyan(&format!("{}:{}", b.file, b.line)),
                            self.colors.dim(&format!("{}{}{}{}", cond, hit, tail, ign)),
                            off,
                            self.colors.green(&b.hits.to_string())
                        );
                    }
                    for b in fn_bps {
                        let cond = b
                            .condition
                            .as_deref()
                            .map(|c| format!(" if {}", c))
                            .unwrap_or_default();
                        let tail = b
                            .log_message
                            .as_deref()
                            .map(|m| format!(" log={:?}", m))
                            .unwrap_or_default();
                        let ign = if b.ignore > 0 {
                            format!(" ignore={}", b.ignore)
                        } else {
                            String::new()
                        };
                        let off = if b.enabled { "" } else { " disabled" };
                        println!(
                            "{}: {}{}{} (hits: {})",
                            self.colors.yellow(&b.id.to_string()),
                            self.colors.cyan(&format!("function {}", b.name)),
                            self.colors.dim(&format!("{}{}{}", cond, tail, ign)),
                            off,
                            self.colors.green(&b.hits.to_string())
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::InfoDisplay => {
                if self.displays.is_empty() {
                    println!("No display expressions.");
                } else {
                    let items: Vec<String> = self
                        .displays
                        .iter()
                        .map(|(id, expr)| {
                            format!("{}: {}", self.colors.yellow(&id.to_string()), expr)
                        })
                        .collect();
                    for item in items {
                        println!("{}", item);
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Backtrace => {
                for (i, f) in ctx.frames().iter().enumerate() {
                    let selected = i == self.selected;
                    let mark = if selected { "*" } else { " " };
                    let idx = format!("#{:<2}", i);
                    let name = if selected {
                        self.colors.paint("1;36", &f.name)
                    } else {
                        self.colors.cyan(&f.name)
                    };
                    let tail = if f.tail { " (tail call)" } else { "" };
                    let loc = match &f.span {
                        Some(s) => {
                            format!(" at {}:{}:{}{}", s.file, s.start_line, s.start_col, tail)
                        }
                        None => tail.to_string(),
                    };
                    if selected {
                        println!(
                            "{} {} {}{}",
                            self.colors.yellow(mark),
                            self.colors.dim(&idx),
                            name,
                            self.colors.dim(&loc)
                        );
                    } else {
                        println!(
                            "{} {} {}{}",
                            mark,
                            self.colors.dim(&idx),
                            name,
                            self.colors.dim(&loc)
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Frame(n) => {
                if n < ctx.frames().len() {
                    self.selected = n;
                    println!(
                        "Selected frame #{} ({})",
                        n,
                        self.colors.cyan(&ctx.frames()[n].name)
                    );
                    self.show_current(ctx);
                } else {
                    return Err(format!(
                        "frame: no frame {} (have {} frame(s))",
                        n,
                        ctx.frames().len()
                    ));
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Locals => {
                self.show_scope(ctx, "Locals")?;
                Ok(Flow::Loop)
            }
            DebugCommand::Globals => {
                self.show_scope(ctx, "Globals")?;
                Ok(Flow::Loop)
            }
            DebugCommand::Print(e) | DebugCommand::Eval(e) => {
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", write_to_string(&v));
                Ok(Flow::Loop)
            }
            DebugCommand::PrettyPrint(e) => {
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", pretty_to_string(&v));
                Ok(Flow::Loop)
            }
            DebugCommand::Expand(expr) => {
                let expanded = match expr {
                    Some(e) => ctx.expand_at(Some(self.selected), &e)?,
                    None => ctx.expand_current(Some(self.selected))?,
                };
                println!("{}", pretty_to_string(&expanded));
                Ok(Flow::Loop)
            }
            DebugCommand::Inspect(e) => {
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", self.format_inspect(&v));
                Ok(Flow::Loop)
            }
            DebugCommand::Display(expr) => {
                let id = self.next_display_id;
                self.next_display_id += 1;
                self.displays.push((id, expr.clone()));
                println!(
                    "Display {}: {}",
                    self.colors.yellow(&id.to_string()),
                    self.colors.cyan(&expr)
                );
                self.print_display_value(ctx, id, &expr, self.selected);
                Ok(Flow::Loop)
            }
            DebugCommand::Undisplay(arg) => {
                match arg {
                    None => {
                        let n = self.displays.len();
                        self.displays.clear();
                        println!("Deleted {} display expression(s).", n);
                    }
                    Some(id) => {
                        let before = self.displays.len();
                        self.displays.retain(|(i, _)| *i != id);
                        if self.displays.len() < before {
                            println!("Deleted display {}.", id);
                        } else {
                            println!("No matching display.");
                        }
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::List(line) => {
                let total = self.source_lines.len() as u32;
                let current_line = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| s.start_line);
                let (start, end, marker) = if let Some(center) = line {
                    if center == 0 || center > total {
                        return Err(format!("list: line {} out of range 1..={}", center, total));
                    }
                    (
                        center.saturating_sub(5).max(1),
                        (center + 5).min(total),
                        Some(center),
                    )
                } else if let Some((_, prev_end)) = self.list_last {
                    let start = prev_end + 1;
                    if start > total {
                        println!("(end of file)");
                        return Ok(Flow::Loop);
                    }
                    (start, (start + 9).min(total), current_line)
                } else {
                    let Some(center) = current_line else {
                        return Err("list: no current line; give LINE".into());
                    };
                    if center == 0 || center > total {
                        return Err(format!("list: line {} out of range 1..={}", center, total));
                    }
                    (
                        center.saturating_sub(5).max(1),
                        (center + 5).min(total),
                        Some(center),
                    )
                };
                self.list_last = Some((start, end));
                self.print_source_range(ctx, start, end, marker);
                Ok(Flow::Loop)
            }
            DebugCommand::LongList(line) => {
                let total = self.source_lines.len() as u32;
                let current_line = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| s.start_line);
                let Some(center) = line.or(current_line) else {
                    return Err("longlist: no current line; give LINE".into());
                };
                if center == 0 || center > total {
                    return Err(format!(
                        "longlist: line {} out of range 1..={}",
                        center, total
                    ));
                }
                let start = center.saturating_sub(20).max(1);
                let end = (center + 20).min(total);
                self.print_source_range(ctx, start, end, Some(center));
                Ok(Flow::Loop)
            }
            DebugCommand::ListPrev => {
                let Some((prev_start, _)) = self.list_last else {
                    return Err("list: no previous listing".into());
                };
                let end = prev_start.saturating_sub(1);
                if end == 0 {
                    println!("(beginning of file)");
                    return Ok(Flow::Loop);
                }
                let start = end.saturating_sub(9).max(1);
                self.list_last = Some((start, end));
                let current_line = ctx
                    .frame(self.selected)
                    .and_then(|f| f.span.as_ref())
                    .map(|s| s.start_line);
                self.print_source_range(ctx, start, end, current_line);
                Ok(Flow::Loop)
            }
            DebugCommand::Where => {
                if let Some(f) = ctx.frame(self.selected) {
                    println!(
                        "#{} {} at {}",
                        self.selected,
                        self.colors.cyan(&f.name),
                        self.colors.cyan(&self.location_text(f.span.as_ref()))
                    );
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Winds => {
                let winds = ctx.winds();
                if winds.is_empty() {
                    println!("No active dynamic-wind frames.");
                } else {
                    println!("Dynamic-wind chain (outermost to innermost):");
                    for (i, w) in winds.iter().enumerate() {
                        println!(
                            "  #{} {} {}  {} {}",
                            self.colors.yellow(&i.to_string()),
                            self.colors.dim("before:"),
                            w.before,
                            self.colors.dim("after:"),
                            w.after
                        );
                    }
                }
                Ok(Flow::Loop)
            }
            DebugCommand::Run => {
                self.restart.set(true);
                self.captures.clear();
                self.next_capture_id = 1;
                println!("{}", self.colors.cyan("Restarting program..."));
                Ok(Flow::Resume(ResumeAction::Abort))
            }
            DebugCommand::Quit => {
                println!("Quit.");
                Ok(Flow::Resume(ResumeAction::Abort))
            }
            DebugCommand::Expr(e) => {
                if e.trim().is_empty() {
                    return Ok(Flow::Loop);
                }
                let v = ctx.evaluate_at(Some(self.selected), &e)?;
                println!("{}", write_to_string(&v));
                Ok(Flow::Loop)
            }
        }
    }

    fn print_source_range(&self, ctx: &StopContext, start: u32, end: u32, marker: Option<u32>) {
        let env = self.selected_env(ctx);
        for n in start..=end {
            let text = self
                .source_lines
                .get((n - 1) as usize)
                .map(|s| s.as_str())
                .unwrap_or("");
            let is_mark = marker == Some(n);
            let shown = if self.colors.0 {
                highlight_debug_line(text, env.as_ref())
            } else {
                text.to_string()
            };
            println!(
                "{} {}: {}",
                if is_mark {
                    self.colors.yellow(">")
                } else {
                    " ".to_string()
                },
                self.colors.green(&format!("{:4}", n)),
                shown
            );
        }
    }

    fn inspect_atom(&self, v: &Value) -> String {
        let s = write_to_string(v);
        match v {
            Value::Int(_) | Value::Rational(_) | Value::Real(_) | Value::Complex(_) => {
                self.colors.yellow(&s)
            }
            Value::Str(_) | Value::Char(_) => self.colors.green(&s),
            Value::Symbol(_) => self.colors.cyan(&s),
            Value::Bool(_) => self.colors.paint("35", &s),
            _ => self.colors.dim(&s),
        }
    }

    fn format_inspect(&self, v: &Value) -> String {
        let mut out = String::new();
        let mut seen = HashSet::new();
        self.write_inspect(v, 0, &mut out, &mut seen);
        out
    }

    fn write_inspect(&self, v: &Value, depth: usize, out: &mut String, seen: &mut HashSet<usize>) {
        const MAX_DEPTH: usize = 6;
        const MAX_ITEMS: usize = 100;
        let indent = "  ".repeat(depth);
        let child_indent = "  ".repeat(depth + 1);
        match v {
            Value::Pair(p) => {
                let ptr = Rc::as_ptr(p) as *const () as usize;
                if seen.contains(&ptr) {
                    out.push_str(&self.colors.dim("<cycle>"));
                    return;
                }
                if depth >= MAX_DEPTH {
                    out.push_str(&self.colors.dim("(…)"));
                    return;
                }
                seen.insert(ptr);
                let mut inserted = vec![ptr];
                out.push_str(&self.colors.dim("(\n"));
                let mut cur = v.clone();
                let mut idx = 0usize;
                while let Value::Pair(ref q) = cur {
                    let qptr = Rc::as_ptr(q) as *const () as usize;
                    if qptr != ptr && seen.contains(&qptr) {
                        out.push_str(&child_indent);
                        out.push_str(&self.colors.dim(". <cycle>\n"));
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
                    out.push_str(&self.colors.dim(&format!("[{}] ", idx)));
                    self.write_inspect(&head, depth + 1, out, seen);
                    out.push('\n');
                    idx += 1;
                    if idx >= MAX_ITEMS {
                        out.push_str(&child_indent);
                        out.push_str(&self.colors.dim("…\n"));
                        break;
                    }
                    if matches!(tail, Value::Pair(_)) {
                        cur = tail;
                    } else if tail.is_nil() {
                        break;
                    } else {
                        out.push_str(&child_indent);
                        out.push_str(&self.colors.dim(". "));
                        self.write_inspect(&tail, depth + 1, out, seen);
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
                    out.push_str(&self.colors.dim("<cycle>"));
                    return;
                }
                if depth >= MAX_DEPTH {
                    out.push_str(&self.colors.dim("#(…)"));
                    return;
                }
                seen.insert(ptr);
                let items = vec.borrow().clone();
                out.push_str(&self.colors.dim("#(\n"));
                for (i, item) in items.iter().take(MAX_ITEMS).enumerate() {
                    out.push_str(&child_indent);
                    out.push_str(&self.colors.dim(&format!("[{}] ", i)));
                    self.write_inspect(item, depth + 1, out, seen);
                    out.push('\n');
                }
                if items.len() > MAX_ITEMS {
                    out.push_str(&child_indent);
                    out.push_str(&self.colors.dim("…\n"));
                }
                seen.remove(&ptr);
                out.push_str(&indent);
                out.push(')');
            }
            Value::Values(vals) => {
                let ptr = Rc::as_ptr(vals) as *const () as usize;
                if seen.contains(&ptr) {
                    out.push_str(&self.colors.dim("<cycle>"));
                    return;
                }
                if depth >= MAX_DEPTH {
                    out.push_str(&self.colors.dim("#<values …>"));
                    return;
                }
                seen.insert(ptr);
                out.push_str(&self.colors.dim("#<values\n"));
                for (i, item) in vals.iter().take(MAX_ITEMS).enumerate() {
                    out.push_str(&child_indent);
                    out.push_str(&self.colors.dim(&format!("[{}] ", i)));
                    self.write_inspect(item, depth + 1, out, seen);
                    out.push('\n');
                }
                seen.remove(&ptr);
                out.push_str(&indent);
                out.push('>');
            }
            Value::Record(rec) => {
                let ptr = Rc::as_ptr(rec) as *const () as usize;
                if seen.contains(&ptr) {
                    out.push_str(&self.colors.dim("<cycle>"));
                    return;
                }
                if depth >= MAX_DEPTH {
                    out.push_str(&self.colors.dim("#<record …>"));
                    return;
                }
                seen.insert(ptr);
                let rtd = rec.rtd.borrow().clone();
                let mut names = Vec::new();
                collect_cli_field_names(&rtd, &mut names);
                out.push_str(
                    &self
                        .colors
                        .cyan(&format!("#<record {}>\n", sym_str(rtd.name))),
                );
                let fields = rec.fields.borrow().clone();
                for (i, field) in fields.iter().enumerate() {
                    out.push_str(&child_indent);
                    let name = names.get(i).cloned().unwrap_or_else(|| format!("[{}]", i));
                    out.push_str(&self.colors.cyan(&format!("{} = ", name)));
                    self.write_inspect(field, depth + 1, out, seen);
                    out.push('\n');
                }
                seen.remove(&ptr);
                out.push_str(&indent);
                out.push('>');
            }
            Value::Hashtable(ht) => {
                let ptr = Rc::as_ptr(ht) as *const () as usize;
                if seen.contains(&ptr) {
                    out.push_str(&self.colors.dim("<cycle>"));
                    return;
                }
                if depth >= MAX_DEPTH {
                    out.push_str(&self.colors.dim("#<hashtable …>"));
                    return;
                }
                seen.insert(ptr);
                let entries = ht.entries.borrow().clone();
                out.push_str(
                    &self
                        .colors
                        .cyan(&format!("#<hashtable {} entries>\n", entries.len())),
                );
                for (k, val) in entries.iter().take(MAX_ITEMS) {
                    out.push_str(&child_indent);
                    out.push_str(&self.inspect_atom(k));
                    out.push_str(&self.colors.dim(" => "));
                    self.write_inspect(val, depth + 1, out, seen);
                    out.push('\n');
                }
                if entries.len() > MAX_ITEMS {
                    out.push_str(&child_indent);
                    out.push_str(&self.colors.dim("…\n"));
                }
                seen.remove(&ptr);
                out.push_str(&indent);
                out.push('>');
            }
            _ => out.push_str(&self.inspect_atom(v)),
        }
    }

    fn show_scope(&self, ctx: &StopContext, which: &str) -> Result<(), String> {
        let scopes = ctx.scopes(self.selected)?;
        let scope = scopes
            .iter()
            .find(|s| s.name == which)
            .ok_or_else(|| format!("scope {} unavailable", which))?;
        let vars = ctx.variables(scope.variables_reference)?;
        if vars.is_empty() {
            println!(
                "({})",
                if which == "Locals" {
                    "no locals"
                } else {
                    "no globals"
                }
            );
            return Ok(());
        }
        for v in vars {
            println!(
                "{} {} {}",
                self.colors.cyan(&v.name),
                self.colors.dim("="),
                v.value
            );
        }
        Ok(())
    }
}

impl DebugFrontend for CliFrontend {
    fn on_output(&mut self, text: &str) {
        print!("{}{}", self.colors.dim("[log] "), text);
        if !text.ends_with('\n') {
            println!();
        }
        let _ = std::io::stdout().flush();
    }

    fn on_stop(&mut self, ctx: &mut StopContext, reason: StopReason) -> ResumeAction {
        self.selected = 0;
        self.print_stop(ctx, &reason);
        if matches!(reason, StopReason::Entry) {
            println!(
                "{}",
                self.colors
                    .dim("Type `help` for commands, `continue` to run, `quit` to exit.")
            );
        }
        loop {
            let Some(line) = self.readline(ctx) else {
                self.save_history();
                return ResumeAction::Abort;
            };
            if line.trim().is_empty() {
                continue;
            }
            let parsed = match parse_command(&line) {
                Ok(c) => c,
                Err(e) => {
                    println!("Error: {}", e);
                    continue;
                }
            };
            match self.exec(ctx, parsed) {
                Ok(Flow::Loop) => {}
                Ok(Flow::Resume(action)) => {
                    self.save_history();
                    return action;
                }
                Err(e) => println!("Error: {}", e),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Entry point

/// Run the interactive CLI debugger on `path`. Returns the process exit code.
pub fn run_cli(path: &str, force_r6rs: bool, highlight: bool, hint: bool, color: bool) -> i32 {
    let canonical = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string());
    let source = match std::fs::read_to_string(&canonical) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("scheme-rs-dap: cannot read {}: {}", path, e);
            return 2;
        }
    };
    let default_dialect = if force_r6rs || path.ends_with(".sls") || path.ends_with(".r6rs") {
        Dialect::R6rs
    } else {
        Dialect::R5rs
    };
    let breakpoints: Rc<RefCell<Vec<Breakpoint>>> = Rc::new(RefCell::new(Vec::new()));
    let function_breakpoints: Rc<RefCell<Vec<FunctionBreakpoint>>> =
        Rc::new(RefCell::new(Vec::new()));
    let next_id = Rc::new(Cell::new(1i64));
    loop {
        let (dialect, forms, spans) =
            match reader::read_program_with_spans(&source, default_dialect, &canonical) {
                Ok(x) => x,
                Err(reader::ReadError::Eof) => {
                    eprintln!("scheme-rs-dap: unexpected end of input in {}", canonical);
                    return 2;
                }
                Err(reader::ReadError::Msg(m)) => {
                    eprintln!("scheme-rs-dap: read error in {}: {}", canonical, m);
                    return 2;
                }
            };
        let line_starts = spans.line_starts();
        let env = builtins::standard_env_with(dialect);
        let restart = Rc::new(Cell::new(false));
        // Fresh hit counts for a fresh run, keeping the configured locations.
        let active_bps: Vec<Breakpoint> = breakpoints
            .borrow()
            .iter()
            .map(|b| Breakpoint {
                id: b.id,
                file: b.file.clone(),
                line: b.line,
                condition: b.condition.clone(),
                hit_condition: b.hit_condition.clone(),
                log_message: b.log_message.clone(),
                enabled: b.enabled,
                hits: 0,
                ignore: 0,
            })
            .collect();
        let active_fn_bps: Vec<FunctionBreakpoint> = function_breakpoints
            .borrow()
            .iter()
            .map(|b| FunctionBreakpoint {
                id: b.id,
                name: b.name.clone(),
                condition: b.condition.clone(),
                hit_condition: b.hit_condition.clone(),
                log_message: b.log_message.clone(),
                enabled: b.enabled,
                hits: 0,
                ignore: 0,
            })
            .collect();
        let frontend = CliFrontend::new(
            canonical.clone(),
            &source,
            line_starts,
            dialect,
            breakpoints.clone(),
            function_breakpoints.clone(),
            next_id.clone(),
            restart.clone(),
            highlight,
            hint,
            color,
        );
        let session = DebugSession::new(
            spans,
            env.clone(),
            dialect,
            active_bps,
            vec!["uncaught".to_string()],
            true,
            Box::new(frontend),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        session.set_function_breakpoints(active_fn_bps);
        let session = Rc::new(session);
        let res = debug::with_session(session, || {
            crate::repl::catch_internal(|| eval::eval_program(forms, &env))
        });
        if restart.get() {
            continue;
        }
        return match res {
            Ok(Ok(_)) => {
                println!("Program exited normally.");
                0
            }
            Ok(Err(e)) if debug::is_abort(&e) => 0,
            Ok(Err(e)) if debug::parse_exit_error(&e).is_some() => {
                let code = debug::parse_exit_error(&e).unwrap_or(0);
                if code == 0 {
                    println!("Program exited normally.");
                } else {
                    println!("Program exited with code {}.", code);
                }
                code
            }
            Ok(Err(e)) | Err(e) => {
                eprintln!("Error: {}", e);
                1
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_commands() {
        assert_eq!(parse_command("c").unwrap(), DebugCommand::Continue);
        assert_eq!(parse_command(":continue").unwrap(), DebugCommand::Continue);
        assert_eq!(parse_command("n").unwrap(), DebugCommand::Next);
        assert_eq!(parse_command("s").unwrap(), DebugCommand::StepIn);
        assert_eq!(parse_command("o").unwrap(), DebugCommand::Finish);
        assert_eq!(parse_command("q").unwrap(), DebugCommand::Quit);
        assert_eq!(parse_command("bt").unwrap(), DebugCommand::Backtrace);
        assert_eq!(parse_command("i b").unwrap(), DebugCommand::InfoBreakpoints);
        assert_eq!(
            parse_command("b 12 if (> x 3)").unwrap(),
            DebugCommand::Break {
                line: 12,
                condition: Some("(> x 3)".into())
            }
        );
        assert_eq!(
            parse_command("break 7").unwrap(),
            DebugCommand::Break {
                line: 7,
                condition: None
            }
        );
        assert_eq!(parse_command("f 2").unwrap(), DebugCommand::Frame(2));
        assert_eq!(parse_command("l").unwrap(), DebugCommand::List(None));
        assert_eq!(
            parse_command("li 10").unwrap(),
            DebugCommand::List(Some(10))
        );
        assert_eq!(
            parse_command("(+ 1 2)").unwrap(),
            DebugCommand::Expr("(+ 1 2)".into())
        );
        assert!(parse_command("b").is_err());
        assert!(parse_command("f x").is_err());
        assert_eq!(
            parse_command("tb 4 if (> x 1)").unwrap(),
            DebugCommand::TBreak {
                line: 4,
                condition: Some("(> x 1)".into())
            }
        );
        assert_eq!(parse_command("up").unwrap(), DebugCommand::Up);
        assert_eq!(parse_command("dn").unwrap(), DebugCommand::Down);
        assert_eq!(
            parse_command("until 9").unwrap(),
            DebugCommand::Until(Some(9))
        );
        assert_eq!(parse_command("until").unwrap(), DebugCommand::Until(None));
        assert_eq!(
            parse_command("display (+ x 1)").unwrap(),
            DebugCommand::Display("(+ x 1)".into())
        );
        assert_eq!(
            parse_command("undisplay 2").unwrap(),
            DebugCommand::Undisplay(Some(2))
        );
        assert_eq!(
            parse_command("undisplay").unwrap(),
            DebugCommand::Undisplay(None)
        );
        assert_eq!(
            parse_command("dp 7 x={x}").unwrap(),
            DebugCommand::Dprintf {
                line: 7,
                format: "x={x}".into()
            }
        );
        assert_eq!(
            parse_command("info display").unwrap(),
            DebugCommand::InfoDisplay
        );
        assert_eq!(parse_command("info locals").unwrap(), DebugCommand::Locals);
        assert_eq!(
            parse_command("info stack").unwrap(),
            DebugCommand::Backtrace
        );
        // Arbitrary Unicode in a malformed break argument must not panic.
        assert!(parse_command("b 2 \u{00fc}").is_err());
        assert_eq!(
            parse_command("b 3 if (string=? s \"\u{00fc}\")").unwrap(),
            DebugCommand::Break {
                line: 3,
                condition: Some("(string=? s \"\u{00fc}\")".into())
            }
        );
        assert_eq!(
            parse_command("b add1 if (> x 3)").unwrap(),
            DebugCommand::FuncBreak {
                name: "add1".into(),
                condition: Some("(> x 3)".into())
            }
        );
        assert_eq!(
            parse_command("condition 2 (= x 1)").unwrap(),
            DebugCommand::Condition {
                id: 2,
                condition: Some("(= x 1)".into())
            }
        );
        assert_eq!(
            parse_command("condition 2").unwrap(),
            DebugCommand::Condition {
                id: 2,
                condition: None
            }
        );
        assert_eq!(
            parse_command("disable 3").unwrap(),
            DebugCommand::Disable(3)
        );
        assert_eq!(parse_command("enable 3").unwrap(), DebugCommand::Enable(3));
        assert_eq!(parse_command("list -").unwrap(), DebugCommand::ListPrev);
        assert_eq!(parse_command("ll").unwrap(), DebugCommand::LongList(None));
        assert_eq!(
            parse_command("ll 10").unwrap(),
            DebugCommand::LongList(Some(10))
        );
        assert_eq!(parse_command("ls").unwrap(), DebugCommand::Locals);
        assert_eq!(
            parse_command("pp '(1 2)").unwrap(),
            DebugCommand::PrettyPrint("'(1 2)".into())
        );
        assert_eq!(
            parse_command("ignore 3 5").unwrap(),
            DebugCommand::Ignore { id: 3, count: 5 }
        );
        assert_eq!(
            parse_command("ignore 3").unwrap(),
            DebugCommand::Ignore { id: 3, count: 0 }
        );
        assert_eq!(
            parse_command("help break").unwrap(),
            DebugCommand::Help(Some("break".into()))
        );
        assert_eq!(parse_command("help").unwrap(), DebugCommand::Help(None));
        assert_eq!(parse_command("sx").unwrap(), DebugCommand::StepExpr);
        assert_eq!(parse_command("winds").unwrap(), DebugCommand::Winds);
        assert_eq!(parse_command("calls").unwrap(), DebugCommand::Calls(None));
        assert_eq!(
            parse_command("calls 5").unwrap(),
            DebugCommand::Calls(Some(5))
        );
        assert_eq!(parse_command("expand").unwrap(), DebugCommand::Expand(None));
        assert_eq!(
            parse_command("expand (twice 1)").unwrap(),
            DebugCommand::Expand(Some("(twice 1)".into()))
        );
        assert_eq!(
            parse_command("capture").unwrap(),
            DebugCommand::Capture(None)
        );
        assert_eq!(
            parse_command("capture k").unwrap(),
            DebugCommand::Capture(Some("k".into()))
        );
        assert_eq!(
            parse_command("resume k (+ 1 2)").unwrap(),
            DebugCommand::Resume {
                name: "k".into(),
                value: "(+ 1 2)".into()
            }
        );
        assert!(parse_command("b 12abc").is_err());
        assert!(parse_command("condition").is_err());
        assert!(parse_command("ignore").is_err());
        assert!(parse_command("ignore 1 x").is_err());
        assert!(parse_command("pp").is_err());
        assert!(parse_command("ll 0").is_err());
        assert!(parse_command("calls 0").is_err());
        assert!(parse_command("capture a b").is_err());
        assert!(parse_command("resume k").is_err());
    }

    #[test]
    fn command_hints() {
        assert_eq!(
            hint_for_input("b").as_deref(),
            Some("reak LINE|NAME [if EXPR]")
        );
        assert_eq!(hint_for_input("con").as_deref(), Some("tinue"));
        assert_eq!(hint_for_input("l").as_deref(), Some("ist [LINE|-]"));
        assert_eq!(
            hint_for_input("i").as_deref(),
            Some("nfo breakpoints|locals|globals|frame|stack|display")
        );
        assert_eq!(hint_for_input("info b").as_deref(), Some("reakpoints"));
        assert_eq!(
            hint_for_input("quit").as_deref(),
            Some("  — leave the debugger")
        );
        assert_eq!(hint_for_input("(+ 1 2)"), None);
    }

    #[test]
    fn completion_lists_commands_and_symbols() {
        let env = builtins::standard_env_with(Dialect::R5rs);
        let (start, words) = completions_for("con", 3, Some(&env));
        assert_eq!(start, 0);
        assert!(words.iter().any(|w| w == "continue"));
        let (start, words) = completions_for("(disp", 5, Some(&env));
        assert_eq!(start, 1);
        assert!(!words.is_empty());
        assert!(words.iter().all(|w| w.starts_with("disp")));
    }

    #[test]
    fn highlight_toggles() {
        let s = highlight_debug_line("continue", None);
        assert!(s.contains("\x1b["));
        let s = highlight_debug_line("(+ 1 2)", None);
        assert!(s.contains("1"));
        let env = builtins::standard_env_with(Dialect::R5rs);
        // Bound procedure `display` gets the REPL's cyan, special form
        // `lambda` magenta, and numbers yellow.
        let s = highlight_debug_line("(display (lambda (x) 1))", Some(&env));
        assert!(s.contains("\x1b[36mdisplay\x1b[0m"), "s: {:?}", s);
        assert!(s.contains("\x1b[35mlambda\x1b[0m"), "s: {:?}", s);
        assert!(s.contains("\x1b[33m1\x1b[0m"), "s: {:?}", s);
        // Comments gray, strings green.
        let s = highlight_debug_line("; hi", Some(&env));
        assert!(s.contains("\x1b[90m; hi\x1b[0m"), "s: {:?}", s);
        let s = highlight_debug_line("\"abc\"", Some(&env));
        assert!(s.contains("\x1b[32m\"abc\"\x1b[0m"), "s: {:?}", s);
    }

    #[test]
    fn colors_respect_toggle() {
        let on = Colors(true);
        assert!(on.cyan("x").contains("\x1b[36mx\x1b[0m"));
        let off = Colors(false);
        assert_eq!(off.cyan("x"), "x");
        assert_eq!(off.yellow("y"), "y");
        assert_eq!(off.dim("z"), "z");
    }
}

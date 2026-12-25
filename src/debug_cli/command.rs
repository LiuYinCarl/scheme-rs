//! CLI debugger command table, parsed command enum and pure parser.
//!
//! `COMMANDS` is the single source of truth for names/aliases used by help,
//! completion and `parse_command`.

use crate::error::EvalError;
// ---------------------------------------------------------------------------
// Command table and pure parsing (unit-testable without a terminal)

pub struct CmdSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub args: &'static str,
    pub desc: &'static str,
}

impl CmdSpec {
    pub(super) fn names(&self) -> impl Iterator<Item = &'static str> {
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

pub(super) fn is_command_name(name: &str) -> bool {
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
pub fn parse_command(line: &str) -> Result<DebugCommand, EvalError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(DebugCommand::Expr(String::new()));
    }
    let (word, rest) = match trimmed.split_once(char::is_whitespace) {
        Some((w, r)) => (w, r.trim()),
        None => (trimmed, ""),
    };
    let cmd = word.strip_prefix(':').unwrap_or(word).to_ascii_lowercase();
    // Resolve aliases through the single command table; parser arms below
    // only handle canonical names.
    let canonical = COMMANDS
        .iter()
        .find(|c| c.names().any(|n| n == cmd))
        .map(|c| c.name)
        .unwrap_or(cmd.as_str());
    match canonical {
        "help" => Ok(DebugCommand::Help(if rest.is_empty() {
            None
        } else {
            Some(rest.to_ascii_lowercase())
        })),
        "continue" => Ok(DebugCommand::Continue),
        "next" => Ok(DebugCommand::Next),
        "step" => Ok(DebugCommand::StepIn),
        "step-expr" => Ok(DebugCommand::StepExpr),
        "finish" => Ok(DebugCommand::Finish),
        "until" => {
            if rest.is_empty() {
                Ok(DebugCommand::Until(None))
            } else {
                let line_no: u32 = rest
                    .parse()
                    .map_err(|_| format!("until: invalid line number: {}", rest))?;
                Ok(DebugCommand::Until(Some(line_no)))
            }
        }
        "up" => Ok(DebugCommand::Up),
        "down" => Ok(DebugCommand::Down),
        "break" => {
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
        "tbreak" => {
            let (target, condition) = parse_break_target("tbreak", rest)?;
            let line_no = parse_line_no("tbreak", &target)?;
            Ok(DebugCommand::TBreak {
                line: line_no,
                condition,
            })
        }
        "condition" => {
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
        "ignore" => {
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
        "enable" => {
            let id: i64 = rest
                .parse()
                .map_err(|_| format!("enable: invalid breakpoint id: {}", rest))?;
            Ok(DebugCommand::Enable(id))
        }
        "disable" => {
            let id: i64 = rest
                .parse()
                .map_err(|_| format!("disable: invalid breakpoint id: {}", rest))?;
            Ok(DebugCommand::Disable(id))
        }
        "dprintf" => {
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
        "delete" => Ok(DebugCommand::Delete(if rest.is_empty() {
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
        "info" => {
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
                _ => Err(format!("info: unknown topic: {}", rest).into()),
            }
        }
        "backtrace" => Ok(DebugCommand::Backtrace),
        "frame" => {
            let n: usize = rest
                .parse()
                .map_err(|_| format!("frame: expected a frame number, got: {}", rest))?;
            Ok(DebugCommand::Frame(n))
        }
        "locals" => Ok(DebugCommand::Locals),
        "globals" => Ok(DebugCommand::Globals),
        "print" => {
            if rest.is_empty() {
                Err("print: expected an expression".into())
            } else {
                Ok(DebugCommand::Print(rest.to_string()))
            }
        }
        "pp" => {
            if rest.is_empty() {
                Err("pp: expected an expression".into())
            } else {
                Ok(DebugCommand::PrettyPrint(rest.to_string()))
            }
        }
        "eval" => {
            if rest.is_empty() {
                Err("eval: expected an expression".into())
            } else {
                Ok(DebugCommand::Eval(rest.to_string()))
            }
        }
        "expand" => Ok(DebugCommand::Expand(if rest.is_empty() {
            None
        } else {
            Some(rest.to_string())
        })),
        "inspect" => {
            if rest.is_empty() {
                Err("inspect: expected an expression".into())
            } else {
                Ok(DebugCommand::Inspect(rest.to_string()))
            }
        }
        "display" => {
            if rest.is_empty() {
                Err("display: expected an expression".into())
            } else {
                Ok(DebugCommand::Display(rest.to_string()))
            }
        }
        "undisplay" => {
            if rest.is_empty() {
                Ok(DebugCommand::Undisplay(None))
            } else {
                let id: i64 = rest
                    .parse()
                    .map_err(|_| format!("undisplay: invalid display number: {}", rest))?;
                Ok(DebugCommand::Undisplay(Some(id)))
            }
        }
        "list" => {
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
        "longlist" => {
            if rest.is_empty() {
                Ok(DebugCommand::LongList(None))
            } else {
                let line_no = parse_line_no("longlist", rest)?;
                Ok(DebugCommand::LongList(Some(line_no)))
            }
        }
        "where" => Ok(DebugCommand::Where),
        "winds" => Ok(DebugCommand::Winds),
        "run" => Ok(DebugCommand::Run),
        "quit" => Ok(DebugCommand::Quit),
        _ => Ok(DebugCommand::Expr(trimmed.to_string())),
    }
}

fn parse_break_target(cmd: &str, rest: &str) -> Result<(String, Option<String>), EvalError> {
    if rest.is_empty() {
        return Err(format!("{}: expected LINE|NAME [if EXPR]", cmd).into());
    }
    let lower = rest.to_ascii_lowercase();
    let mut target = rest.trim();
    let mut condition = None;
    if let Some(idx) = find_if_keyword(&lower) {
        target = rest[..idx].trim();
        condition = Some(rest[idx + 2..].trim().to_string());
    }
    if target.is_empty() || target.contains(char::is_whitespace) {
        return Err(format!("{}: invalid breakpoint target: {}", cmd, target).into());
    }
    if condition.as_deref() == Some("") {
        return Err(format!("{}: missing condition after if", cmd).into());
    }
    Ok((target.to_string(), condition))
}

fn parse_line_no(cmd: &str, target: &str) -> Result<u32, EvalError> {
    let line_no: u32 = target
        .parse()
        .map_err(|_| format!("{}: invalid line number: {}", cmd, target))?;
    if line_no == 0 {
        return Err(format!("{}: line numbers start at 1", cmd).into());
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

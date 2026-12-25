//! Shared single-line Scheme syntax highlighter.
//!
//! Used by the REPL input line, debugger input line and debugger source
//! listings so colour conventions and token scanning stay in one place.

use std::rc::Rc;

use crate::dialect::Dialect;
use crate::env::{resolve, Env, Meaning, KEYWORDS};
use crate::number;
use crate::value::intern;

pub(crate) fn paint(out: &mut String, code: &str, s: &str) {
    out.push_str("\x1b[");
    out.push_str(code);
    out.push('m');
    out.push_str(s);
    out.push_str("\x1b[0m");
}

/// Highlight one Scheme source line.
///
/// `extra_keywords` are caller-specific pseudo commands (e.g. REPL `time`/
/// `view`) that should receive the keyword/macro colour even without a
/// binding. `env == None` is used for source listings when no frame
/// environment is available yet; the caller supplies the dialect fallback.
pub(crate) fn highlight_scheme_line(
    line: &str,
    env: Option<&Rc<Env>>,
    dialect: Dialect,
    extra_keywords: &[&str],
) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ';' => {
                paint(&mut out, "90", &chars[i..].iter().collect::<String>());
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
                paint(&mut out, "32", &s);
            }
            '(' | ')' => {
                paint(&mut out, "90", &c.to_string());
                i += 1;
            }
            '\'' | '`' | ',' => {
                paint(&mut out, "35", &c.to_string());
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
                highlight_token(&mut out, &tok, env, dialect, extra_keywords);
            }
        }
    }
    out
}

fn highlight_token(
    out: &mut String,
    tok: &str,
    env: Option<&Rc<Env>>,
    dialect: Dialect,
    extra_keywords: &[&str],
) {
    if number::parse_number(tok).is_some() || tok == "#t" || tok == "#f" || tok.starts_with("#\\") {
        paint(out, "33", tok);
        return;
    }
    if extra_keywords.iter().any(|kw| kw.eq_ignore_ascii_case(tok)) {
        paint(out, "35", tok);
        return;
    }
    if let Some(env) = env {
        let folded = if env.dialect().folds_case() {
            tok.to_lowercase()
        } else {
            tok.to_string()
        };
        let sym = intern(&folded);
        match resolve(env, sym) {
            Meaning::Keyword(_) | Meaning::Macro(_) => paint(out, "35", tok),
            Meaning::Var(_) => paint(out, "36", tok),
            Meaning::Unbound => out.push_str(tok),
        }
    } else {
        let folded = if dialect.folds_case() {
            tok.to_lowercase()
        } else {
            tok.to_string()
        };
        if KEYWORDS.contains(&folded.as_str()) {
            paint(out, "35", tok);
        } else {
            out.push_str(tok);
        }
    }
}

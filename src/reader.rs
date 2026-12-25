//! Datum reader: R5RS lexical syntax plus the R6RS extensions.
//!
//! R5RS mode (`Dialect::R5rs`, the default) preserves the historical
//! behavior exactly: identifiers are folded to lower case, `#\space`-style
//! character names are matched case-insensitively, unknown string escapes
//! fall through to the escaped character, and the reader is deliberately
//! permissive (`.`/`+.`/`]` read as symbols).
//!
//! R6RS mode (`Dialect::R6rs`) switches to the R6RS lexical grammar:
//! case-sensitive identifiers, `#| ... |#` nested block comments, `#;` datum
//! comments, `[` `]` as list delimiters, `|...|` identifiers, R6RS character
//! names and `#\x<hex>` literals, `\x<hex>;` string escapes with line
//! continuations, and `#'` / `` #` `` / `#,` / `#,@` syntax quoting.
//!
//! Everything goes through a small `Reader` wrapper that adds pushback, so
//! multi-character lookahead (`#|`, `#;`) does not require a peekable source
//! and `CharSource` stays a one-character-lookahead trait.

use std::cell::RefCell;
use std::rc::Rc;

use num_traits::ToPrimitive;

use crate::dialect::Dialect;
use crate::number;
use crate::source_map::{SourceMap, SourcePos, SourceSpan};
use crate::value::{cons, intern, list_from_vec, proper_list, sym_str, Value};

#[derive(Debug)]
pub enum ReadError {
    /// Unexpected end of input (more input could complete the datum).
    Eof,
    Msg(String),
}

pub type ReadResult<T> = Result<T, ReadError>;

fn err<T>(m: impl Into<String>) -> ReadResult<T> {
    Err(ReadError::Msg(m.into()))
}

/// A source of characters with one-char lookahead.
pub trait CharSource {
    fn peek_char(&mut self) -> Option<char>;
    fn next_char(&mut self) -> Option<char>;
}

pub struct StrSource {
    chars: Vec<char>,
    pos: usize,
}

impl StrSource {
    pub fn new(s: &str) -> StrSource {
        StrSource {
            chars: s.chars().collect(),
            pos: 0,
        }
    }
}

impl CharSource for StrSource {
    fn peek_char(&mut self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn next_char(&mut self) -> Option<char> {
        let c = self.peek_char();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }
}

/// Lexical options for one read. `allow_directive` is only enabled by
/// `read_program` for the leading `#!r6rs`; runtime `read` must reject it.
#[derive(Clone, Copy)]
pub struct ReadOptions {
    pub dialect: Dialect,
    pub allow_directive: bool,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions {
            dialect: Dialect::R5rs,
            allow_directive: false,
        }
    }
}

impl ReadOptions {
    pub fn for_dialect(d: Dialect) -> ReadOptions {
        ReadOptions {
            dialect: d,
            allow_directive: false,
        }
    }
}

/// Sentinel produced by the reader for a leading `#!r6rs`. The leading space
/// makes it impossible to write as a normal symbol, so it cannot collide with
/// user data. Only `read_program` may hand it back to a caller.
const DIRECTIVE_R6RS: &str = " #!r6rs";

pub fn is_r6rs_directive(v: &Value) -> bool {
    matches!(v, Value::Symbol(s) if sym_str(*s) == DIRECTIVE_R6RS)
}

// ---------------------------------------------------------------------------
// Reader with pushback

struct Reader<'a> {
    src: &'a mut dyn CharSource,
    /// Pushed-back characters, most recently read last. `next` pops from the
    /// back, so the order seen by callers is preserved.
    pushed: Vec<char>,
    opts: ReadOptions,
    /// 1-based line / column of the next character to be consumed.
    line: u32,
    col: u32,
    file: Rc<str>,
    spans: Option<&'a mut SourceMap>,
    /// Non-zero while reading quoted/syntax data or `#;`-discarded datums:
    /// their inner objects must not enter the executable SourceMap.
    suppress_spans: usize,
}

impl<'a> Reader<'a> {
    fn new(src: &'a mut dyn CharSource, opts: ReadOptions) -> Reader<'a> {
        Reader {
            src,
            pushed: Vec::new(),
            opts,
            line: 1,
            col: 1,
            file: Rc::from("<string>"),
            spans: None,
            suppress_spans: 0,
        }
    }

    fn with_spans(
        src: &'a mut dyn CharSource,
        opts: ReadOptions,
        file: Rc<str>,
        spans: &'a mut SourceMap,
    ) -> Reader<'a> {
        Reader {
            src,
            pushed: Vec::new(),
            opts,
            line: 1,
            col: 1,
            file,
            spans: Some(spans),
            suppress_spans: 0,
        }
    }

    fn pos(&self) -> SourcePos {
        SourcePos {
            line: self.line,
            col: self.col,
        }
    }

    fn advance_pos(&mut self, c: char) {
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
    }

    /// Record a span for a freshly read heap object (lists/vectors).
    fn record_span(&mut self, v: &Value, start: SourcePos) {
        if self.suppress_spans > 0 {
            return;
        }
        if let Some(spans) = self.spans.as_deref_mut() {
            let span = SourceSpan {
                file: self.file.clone(),
                start_line: start.line,
                start_col: start.col,
                end_line: self.line,
                end_col: self.col,
            };
            spans.insert(v, span);
        }
    }

    fn read_without_spans(&mut self) -> ReadResult<Value> {
        self.suppress_spans += 1;
        let r = self.read_datum();
        self.suppress_spans -= 1;
        r
    }

    fn r6rs(&self) -> bool {
        self.opts.dialect.is_r6rs()
    }

    fn peek(&mut self) -> Option<char> {
        if let Some(c) = self.pushed.last() {
            Some(*c)
        } else {
            self.src.peek_char()
        }
    }

    /// Second character of lookahead. May buffer one character from the
    /// underlying source; that character is still returned by `next`.
    fn peek2(&mut self) -> Option<char> {
        match self.pushed.len() {
            0 => {
                let c = self.src.next_char()?;
                self.pushed.push(c);
                self.src.peek_char()
            }
            1 => self.src.peek_char(),
            n => Some(self.pushed[n - 2]),
        }
    }

    fn next(&mut self) -> Option<char> {
        let c = if let Some(c) = self.pushed.pop() {
            Some(c)
        } else {
            self.src.next_char()
        };
        if let Some(c) = c {
            self.advance_pos(c);
        }
        c
    }

    /// R6RS adds `[` `]` to the delimiters. `|` is *not* a delimiter: R6RS
    /// 4.2.1 lists only `( ) [ ] " ; #`, and `|` is part of a number token
    /// (`<mantissa width>`, e.g. `1.1|53`) as well as the start of a
    /// `|...|` identifier (handled directly in `read_datum`).
    fn delimiter(&self, c: char) -> bool {
        c.is_whitespace()
            || matches!(c, '(' | ')' | '"' | ';' | '\'' | '`' | ',')
            || (self.r6rs() && matches!(c, '[' | ']'))
    }

    // -----------------------------------------------------------------------
    // Whitespace and comments

    fn skip_atmosphere(&mut self) -> ReadResult<()> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.next();
                }
                Some(';') => {
                    while let Some(c) = self.next() {
                        if c == '\n' {
                            break;
                        }
                    }
                }
                Some('#') if self.r6rs() => match self.peek2() {
                    Some('|') => {
                        self.next();
                        self.next();
                        self.skip_block_comment()?;
                    }
                    Some(';') => {
                        self.next();
                        self.next();
                        // Discard the commented datum (which may itself
                        // contain comments); R6RS 4.2.3.
                        self.read_without_spans()?;
                    }
                    _ => return Ok(()),
                },
                _ => return Ok(()),
            }
        }
    }

    fn skip_block_comment(&mut self) -> ReadResult<()> {
        let mut depth = 1usize;
        loop {
            match self.next() {
                None => return Err(ReadError::Eof),
                Some('#') if self.peek() == Some('|') => {
                    self.next();
                    depth += 1;
                }
                Some('|') if self.peek() == Some('#') => {
                    self.next();
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                Some(_) => {}
            }
        }
    }

    // -----------------------------------------------------------------------
    // Datums

    fn read_datum(&mut self) -> ReadResult<Value> {
        self.skip_atmosphere()?;
        let start = self.pos();
        let c = match self.next() {
            None => return Err(ReadError::Eof),
            Some(c) => c,
        };
        match c {
            '(' => self.read_list(')', start),
            '[' if self.r6rs() => self.read_list(']', start),
            ')' => err("unexpected )"),
            ']' if self.r6rs() => err("unexpected ]"),
            '\'' => {
                let inner = self.read_without_spans()?;
                let v = list_from_vec(vec![Value::sym("quote"), inner]);
                self.record_span(&v, start);
                Ok(v)
            }
            '`' => {
                let inner = self.read_datum()?;
                let v = list_from_vec(vec![Value::sym("quasiquote"), inner]);
                self.record_span(&v, start);
                Ok(v)
            }
            ',' => {
                let sym = if self.peek() == Some('@') {
                    self.next();
                    "unquote-splicing"
                } else {
                    "unquote"
                };
                let inner = self.read_datum()?;
                let v = list_from_vec(vec![Value::sym(sym), inner]);
                self.record_span(&v, start);
                Ok(v)
            }
            '"' => self.read_string(),
            '#' => self.read_hash(start),
            '|' if self.r6rs() => self.read_bar_symbol(),
            _ => self.read_atom(c),
        }
    }

    fn read_list(&mut self, close: char, start: SourcePos) -> ReadResult<Value> {
        let mut items = Vec::new();
        loop {
            self.skip_atmosphere()?;
            match self.peek() {
                None => return Err(ReadError::Eof),
                Some(c) if c == close => {
                    self.next();
                    let v = list_from_vec(items);
                    self.record_span(&v, start);
                    return Ok(v);
                }
                Some('.') => {
                    // A dot is the dotted-pair marker only when followed by a
                    // delimiter; `(a .b)` reads `.b` as a symbol.
                    let after = self.peek2();
                    if after.map(|c| self.delimiter(c)).unwrap_or(false) {
                        self.next();
                        let tail = self.read_datum()?;
                        self.skip_atmosphere()?;
                        if self.next() != Some(close) {
                            return err(format!("expected {} after dotted pair", close));
                        }
                        let mut out = tail;
                        for x in items.into_iter().rev() {
                            out = cons(x, out);
                        }
                        self.record_span(&out, start);
                        return Ok(out);
                    }
                    items.push(self.read_datum()?);
                }
                _ => items.push(self.read_datum()?),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Strings

    fn read_string(&mut self) -> ReadResult<Value> {
        let mut s = String::new();
        if self.r6rs() {
            self.read_string_r6rs(&mut s)?;
        } else {
            self.read_string_r5rs(&mut s)?;
        }
        Ok(Value::Str(Rc::new(RefCell::new(s))))
    }

    fn read_string_r5rs(&mut self, s: &mut String) -> ReadResult<()> {
        loop {
            match self.next() {
                None => return Err(ReadError::Eof),
                Some('"') => return Ok(()),
                Some('\\') => match self.next() {
                    None => return Err(ReadError::Eof),
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some('r') => s.push('\r'),
                    Some('\\') => s.push('\\'),
                    Some('"') => s.push('"'),
                    Some('0') => s.push('\0'),
                    Some(c) => s.push(c),
                },
                Some(c) => s.push(c),
            }
        }
    }

    fn skip_intraline_whitespace(&mut self) {
        while matches!(self.peek(), Some(' ') | Some('\t')) {
            self.next();
        }
    }

    fn read_string_r6rs(&mut self, s: &mut String) -> ReadResult<()> {
        loop {
            match self.next() {
                None => return Err(ReadError::Eof),
                Some('"') => return Ok(()),
                Some('\\') => match self.next() {
                    None => return Err(ReadError::Eof),
                    Some('a') => s.push('\u{7}'),
                    Some('b') => s.push('\u{8}'),
                    Some('t') => s.push('\t'),
                    Some('n') => s.push('\n'),
                    Some('v') => s.push('\u{b}'),
                    Some('f') => s.push('\u{c}'),
                    Some('r') => s.push('\r'),
                    Some('"') => s.push('"'),
                    Some('\\') => s.push('\\'),
                    Some('x') => s.push(self.read_hex_escape(';')?),
                    // `\<intraline whitespace>*<line ending><intraline ws>*`
                    Some('\n') => self.skip_intraline_whitespace(),
                    Some('\r') => {
                        if self.peek() == Some('\n') {
                            self.next();
                        }
                        self.skip_intraline_whitespace();
                    }
                    Some(c) if c == ' ' || c == '\t' => {
                        loop {
                            match self.next() {
                                None => return Err(ReadError::Eof),
                                Some('\n') => break,
                                Some('\r') => {
                                    if self.peek() == Some('\n') {
                                        self.next();
                                    }
                                    break;
                                }
                                Some(' ') | Some('\t') => {}
                                Some(other) => {
                                    return err(format!("bad string escape: \\{}{}", c, other))
                                }
                            }
                        }
                        self.skip_intraline_whitespace();
                    }
                    Some(other) => return err(format!("bad string escape: \\{}", other)),
                },
                Some(c) => s.push(c),
            }
        }
    }

    /// Read `\x<hex>;` (strings) or `\x<hex>;` inside `|...|`. The hex digits
    /// must be nonempty and denote a Unicode scalar value.
    fn read_hex_escape(&mut self, terminator: char) -> ReadResult<char> {
        let mut hex = String::new();
        loop {
            match self.next() {
                None => return Err(ReadError::Eof),
                Some(c) if c.is_ascii_hexdigit() => hex.push(c),
                Some(c) if c == terminator => break,
                Some(c) => {
                    return err(format!(
                        "bad hex escape: expected '{}', got '{}'",
                        terminator, c
                    ))
                }
            }
        }
        if hex.is_empty() {
            return err("bad hex escape: no digits");
        }
        let n = u32::from_str_radix(&hex, 16)
            .map_err(|_| ReadError::Msg("bad hex escape: overflow".to_string()))?;
        char::from_u32(n).ok_or_else(|| {
            ReadError::Msg(format!("bad hex escape: not a scalar value: \\x{};", hex))
        })
    }

    // -----------------------------------------------------------------------
    // `#`-prefixed syntax

    fn read_hash(&mut self, start: SourcePos) -> ReadResult<Value> {
        match self.next() {
            None => Err(ReadError::Eof),
            Some(c) if c == 't' || c == 'T' => {
                // #t or #true (R7RS-style long form, accepted in both dialects)
                let rest = self.read_token("");
                if rest.is_empty() || rest == "rue" {
                    Ok(Value::Bool(true))
                } else {
                    err(format!("bad # syntax: #{}{}", c, rest))
                }
            }
            Some(c) if c == 'f' || c == 'F' => {
                let rest = self.read_token("");
                if rest.is_empty() || rest == "alse" {
                    Ok(Value::Bool(false))
                } else {
                    err(format!("bad # syntax: #{}{}", c, rest))
                }
            }
            Some('\\') => self.read_character(),
            Some('(') => {
                let lst = self.read_list(')', start)?;
                let items = crate::value::proper_list(&lst)
                    .ok_or_else(|| ReadError::Msg("bad vector literal".into()))?;
                let v = Value::Vector(Rc::new(crate::value::VectorObj::new(items)));
                self.record_span(&v, start);
                Ok(v)
            }
            Some('v') if self.r6rs() => {
                // #vu8(1 2 3): R6RS bytevector literal.
                let tok = self.read_token("v");
                if tok != "vu8" || self.peek() != Some('(') {
                    return err(format!("unknown # syntax: #{}", tok));
                }
                self.next();
                let lst = self.read_list(')', start)?;
                let items = proper_list(&lst)
                    .ok_or_else(|| ReadError::Msg("bad bytevector literal".into()))?;
                let mut bytes = Vec::with_capacity(items.len());
                for it in items {
                    match it {
                        Value::Int(i) => match i.to_u8() {
                            Some(b) => bytes.push(b),
                            None => return err(format!("bad bytevector element: {}", i)),
                        },
                        other => {
                            return err(format!(
                                "bad bytevector element: {}",
                                crate::printer::write_to_string(&other)
                            ))
                        }
                    }
                }
                Ok(Value::Bytevector(Rc::new(RefCell::new(bytes))))
            }
            // R6RS syntax quoting: #'x => (syntax x), #`x => (quasisyntax x),
            // #,x => (unsyntax x), #,@x => (unsyntax-splicing x).
            Some('\'') if self.r6rs() => {
                let inner = self.read_without_spans()?;
                let v = list_from_vec(vec![Value::sym("syntax"), inner]);
                self.record_span(&v, start);
                Ok(v)
            }
            Some('`') if self.r6rs() => {
                let inner = self.read_without_spans()?;
                let v = list_from_vec(vec![Value::sym("quasisyntax"), inner]);
                self.record_span(&v, start);
                Ok(v)
            }
            Some(',') if self.r6rs() => {
                let sym = if self.peek() == Some('@') {
                    self.next();
                    "unsyntax-splicing"
                } else {
                    "unsyntax"
                };
                let inner = self.read_datum()?;
                let v = list_from_vec(vec![Value::sym(sym), inner]);
                self.record_span(&v, start);
                Ok(v)
            }
            Some('!') if self.opts.allow_directive => {
                let tok = self.read_token("!");
                if tok == "!r6rs" {
                    Ok(Value::Symbol(intern(DIRECTIVE_R6RS)))
                } else {
                    err(format!("unknown directive: #{}", tok))
                }
            }
            Some(c) if "bodxei".contains(c.to_ascii_lowercase()) => {
                // number with radix/exactness prefix; token may contain more
                // prefixes.
                let tok = self.read_token(&c.to_string());
                let full = format!("#{}", tok);
                match number::parse_number(&full) {
                    Some(v) => Ok(v),
                    None => err(format!("bad number: {}", full)),
                }
            }
            Some(c) => err(format!("unknown # syntax: #{}", c)),
        }
    }

    fn read_character(&mut self) -> ReadResult<Value> {
        let first = match self.next() {
            None => return Err(ReadError::Eof),
            Some(c) => c,
        };
        // `read_token` stops at a delimiter, so an empty `rest` is exactly the
        // R6RS requirement that a single-character literal be delimited.
        let rest = self.read_token("");
        if rest.is_empty() {
            return Ok(Value::Char(first));
        }
        let name: String = std::iter::once(first).chain(rest.chars()).collect();
        if self.r6rs() {
            if let Some(hex) = name.strip_prefix('x') {
                if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    let n = u32::from_str_radix(hex, 16)
                        .map_err(|_| ReadError::Msg(format!("bad character: #\\{}", name)))?;
                    let ch = char::from_u32(n)
                        .ok_or_else(|| ReadError::Msg(format!("bad character: #\\{}", name)))?;
                    return Ok(Value::Char(ch));
                }
            }
            // R6RS 4.2.6: character names are case sensitive.
            let c = match name.as_str() {
                "nul" => '\0',
                "alarm" => '\u{7}',
                "backspace" => '\u{8}',
                "tab" => '\t',
                "linefeed" | "newline" => '\n',
                "vtab" => '\u{b}',
                "page" => '\u{c}',
                "return" => '\r',
                "esc" => '\u{1b}',
                "space" => ' ',
                "delete" => '\u{7f}',
                _ => return err(format!("unknown character name: #\\{}", name)),
            };
            return Ok(Value::Char(c));
        }
        // R5RS: historical case-insensitive names.
        match name.to_ascii_lowercase().as_str() {
            "space" => Ok(Value::Char(' ')),
            "newline" => Ok(Value::Char('\n')),
            "tab" => Ok(Value::Char('\t')),
            "return" => Ok(Value::Char('\r')),
            "null" => Ok(Value::Char('\0')),
            _ => err(format!("unknown character name: #\\{}", name)),
        }
    }

    /// `|...|` identifier (R6RS 4.2.4). Contents are case-sensitive; `\x<hex>;`
    /// escapes are recognized, and a backslash quotes the next character.
    fn read_bar_symbol(&mut self) -> ReadResult<Value> {
        let mut s = String::new();
        loop {
            match self.next() {
                None => return Err(ReadError::Eof),
                Some('|') => return Ok(Value::Symbol(intern(&s))),
                Some('\\') => match self.next() {
                    None => return Err(ReadError::Eof),
                    Some('x') => s.push(self.read_hex_escape(';')?),
                    Some(c) => s.push(c),
                },
                Some(c) => s.push(c),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Atoms

    /// Read the remainder of a token (until delimiter/EOF), prefixed by `init`.
    fn read_token(&mut self, init: &str) -> String {
        let mut tok = init.to_string();
        while let Some(c) = self.peek() {
            if self.delimiter(c) {
                break;
            }
            tok.push(c);
            self.next();
        }
        tok
    }

    fn read_atom(&mut self, first: char) -> ReadResult<Value> {
        let tok = self.read_token(&first.to_string());
        if let Some(v) = number::parse_number(&tok) {
            return Ok(v);
        }
        // must look like it *could* be a number to be an error; otherwise symbol
        if looks_like_bad_number(&tok) {
            return err(format!("bad number syntax: {}", tok));
        }
        // R5RS folds identifiers to lower case; R6RS is case sensitive.
        let name = if self.opts.dialect.folds_case() {
            tok.to_lowercase()
        } else {
            tok
        };
        Ok(Value::Symbol(intern(&name)))
    }
}

fn looks_like_bad_number(tok: &str) -> bool {
    // e.g. "12abc", "1/0", "3.4.5"
    let t = tok.trim_start_matches(['+', '-']);
    !t.is_empty() && t.chars().next().unwrap().is_ascii_digit()
}

// ---------------------------------------------------------------------------
// Public entry points

/// Read one datum with the default (R5RS) options.
pub fn read_datum(src: &mut dyn CharSource) -> ReadResult<Value> {
    read_datum_with(src, ReadOptions::default())
}

pub fn read_datum_with(src: &mut dyn CharSource, opts: ReadOptions) -> ReadResult<Value> {
    Reader::new(src, opts).read_datum()
}

/// Read all datums, silently dropping an unterminated trailing datum.
///
/// 供 benches 压 reader 吞吐，以及测试里快速把字符串读成 Value 列表。
/// 生产路径用 `read_all_strict` / `read_program`。
pub fn read_all(s: &str) -> ReadResult<Vec<Value>> {
    read_all_with(s, ReadOptions::default())
}

pub fn read_all_with(s: &str, opts: ReadOptions) -> ReadResult<Vec<Value>> {
    let mut src = StrSource::new(s);
    let mut r = Reader::new(&mut src, opts);
    let mut out = Vec::new();
    loop {
        match r.read_datum() {
            Ok(v) => out.push(v),
            Err(ReadError::Eof) => return Ok(out),
            Err(e) => return Err(e),
        }
    }
}

/// Like `read_all`, but an unterminated final datum is an error.
pub fn read_all_strict(s: &str) -> ReadResult<Vec<Value>> {
    read_all_strict_with(s, ReadOptions::default())
}

pub fn read_all_strict_with(s: &str, opts: ReadOptions) -> ReadResult<Vec<Value>> {
    let mut src = StrSource::new(s);
    let mut r = Reader::new(&mut src, opts);
    let mut out = Vec::new();
    loop {
        r.skip_atmosphere()?;
        if r.peek().is_none() {
            return Ok(out);
        }
        out.push(r.read_datum()?);
    }
}

/// Like `read_all_strict_with`, but on a read error returns the datums that
/// were read successfully before it, together with the error. Used by the
/// conformance harness to say *where* a corpus stops being readable instead
/// of just "unexpected end of input".
pub fn read_all_strict_partial(s: &str, opts: ReadOptions) -> (Vec<Value>, Option<ReadError>) {
    let mut src = StrSource::new(s);
    let mut r = Reader::new(&mut src, opts);
    let mut out = Vec::new();
    loop {
        if let Err(e) = r.skip_atmosphere() {
            return (out, Some(e));
        }
        if r.peek().is_none() {
            return (out, None);
        }
        match r.read_datum() {
            Ok(v) => out.push(v),
            Err(e) => return (out, Some(e)),
        }
    }
}

/// Read a whole program, honouring a leading `#!r6rs` directive.
///
/// Returns the dialect the program should be evaluated in (the directive
/// overrides `default`) together with its top-level forms. The directive
/// itself is consumed and not returned as a datum.
pub fn read_program(s: &str, default: Dialect) -> ReadResult<(Dialect, Vec<Value>)> {
    let mut src = StrSource::new(s);
    let mut r = Reader::new(
        &mut src,
        ReadOptions {
            dialect: default,
            allow_directive: true,
        },
    );
    let mut dialect = default;
    let mut out = Vec::new();
    let mut seen_any = false;
    loop {
        r.skip_atmosphere()?;
        if r.peek().is_none() {
            return Ok((dialect, out));
        }
        let v = r.read_datum()?;
        if is_r6rs_directive(&v) {
            if seen_any {
                return err("#!r6rs is only allowed at the start of a program");
            }
            dialect = Dialect::R6rs;
            r.opts.dialect = Dialect::R6rs;
            seen_any = true;
            continue;
        }
        out.push(v);
        seen_any = true;
    }
}

/// Like [`read_program`], but also records source spans for the datums read.
/// `file` is used as the file name in every span (callers normally pass an
/// absolute/canonical path).
pub fn read_program_with_spans(
    s: &str,
    default: Dialect,
    file: &str,
) -> ReadResult<(Dialect, Vec<Value>, SourceMap)> {
    let mut src = StrSource::new(s);
    let mut spans = SourceMap::new();
    let mut r = Reader::with_spans(
        &mut src,
        ReadOptions {
            dialect: default,
            allow_directive: true,
        },
        Rc::from(file),
        &mut spans,
    );
    let mut dialect = default;
    let mut out = Vec::new();
    let mut seen_any = false;
    loop {
        r.skip_atmosphere()?;
        if r.peek().is_none() {
            return Ok((dialect, out, spans));
        }
        let v = r.read_datum()?;
        if is_r6rs_directive(&v) {
            if seen_any {
                return err("#!r6rs is only allowed at the start of a program");
            }
            dialect = Dialect::R6rs;
            r.opts.dialect = Dialect::R6rs;
            seen_any = true;
            continue;
        }
        out.push(v);
        seen_any = true;
    }
}

//! Error classification for the R6RS condition bridge.
//!
//! Most of the evaluator reports errors as plain strings. R6RS wants an
//! appropriate condition type (`&assertion` for a bad call, `&syntax` for a
//! macro/expansion error, `&lexical` for a datum-syntax error, `&i/o` for an
//! I/O error). Rather than changing every `Result<_, String>` in the
//! interpreter (a very wide refactor), errors that have a class are prefixed
//! with a small sentinel header by the shared argument/arity helpers; the
//! condition bridge strips it and picks the matching condition type.
//!
//! `strip` must be applied wherever an error string is shown to a user.

const MARK: char = '\u{1}';

pub fn tag(kind: &str, msg: impl Into<String>) -> String {
    format!("{}{}{}{}", MARK, kind, MARK, msg.into())
}

/// Split an error into `(kind, message)`; `kind` is empty for untagged
/// errors and `message` never contains the header.
pub fn split(msg: &str) -> (&str, &str) {
    if let Some(rest) = msg.strip_prefix(MARK) {
        if let Some(idx) = rest.find(MARK) {
            return (&rest[..idx], &rest[idx + MARK.len_utf8()..]);
        }
    }
    ("", msg)
}

pub fn kind(msg: &str) -> &str {
    split(msg).0
}

pub fn strip(msg: &str) -> &str {
    split(msg).1
}

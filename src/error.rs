//! Typed evaluator errors.
//!
//! Errors carry an explicit [`ErrorKind`] plus a user-readable message instead
//! of encoding the class in sentinel characters inside a `String`. The
//! condition bridge matches on the kind; user-facing boundaries print the
//! message directly.

use std::fmt;
use std::ops::Deref;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Plain,
    Assertion,
    Lexical,
    Syntax,
    Io,
    IoRead,
    IoWrite,
    IoPort,
    IoDecoding,
    IoEncoding,
    IoFilename,
    IoFileAlreadyExists,
    IoFileDoesNotExist,
    IoFileProtection,
    IoInvalidPosition,
    /// Debugger abort / quit request (internal control flow).
    Abort,
    /// `(exit code)` under a debugger (internal control flow).
    Exit(i32),
}

impl ErrorKind {
    pub fn is_plain(self) -> bool {
        matches!(self, ErrorKind::Plain)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalError {
    kind: ErrorKind,
    message: String,
}

impl EvalError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> EvalError {
        EvalError {
            kind,
            message: message.into(),
        }
    }

    pub fn plain(message: impl Into<String>) -> EvalError {
        EvalError::new(ErrorKind::Plain, message)
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EvalError {}

impl Deref for EvalError {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

impl AsRef<str> for EvalError {
    fn as_ref(&self) -> &str {
        &self.message
    }
}

impl From<String> for EvalError {
    fn from(message: String) -> EvalError {
        EvalError::plain(message)
    }
}

impl From<&str> for EvalError {
    fn from(message: &str) -> EvalError {
        EvalError::plain(message.to_string())
    }
}

impl From<&String> for EvalError {
    fn from(message: &String) -> EvalError {
        EvalError::plain(message.clone())
    }
}

pub fn tag(kind: ErrorKind, msg: impl Into<String>) -> EvalError {
    EvalError::new(kind, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_error_kinds_and_conversions() {
        let e = EvalError::new(ErrorKind::Assertion, "bad call");
        assert_eq!(e.kind(), ErrorKind::Assertion);
        assert_eq!(e.message(), "bad call");
        assert_eq!(e.to_string(), "bad call");
        assert_eq!(&*e, "bad call");
        assert_eq!(EvalError::from("plain").kind(), ErrorKind::Plain);
        assert_eq!(
            EvalError::from(String::from("plain")).kind(),
            ErrorKind::Plain
        );
        assert_eq!(
            tag(ErrorKind::IoFileDoesNotExist, "missing").kind(),
            ErrorKind::IoFileDoesNotExist
        );
        assert_eq!(tag(ErrorKind::Syntax, "bad").kind(), ErrorKind::Syntax);
    }
}

//! Language dialect switch.
//!
//! R5RS and R6RS disagree on a few things that cannot coexist in one reader
//! or evaluator (case sensitivity of identifiers, `letrec` vs `letrec*`
//! semantics for internal definitions, available lexical syntax). Rather than
//! silently changing the default, the dialect is carried on the root `Env`
//! and threaded into the reader as `reader::ReadOptions`.
//!
//! Default is R5RS: existing programs, tests and the REPL keep the behavior
//! documented in `docs/r5rs-compliance.md`.

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Dialect {
    /// R5RS: identifiers are folded to lower case, permissive lexical syntax.
    #[default]
    R5rs,
    /// R6RS: case-sensitive identifiers, R6RS lexical syntax.
    R6rs,
}

impl Dialect {
    /// R5RS 2.2: identifiers are not case sensitive; the reader folds them.
    pub fn folds_case(self) -> bool {
        matches!(self, Dialect::R5rs)
    }

    pub fn is_r6rs(self) -> bool {
        matches!(self, Dialect::R6rs)
    }
}

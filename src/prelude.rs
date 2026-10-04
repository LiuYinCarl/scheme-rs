//! Built-in Scheme glue evaluated into every fresh standard environment.
//!
//! Some R6RS library code is much clearer as Scheme than as Rust (protocol
//! plumbing for records). These sources are embedded with `include_str!` so
//! the release package does not depend on `src/libs/` being present.

use std::rc::Rc;

use crate::env::Env;

pub const RECORDS: &str = include_str!("prelude/records.scm");

/// Evaluate the embedded glue in a freshly built environment.
pub fn install(env: &Rc<Env>) {
    crate::eval::eval_str(RECORDS, env)
        .unwrap_or_else(|e| panic!("builtin prelude (records): {}", e));
}

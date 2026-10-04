//! Built-in Scheme glue evaluated into every fresh standard environment.
//!
//! Some R6RS library code is much clearer as Scheme than as Rust (protocol
//! plumbing for records). These sources are embedded with `include_str!` so
//! the release package does not depend on `src/libs/` being present.

use std::rc::Rc;

use crate::env::Env;

pub const RECORDS: &str = include_str!("prelude/records.scm");
pub const HASHTABLES: &str = include_str!("prelude/hashtables.scm");
pub const ENUMS: &str = include_str!("prelude/enums.scm");
pub const CONDITIONS: &str = include_str!("prelude/conditions.scm");
pub const LISTS: &str = include_str!("prelude/lists.scm");
pub const SORTING: &str = include_str!("prelude/sorting.scm");
pub const VECTORS: &str = include_str!("prelude/vectors.scm");

/// Evaluate the embedded glue in a freshly built environment.
pub fn install(env: &Rc<Env>) {
    for (what, src) in [
        ("records", RECORDS),
        ("hashtables", HASHTABLES),
        ("enums", ENUMS),
        ("conditions", CONDITIONS),
        ("lists", LISTS),
        ("sorting", SORTING),
        ("vectors", VECTORS),
    ] {
        crate::eval::eval_str(src, env)
            .unwrap_or_else(|e| panic!("builtin prelude ({}): {}", what, e));
    }
}

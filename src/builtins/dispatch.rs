//! Main primitive procedure dispatch table, split by domain.
//!
//! Argument-checking helpers, standard environment setup and small
//! domain-specific dispatchers (bytevector, CXR) stay in `builtins.rs`.

use crate::error::EvalError;
use crate::eval::{Machine, State};
use crate::value::Value;

mod chars;
mod control;
mod equivalence;
mod extensions;
mod io;
mod misc;
mod numbers;
mod pairs;
mod r6rs_io;
mod strings;
mod symbols;
mod vectors;

use chars::dispatch_chars;
use control::dispatch_control;
use equivalence::dispatch_equivalence;
use extensions::dispatch_extensions;
use io::dispatch_io;
use misc::dispatch_misc;
use numbers::dispatch_numbers;
use pairs::dispatch_pairs;
use r6rs_io::dispatch_r6rs_io;
use strings::dispatch_strings;
use symbols::dispatch_symbols;
use vectors::dispatch_vectors;

pub fn dispatch(m: &mut Machine, name: &str, args: Vec<Value>) -> Result<State, EvalError> {
    dispatch_numbers(m, name, args)
}

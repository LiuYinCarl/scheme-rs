//! Stdlib (src/libs/*.scm) error-branch coverage: the .scm test suites in
//! tests/scm/libs/ can only assert success paths (any `error` fails the
//! whole suite), so error branches are asserted here through the `one`
//! helper's "ERROR: msg" convention.

use scheme_rs::builtins::standard_env;
use scheme_rs::env::Env;
use scheme_rs::error::EvalError;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;
use scheme_rs::value::Value;
use std::rc::Rc;

fn eval_in(env: &Rc<Env>, src: &str) -> Result<Value, EvalError> {
    eval_str(src, env)
}

/// Evaluate one or more programs in a fresh global env; return the printed
/// result of each program's last form.
fn run(srcs: &[&str]) -> Vec<String> {
    let env = standard_env();
    srcs.iter()
        .map(|s| match eval_in(&env, s) {
            Ok(v) => write_to_string(&v),
            Err(e) => format!("ERROR: {}", e),
        })
        .collect()
}

fn one(src: &str) -> String {
    run(&[src]).into_iter().next().unwrap()
}

#[test]
fn format_error_branches() {
    let cases = [
        (
            "(require 'format) (format #f \"~a ~a\" 'x)",
            "ERROR: error: format: not enough arguments for ~a",
        ),
        (
            "(require 'format) (format #f \"~s\" )",
            "ERROR: error: format: not enough arguments for ~s",
        ),
        (
            "(require 'format) (format #f \"~a\" 'x 'y)",
            "ERROR: error: format: too many arguments (y)",
        ),
        (
            "(require 'format) (format #f \"abc~\")",
            "ERROR: error: format: dangling ~ at end of format string",
        ),
        (
            "(require 'format) (format #f \"~z\" 1)",
            "ERROR: error: format: unknown directive ~ z",
        ),
        (
            "(require 'format) (format 42 \"~a\" 'x)",
            "ERROR: error: format: bad destination 42",
        ),
    ];
    for (src, want) in cases {
        assert_eq!(one(src), want, "src: {}", src);
    }
}

#[test]
fn string_replace_empty_pattern_errors() {
    assert_eq!(
        one("(require 'string) (string-replace \"abc\" \"\" \"x\")"),
        "ERROR: error: string-replace: empty pattern"
    );
}

#[test]
fn format_into_is_not_leaked_to_global_env() {
    assert_eq!(
        one("(require 'format) (format-into '() \"~a\" '(x))"),
        "ERROR: unbound variable: format-into"
    );
}

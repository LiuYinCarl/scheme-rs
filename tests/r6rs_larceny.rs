//! Real R6RS top-level programs vendored from Larceny (`test/R6RS/`).
//!
//! These are portable R6RS programs (no FFI, no implementation-specific
//! libraries): the Larceny conformance/regression programs plus a couple of
//! small examples. They complement the report-derived corpora in
//! `tests/scm/r6rs/upstream/` by exercising whole programs end to end.
//!
//! Source: <https://github.com/larcenists/larceny> (`test/R6RS`).
//! Licence: see `tests/scm/r6rs/upstream-larceny/COPYRIGHT`.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::port::{self, Port};

fn dir() -> String {
    format!(
        "{}/tests/scm/r6rs/upstream-larceny",
        env!("CARGO_MANIFEST_DIR")
    )
}

/// Evaluate a vendored program in R6RS mode with `input` on stdin, returning
/// its result and everything it wrote.
fn run_program(file: &str, input: &str) -> (Result<(), String>, String) {
    let env = standard_env_with(Dialect::R6rs);
    let out = Port::open_output_string();
    let saved_out = port::current_output();
    let saved_in = port::current_input();
    port::set_current_output(out.clone());
    port::set_current_input(Port::open_input_string(input));
    let src = std::fs::read_to_string(format!("{}/{}", dir(), file))
        .unwrap_or_else(|e| panic!("read {}: {}", file, e));
    let res = eval_str(&src, &env).map(|_| ()).map_err(|e| e.to_string());
    port::set_current_output(saved_out);
    port::set_current_input(saved_in);
    (res, out.get_output_string().unwrap_or_default())
}

#[test]
fn hello_world() {
    let (res, out) = run_program("hello.sch", "");
    res.unwrap_or_else(|e| panic!("hello.sch failed: {}", scheme_rs::error::strip(&e)));
    assert_eq!(out, "Hello world!\n");
}

#[test]
fn fib_reads_stdin() {
    let (res, out) = run_program("fib.sch", "20\n");
    res.unwrap_or_else(|e| panic!("fib.sch failed: {}", scheme_rs::error::strip(&e)));
    assert_eq!(out, "Computing (fib 20)\n6765\n");
}

#[test]
fn regression_suite_passes_silently() {
    // ticket:515 (nested ellipses of mixed rank), ticket:536 (`cons*`),
    // ticket:539 (`file-options` enum sets) and friends.
    let (res, out) = run_program("regression.sch", "");
    res.unwrap_or_else(|e| panic!("regression.sch failed: {}", scheme_rs::error::strip(&e)));
    assert!(out.is_empty(), "regression.sch produced output:\n{}", out);
}

#[test]
fn record_syntactic_example() {
    // The R6RS library report's own `point` record example.
    let (res, out) = run_program("cpointR6.sch", "");
    res.unwrap_or_else(|e| panic!("cpointR6.sch failed: {}", scheme_rs::error::strip(&e)));
    for needle in ["(rgb . red)", "#<record ex3 1 2 (rgb . red) 18>", "18"] {
        assert!(out.contains(needle), "missing {:?} in:\n{}", needle, out);
    }
}

#[test]
fn grabbag_across_the_standard_libraries() {
    let (res, out) = run_program("grabbag.sch", "");
    res.unwrap_or_else(|e| panic!("grabbag.sch failed: {}", scheme_rs::error::strip(&e)));
    for needle in [
        "\"Λarceny\"",                     // (rnrs unicode)
        "little",                          // (rnrs bytevectors)
        "(a b c q)",                       // (rnrs lists)
        "#(0 1 2 3 4 5 6 7 8 9)",          // (rnrs sorting)
        "no-create",                       // (rnrs files) file-options
        "Hello world!",                    // (rnrs io simple)
        "1267650600228229401496703205377", // (rnrs arithmetic bitwise)
    ] {
        assert!(out.contains(needle), "missing {:?} in:\n{}", needle, out);
    }
}

#[test]
fn exceptions_program_ends_with_an_uncaught_raise() {
    // The program deliberately re-raises from a guard handler at the end.
    let (res, out) = run_program("exceptions.sch", "");
    let err = res.expect_err("exceptions.sch should end with an uncaught raise");
    assert!(
        scheme_rs::error::strip(&err).contains("+: not a number: four"),
        "unexpected error: {}",
        err
    );
    assert!(out.contains("should be a number"));
    assert!(out.contains("I am error:"));
}

#[test]
fn minimal_top_level_programs() {
    for file in ["nothing.sch", "nothingBig.sch"] {
        let (res, out) = run_program(file, "");
        res.unwrap_or_else(|e| panic!("{} failed: {}", file, scheme_rs::error::strip(&e)));
        assert!(out.is_empty(), "{} produced output", file);
    }
    // `(command-line)` is environment-dependent, so only check it runs.
    let (res, _) = run_program("cmdline.sch", "");
    res.unwrap_or_else(|e| panic!("cmdline.sch failed: {}", scheme_rs::error::strip(&e)));
}

//! R6RS core-semantics tests that are not lexical: `letrec*`, the letrec*
//! semantics of internal definitions, and the dialect boundary with R5RS.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn ev(d: Dialect, src: &str) -> String {
    let env = standard_env_with(d);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, e),
    }
}

fn r6rs(src: &str) -> String {
    ev(Dialect::R6rs, src)
}

#[test]
fn letrec_star_assigns_left_to_right() {
    // R6RS 11.4.6: each init is assigned before the next is evaluated.
    assert_eq!(r6rs("(letrec* ((x 1) (y x)) y)"), "1");
    assert_eq!(r6rs("(letrec* ((x 5) (y (+ x 1)) (z (* y 2))) z)"), "12");
}

#[test]
fn letrec_star_binds_all_names_for_every_init() {
    // A closure created by an early init can refer to a later variable.
    assert_eq!(r6rs("(letrec* ((f (lambda () y)) (y 2)) (f))"), "2");
}

#[test]
fn letrec_star_is_also_available_in_r5rs_extension_mode() {
    assert_eq!(ev(Dialect::R5rs, "(letrec* ((x 1) (y x)) y)"), "1");
}

#[test]
fn r6rs_internal_definitions_are_letrec_star() {
    assert_eq!(r6rs("((lambda () (define x 1) (define y x) y))"), "1");
}

#[test]
fn r5rs_internal_definitions_still_batch_assign() {
    // R5RS bodies evaluate all inits before any assignment, so `y` sees the
    // unassigned (unspecified) `x`. The pitfall suite depends on this.
    assert_eq!(
        ev(Dialect::R5rs, "((lambda () (define x 1) (define y x) y))"),
        "#<unspecified>"
    );
}

#[test]
fn repl_reads_in_the_dialect_of_its_environment() {
    use scheme_rs::repl::{check_input_with, InputStatus};
    // `#\x41` is an R6RS hex character literal, not an R5RS name.
    assert!(matches!(
        check_input_with(r"#\x41", Dialect::R6rs),
        InputStatus::Complete(_)
    ));
    assert!(matches!(
        check_input_with(r"#\x41", Dialect::R5rs),
        InputStatus::Error(_)
    ));
}

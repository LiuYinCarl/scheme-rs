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

fn ev_err(d: Dialect, src: &str) -> String {
    let env = standard_env_with(d);
    match eval_str(src, &env) {
        Err(e) => e.to_string(),
        Ok(v) => panic!(
            "expected an error for {:?}, got {}",
            src,
            write_to_string(&v)
        ),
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

#[test]
fn when_and_unless() {
    assert_eq!(r6rs("(when #t 1 2)"), "2");
    assert_eq!(r6rs("(when #f 1)"), "#<unspecified>");
    assert_eq!(r6rs("(unless #f 1 2)"), "2");
    assert_eq!(r6rs("(unless #t 1)"), "#<unspecified>");
    assert!(ev_err(Dialect::R6rs, "(when #t)").contains("needs a test and a body"));
}

#[test]
fn assert_returns_unspecified_or_errors() {
    assert_eq!(r6rs("(assert #t)"), "#<unspecified>");
    assert!(ev_err(Dialect::R6rs, "(assert #f)").contains("assertion failed"));
}

#[test]
fn case_lambda_dispatches_on_arity() {
    let src = "(case-lambda (() 'zero) ((x) x) ((x y) (+ x y)) ((x . r) (list x r)))";
    assert_eq!(r6rs(&format!("({})", src)), "zero");
    assert_eq!(r6rs(&format!("({} 5)", src)), "5");
    assert_eq!(r6rs(&format!("({} 5 7)", src)), "12");
    assert_eq!(r6rs(&format!("({} 1 2 3)", src)), "(1 (2 3))");
    assert!(
        ev_err(Dialect::R6rs, "((case-lambda (() 1) ((x) 2)) 1 2)").contains("no matching clause")
    );
}

#[test]
fn let_values_and_let_star_values() {
    assert_eq!(
        r6rs("(let-values (((a b) (values 1 2)) ((c) (values 3))) (list a b c))"),
        "(1 2 3)"
    );
    // A single identifier formal receives the list of values.
    assert_eq!(r6rs("(let-values ((x (values 1 2))) x)"), "(1 2)");
    // Dotted formals collect the rest.
    assert_eq!(
        r6rs("(let-values (((a b . rest) (values 1 2 3 4))) (list a b rest))"),
        "(1 2 (3 4))"
    );
    // let-values inits are evaluated in the outer scope: the second init
    // sees the outer `a`, not the `a` bound by the first clause.
    assert_eq!(
        r6rs("(let ((a 100)) (let-values (((a) (values 1)) ((b) (values a))) b))"),
        "100"
    );
    // let*-values threads each clause's bindings into later inits.
    assert_eq!(
        r6rs("(let*-values (((a b) (values 1 2)) ((c) (values (+ a b)))) c)"),
        "3"
    );
}

#[test]
fn define_values_at_top_level_and_in_bodies() {
    assert_eq!(r6rs("(define-values (a b) (values 1 2)) (+ a b)"), "3");
    assert_eq!(r6rs("(define-values x (values 1 2)) x"), "(1 2)");
    assert_eq!(
        r6rs("((lambda () (define-values (a b) (values 1 2)) (+ a b)))"),
        "3"
    );
    // Internal define-values participates in letrec* ordering.
    assert_eq!(
        r6rs("((lambda () (define-values (a) (values 1)) (define b (+ a 1)) b))"),
        "2"
    );
}

#[test]
fn r6rs_vector_literals_are_not_expressions() {
    // R6RS lex.tex: `#(...)` is the external representation of a vector, not
    // an expression; vector constants must be quoted.
    let err = ev_err(Dialect::R6rs, "(vector-length #(1 2 3))");
    assert!(err.contains("vector literal"), "unexpected error: {}", err);
    // Quoting is fine, and bytevector literals are expressions.
    assert_eq!(r6rs("(vector-ref '#(1 2 3) 1)"), "2");
    assert_eq!(r6rs("(bytevector-u8-ref #vu8(2 24 123) 1)"), "24");
    // R5RS keeps self-evaluating vector literals.
    assert_eq!(ev(Dialect::R5rs, "(vector-ref #(1 2 3) 1)"), "2");
}

#[test]
fn r6rs_vector_constants_are_immutable() {
    // Report §11.13: passing an immutable vector to `vector-set!` raises
    // `&assertion`. A quoted vector is a constant.
    let err = ev_err(Dialect::R6rs, "(vector-set! '#(0 1 2) 1 \"doe\")");
    assert!(err.contains("immutable"), "unexpected error: {}", err);
    assert_eq!(
        r6rs("(let ((v (vector 0 1 2))) (vector-set! v 1 9) (vector-ref v 1))"),
        "9"
    );
    // The vector inside a quoted list constant is immutable too.
    let err = ev_err(Dialect::R6rs, "(vector-set! (car '(#(0 1))) 0 9)");
    assert!(err.contains("immutable"), "unexpected error: {}", err);
    // R5RS keeps mutable quoted vectors.
    let env = standard_env_with(Dialect::R5rs);
    assert_eq!(
        write_to_string(&eval_str("(let ((v '#(0 1))) (vector-set! v 0 9) v)", &env).unwrap()),
        "#(9 1)"
    );
}

#[test]
fn rnrs_programs_command_line() {
    // (command-line) is a non-empty list of strings (program name first).
    assert_eq!(
        r6rs(
            "(and (list? (command-line)) (>= (length (command-line)) 1)
                   (for-all string? (command-line)))"
        ),
        "#t"
    );
}

#[test]
fn rnrs_base_vector_and_string_iteration() {
    assert_eq!(r6rs("(vector-map + '#(1 2 3) '#(10 20 30))"), "#(11 22 33)");
    assert_eq!(
        r6rs("(let ((n 0)) (vector-for-each (lambda (x) (set! n (+ n x))) '#(1 2 3)) n)"),
        "6"
    );
    assert_eq!(
        r6rs(
            "(let ((acc '()))
                (string-for-each (lambda (c) (set! acc (cons c acc))) \"abc\")
                (string=? (list->string acc) \"cba\"))"
        ),
        "#t"
    );
    // Unequal lengths are an assertion violation, like multi-list `map`.
    assert!(!ev_err(Dialect::R6rs, "(vector-map + '#(1 2) '#(3))").is_empty());
}

#[test]
fn case_clause_requires_a_datum_list() {
    // R6RS: a non-`else` clause starts with a list of datums. A bare
    // identifier is a syntax violation, not a runtime `memv` error.
    let err = ev_err(Dialect::R6rs, "(let ((else #f)) (case 0 (else 'oops)))");
    assert!(err.contains("clause datum"), "unexpected error: {}", err);
    // A quoted single datum still has to be a list.
    let err = ev_err(Dialect::R6rs, "(case 0 (x 'bad))");
    assert!(err.contains("clause datum"), "unexpected error: {}", err);
}

#[test]
fn expansion_process_restriction_is_a_syntax_violation() {
    // Report §10: a definition must not bind an identifier whose denotation
    // was already used to determine the meaning of an earlier form.
    let err = ev_err(Dialect::R6rs, "(let () (define define 17) (list define))");
    assert!(err.contains("conflicts"), "unexpected error: {}", err);
    let err = ev_err(
        Dialect::R6rs,
        "(let-syntax ((def0 (syntax-rules () ((_ x) (define x 0)))))
           (let ((z 3)) (def0 z) (define def0 list) (list z)))",
    );
    assert!(err.contains("conflicts"), "unexpected error: {}", err);
}

#[test]
fn internal_define_shadows_enclosing_macro_for_following_forms() {
    // The same shape is *not* a violation when the variable definition comes
    // first: later forms must see the new variable binding.
    assert_eq!(
        r6rs(
            "(let-syntax ((def0 (syntax-rules () ((_ x) (define x 0)))))
                (let ((z 3)) (define def0 list) (def0 z) (list z)))"
        ),
        "(3)"
    );
    // An internal `define` also shadows a keyword for following forms.
    assert_eq!(
        r6rs("(let ((x 5)) (define lambda list) (lambda x x))"),
        "(5 5)"
    );
    // Macro-introduced recursion where a later define-syntax is used from a
    // deferred right-hand side still resolves to the body-local location.
    assert_eq!(
        r6rs(
            "((lambda (x)
                 (define-syntax defun
                   (syntax-rules () ((_ x a e) (define x (lambda a e)))))
                 (defun even? (n) (or (= n 0) (odd? (- n 1))))
                 (define-syntax odd? (syntax-rules () ((_ n) (not (even? n)))))
                 (odd? (if (odd? x) (* x x) x)))
               4)"
        ),
        "#f"
    );
}

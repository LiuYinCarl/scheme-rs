//! R6RS conditions and exceptions.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, scheme_rs::error::strip(&e)),
    }
}

#[test]
fn simple_and_compound_conditions() {
    let src = "
      (define c (condition (make-error) (make-message-condition \"boom\")))
      (list (condition? c)
            (error? c)
            (message-condition? c)
            (condition-message c)
            (length (simple-conditions c)))";
    assert_eq!(ev(src), "(#t #t #t \"boom\" 2)");
}

#[test]
fn condition_types_specialize() {
    let src = "
      (define c (condition (make-error) (make-message-condition \"x\")))
      (list (error? c) (serious-condition? c)
            (violation? c) (warning? c) (condition? c))";
    assert_eq!(ev(src), "(#t #t #f #f #t)");
}

#[test]
fn define_condition_type_with_fields() {
    let src = "
      (define-condition-type &c &condition make-c c?
        (x c-x))
      (define-condition-type &c1 &c make-c1 c1?
        (a c1-a))
      (define v (make-c1 \"V\" \"A\"))
      (list (c? v) (c1? v) (c-x v) (c1-a v))";
    assert_eq!(ev(src), "(#t #t \"V\" \"A\")");
}

#[test]
fn condition_predicates_search_compounds() {
    let src = "
      (define-condition-type &a &condition make-a a? (x a-x))
      (define c (condition (make-a 1) (make-message-condition \"m\")))
      (list (a? c) (message-condition? c) (a-x c) (condition-message c))";
    assert_eq!(ev(src), "(#t #t 1 \"m\")");
}

#[test]
fn guard_matches_and_escapes() {
    let src = "
      (define capture '())
      (define r
        (guard (con
                ((error? con) (set! capture (cons 'error capture)) 'error)
                ((violation? con) (set! capture (cons 'violation capture)) 'violation))
          (raise (condition (make-error) (make-message-condition \"I am an error\")))))
      (list r capture)";
    assert_eq!(ev(src), "(error (error))");
}

#[test]
fn guard_without_raise_returns_body_value() {
    assert_eq!(ev("(guard (con (else 'caught)) 42)"), "42");
}

#[test]
fn guard_reraises_when_no_clause_matches() {
    // The outer guard catches what the inner guard cannot handle.
    let src = "
      (guard (outer ((violation? outer) 'outer-caught))
        (guard (inner ((warning? inner) 'inner-caught))
          (raise (condition (make-violation)))))";
    assert_eq!(ev(src), "outer-caught");
}

#[test]
fn raise_continuable_resumes() {
    let src = "
      (with-exception-handler
       (lambda (con) 42)
       (lambda () (+ (raise-continuable (condition (make-warning))) 23)))";
    assert_eq!(ev(src), "65");
}

#[test]
fn internal_errors_are_catchable_as_assertions() {
    let src = "
      (guard (con ((assertion-violation? con) 'assertion)
                  ((error? con) 'error))
        (car 5))";
    assert_eq!(ev(src), "assertion");
    // A file error is an &error (an &i/o subtype would also satisfy it).
    let src = "
      (guard (con ((error? con) 'io-error))
        (call-with-input-file \"_no_such_file_r6rs.scm\" read))";
    assert_eq!(ev(src), "io-error");
}

#[test]
fn syntax_rules_errors_are_syntax_conditions() {
    let src = "
      (guard (con ((syntax-violation? con) 'syntax))
        (eval '(let ((a 1) (a 2)) a) (interaction-environment)))";
    assert_eq!(ev(src), "syntax");
}

#[test]
fn syntax_violation_procedure_raises() {
    let src = "
      (guard (con ((syntax-violation? con) (syntax-violation-form con)))
        (syntax-violation 'who \"bad\" '(form)))";
    assert_eq!(ev(src), "(form)");
}

//! R6RS `(rnrs syntax-case)`: procedure transformers, syntax objects,
//! hygiene, `with-syntax` and `identifier-syntax`.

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
fn procedure_transformer_with_ellipsis() {
    let src = "
      (define-syntax my-when
        (lambda (stx)
          (syntax-case stx ()
            ((_ t e ...) (syntax (if t (begin e ...) (if #f #f)))))))
      (list (my-when #t 1 2 3) (my-when #f 1))";
    assert_eq!(ev(src), "(3 #<unspecified>)");
}

#[test]
fn bound_ellipsis_identifier_loses_its_special_meaning() {
    // A locally bound `...` is an ordinary identifier: no ellipsis matching.
    assert_eq!(
        ev("(let ((... 19))
              (define-syntax bar
                (syntax-rules () ((bar x y ...) (list y x ...))))
              (bar 1 2 3))"),
        "(2 1 3)"
    );
    assert_eq!(
        ev("(let ((... 19))
              (define-syntax bar
                (syntax-rules () ((bar x y) (list y x ...))))
              (bar 1 2))"),
        "(2 1 19)"
    );
    // Naming a *bound* identifier as the explicit ellipsis is a syntax error.
    let env = standard_env_with(Dialect::R6rs);
    let err = match eval_str(
        "(let ((... 19))
           (define-syntax bar (syntax-rules ... () ((bar x y) (list y x ...))))
           (bar 1 2))",
        &env,
    ) {
        Err(e) => e,
        Ok(_) => panic!("expected a syntax violation"),
    };
    assert!(
        scheme_rs::error::strip(&err).contains("ellipsis identifier"),
        "unexpected error: {}",
        err
    );
}

#[test]
fn body_level_procedure_transformer_expands_at_definition_time() {
    // The transformer body runs with the definition environment; a later
    // definition that changes a captured binding is a §10 violation.
    assert_eq!(
        ev(
            "(let () (define-syntax foo (lambda (e) (let ((+ -)) (+ 1 2))))
              (define + 2) (foo))"
        ),
        "-1"
    );
    let env = standard_env_with(Dialect::R6rs);
    let err = match eval_str(
        "(let () (define-syntax foo (lambda (e) (+ 1 2))) (define + 2) (foo))",
        &env,
    ) {
        Err(e) => e,
        Ok(v) => panic!("expected a violation, got {}", write_to_string(&v)),
    };
    assert!(
        scheme_rs::error::strip(&err).contains("conflicts"),
        "unexpected error: {}",
        err
    );
}

#[test]
fn template_introduced_binding_is_hygienic() {
    let src = "
      (define-syntax swap!
        (lambda (stx)
          (syntax-case stx ()
            ((_ a b) (syntax (let ((tmp a)) (set! a b) (set! b tmp)))))))
      (define x 1) (define y 2) (define tmp 99)
      (swap! x y)
      (list x y tmp)";
    assert_eq!(ev(src), "(2 1 99)");
}

#[test]
fn free_identifier_comparison_sees_lexical_context() {
    let src = "
      (define-syntax is-car?
        (lambda (stx)
          (syntax-case stx ()
            ((_ x) (if (free-identifier=? (syntax x) (syntax car))
                       (syntax 'global) (syntax 'local))))))
      (list (is-car? car) (let ((car 1)) (is-car? car)))";
    assert_eq!(ev(src), "(global local)");
}

#[test]
fn with_syntax_and_generate_temporaries() {
    let src = "
      (define-syntax my-or
        (lambda (stx)
          (syntax-case stx ()
            ((_ a b)
             (with-syntax (((t) (generate-temporaries (list (syntax a)))))
               (syntax (let ((t a)) (if t t b))))))))
      (define t 7)
      (list (my-or 1 2) (my-or #f t))";
    assert_eq!(ev(src), "(1 7)");
}

#[test]
fn generate_temporaries_accepts_a_syntax_object() {
    // R6RS lets the argument be a list or a syntax object wrapping one.
    assert_eq!(
        ev("(let ((ts (generate-temporaries (syntax (a b)))))
              (list (length ts) (identifier? (car ts)) (identifier? (cadr ts))))"),
        "(2 #t #t)"
    );
}

#[test]
fn quasisyntax_with_unsyntax_escapes() {
    // `#`...` builds a syntax object; `#,` splices an evaluated value back in.
    let src = "
      (define-syntax ten
        (lambda (stx)
          (syntax-case stx ()
            ((_ n)
             (let ((v (* (syntax->datum (syntax n)) 2)))
               #`(quote #,v))))))
      (ten 5)";
    assert_eq!(ev(src), "10");
    // Quasisyntax splices lists with `#,@`.
    assert_eq!(
        ev("(let ((xs '(1 2 3))) (eval #`(+ #,@xs) (interaction-environment)))"),
        "6"
    );
}

#[test]
fn bound_identifier_equality_distinguishes_scopes() {
    // Two same-named identifiers from different expansions are
    // free-identifier=? but not bound-identifier=?.
    let src = "
      (define-syntax a
        (lambda (x)
          (syntax-case x ()
            ((_ id) (syntax (b id fred))))))
      (define-syntax b
        (lambda (x)
          (syntax-case x ()
            ((_ i1 i2)
             (syntax (list (free-identifier=? (syntax i1) (syntax i2))
                           (bound-identifier=? (syntax i1) (syntax i2))))))))
      (a fred)";
    assert_eq!(ev(src), "(#t #f)");
}

#[test]
fn let_syntax_in_definition_context_shares_the_region() {
    // R6RS: a let-syntax in a body splices its definitions into the enclosing
    // body, so the defined name is visible afterwards.
    assert_eq!(
        ev("(let ()
              (let-syntax ((def (syntax-rules () ((def stuff ...) (define stuff ...)))))
                (def foo 42))
              foo)"),
        "42"
    );
    // An expression-context let-syntax still introduces its own scope.
    assert_eq!(
        ev("(let ((x 'outer))
              (let-syntax ((m (syntax-rules () ((m) x))))
                (let ((x 'inner)) (m))))"),
        "outer"
    );
}

#[test]
fn syntax_template_ellipsis_escape() {
    // `(... ...)` inside a template emits a literal `...`, letting a macro
    // expand into a macro that uses ellipses.
    let single = "
      (define-syntax mk
        (lambda (x)
          (syntax-case x ()
            ((_ name)
             (syntax (define-syntax name
                       (lambda (x)
                         (syntax-case x ()
                           ((_ e (... ...)) (syntax (begin e (... ...))))))))))))
      (mk mybegin)
      (mybegin 1 2 3)";
    assert_eq!(ev(single), "3");

    // Each nesting level adds one escape level.
    let double = "
      (define-syntax mk2
        (lambda (x)
          (syntax-case x ()
            ((_ name1)
             (syntax (define-syntax name1
                       (lambda (x)
                         (syntax-case x ()
                           ((_ name2)
                            (syntax (define-syntax name2
                                      (lambda (x)
                                        (syntax-case x ()
                                          ((_ e0 e1 (... (... ...)))
                                           (syntax (begin e0 e1 (... (... ...))))))))))))))))))
      (mk2 foo)
      (foo bar)
      (bar 4 5 6)";
    assert_eq!(ev(double), "6");
}

#[test]
fn datum_to_syntax_context() {
    // The report's `loop`/`break` example: the introduced `break` is unbound
    // at the use site, so it is captured by the template's `lambda (break)`.
    let loop_src = "
      (define-syntax loop
        (lambda (x)
          (syntax-case x ()
            ((k e ...)
             (with-syntax ((break (datum->syntax (syntax k) 'break)))
               (syntax (call-with-current-continuation
                         (lambda (break)
                           (let f () e ... (f))))))))))
      (let ((n 3) (ls '()))
        (loop (if (= n 0) (break ls))
              (set! n (- n 1))
              (set! ls (cons 'a ls))))";
    assert_eq!(ev(loop_src), "(a a a)");
}

#[test]
fn let_syntax_accepts_procedure_transformers() {
    // R6RS: a let-syntax binding may be any expression yielding a transformer,
    // not just a syntax-rules spec.
    assert_eq!(
        ev("(let-syntax ((dolet (lambda (x)
                                  (syntax-case x ()
                                    ((_ b)
                                     (syntax (let ((a 3) (b 4)) (+ a b))))))))
              (dolet a))"),
        "7"
    );
}

#[test]
fn datum_conversions() {
    let src = "
      (define-syntax check-datum
        (lambda (stx)
          (syntax-case stx ()
            ((_ x) (if (equal? (syntax->datum (syntax x)) '(a b c))
                       (syntax 'ok)
                       (syntax 'no))))))
      (check-datum (a b c))";
    assert_eq!(ev(src), "ok");
    // datum->syntax re-attaches the given context: inside the `let` the
    // local `+` binding is visible to the reconstructed datum.
    let src = "
      (define-syntax as-global
        (lambda (stx)
          (syntax-case stx ()
            ((_ ctxt) (datum->syntax (syntax ctxt) '(+ 1 2))))))
      (let ((+ *)) (as-global +))";
    assert_eq!(ev(src), "2");
    let src = "
      (define-syntax as-global
        (lambda (stx)
          (syntax-case stx ()
            ((_ ctxt) (datum->syntax (syntax ctxt) '(+ 1 2))))))
      (as-global car)";
    assert_eq!(ev(src), "3");
}

#[test]
fn identifier_syntax_reference_and_set() {
    let src = "
      (define p (cons 4 5))
      (define-syntax p.car (identifier-syntax (car p)))
      (list p.car)";
    assert_eq!(ev(src), "(4)");
    // Assigning a plain identifier-syntax is a syntax violation.
    assert_eq!(
        ev("(define p (cons 4 5))
            (define-syntax p.car (identifier-syntax (car p)))
            (guard (c ((syntax-violation? c) 'syntax)) (set! p.car 15))"),
        "syntax"
    );
}

#[test]
fn variable_transformer_handles_set() {
    let src = "
      (define p (cons 4 5))
      (define-syntax p.car
        (make-variable-transformer
          (lambda (x)
            (syntax-case x (set!)
              ((set! _ e) (syntax (set-car! p e)))
              ((_ . rest) (syntax ((car p) . rest)))
              (_ (syntax (car p)))))))
      (set! p.car 15)
      (list p.car p)";
    assert_eq!(ev(src), "(15 (15 . 5))");
}

#[test]
fn exported_syntax_case_macro() {
    let src = "
      (library (m)
        (export my-define)
        (import (rnrs))
        (define-syntax my-define
          (lambda (stx)
            (syntax-case stx ()
              ((_ x . y) (syntax (define x . y)))))))
      (import (m))
      (my-define z 42)
      z";
    assert_eq!(ev(src), "42");
}

#[test]
fn local_variable_transformer_in_body_and_let_syntax() {
    // Regression for R6RS-lib `sc cnv 3`: body-level define-syntax and
    // let-syntax must unwrap `make-variable-transformer` just like top-level.
    let src = "
      (let ((x 'u))
        (define id-value 'foo)
        (define-syntax id
          (identifier-syntax (_ id-value) ((set! _ val) (set! id-value val))))
        (set! id (list id))
        id)";
    assert_eq!(ev(src), "(foo)");

    let src2 = "
      (let ((v 1))
        (let-syntax ((alias (identifier-syntax (_ v) ((set! _ e) (set! v e)))))
          (set! alias (+ alias 41))
          alias))";
    assert_eq!(ev(src2), "42");
}

#[test]
fn pattern_variable_out_of_context_is_syntax_violation() {
    // Pattern variable referenced inside a nested transformer's template.
    let src = "
      (guard (c ((syntax-violation? c) 'syntax))
        (eval '(define-syntax foo
                 (lambda (x)
                   (syntax-case x ()
                     ((_)
                      (syntax-case '(1 2) ()
                        ((a b)
                         (let ()
                           (define-syntax inner
                             (lambda (y)
                               (syntax-case y ()
                                 ((_) #'(list a b)))))
                           (inner))))))))
              (interaction-environment)))";
    assert_eq!(ev(src), "syntax");

    // Pattern variables bound by a clause are ordinary variables in the
    // output expression: a bare reference evaluates to the matched syntax
    // object (report §12.3), it is only transformer *definitions* at a
    // higher meta level that turn references into violations.
    assert_eq!(
        ev("(syntax-case '(1 2) () ((a b) (list a b)))"),
        "(#<syntax 1> #<syntax 2>)"
    );
    // Template-substituted identifiers reach a nested syntax-rules spec
    // already replaced (an enclosing patvar name used there becomes its
    // match), so a fresh binder name must be used for the inner pattern.
    assert_eq!(
        ev("(define-syntax outer
             (lambda (x)
               (syntax-case x ()
                 ((_ a) #'(let ()
                            (define-syntax inner
                              (syntax-rules () ((_ p) p)))
                            (inner a))))))
           (outer 'ok)"),
        "ok"
    );
}

#[test]
fn quasiquote_inside_syntax_rules_strips_renames() {
    let src = "
      (let-syntax ((m (syntax-rules () ((_ x) `(foo ,x bar)))))
        (let ((r (m 42)))
          (list r (eq? (car r) 'foo) (eq? (caddr r) 'bar))))";
    assert_eq!(ev(src), "((foo 42 bar) #t #t)");
}

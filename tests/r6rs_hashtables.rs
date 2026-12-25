//! R6RS hashtables.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, e),
    }
}

fn ev_err(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Err(e) => e.to_string(),
        Ok(v) => panic!(
            "expected an error for {:?}, got {}",
            src,
            write_to_string(&v)
        ),
    }
}

#[test]
fn eqv_hashtable_basics() {
    let src = "
      (define h (make-eqv-hashtable))
      (hashtable-set! h 1 'one)
      (hashtable-set! h 2 'two)
      (list (hashtable? h)
            (hashtable-size h)
            (hashtable-ref h 1 'none)
            (hashtable-ref h 9 'none)
            (hashtable-contains? h 2)
            (hashtable-contains? h 9))";
    assert_eq!(ev(src), "(#t 2 one none #t #f)");
}

#[test]
fn delete_keys_and_entries() {
    let src = "
      (define h (make-eqv-hashtable))
      (hashtable-set! h 1 'one)
      (hashtable-set! h 2 'two)
      (hashtable-delete! h 1)
      (call-with-values (lambda () (hashtable-entries h)) list)";
    assert_eq!(ev(src), "(#(2) #(two))");
    let src = "
      (define h (make-eqv-hashtable))
      (hashtable-set! h 'a 1)
      (hashtable-keys h)";
    assert_eq!(ev(src), "#(a)");
}

#[test]
fn update_copy_clear_and_mutability() {
    let src = "
      (define h (make-eqv-hashtable))
      (hashtable-update! h 'n (lambda (x) (+ x 1)) 0)
      (hashtable-update! h 'n (lambda (x) (+ x 1)) 0)
      (define c (hashtable-copy h))
      (list (hashtable-ref h 'n #f)
            (hashtable-mutable? h)
            (hashtable-mutable? c)
            (begin (hashtable-clear! h) (hashtable-size h)))";
    assert_eq!(ev(src), "(2 #t #f 0)");
    assert!(
        ev_err("(let ((c (hashtable-copy (make-eqv-hashtable)))) (hashtable-set! c 1 2))")
            .contains("immutable")
    );
}

#[test]
fn equal_hashtable_uses_structural_equivalence() {
    let src = "
      (define h (make-hashtable equal-hash equal?))
      (hashtable-set! h '(1 2) 'ok)
      (list (hashtable-ref h (list 1 2) 'missing)
            (hashtable-equivalence-function h))";
    assert_eq!(ev(src), "(ok #<procedure equal?>)");
}

#[test]
fn custom_equivalence_procedure_is_used() {
    // Keys are equivalent when they have the same length: proves the custom
    // path calls the Scheme equivalence procedure rather than equal?.
    let src = "
      (define (len-hash s) (string-length s))
      (define (len=? a b) (= (string-length a) (string-length b)))
      (define h (make-hashtable len-hash len=?))
      (hashtable-set! h \"ab\" 'value)
      (list (hashtable-ref h \"xy\" 'missing)
            (hashtable-contains? h \"zz\")
            (hashtable-ref h \"zzz\" 'missing))";
    assert_eq!(ev(src), "(value #t missing)");
}

#[test]
fn hash_functions_are_integers() {
    assert_eq!(ev("(integer? (equal-hash '(1 2 3)))"), "#t");
    assert_eq!(ev("(integer? (string-hash \"abc\"))"), "#t");
    assert_eq!(ev("(integer? (symbol-hash 'abc))"), "#t");
    // equal? objects hash equally
    assert_eq!(ev("(= (equal-hash '(1 2)) (equal-hash (list 1 2)))"), "#t");
}

#[test]
fn make_hashtable_dispatches_on_equivalence() {
    let src = "
      (list (hashtable-equivalence-function (make-hashtable equal-hash equal?))
            (hashtable-equivalence-function (make-hashtable equal-hash eqv?)))";
    assert_eq!(ev(src), "(#<procedure equal?> #<procedure eqv?>)");
}

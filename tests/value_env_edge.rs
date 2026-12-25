//! Edge-case tests for src/value.rs and src/env.rs:
//! eqv? on identical string objects, Int↔Rational numeric eqv?, equal? on
//! cyclic/shared structures, and rename-chain resolution (fallback + depth
//! cap).

use num_bigint::BigInt;
use num_rational::BigRational;
use scheme_rs::builtins::standard_env;
use scheme_rs::env::{aux_name, lookup_var, resolve, Env, Meaning};
use scheme_rs::error::EvalError;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;
use scheme_rs::value::{intern, rename_sym, scm_eqv, Sym, Value};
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

// ---------------------------------------------------------------------------
// eqv? on strings: identity, not content

#[test]
fn eqv_same_string_object_is_true() {
    // R5RS §6.1: same location => eqv? is #t
    assert_eq!(one("(let ((s \"a\")) (eqv? s s))"), "#t");
    assert_eq!(one("(let ((s \"a\")) (eq? s s))"), "#t");
}

#[test]
fn eqv_distinct_strings_is_false() {
    assert_eq!(one("(eqv? \"a\" \"a\")"), "#f");
    assert_eq!(one("(eq? \"a\" \"a\")"), "#f");
    // equal? still compares by content
    assert_eq!(one("(equal? \"a\" \"a\")"), "#t");
}

#[test]
fn string_alias_observes_mutation() {
    // The other side of identity semantics: an alias sees string-set!.
    assert_eq!(
        one("(let* ((s (string #\\a)) (t s)) (string-set! t 0 #\\b) s)"),
        "\"b\""
    );
}

// ---------------------------------------------------------------------------
// num_eqv: Int ↔ Rational

#[test]
fn eqv_int_rational_comparison() {
    // Rational is always reduced: 2 == 4/2, 2 != 1/2; both operand orders.
    let two = Value::Int(BigInt::from(2));
    let four_halves = Value::Rational(Rc::new(BigRational::new(BigInt::from(4), BigInt::from(2))));
    let half = Value::Rational(Rc::new(BigRational::new(BigInt::from(1), BigInt::from(2))));
    assert!(scm_eqv(&two, &four_halves));
    assert!(scm_eqv(&four_halves, &two));
    assert!(!scm_eqv(&two, &half));
    assert!(!scm_eqv(&half, &two));
}

#[test]
fn eqv_rationals_via_scheme() {
    assert_eq!(one("(eqv? 1/2 1/2)"), "#t");
    assert_eq!(one("(eqv? 2/4 1/2)"), "#t");
    assert_eq!(one("(eqv? 1/2 1/3)"), "#f");
    assert_eq!(one("(eqv? 2 2/1)"), "#t");
    assert_eq!(one("(= 3 6/2)"), "#t");
}

// ---------------------------------------------------------------------------
// equal? on cyclic / shared structures (documents the current semantics)

#[test]
fn equal_cyclic_lists() {
    // Two isomorphic cyclic lists compare #t (cycle handled by the
    // "assume isomorphic" rule).
    assert_eq!(
        one("(define (mk) (let ((p (list 'a))) (set-cdr! p p) p)) (equal? (mk) (mk))"),
        "#t"
    );
    // A cycle compared with itself short-circuits via eqv?.
    assert_eq!(
        one("(define x (list 'a)) (set-cdr! x x) (equal? x x)"),
        "#t"
    );
}

#[test]
fn equal_shared_dag() {
    // Shared (non-cyclic) substructure is compared faithfully.
    assert_eq!(
        one("(define s (list 1 2)) (equal? (list s s) (list s s))"),
        "#t"
    );
    assert_eq!(
        one("(define t (list 1 2)) (equal? (list t 3) (list t 4))"),
        "#f"
    );
}

// ---------------------------------------------------------------------------
// Rename chains: fallback resolution and depth cap

/// Build a rename chain of `depth` links: s_depth → … → s_1 → orig.
fn rename_chain(orig: &str, depth: usize, env: &Rc<Env>) -> Sym {
    let mut s = intern(orig);
    for _ in 0..depth {
        s = rename_sym(s, env);
    }
    s
}

#[test]
fn rename_fallback_resolves_original_binding() {
    let env = Env::new(None);
    env.define(intern("x"), Value::Int(BigInt::from(42)));
    let deep = rename_chain("x", 3, &env);
    // The fresh symbol itself is unbound; following the chain back to
    // (x, definition env) must find the location.
    let loc = lookup_var(&env, deep).expect("rename chain should resolve");
    assert!(matches!(&*loc.borrow(), Value::Int(i) if *i == BigInt::from(42)));
    assert!(matches!(resolve(&env, deep), Meaning::Var(_)));
}

#[test]
fn rename_chain_overflow_lookup_degrades_without_recursion() {
    let env = Env::new(None);
    // MAX_RENAME_CHAIN = 1000 (env.rs, pub(crate), not visible to
    // integration tests — hardcoded here, one link over the cap).
    let deep = rename_chain("y", 1001, &env);
    // Overflow degrades to "not found" (no recursion, no stack overflow);
    // the explicit error channel for chain depth lives in aux_name.
    assert!(lookup_var(&env, deep).is_none());
    assert!(matches!(resolve(&env, deep), Meaning::Unbound));
}

#[test]
fn rename_chain_overflow_aux_name_errors() {
    let env = Env::new(None);
    let deep = rename_chain("z", 1001, &env);
    match aux_name(&env, deep) {
        Err(msg) => assert!(
            msg.contains("exceeds 1000 links"),
            "unexpected message: {msg}"
        ),
        Ok(v) => panic!("expected rename-chain overflow error, got {v:?}"),
    }
}

#[test]
fn keywords_table_is_public() {
    // Reused by the REPL completer.
    assert!(scheme_rs::env::KEYWORDS.contains(&"lambda"));
    assert!(scheme_rs::env::KEYWORDS.contains(&"define-syntax"));
    assert!(!scheme_rs::env::KEYWORDS.contains(&"not-a-keyword"));
}

//! Edge-case tests for syntax-rules: datum patterns, auxiliary literals in
//! macro-generating macros, definition-time pattern validation, and
//! parallel ellipsis expansion.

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

// ---------------------------------------------------------------------------
// datum patterns compare with equal?

#[test]
fn datum_pattern_matches_strings() {
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ \"abc\") 'ok) ((_ x) 'no))) (m \"abc\")"),
        "ok"
    );
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ \"abc\") 'ok) ((_ x) 'no))) (m \"abd\")"),
        "no"
    );
}

#[test]
fn datum_pattern_matches_numbers_and_booleans() {
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ 42) 'ok) ((_ #t) 'yes) ((_ x) 'no))) (m 42)"),
        "ok"
    );
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ 42) 'ok) ((_ #t) 'yes) ((_ x) 'no))) (m #t)"),
        "yes"
    );
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ 42) 'ok) ((_ #t) 'yes) ((_ x) 'no))) (m 43)"),
        "no"
    );
}

// ---------------------------------------------------------------------------
// auxiliary literals in macro-generating macros (hygienic renames)

#[test]
fn macro_generating_macro_aux_literal() {
    assert_eq!(
        one("(define-syntax gen (syntax-rules () ((gen name) (define-syntax name (syntax-rules (else) ((_ else) 'yes) ((_ x) 'no)))))) (gen foo) (foo else)"),
        "yes"
    );
    assert_eq!(
        one("(define-syntax gen (syntax-rules () ((gen name) (define-syntax name (syntax-rules (else) ((_ else) 'yes) ((_ x) 'no)))))) (gen foo) (foo 1)"),
        "no"
    );
}

#[test]
fn ordinary_aux_literal_still_works() {
    assert_eq!(
        one("(define-syntax m (syntax-rules (else) ((_ else) 'yes) ((_ x) 'no))) (m else)"),
        "yes"
    );
    assert_eq!(
        one("(define-syntax m (syntax-rules (else) ((_ else) 'yes) ((_ x) 'no))) (m blah)"),
        "no"
    );
}

// ---------------------------------------------------------------------------
// definition-time pattern validation

#[test]
fn duplicate_pattern_variable_is_a_definition_error() {
    let r = one("(define-syntax m (syntax-rules () ((_ x x) x)))");
    assert!(
        r.contains("duplicate pattern variable"),
        "unexpected: {}",
        r
    );
}

#[test]
fn duplicate_pattern_variable_nested_is_a_definition_error() {
    let r = one("(define-syntax m (syntax-rules () ((_ (a (b a))) 'x)))");
    assert!(
        r.contains("duplicate pattern variable"),
        "unexpected: {}",
        r
    );
}

#[test]
fn multiple_ellipses_same_level_is_a_definition_error() {
    let r = one("(define-syntax m (syntax-rules () ((_ a ... b ...) (list a ...))))");
    assert!(
        r.contains("multiple ellipses at the same pattern level"),
        "unexpected: {}",
        r
    );
}

#[test]
fn leading_ellipsis_is_a_definition_error() {
    let r = one("(define-syntax m (syntax-rules () ((_ ... a) 'x)))");
    assert!(
        r.contains("ellipsis must follow a sub-pattern"),
        "unexpected: {}",
        r
    );
}

#[test]
fn ellipsis_in_literals_is_a_definition_error() {
    let r = one("(define-syntax m (syntax-rules (...) ((_ x) 'x)))");
    assert!(
        r.contains("ellipsis cannot be a literal"),
        "unexpected: {}",
        r
    );
}

#[test]
fn underscore_in_literals_is_a_definition_error() {
    let r = one("(define-syntax m (syntax-rules (_) ((_ x) 'x)))");
    assert!(r.contains("_ cannot be a literal"), "unexpected: {}", r);
}

#[test]
fn valid_patterns_still_define() {
    // `_` 与字面量可以重复出现；嵌套层级各自一个 ellipsis 合法
    assert_eq!(
        one("(define-syntax m (syntax-rules (a) ((_ _ (x ...) ...) (list (list x ...) ...)))) (m a (1 2) (3 4 5))"),
        "((1 2) (3 4 5))"
    );
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ _ _) 'ok))) (m 1 2)"),
        "ok"
    );
}

// ---------------------------------------------------------------------------
// parallel ellipses

#[test]
fn parallel_ellipsis_sequences() {
    // 用 'y 把符号作为数据输出，避免展开结果被当作变量求值
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ (x ...) (y ...)) (list 'y ...)))) (m (1 2 3 4 5) (a b c d e))"),
        "(a b c d e)"
    );
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ (x ...) (y ...)) (list (list x 'y) ...)))) (m (1 2 3) (a b c))"),
        "((1 a) (2 b) (3 c))"
    );
}

#[test]
fn parallel_ellipsis_long_lists() {
    // 足够长的列表：既有功能正确性，也覆盖 Rc 共享绑定表的迭代路径
    let mut xs = String::new();
    let mut ys = String::new();
    let mut want = String::new();
    for i in 0..500 {
        xs.push_str(&format!("{} ", i));
        ys.push_str(&format!("y{} ", i));
        want.push_str(&format!("y{} ", i));
    }
    let src = format!(
        "(define-syntax m (syntax-rules () ((_ (x ...) (y ...)) (list 'y ...)))) (m ({}) ({}))",
        xs, ys
    );
    assert_eq!(one(&src), format!("({})", want.trim_end()));
}

#[test]
fn ellipsis_zero_repetitions() {
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ (x ...) (y ...)) (list 'y ...)))) (m () ())"),
        "()"
    );
}

#[test]
fn ellipsis_length_mismatch_is_an_expansion_error() {
    let r =
        one("(define-syntax m (syntax-rules () ((_ (x ...) (y ...)) (list (list x y) ...)))) (m (1 2 3) (a b))");
    assert!(r.contains("ellipsis length mismatch"), "unexpected: {}", r);
}

// ---------------------------------------------------------------------------
// misc regression guards

#[test]
fn custom_ellipsis_still_works() {
    assert_eq!(
        one("(define-syntax m (syntax-rules ::: () ((_ x :::) (list x :::)))) (m 1 2 3)"),
        "(1 2 3)"
    );
}

#[test]
fn locally_rebound_ellipsis_loses_special_meaning() {
    // `...` 被局部绑定为变量后，模式里的 `...` 是普通模式变量
    assert_eq!(
        one("(define-syntax m (syntax-rules () ((_ a b) (list a b)))) (let ((... 9)) (m 1 ...))"),
        "(1 9)"
    );
}

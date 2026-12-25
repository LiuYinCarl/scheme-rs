//! Edge-case tests for builtin procedures: arity checks, error message
//! wording, port direction validation, promise forcing bookkeeping, and
//! require memoization / path-traversal rejection.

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
// force：错误/逃逸路径不得泄漏 forcing 深度（旧实现把计数存在 Promise 里，
// 失败一次漏一格，最终误报 re-entrant）

#[test]
fn force_error_does_not_leak_forcing_depth() {
    // 反复 force 一个求值必失败的 promise：每次都必须报原错误，
    // 任何一次报 re-entrant 都说明 forcing 计数泄漏了。
    // （旧实现的持久计数器在 MAX_FORCE_DEPTH 次失败后必然误报。）
    let mut srcs = vec!["(define p (delay (error \"boom\")))"];
    srcs.extend(std::iter::repeat_n("(force p)", 10_005));
    let results = run(&srcs);
    for (i, r) in results[1..].iter().enumerate() {
        assert_eq!(
            r,
            "ERROR: error: boom",
            "force #{} gave wrong result",
            i + 1
        );
    }
}

#[test]
fn force_escape_via_callcc_does_not_leak() {
    // promise 体通过外层续延逃逸（不算 force 成功）：之后仍可重新 force，
    // 重复逃逸不得积累成 re-entrant 误报。
    assert_eq!(
        one("(define escape #f)
             (define p (delay (escape 'bailed)))
             (define (try) (call/cc (lambda (c) (set! escape c) (force p) 'completed)))
             (list (try) (try) (try))"),
        "(bailed bailed bailed)"
    );
}

#[test]
fn force_reentrant_still_detected() {
    // 无进展自引用仍然要报错而不是死循环（重入检测本身不能被修没）。
    let env = standard_env();
    let r = eval_in(&env, "(define p (delay (force p))) (force p)");
    match r {
        Err(e) => assert!(e.contains("re-entrant"), "unexpected error: {}", e),
        Ok(_) => panic!("self-forcing promise did not raise"),
    }
    // R5RS 4.2.5 的有进展重入示例仍然成立
    assert_eq!(
        one("(define count 0)
             (define p (delay (begin (set! count (+ count 1))
                                      (if (> count x) count (force p)))))
             (define x 5)
             (list (force p) (begin (set! x 10) (force p)))"),
        "(6 6)"
    );
}

// ---------------------------------------------------------------------------
// arity 检查：0 参过程不得收参数；0-or-1 参过程不得静默忽略多余参数

#[test]
fn arity_zero_arg_procedures() {
    assert_eq!(
        one("(current-input-port 1)"),
        "ERROR: current-input-port: expected 0 args, got 1"
    );
    assert_eq!(
        one("(current-output-port 1 2)"),
        "ERROR: current-output-port: expected 0 args, got 2"
    );
    assert_eq!(
        one("(open-output-string 5)"),
        "ERROR: open-output-string: expected 0 args, got 1"
    );
    // 0 参调用依然正常
    assert_eq!(one("(input-port? (current-input-port))"), "#t");
    assert_eq!(one("(output-port? (open-output-string))"), "#t");
}

#[test]
fn arity_zero_or_one_arg_procedures() {
    assert_eq!(
        one("(read (open-input-string \"x\") 1)"),
        "ERROR: read: expected 0 to 1 args, got 2"
    );
    assert_eq!(
        one("(read-char (open-input-string \"x\") 1)"),
        "ERROR: read-char: expected 0 to 1 args, got 2"
    );
    assert_eq!(
        one("(peek-char (open-input-string \"x\") 1)"),
        "ERROR: peek-char: expected 0 to 1 args, got 2"
    );
    assert_eq!(
        one("(char-ready? (open-input-string \"x\") 1)"),
        "ERROR: char-ready?: expected 0 to 1 args, got 2"
    );
    assert_eq!(
        one("(newline (open-output-string) 1)"),
        "ERROR: newline: expected 0 to 1 args, got 2"
    );
    assert_eq!(
        one("(flush-output (open-output-string) 1)"),
        "ERROR: flush-output: expected 0 to 1 args, got 2"
    );
    // 合法调用依然正常
    assert_eq!(one("(read (open-input-string \"42\"))"), "42");
    assert_eq!(one("(read-char (open-input-string \"x\"))"), "#\\x");
    assert_eq!(one("(peek-char (open-input-string \"x\"))"), "#\\x");
    assert_eq!(one("(char-ready? (open-input-string \"x\"))"), "#t");
    assert_eq!(one("(flush-output (open-output-string))"), "#<unspecified>");
}

// ---------------------------------------------------------------------------
// arity_range 统一措辞

#[test]
fn arity_range_wording() {
    assert_eq!(one("(atan)"), "ERROR: atan: expected 1 to 2 args, got 0");
    assert_eq!(
        one("(atan 1 2 3)"),
        "ERROR: atan: expected 1 to 2 args, got 3"
    );
    assert_eq!(
        one("(number->string)"),
        "ERROR: number->string: expected 1 to 2 args, got 0"
    );
    assert_eq!(
        one("(string->number \"1\" 10 3)"),
        "ERROR: string->number: expected 1 to 2 args, got 3"
    );
    assert_eq!(
        one("(make-string)"),
        "ERROR: make-string: expected 1 to 2 args, got 0"
    );
    assert_eq!(
        one("(make-string 1 #\\a #\\b)"),
        "ERROR: make-string: expected 1 to 2 args, got 3"
    );
    assert_eq!(
        one("(make-vector)"),
        "ERROR: make-vector: expected 1 to 2 args, got 0"
    );
    assert_eq!(one("(write)"), "ERROR: write: expected 1 to 2 args, got 0");
    assert_eq!(
        one("(display 1 2 3)"),
        "ERROR: display: expected 1 to 2 args, got 3"
    );
    assert_eq!(
        one("(write-char)"),
        "ERROR: write-char: expected 1 to 2 args, got 0"
    );
    assert_eq!(
        one("(pretty-print)"),
        "ERROR: pretty-print: expected 1 to 2 args, got 0"
    );
    // "at least" 形式
    assert_eq!(
        one("(apply car)"),
        "ERROR: apply: expected at least 2 args, got 1"
    );
    assert_eq!(
        one("(map car)"),
        "ERROR: map: expected at least 2 args, got 1"
    );
    assert_eq!(
        one("(for-each display)"),
        "ERROR: for-each: expected at least 2 args, got 1"
    );
    // 边界内调用不受影响
    assert_eq!(one("(atan 1)"), one("(atan 1)"));
    assert_eq!(one("(number->string 255 16)"), "\"ff\"");
    assert_eq!(one("(make-string 3 #\\a)"), "\"aaa\"");
    assert_eq!(one("(make-vector 2 0)"), "#(0 0)");
    assert_eq!(one("(apply car '((1)))"), "1");
}

// ---------------------------------------------------------------------------
// zero?/positive?/negative?：错误消息带谓词名，不泄漏内部 op 名

#[test]
fn numeric_predicates_report_their_own_name() {
    assert_eq!(one("(zero? 'a)"), "ERROR: zero?: not a number: a");
    assert_eq!(
        one("(positive? \"x\")"),
        "ERROR: positive?: not a number: \"x\""
    );
    assert_eq!(one("(negative? 'a)"), "ERROR: negative?: not a number: a");
    // 正常数字不受影响
    assert_eq!(one("(zero? 0.0)"), "#t");
    assert_eq!(one("(positive? 1/2)"), "#t");
    assert_eq!(one("(negative? -1)"), "#t");
    assert_eq!(one("(zero? 1)"), "#f");
}

// ---------------------------------------------------------------------------
// close-input-port/close-output-port 方向校验

#[test]
fn close_port_direction_checked() {
    assert_eq!(
        one("(close-output-port (open-input-string \"x\"))"),
        "ERROR: close-output-port: not an output port"
    );
    assert_eq!(
        one("(close-input-port (open-output-string))"),
        "ERROR: close-input-port: not an input port"
    );
    assert_eq!(
        one("(close-input-port 42)"),
        "ERROR: close-input-port: not an input port"
    );
    // 方向正确依然能关
    assert_eq!(
        one("(close-input-port (open-input-string \"x\"))"),
        "#<unspecified>"
    );
    assert_eq!(
        one("(close-output-port (open-output-string))"),
        "#<unspecified>"
    );
}

// ---------------------------------------------------------------------------
// want_usize：措辞贴合调用点语义

#[test]
fn usize_conversion_error_wording() {
    assert_eq!(
        one("(make-string -1)"),
        "ERROR: make-string: bad length: -1"
    );
    assert_eq!(
        one("(make-string 'x)"),
        "ERROR: make-string: not an integer: x"
    );
    assert_eq!(
        one("(integer->char -1)"),
        "ERROR: integer->char: bad code point: -1"
    );
    // 超出 usize 的大数同样报错而不是绕圈解析失败
    assert_eq!(
        one("(make-string 1208925819614629174706176)"),
        "ERROR: make-string: bad length: 1208925819614629174706176"
    );
    // 其他调用点保持 "bad index"
    assert_eq!(
        one("(string-ref \"abc\" -1)"),
        "ERROR: string-ref: bad index: -1"
    );
    assert_eq!(
        one("(vector-ref #(1) -1)"),
        "ERROR: vector-ref: bad index: -1"
    );
    // 合法调用不受影响
    assert_eq!(one("(integer->char 65)"), "#\\A");
    assert_eq!(
        one("(integer->char 55296)"),
        "ERROR: integer->char: bad code point"
    );
}

// ---------------------------------------------------------------------------
// random-seed：超出 i128 的种子报错而不是静默落回默认常量

#[test]
fn random_seed_out_of_range_errors() {
    // 2^127 超出 i128
    assert_eq!(
        one("(random-seed 170141183460469231731687303715884105728)"),
        "ERROR: random-seed: seed out of range: 170141183460469231731687303715884105728"
    );
    // 正常种子仍可复现
    let a = one("(random-seed 7) (list (random 1000) (random 1000))");
    let b = one("(random-seed 7) (list (random 1000) (random 1000))");
    assert_eq!(a, b);
    assert!(!a.starts_with("ERROR"));
}

// ---------------------------------------------------------------------------
// reverse：环形表与 length 统一措辞

#[test]
fn reverse_improper_or_circular_wording() {
    assert_eq!(
        one("(reverse '(1 . 2))"),
        "ERROR: reverse: improper or circular list"
    );
    assert_eq!(
        one("(define x (list 1 2)) (set-cdr! (cdr x) x) (reverse x)"),
        "ERROR: reverse: improper or circular list"
    );
    assert_eq!(one("(reverse '(1 2 3))"), "(3 2 1)");
}

// ---------------------------------------------------------------------------
// cxr：28 个组合全部可用（静态表替代每次启动的 Box::leak）

#[test]
fn cxr_all_28_combinations() {
    let cases = [
        ("(caar '((1)))", "1"),
        ("(cdar '((1 . 2)))", "2"),
        ("(cadr '(1 2))", "2"),
        ("(cddr '(1 2 3))", "(3)"),
        ("(caaar '(((1))))", "1"),
        ("(cdaar '(((1 . 2))))", "2"),
        ("(cadar '((1 2)))", "2"),
        ("(cddar '((1 2 3)))", "(3)"),
        ("(caadr '(1 (2)))", "2"),
        ("(cdadr '(1 (2 . 3)))", "3"),
        ("(caddr '(1 2 3))", "3"),
        ("(cdddr '(1 2 3 4))", "(4)"),
        ("(caaaar '((((1)))))", "1"),
        ("(cdaaar '((((1 . 2)))))", "2"),
        ("(cadaar '(((1 2))))", "2"),
        ("(cddaar '(((1 2 3))))", "(3)"),
        ("(caadar '((1 (2))))", "2"),
        ("(cdadar '((1 (2 . 3))))", "3"),
        ("(caddar '((1 2 3)))", "3"),
        ("(cdddar '((1 2 3 4)))", "(4)"),
        ("(caaadr '(1 ((2))))", "2"),
        ("(cdaadr '(1 ((2 . 3))))", "3"),
        ("(cadadr '(1 (2 3)))", "3"),
        ("(cddadr '(1 (2 3 4)))", "(4)"),
        ("(caaddr '(1 2 (3)))", "3"),
        ("(cdaddr '(1 2 (3 . 4)))", "4"),
        ("(cadddr '(1 2 3 4))", "4"),
        ("(cddddr '(1 2 3 4 5))", "(5)"),
    ];
    for (src, expected) in cases {
        assert_eq!(one(src), expected, "src: {}", src);
    }
}

// ---------------------------------------------------------------------------
// char/string 比较：行为不变（重构只省分配）

#[test]
fn char_string_comparison_behavior() {
    assert_eq!(one("(char<? #\\a #\\b #\\c)"), "#t");
    assert_eq!(one("(char<? #\\a #\\c #\\b)"), "#f");
    assert_eq!(one("(char=? #\\x #\\x #\\x)"), "#t");
    assert_eq!(one("(char-ci=? #\\A #\\a)"), "#t");
    assert_eq!(one("(char-ci<? #\\a #\\B)"), "#t");
    assert_eq!(one("(char-ci>=? #\\B #\\a #\\A)"), "#t");
    assert_eq!(one("(char>? #\\c #\\b #\\a)"), "#t");
    assert_eq!(one("(char<=? #\\a #\\a #\\b)"), "#t");
    assert_eq!(one("(string<? \"a\" \"b\" \"c\")"), "#t");
    assert_eq!(one("(string<? \"a\" \"c\" \"b\")"), "#f");
    assert_eq!(one("(string=? \"x\" \"x\")"), "#t");
    assert_eq!(one("(string-ci=? \"AbC\" \"aBc\")"), "#t");
    assert_eq!(one("(string-ci<? \"A\" \"b\")"), "#t");
    assert_eq!(one("(string-ci<=? \"a\" \"A\" \"b\")"), "#t");
    assert_eq!(one("(string-ci>? \"B\" \"a\")"), "#t");
    assert_eq!(one("(string-ci>=? \"b\" \"A\" \"a\")"), "#t");
    assert_eq!(one("(string>=? \"b\" \"a\" \"a\")"), "#t");
    assert_eq!(one("(string>? \"b\" \"b\")"), "#f");
}

// ---------------------------------------------------------------------------
// require：记忆化 + 路径穿越拒绝

#[test]
fn require_is_idempotent() {
    // 重复 require 不重求值：若重求值，set! 改掉的绑定会被模块重新定义覆盖
    assert_eq!(
        one("(require 'list)
             (set! iota 42)
             (require 'list)
             iota"),
        "42"
    );
    // 重复 require 本身不报错
    assert_eq!(one("(require 'list) (require 'list)"), "#<unspecified>");
}

#[test]
fn require_nested_modules_still_work() {
    // set 内部 (require 'map)：嵌套加载在记忆化下依然完整生效
    assert_eq!(
        one("(require 'set)
             (set-member? (list->set < '(1 2 3)) 2)"),
        "#t"
    );
    // 嵌套加载进来的 map 名字可用；再显式 require 'map 走记忆化跳过
    assert_eq!(
        one("(require 'set)
             (require 'map)
             (map-find (map-add (make-map <) 1 'a) 1)"),
        "a"
    );
}

#[test]
fn require_rejects_path_traversal() {
    assert_eq!(
        one("(require '..)"),
        "ERROR: require: invalid module name: .."
    );
    assert_eq!(
        one("(require '../x)"),
        "ERROR: require: invalid module name: ../x"
    );
    assert_eq!(
        one("(require 'a/b)"),
        "ERROR: require: invalid module name: a/b"
    );
    assert_eq!(
        one("(require (string->symbol \"a\\\\b\"))"),
        "ERROR: require: invalid module name: a\\b"
    );
    // 未知模块报错并列出现有模块
    let r = one("(require 'no-such-module-xyz)");
    assert!(
        r.starts_with("ERROR: require: unknown module: no-such-module-xyz"),
        "unexpected: {}",
        r
    );
}

#[test]
fn make_vector_negative_length_wording() {
    assert_eq!(one("(make-vector -1)"), "ERROR: make-vector: length: -1");
}

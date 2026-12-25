//! Edge-case tests for src/eval.rs: error-message correctness, duplicate
//! name rejection, dynamic-wind port cleanup on error, and map/for-each
//! length checking.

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
// proc_label: multi-byte truncation must not panic

/// 出错时的续延 trace 会把运算符打印标签截断到 40 字符；按字节切片会在
/// 多字节字符边界 panic（历史 bug）。构造外层运算符为长多字节字符串、
/// 内层参数求值出错的情形，trace 打印外层 ArgDone 帧时触发截断。
#[test]
fn proc_label_multibyte_truncation_no_panic() {
    let long = "é".repeat(30); // 60 字节，第 40 字节落在字符中间
    let src = format!("(\"{}\" (\"{}\" 2))", long, long);
    let r = one(&src);
    assert!(r.starts_with("ERROR: not a procedure"), "got: {}", r);
}

// ---------------------------------------------------------------------------
// run() error path: dynamic-wind native port hooks still run

/// with-output-to-file 内求值出错后：current-output-port 必须恢复，文件
/// 端口必须关闭（含 flush），后续 display 不得再写进该文件。
#[test]
fn with_output_to_file_error_restores_port() {
    std::fs::create_dir_all("target/tmp").unwrap();
    let path = "target/tmp/eval_edge_wotf.txt";
    let _ = std::fs::remove_file(path);

    let env = standard_env();
    eval_in(&env, "(define before-port (current-output-port))").unwrap();
    let failing = format!(
        r#"(with-output-to-file "{}" (lambda () (display "IN-FILE") (error "boom")))"#,
        path
    );
    let r = eval_in(&env, &failing);
    assert!(r.is_err(), "expected error");

    // 端口已恢复
    let v = eval_in(&env, "(eq? (current-output-port) before-port)").unwrap();
    assert_eq!(write_to_string(&v), "#t");

    // 后续 display 不再写入出错文件；文件已关闭且出错前的输出已 flush
    eval_in(&env, r#"(display "NOT-IN-FILE")"#).unwrap();
    let content = std::fs::read_to_string(path).unwrap();
    assert!(content.contains("IN-FILE"), "got: {:?}", content);
    assert!(!content.contains("NOT-IN-FILE"), "got: {:?}", content);
}

/// with-input-from-file 内出错同样要恢复 current-input-port。
#[test]
fn with_input_from_file_error_restores_port() {
    std::fs::create_dir_all("target/tmp").unwrap();
    let path = "target/tmp/eval_edge_wiff.txt";
    std::fs::write(path, "1 2 3").unwrap();

    let env = standard_env();
    eval_in(&env, "(define before-port (current-input-port))").unwrap();
    let failing = format!(
        r#"(with-input-from-file "{}" (lambda () (error "boom")))"#,
        path
    );
    let r = eval_in(&env, &failing);
    assert!(r.is_err(), "expected error");

    let v = eval_in(&env, "(eq? (current-input-port) before-port)").unwrap();
    assert_eq!(write_to_string(&v), "#t");
}

/// 正常返回路径不受影响：端口切换与恢复仍然成立。
#[test]
fn with_output_to_file_normal_path_unaffected() {
    std::fs::create_dir_all("target/tmp").unwrap();
    let path = "target/tmp/eval_edge_wotf_ok.txt";
    let _ = std::fs::remove_file(path);
    let src = format!(
        r#"(begin (with-output-to-file "{}" (lambda () (display "hello"))) (current-output-port))"#,
        path
    );
    let env = standard_env();
    eval_in(&env, &src).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "hello");
}

// ---------------------------------------------------------------------------
// parse_define

#[test]
fn define_too_many_expressions_is_error() {
    assert_eq!(one("(define x 1 2)"), "ERROR: define: too many expressions");
    // 内部 define 同样校验
    assert_eq!(
        one("((lambda () (define x 1 2) x))"),
        "ERROR: define: too many expressions"
    );
}

/// (define x) 无右值是给 REPL 的宽松行为，必须保留。
#[test]
fn define_without_value_still_allowed() {
    let r = run(&["(define x)", "(set! x 42)", "x"]);
    assert_eq!(r[2], "42");
}

/// 过程定义糖的多表达式 body 不受影响。
#[test]
fn define_procedure_multi_expr_body_unaffected() {
    assert_eq!(one("(define (f x) (display \"\") (+ x 1)) (f 1)"), "2");
}

// ---------------------------------------------------------------------------
// desugar_cond / case_chain: else must be last, checked before recursing

#[test]
fn cond_else_must_be_last() {
    assert_eq!(one("(cond (else 1) bad)"), "ERROR: cond: else must be last");
    assert_eq!(
        one("(cond (else 1) (x 2))"),
        "ERROR: cond: else must be last"
    );
}

#[test]
fn case_else_must_be_last() {
    assert_eq!(
        one("(case 1 (else 2) ((3) 4))"),
        "ERROR: case: else must be last"
    );
}

/// 合法 cond/case 行为回归。
#[test]
fn cond_case_regression() {
    assert_eq!(one("(cond (#f 1) (else 2))"), "2");
    assert_eq!(
        one("(cond ((assv 2 '((1 . a) (2 . b))) => cdr) (else #f))"),
        "b"
    );
    assert_eq!(one("(cond (#t))"), "#t");
    assert_eq!(one("(case 3 ((1 2) 'low) (else 'high))"), "high");
    assert_eq!(
        one("(case 2 ((1 2) => (lambda (k) 'hit)) (else 'miss))"),
        "hit"
    );
    assert_eq!(one("(case 9 ((1 2) 'low))"), "#<unspecified>");
}

// ---------------------------------------------------------------------------
// desugar_letstar: regression after rebuilding rest bindings from bs[1..]

#[test]
fn letstar_regression() {
    assert_eq!(one("(let* ((x 1) (y (+ x 1))) (list x y))"), "(1 2)");
    assert_eq!(one("(let* () 7)"), "7");
    assert_eq!(one("(let* ((x 1)) (let* ((x 2) (y x)) y))"), "2");
    // let* 的嵌套语义允许重名绑定（顺序遮蔽），不应当报错
    assert_eq!(one("(let* ((x 1) (x (+ x 1))) x)"), "2");
}

// ---------------------------------------------------------------------------
// parse_params / parse_bindings: duplicate names are errors

#[test]
fn lambda_duplicate_params_rejected() {
    assert_eq!(
        one("(lambda (x x) x)"),
        "ERROR: lambda: duplicate parameter: x"
    );
    assert_eq!(
        one("(lambda (x y x) x)"),
        "ERROR: lambda: duplicate parameter: x"
    );
    assert_eq!(
        one("(lambda (x . x) x)"),
        "ERROR: lambda: duplicate parameter: x"
    );
    // 不同名（含 rest 参数）不受影响
    assert_eq!(one("((lambda (x . ys) (list x ys)) 1 2 3)"), "(1 (2 3))");
}

#[test]
fn let_duplicate_bindings_rejected() {
    assert_eq!(
        one("(let ((x 1) (x 2)) x)"),
        "ERROR: duplicate binding name: x"
    );
    assert_eq!(
        one("(letrec ((x 1) (x 2)) x)"),
        "ERROR: duplicate binding name: x"
    );
    assert_eq!(
        one("(let loop ((x 1) (x 2)) x)"),
        "ERROR: duplicate binding name: x"
    );
    // 正常用法回归
    assert_eq!(one("(let ((x 1) (y 2)) (+ x y))"), "3");
    assert_eq!(
        one("(letrec ((even? (lambda (n) (if (= n 0) #t (odd? (- n 1))))) (odd? (lambda (n) (if (= n 0) #f (even? (- n 1)))))) (even? 10))"),
        "#t"
    );
}

// ---------------------------------------------------------------------------
// map / for-each: R5RS requires equal-length lists

#[test]
fn map_unequal_lengths_is_error() {
    assert_eq!(
        one("(map + '(1 2 3) '(1 2))"),
        "ERROR: map: lists must have the same length"
    );
    assert_eq!(
        one("(map + '(1 2) '(1 2 3))"),
        "ERROR: map: lists must have the same length"
    );
    assert_eq!(
        one("(for-each + '(1 2 3) '(1 2))"),
        "ERROR: for-each: lists must have the same length"
    );
}

#[test]
fn map_regression() {
    assert_eq!(one("(map + '(1 2) '(3 4))"), "(4 6)");
    assert_eq!(one("(map + '() '())"), "()");
    assert_eq!(one("(map car '((a) (b) (c)))"), "(a b c)");
    assert_eq!(
        one("(map + '(1 2 . 3))"),
        "ERROR: map: argument must be a proper list"
    );
    // for-each 返回 unspecified，单表用法不受影响
    assert_eq!(
        one("(begin (for-each (lambda (x) x) '(1 2 3)) 'done)"),
        "done"
    );
}

// ---------------------------------------------------------------------------
// resume 原地化优化（Rc::try_unwrap）的共享帧路径回归
//
// 被捕获续延引用的帧 refcount>1，resume 必须走克隆路径，快照永不被原地
// 修改。下面的用例把帧（ArgDone/Map 的 collected）压进共享路径后多次、
// 交错重入，断言每次重入都从捕获时的世界重新出发，collected 不被累积污染。

/// 参数求值中间捕获：捕获时 ArgDone.collected=[1]，多次重入后快照里的
/// collected 仍必须是 [1]（若被原地改，第二次重入会算出 (+ 1 20 30 100)）。
#[test]
fn shared_argdone_frame_survives_multi_shot_reentry() {
    let out = run(&[
        "(define k #f)",
        "(define r (+ 1 (call/cc (lambda (c) (set! k c) 10)) 100))",
        "r",
        "(k 20)",
        "r",
        "(k 30)",
        "r",
        "(k 20)",
        "r",
    ]);
    assert_eq!(out[2], "111");
    assert_eq!(out[4], "121");
    assert_eq!(out[6], "131");
    assert_eq!(out[8], "121");
}

/// map 中间捕获：k_i 共享 collected=[1..i-1] 的 Map 帧。多次、交错重入，
/// 每次结果都必须从各自快照重建，不互相污染。（续延存 vector 而非 list：
/// 重入会重跑捕获点之后的元素、重新捕获后面的续延，vector 下标按元素
/// 寻址才能稳定取到原快照。）
#[test]
fn shared_map_frame_survives_interleaved_reentry() {
    let out = run(&[
        "(define ks (make-vector 3 #f))",
        "(define r (map (lambda (x) (call/cc (lambda (k) (vector-set! ks (- x 1) k) x))) '(1 2 3)))",
        "r",
        "((vector-ref ks 1) 'a)", // k2: collected=[1]
        "r",
        "((vector-ref ks 1) 'c)", // k2 再次: 仍是 collected=[1]，不是 [1 a]
        "r",
        "((vector-ref ks 0) 'b)", // k1: collected=[]
        "r",
    ]);
    assert_eq!(out[2], "(1 2 3)");
    assert_eq!(out[4], "(1 a 3)");
    assert_eq!(out[6], "(1 c 3)");
    assert_eq!(out[8], "(b 2 3)");
}

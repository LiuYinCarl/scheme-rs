//! quasiquote 帧化后的续延语义：depth==1 的 unquote/unquote-splicing 在
//! 当前机器的续延之下求值（QuasiCar/QuasiCdr/QuasiWrap/QuasiVec 帧），
//! 其中 call/cc 捕获的续延包含模板重建帧与外层 dynamic-wind 节点——
//! 重入时模板构造随续延恢复而重做，逃逸正常触发 after/before。
//! 另含帧化前后的行为回归与 eval 内建（同样改为当前续延下求值）的用例。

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
// 核心语义：unquote 内 call/cc 捕获的续延包含模板重建帧

/// 捕获后重入：重入值必须回填进模板（旧实现里续延被嵌套 run 截断，
/// 重入只会终止内层 run，值不会回填）。
#[test]
fn unquote_callcc_reentry_backfills_template() {
    let out = run(&[
        "(define saved #f)",
        "(define r `(a ,(call/cc (lambda (k) (set! saved k) 1)) b))",
        "r",
        "(saved 99)",
        "r",
        "(saved 42)",
        "r",
    ]);
    assert_eq!(out[2], "(a 1 b)");
    assert_eq!(out[4], "(a 99 b)");
    assert_eq!(out[6], "(a 42 b)");
}

/// multi-shot：同一续延交错重入多次，模板每次都重新构造；词法环境中的
/// location 是共享的（count 随重入递增）。
#[test]
fn unquote_callcc_multi_shot_reentry() {
    assert_eq!(
        one("(let ((saved #f) (count 0)) \
               (let ((r `(a ,(call/cc (lambda (k) (set! saved k) 1)) b))) \
                 (set! count (+ count 1)) \
                 (if (< count 3) (saved (* count 10)) r)))"),
        "(a 20 b)"
    );
}

/// ,@ 的 splicing 表达式里捕获续延：重入值作为新的拼接列表回填。
#[test]
fn splicing_callcc_reentry() {
    let out = run(&[
        "(define saved #f)",
        "(define r `(a ,@(call/cc (lambda (k) (set! saved k) '(1 2))) b))",
        "r",
        "(saved '(9))",
        "r",
    ]);
    assert_eq!(out[2], "(a 1 2 b)");
    assert_eq!(out[4], "(a 9 b)");
}

// ---------------------------------------------------------------------------
// dynamic-wind 交互

/// unquote 内 escape：必须触发外层 dynamic-wind 的 after（旧实现里内层
/// Machine 的 winds 为空，after 不会执行）。
#[test]
fn unquote_escape_runs_outer_dynamic_wind_after() {
    let out = run(&[
        "(define path '())",
        "(define (add s) (set! path (cons s path)))",
        "(define r (call/cc (lambda (out) \
             (dynamic-wind \
               (lambda () (add 'before)) \
               (lambda () `(a ,(out 'escaped) b)) \
               (lambda () (add 'after))))))",
        "(list r (reverse path))",
    ]);
    assert_eq!(out[3], "(escaped (before after))");
}

/// 捕获的续延从 dynamic-wind 外重入：before 重新执行；模板构造完成后
/// 离开动态范围，after 再次执行。
#[test]
fn unquote_reentry_runs_dynamic_wind_before_and_after() {
    let out = run(&[
        "(define path '())",
        "(define (add s) (set! path (cons s path)))",
        "(define saved #f)",
        "(define r (dynamic-wind \
             (lambda () (add 'before)) \
             (lambda () `(a ,(call/cc (lambda (k) (set! saved k) 1)) b)) \
             (lambda () (add 'after))))",
        "(list r (reverse path))",
        "(saved 2)",
        "(list r (reverse path))",
    ]);
    assert_eq!(out[4], "((a 1 b) (before after))");
    assert_eq!(out[6], "((a 2 b) (before after before after))");
}

// ---------------------------------------------------------------------------
// 行为回归（与帧化前的同步实现逐一对照过）

#[test]
fn quasiquote_regression_shapes() {
    assert_eq!(
        one("`(a ,(+ 1 2) ,@(map abs '(4 -5 6)) b)"),
        "(a 3 4 5 6 b)"
    );
    assert_eq!(
        one("`#(10 5 ,(expt 2 2) ,@(map (lambda (n) (expt n 2)) '(4 3)) 8)"),
        "#(10 5 4 16 9 8)"
    );
    // improper 模板 + splicing
    assert_eq!(
        one("`((foo ,(- 10 3)) ,@(cdr '(c)) . ,(car '(cons)))"),
        "((foo 7) . cons)"
    );
    assert_eq!(one("(let ((b 2)) `(a . ,b))"), "(a . 2)");
    // 嵌套 quasiquote：depth>1 的 unquote 不求值，depth 降回 1 的求值
    assert_eq!(
        one("`(a `(b ,(+ 1 2) ,(foo ,(+ 1 3) d) e) f)"),
        "(a `(b ,(+ 1 2) ,(foo 4 d) e) f)"
    );
    assert_eq!(
        one("(let ((name1 'x) (name2 'y)) `(a `(b ,,name1 ,',name2 d) e))"),
        "(a `(b ,x ,'y d) e)"
    );
    assert_eq!(one("`(quasiquote (a (unquote b)))"), "`(a ,b)");
    // 向量模板里的 splicing 与嵌套向量
    assert_eq!(one("`#(,@'(1 2) 3)"), "#(1 2 3)");
    assert_eq!(one("`#(1 #(2 ,(+ 1 2)) 4)"), "#(1 #(2 3) 4)");
    // unquote-splicing 被局部重绑定后只是普通数据（aux_name 检查）
    assert_eq!(one("(let ((unquote-splicing 1)) `(,@foo))"), "(,@foo)");
    // qq_append 的既有怪癖：rest 为 () 时不检查 spliced 是否为列表
    assert_eq!(one("`(,@'(1 . 2))"), "(1 . 2)");
    // cdr 位置的 ,@ 按数据处理
    assert_eq!(one("`(a . ,@(quote x))"), "(a unquote-splicing 'x)");
}

#[test]
fn quasiquote_error_regression() {
    // ,@ 拼接非列表（rest 非空时检查）
    assert_eq!(one("`(a ,@1 b)"), "ERROR: unquote-splicing: not a list");
    // malformed 检查（各深度一致）
    assert_eq!(one("`(quasiquote (unquote))"), "ERROR: unquote: malformed");
    assert_eq!(
        one("(quasiquote (unquote 1 2))"),
        "ERROR: unquote: malformed"
    );
    assert_eq!(one("`(quasiquote 1 2)"), "ERROR: quasiquote: malformed");
    assert_eq!(
        one("`(,(+ 1 1) (unquote-splicing 1 2) ,3)"),
        "ERROR: unquote-splicing: malformed"
    );
    // 向量模板构造结果不是 proper list
    assert_eq!(one("`#(,@'(1 . 2))"), "ERROR: bad vector quasiquote");
}

// ---------------------------------------------------------------------------
// eval 内建：同样改为在当前续延下求值

/// R5RS 既有用例回归。
#[test]
fn eval_builtin_regression() {
    assert_eq!(one("(eval '(* 7 3) (scheme-report-environment 5))"), "21");
    assert_eq!(
        one("(let ((f (eval '(lambda (f x) (f x x)) (null-environment 5)))) (f + 10))"),
        "20"
    );
    assert_eq!(one("(eval ''a (interaction-environment))"), "a");
    assert_eq!(
        one("(eval 1 2)"),
        "ERROR: eval: not an environment specifier"
    );
}

/// eval 的表达式里捕获的续延现在包含调用点续延（旧实现被嵌套 run
/// 截断，重入不会回到 (+ 1 …)）。
#[test]
fn eval_callcc_captures_caller_continuation() {
    let out = run(&[
        "(define esaved #f)",
        "(define r (+ 1 (eval '(call/cc (lambda (k) (set! esaved k) 10)) (interaction-environment))))",
        "r",
        "(esaved 20)",
        "r",
    ]);
    assert_eq!(out[2], "11");
    assert_eq!(out[4], "21");
}

/// eval 表达式内的 escape 触发调用点 dynamic-wind 的 after
/// （out 必须是全局绑定：eval 在 environment specifier 里求值，
/// 看不到词法绑定）。
#[test]
fn eval_escape_runs_caller_dynamic_wind_after() {
    let out = run(&[
        "(define path '())",
        "(define (add s) (set! path (cons s path)))",
        "(define out #f)",
        "(define r (call/cc (lambda (k) \
             (set! out k) \
             (dynamic-wind \
               (lambda () (add 'before)) \
               (lambda () (eval '(out 'escaped) (interaction-environment))) \
               (lambda () (add 'after))))))",
        "(list r (reverse path))",
    ]);
    assert_eq!(out[4], "(escaped (before after))");
}

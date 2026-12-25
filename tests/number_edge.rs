//! number.rs 边界情况回归测试：expt 溢出/除零、rationalize 负误差、
//! 数字前缀解析、gcd/lcm、精确算术错误信息。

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
// expt

#[test]
fn expt_zero_negative_exponent_is_division_by_zero() {
    // 历史上会在 num-rational 里以零分母 panic
    assert_eq!(one("(expt 0 -1)"), "ERROR: expt: division by zero");
    assert_eq!(one("(expt 0 -2)"), "ERROR: expt: division by zero");
    // 0 的非负指数不受影响
    assert_eq!(one("(expt 0 0)"), "1");
    assert_eq!(one("(expt 0 3)"), "0");
}

#[test]
fn expt_result_size_limit() {
    // 结果约 2^2147483647（256MB 级 BigInt），应立即报实现限制而不是
    // 真的去算（历史上等于挂起）
    assert_eq!(
        one("(expt 2 2147483647)"),
        "ERROR: expt: result too large (implementation limit)"
    );
    // 负指数：分母同样膨胀
    assert_eq!(
        one("(expt 2 -2147483647)"),
        "ERROR: expt: result too large (implementation limit)"
    );
    // 分数底数取倒后分母膨胀，同样受限
    assert_eq!(
        one("(expt 1/2 -2147483647)"),
        "ERROR: expt: result too large (implementation limit)"
    );
    // 限制之下的精确幂不受影响
    assert_eq!(one("(expt 2 100)"), "1267650600228229401496703205376");
    assert_eq!(one("(expt 2 -100)"), "1/1267650600228229401496703205376");
    // 0/±1 的幂不随指数增长，大指数也应立即算出
    assert_eq!(one("(expt 0 2147483647)"), "0");
    assert_eq!(one("(expt 1 2147483647)"), "1");
    assert_eq!(one("(expt -1 2147483647)"), "-1");
    // inexact 路径不受精确上限约束
    assert_eq!(one("(expt 2.0 2147483647)"), "+inf.0");
}

// ---------------------------------------------------------------------------
// rationalize

#[test]
fn rationalize_negative_tolerance_uses_abs() {
    // 负误差与对应正误差等价（修复前 (rationalize 1 -1) 返回区间外的 2）
    assert_eq!(one("(rationalize 1 -1)"), one("(rationalize 1 1)"));
    assert_eq!(one("(rationalize 1 -1)"), "0");
    assert_eq!(
        one("(rationalize 3/7 -1/10)"),
        one("(rationalize 3/7 1/10)")
    );
    // inexact 路径同样取绝对值
    assert_eq!(one("(rationalize 1.0 -0.5)"), one("(rationalize 1.0 0.5)"));
}

// ---------------------------------------------------------------------------
// 数字前缀解析

#[test]
fn number_prefix_rejects_duplicate_kind() {
    // 同类前缀第二次出现：不是数字
    assert_eq!(one("(string->number \"#e#i1\")"), "#f");
    assert_eq!(one("(string->number \"#i#e1\")"), "#f");
    assert_eq!(one("(string->number \"#x#x10\")"), "#f");
    assert_eq!(one("(string->number \"#b#o10\")"), "#f");
    assert_eq!(one("(string->number \"#e#e1\")"), "#f");
    // 不同类前缀各一个仍然合法
    assert_eq!(one("(string->number \"#e#x10\")"), "16");
    assert_eq!(one("(string->number \"#x#e10\")"), "16");
    assert_eq!(one("(string->number \"#i#b11\")"), "3.0");
    // reader 里同类重复前缀的 token 会被拒绝，而不是静默当数字接受
    assert_eq!(one("'#e#i1"), "ERROR: bad number: #e#i1");
}

#[test]
fn bare_inf_nan_words_are_not_numbers() {
    // Rust f64 解析接受 "inf"/"nan"，但 R5RS 词法里它们不是数字
    assert_eq!(one("(string->number \"inf\")"), "#f");
    assert_eq!(one("(string->number \"nan\")"), "#f");
    assert_eq!(one("(string->number \"infinity\")"), "#f");
    // 合法的无穷/NaN 字面量不受影响
    assert_eq!(one("(string->number \"+inf.0\")"), "+inf.0");
    assert_eq!(one("(string->number \"-inf.0\")"), "-inf.0");
}

// ---------------------------------------------------------------------------
// gcd / lcm（num_integer::Integer 实现）

#[test]
fn gcd_lcm_results() {
    assert_eq!(one("(gcd 32 -36)"), "4");
    assert_eq!(one("(gcd)"), "0");
    assert_eq!(one("(gcd 12 18 24)"), "6");
    assert_eq!(one("(lcm 32 -36)"), "288");
    assert_eq!(one("(lcm)"), "1");
    assert_eq!(one("(lcm 0 5)"), "0");
    assert_eq!(one("(lcm 4 6 8)"), "24");
    // inexact 整数参数结果保持 inexact
    assert_eq!(one("(lcm 32.0 -36)"), "288.0");
    assert_eq!(one("(gcd 12.0 18)"), "6.0");
}

// ---------------------------------------------------------------------------
// max/min（死条件清理的行为保持）

#[test]
fn max_min_mixed_exactness() {
    assert_eq!(one("(max 1 2 3)"), "3");
    assert_eq!(one("(min 1 2 3)"), "1");
    assert_eq!(one("(max 1 2.0 3)"), "3.0");
    assert_eq!(one("(min 3 2.0 1)"), "1.0");
    assert_eq!(one("(max 1/2 1/3)"), "1/2");
}

// ---------------------------------------------------------------------------
// 精确算术错误信息带出错值（与 inexact 路径风格一致）

#[test]
fn exact_arith_errors_include_value() {
    assert_eq!(one("(+ 1 'a)"), "ERROR: +: not a number: a");
    assert_eq!(one("(- 'a)"), "ERROR: -: not a number: a");
    assert_eq!(one("(- 1 'a)"), "ERROR: -: not a number: a");
    assert_eq!(one("(* 2 \"s\")"), "ERROR: *: not a number: \"s\"");
    assert_eq!(one("(/ 'a)"), "ERROR: /: not a number: a");
    assert_eq!(one("(/ 1 'a)"), "ERROR: /: not a number: a");
}

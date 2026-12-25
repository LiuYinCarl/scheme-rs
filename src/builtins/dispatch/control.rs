//! Primitive dispatch group: control.

use std::rc::Rc;

use super::dispatch_io;
use crate::builtins::{arity, arity_range, assert_err, boolv, evaluator_env, ret};
use crate::error::EvalError;
use crate::eval::{ContKind, Machine, State};
use crate::value::{list_to_vec, Value};

pub(super) fn dispatch_control(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- control
        "procedure?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(
                args[0],
                Value::Primitive(_) | Value::Closure(_) | Value::Continuation(_)
            )))
        }
        "apply" => {
            arity_range(name, &args, 2, usize::MAX)?;
            let proc = args[0].clone();
            let mut call_args: Vec<Value> = args[1..args.len() - 1].to_vec();
            match list_to_vec(args.last().unwrap()) {
                Some((items, tail)) => {
                    if !tail.is_nil() {
                        return Err("apply: last argument not a list".into());
                    }
                    call_args.extend(items);
                }
                None => return Err("apply: circular list".into()),
            }
            Ok(State::Apply(proc, call_args))
        }
        "map" | "for-each" => {
            arity_range(name, &args, 2, usize::MAX)?;
            let f = args[0].clone();
            let lists: Vec<Value> = args[1..].to_vec();
            crate::eval::kick_map(m, f, lists, name == "map")
        }
        "force" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Promise(p) => {
                    if p.borrow().forced {
                        ret(p.borrow().value.clone())
                    } else {
                        // R5RS 允许 forcing 中重入（参考实现的 count 示例），
                        // 但深度超限即无进展自引用，报错终止。重入深度数当前
                        // 续延链上本 promise 的 Force 帧，而不是存在 Promise 里
                        // 的持久计数：求值报错或 call/cc 逃逸时帧随机器一起被
                        // 丢弃，计数不会泄漏成误报。
                        let mut depth = 0u32;
                        let mut cur = &m.cont;
                        while let Some(frame) = cur {
                            if let ContKind::Force { promise } = &frame.kind {
                                if Rc::ptr_eq(promise, p) {
                                    depth += 1;
                                    if depth >= crate::value::MAX_FORCE_DEPTH {
                                        return Err(
                                            "force: re-entrant promise (forcing in progress)"
                                                .into(),
                                        );
                                    }
                                }
                            }
                            cur = &frame.parent;
                        }
                        let (expr, env) = {
                            let b = p.borrow();
                            (b.expr.clone(), b.env.clone())
                        };
                        m.push(ContKind::Force { promise: p.clone() });
                        Ok(State::Eval(expr, env))
                    }
                }
                other => ret(other.clone()),
            }
        }
        "call-with-current-continuation" | "call/cc" => {
            arity(name, &args, 1)?;
            let k = Value::Continuation(Rc::new(crate::eval::ContObj {
                cont: m.cont.clone(),
                winds: m.winds.clone(),
            }));
            Ok(State::Apply(args[0].clone(), vec![k]))
        }
        "values" => {
            if args.len() == 1 {
                ret(args.into_iter().next().unwrap())
            } else {
                ret(Value::Values(Rc::new(args)))
            }
        }
        "call-with-values" => {
            arity(name, &args, 2)?;
            let consumer = args[1].clone();
            m.push(ContKind::CallWithValues { consumer });
            Ok(State::Apply(args[0].clone(), vec![]))
        }
        "dynamic-wind" => {
            arity(name, &args, 3)?;
            let before = crate::eval::WindHook::Thunk(args[0].clone());
            m.push(ContKind::DynWindBefore {
                before: before.clone(),
                thunk: args[1].clone(),
                after: crate::eval::WindHook::Thunk(args[2].clone()),
            });
            Ok(crate::eval::apply_hook(&before))
        }
        "eval" => {
            arity(name, &args, 2)?;
            let env = match &args[1] {
                Value::Env(e) => e.clone(),
                _ => return Err("eval: not an environment specifier".into()),
            };
            // 在当前续延下求值（尾位置，不压帧）：被 eval 的表达式里 call/cc
            // 捕获的续延包含调用点的续延栈与 dynamic-wind 节点，不再被
            // 嵌套 run 截断。
            // R6RS `eval` accepts a syntax object; evaluate its datum keeping
            // hygienic renames.
            let expr = match &args[0] {
                Value::Syntax(_) => crate::syntax_case::strip_syntax(&args[0]),
                other => other.clone(),
            };
            Ok(State::Eval(expr, env))
        }
        "scheme-report-environment" | "null-environment" => {
            // R5RS 要求带版本号参数；返回完整交互环境是文档已承认的偏差
            arity(name, &args, 1)?;
            ret(Value::Env(evaluator_env(m)?))
        }
        "environment" => {
            // (rnrs eval) `environment`: the arguments are import specifiers.
            // Like the library system in general, all standard libraries
            // re-export the whole standard environment, so the returned
            // environment is the global one.
            if args
                .iter()
                .any(|a| !matches!(a, Value::Pair(_) | Value::Nil))
            {
                return Err(assert_err(
                    "environment: expected a list of import specifiers".to_string(),
                ));
            }
            ret(Value::Env(evaluator_env(m)?))
        }
        "interaction-environment" => {
            arity(name, &args, 0)?;
            ret(Value::Env(evaluator_env(m)?))
        }

        _ => dispatch_io(m, name, args),
    }
}

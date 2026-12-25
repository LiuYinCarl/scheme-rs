//! Continuation-frame resume logic (the `Return` transition table).

use std::cell::RefCell;
use std::rc::Rc;

use super::desugar::vl;
use super::quasi::{kick_quasi, qq_append};
use super::{
    advance_map, apply_hook, seq, transformer_from_value, try_syntax_clauses, wind_push, DynWind,
};
use crate::env::lookup_var;
use crate::error::{ErrorKind, EvalError};
use crate::eval::{ContKind, Machine, State};
use crate::printer::write_to_string;
use crate::value::{cons, list_from_vec, list_to_vec, proper_list, Value};

/// resume 接收 owned ContKind（见 run 的 Return 分支）：所有字段按需
/// move，重建帧时不再克隆 collected/pending/rest 等 Vec。
pub(super) fn resume(m: &mut Machine, kind: ContKind, v: Value) -> Result<State, EvalError> {
    match kind {
        ContKind::If { conseq, alt, env } => {
            if v.is_truthy() {
                Ok(State::Eval(conseq, env))
            } else {
                match alt {
                    Some(a) => Ok(State::Eval(a, env)),
                    None => Ok(State::Return(Value::Unspecified)),
                }
            }
        }
        ContKind::Begin { rest, env } => Ok(seq(m, rest, env)),
        ContKind::Define { name, env } => {
            env.define(name, v);
            Ok(State::Return(Value::Unspecified))
        }
        ContKind::Set { name, env } => match lookup_var(&env, name) {
            Some(loc) => {
                *loc.borrow_mut() = v;
                Ok(State::Return(Value::Unspecified))
            }
            None => Err(crate::error::tag(
                ErrorKind::Syntax,
                format!("set!: {}", crate::value::unbound_msg(name)),
            )),
        },
        ContKind::TraceReturn { depth } => {
            // 被跟踪过程返回：打印结果后原样透传给下一帧
            let line = format!("{}{}\n", "| ".repeat(depth), write_to_string(&v));
            let _ = crate::port::current_output().write_str(&line);
            Ok(State::Return(v))
        }
        ContKind::OpDone { operands, env } => {
            let proc = v;
            if operands.is_empty() {
                Ok(State::Apply(proc, vec![]))
            } else {
                let mut ops = operands;
                let first = ops.remove(0);
                m.push(ContKind::ArgDone {
                    proc,
                    collected: Vec::new(),
                    pending: ops,
                    env: env.clone(),
                });
                Ok(State::Eval(first, env))
            }
        }
        ContKind::ArgDone {
            proc,
            mut collected,
            pending,
            env,
        } => {
            collected.push(v);
            if pending.is_empty() {
                Ok(State::Apply(proc, collected))
            } else {
                let mut pend = pending;
                let next = pend.remove(0);
                m.push(ContKind::ArgDone {
                    proc,
                    collected,
                    pending: pend,
                    env: env.clone(),
                });
                Ok(State::Eval(next, env))
            }
        }
        ContKind::And { rest, env } => {
            if !v.is_truthy() {
                Ok(State::Return(Value::Bool(false)))
            } else {
                let mut r = rest;
                let next = r.remove(0);
                if r.is_empty() {
                    Ok(State::Eval(next, env))
                } else {
                    m.push(ContKind::And {
                        rest: r,
                        env: env.clone(),
                    });
                    Ok(State::Eval(next, env))
                }
            }
        }
        ContKind::Or { rest, env } => {
            if v.is_truthy() {
                Ok(State::Return(v))
            } else {
                let mut r = rest;
                let next = r.remove(0);
                if r.is_empty() {
                    Ok(State::Eval(next, env))
                } else {
                    m.push(ContKind::Or {
                        rest: r,
                        env: env.clone(),
                    });
                    Ok(State::Eval(next, env))
                }
            }
        }
        ContKind::BodyInit {
            mut temps,
            pending,
            locs,
            body,
            env,
            sequential,
        } => {
            if sequential {
                // letrec*: the just-finished init is assigned before the next
                // one is evaluated. `locs.len() - pending.len() - 1` is the
                // index of the init that produced `v`: `pending` holds the
                // inits that have not been evaluated yet.
                let idx = locs.len() - pending.len() - 1;
                *locs[idx].borrow_mut() = v;
                if pending.is_empty() {
                    return Ok(seq(m, body, env));
                }
                let mut pend = pending;
                let next = pend.remove(0);
                m.push(ContKind::BodyInit {
                    temps: Vec::new(),
                    pending: pend,
                    locs,
                    body,
                    env: env.clone(),
                    sequential: true,
                });
                return Ok(State::Eval(next, env));
            }
            temps.push(v);
            if pending.is_empty() {
                for (loc, val) in locs.iter().zip(temps) {
                    *loc.borrow_mut() = val;
                }
                Ok(seq(m, body, env))
            } else {
                let mut pend = pending;
                let next = pend.remove(0);
                m.push(ContKind::BodyInit {
                    temps,
                    pending: pend,
                    locs,
                    body,
                    env: env.clone(),
                    sequential: false,
                });
                Ok(State::Eval(next, env))
            }
        }
        ContKind::DynWindBefore {
            before,
            thunk,
            after,
        } => {
            let wind = Rc::new(DynWind { before, after });
            m.winds = wind_push(wind.clone(), &m.winds);
            m.push(ContKind::DynWindBody { wind });
            Ok(State::Apply(thunk, vec![]))
        }
        ContKind::DynWindBody { wind } => {
            // leave the dynamic extent
            if let Some(n) = &m.winds {
                // 弹出的必须正是本帧对应的 wind；不匹配说明 wind 链与续延栈
                // 已脱节（dynamic-wind 动态环境恢复的 invariant 被破坏）。
                debug_assert!(
                    Rc::ptr_eq(&n.wind, &wind),
                    "DynWindBody: winds stack out of sync"
                );
                m.winds = n.parent.clone();
            }
            m.push(ContKind::DynWindAfter { value: v });
            Ok(apply_hook(&wind.after))
        }
        ContKind::DynWindAfter { value } => Ok(State::Return(value)),
        ContKind::WindSteps {
            steps,
            value,
            target,
        } => {
            if steps.is_empty() {
                m.cont = target.cont.clone();
                m.winds = target.winds.clone();
                Ok(State::Return(value))
            } else {
                let mut steps = steps;
                let (hook, w) = steps.remove(0);
                m.winds = w;
                m.push(ContKind::WindSteps {
                    steps,
                    value,
                    target,
                });
                Ok(apply_hook(&hook))
            }
        }
        ContKind::Force { promise } => {
            // R5RS make-promise 参考实现语义：proc 的返回值就是缓存值
            // （哪怕它本身是另一个 promise——不做链式塌缩），且外层 promise
            // 一定在这里被标记 forced，保证"一个 promise 只求值一次"。
            let mut pb = promise.borrow_mut();
            pb.forced = true;
            pb.value = v.clone();
            Ok(State::Return(v))
        }
        ContKind::Map {
            f,
            lists,
            mut collected,
        } => {
            collected.push(v);
            advance_map(m, &f, &lists, collected, true)
        }
        ContKind::ForEach { f, lists } => advance_map(m, &f, &lists, vec![], false),
        ContKind::CallWithValues { consumer } => match v {
            Value::Values(xs) => Ok(State::Apply(consumer, xs.as_ref().clone())),
            _ => Ok(State::Apply(consumer, vec![v])),
        },
        ContKind::Load { rest, env } => {
            if rest.is_empty() {
                Ok(State::Return(v))
            } else {
                let mut r = rest;
                let next = r.remove(0);
                m.push(ContKind::Load {
                    rest: r,
                    env: env.clone(),
                });
                Ok(State::Eval(next, env))
            }
        }
        ContKind::ClosePortAfter { port } => {
            if port.is_custom() {
                if let Some(c) = port.custom_close_proc() {
                    // Close through the evaluator, then deliver the value.
                    m.push(ContKind::CustomPort {
                        port,
                        op: crate::builtins::CustomOp::CloseWithValue(v.clone()),
                        temp: None,
                    });
                    return Ok(State::Apply(c, vec![]));
                }
            }
            port.close();
            Ok(State::Return(v))
        }
        ContKind::CustomPort { port, op, temp } => {
            crate::builtins::custom_resume(m, port, op, &temp, &v)
        }
        ContKind::GetOutputString { port } => {
            let s = port.get_output_string()?;
            Ok(State::Return(Value::Str(Rc::new(RefCell::new(s)))))
        }
        ContKind::GetOutputBytevector { port } => {
            let b = port.get_output_bytevector()?;
            Ok(State::Return(Value::Bytevector(Rc::new(RefCell::new(b)))))
        }
        ContKind::QuasiCar {
            d,
            depth,
            env,
            splice,
            strip_renames,
        } => {
            m.push(ContKind::QuasiCdr { head: v, splice });
            kick_quasi(m, &d, depth, &env, strip_renames)
        }
        ContKind::QuasiCdr { head, splice } => {
            if splice {
                qq_append(&head, v).map(State::Return)
            } else {
                Ok(State::Return(cons(head, v)))
            }
        }
        ContKind::QuasiWrap { tag, tail } => {
            if tail {
                Ok(State::Return(cons(tag, v)))
            } else {
                Ok(State::Return(vl(vec![tag, v])))
            }
        }
        ContKind::QuasiValues {
            splicing,
            mut pending,
            mut collected,
            env,
        } => {
            collected.push(v);
            pending.remove(0);
            if let Some(next) = pending.first().cloned() {
                m.push(ContKind::QuasiValues {
                    splicing,
                    pending,
                    collected,
                    env: env.clone(),
                });
                return Ok(State::Eval(next, env));
            }
            if splicing {
                let mut out = Vec::new();
                for item in &collected {
                    let (items, tail) = list_to_vec(item)
                        .ok_or_else(|| "unquote-splicing: circular list".to_string())?;
                    if !tail.is_nil() {
                        return Err("unquote-splicing: not a list".into());
                    }
                    out.extend(items);
                }
                Ok(State::Return(list_from_vec(out)))
            } else {
                Ok(State::Return(list_from_vec(collected)))
            }
        }
        ContKind::QuasiVec => {
            let items = proper_list(&v).ok_or_else(|| "bad vector quasiquote".to_string())?;
            Ok(State::Return(Value::Vector(Rc::new(
                crate::value::VectorObj::new(items),
            ))))
        }
        ContKind::QuasiSyntax { env } => Ok(State::Return(Value::Syntax(Rc::new(
            crate::value::SyntaxObj {
                datum: v,
                env,
                multi: None,
            },
        )))),
        ContKind::MacroExpand { env } => {
            // A procedure transformer returned its expansion (a syntax
            // object); evaluate its datum *keeping* hygienic renames.
            let datum = crate::syntax_case::strip_syntax(&v);
            Ok(State::Eval(datum, env))
        }
        ContKind::SyntaxCase {
            literals,
            clauses,
            env,
        } => {
            let (input, use_env) = match &v {
                Value::Syntax(s) => (s.datum.clone(), s.env.clone()),
                other => (other.clone(), env.clone()),
            };
            try_syntax_clauses(m, &v, &input, &use_env, &literals, &clauses, &env)
        }
        ContKind::DefineSyntaxProc { name, env } => {
            let t = transformer_from_value(v, &env);
            env.define_macro(name, t);
            Ok(State::Return(Value::Unspecified))
        }
        ContKind::SyntaxFender {
            input,
            use_env,
            literals,
            clauses,
            out,
            env,
        } => {
            if v.is_truthy() {
                Ok(State::Eval(out, env))
            } else {
                let display = input.clone();
                try_syntax_clauses(m, &display, &input, &use_env, &literals, &clauses, &env)
            }
        }
    }
}

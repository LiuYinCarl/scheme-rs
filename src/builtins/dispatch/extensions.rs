//! Primitive dispatch group: extensions.

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::builtins::{
    arity, arity_range, boolv, bytevector, cxr_dispatch, evaluator_env, list_from_vec, load_module,
    make_string, next_rand, ret, runtime_start, want_port_out, want_str, LOADED_MODULES, RNG_STATE,
};
use crate::env::lookup_var;
use crate::error::EvalError;
use crate::eval::{ContKind, Machine, State};
use crate::port;
use crate::printer::write_to_string;
use crate::reader;
use crate::value::{sym_str, Value};

pub(super) fn dispatch_extensions(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- extensions（非 R5RS，见 docs/extensions.md）
        "runtime" => {
            arity(name, &args, 0)?;
            ret(Value::Int(num_bigint::BigInt::from(
                runtime_start().elapsed().as_millis() as u64,
            )))
        }
        "current-milliseconds" => {
            arity(name, &args, 0)?;
            let ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_millis() as u64;
            ret(Value::Int(num_bigint::BigInt::from(ms)))
        }
        "random" => match args.len() {
            // (random)   → [0, 1) 浮点
            0 => ret(Value::Real((next_rand() >> 11) as f64 / 9007199254740992.0)),
            // (random n) → [0, n) 精确整数，n 为正整数
            1 => match &args[0] {
                Value::Int(n) if *n > num_bigint::BigInt::from(0) => {
                    ret(Value::Int(num_bigint::BigInt::from(next_rand()) % n))
                }
                other => Err(format!(
                    "random: not a positive exact integer: {}",
                    write_to_string(other)
                )
                .into()),
            },
            _ => Err(format!("random: expected 0 or 1 args, got {}", args.len()).into()),
        },
        "random-seed" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Int(n) => {
                    let x = num_traits::ToPrimitive::to_i128(n)
                        .ok_or_else(|| format!("random-seed: seed out of range: {}", n))?;
                    let s = x as u64;
                    RNG_STATE.with(|r| r.set(if s == 0 { 1 } else { s }));
                    ret(Value::Unspecified)
                }
                other => {
                    Err(format!("random-seed: not an integer: {}", write_to_string(other)).into())
                }
            }
        }
        "cd" => {
            arity(name, &args, 1)?;
            let path = want_str(name, &args[0])?.borrow().clone();
            std::env::set_current_dir(&path).map_err(|e| format!("cd: {}: {}", path, e))?;
            ret(Value::Unspecified)
        }
        "current-directory" => {
            arity(name, &args, 0)?;
            let p = std::env::current_dir().map_err(|e| format!("current-directory: {}", e))?;
            ret(make_string(p.to_string_lossy().into_owned()))
        }
        "file-exists?" => {
            arity(name, &args, 1)?;
            let path = want_str(name, &args[0])?;
            let exists = std::path::Path::new(&*path.borrow()).exists();
            ret(boolv(exists))
        }
        "delete-file" => {
            arity(name, &args, 1)?;
            let path = want_str(name, &args[0])?.borrow().clone();
            std::fs::remove_file(&path).map_err(|e| format!("delete-file: {}: {}", path, e))?;
            ret(Value::Unspecified)
        }
        "command-line" => {
            arity(name, &args, 0)?;
            let items: Vec<Value> = std::env::args().map(make_string).collect();
            ret(list_from_vec(items))
        }
        "exit" => {
            arity_range(name, &args, 0, 1)?;
            let code = match args.first() {
                None => 0,
                Some(Value::Bool(false)) => 1,
                Some(Value::Int(i)) => i.to_string().parse::<i32>().unwrap_or(0),
                Some(_) => 0,
            };
            if crate::debug::has_session() || crate::attach::has_attach() {
                return Err(crate::debug::exit_error(code));
            }
            std::process::exit(code);
        }
        "pretty-print" => {
            arity_range(name, &args, 1, 2)?;
            let p = if args.len() >= 2 {
                want_port_out(name, &args[1])?
            } else {
                port::current_output()
            };
            p.write_str(&crate::printer::pretty_to_string(&args[0]))?;
            ret(Value::Unspecified)
        }
        // (require '名字)：从磁盘加载扩展模块到全局环境（见 docs/extensions.md）
        "require" => {
            arity(name, &args, 1)?;
            let module = match &args[0] {
                Value::Symbol(s) => sym_str(*s),
                _ => {
                    return Err(format!(
                        "require: not a symbol: {} (用法: (require 'list))",
                        write_to_string(&args[0])
                    )
                    .into())
                }
            };
            // 模块名会拼成文件路径，拒绝路径穿越
            if module.contains('/') || module.contains('\\') || module.contains("..") {
                return Err(format!("require: invalid module name: {}", module).into());
            }
            let env = evaluator_env(m)?;
            // 记忆化：本环境已加载过的模块直接跳过，不重复求值文件
            if LOADED_MODULES.with(|l| {
                l.borrow()
                    .iter()
                    .any(|(e, m)| *m == module && e.upgrade().is_some_and(|e| Rc::ptr_eq(&e, &env)))
            }) {
                return ret(Value::Unspecified);
            }
            let src = load_module(&module)?;
            let mut forms =
                reader::read_all_strict_with(&src, reader::ReadOptions::for_dialect(env.dialect()))
                    .map_err(|e| match e {
                        reader::ReadError::Eof => format!("require: {}: unexpected eof", module),
                        reader::ReadError::Msg(m) => format!("require: {}: {}", module, m),
                    })?;
            // 读入并解析成功即标记已加载（求值是 trampoline 异步完成的，
            // dispatch 里拿不到求值结果；同时让自引用 require 立即终止）。
            // 顺带清理已失效环境的条目。
            LOADED_MODULES.with(|l| {
                let mut l = l.borrow_mut();
                l.retain(|(e, _)| e.strong_count() > 0);
                l.push((Rc::downgrade(&env), module.clone()));
            });
            if forms.is_empty() {
                return ret(Value::Unspecified);
            }
            let first = forms.remove(0);
            m.push(ContKind::Load {
                rest: forms,
                env: env.clone(),
            });
            Ok(State::Eval(first, env))
        }
        // trace/untrace 接受符号（在全局环境解析，并用作展示名）或过程对象
        "trace" | "untrace" => {
            if args.is_empty() {
                if name == "untrace" {
                    crate::eval::trace_clear();
                    return ret(Value::Unspecified);
                }
                return Err("trace: expected at least 1 args, got 0".into());
            }
            for a in &args {
                let (proc, label) = match a {
                    Value::Symbol(s) => {
                        let v = lookup_var(&evaluator_env(m)?, *s)
                            .map(|loc| loc.borrow().clone())
                            .ok_or_else(|| crate::value::unbound_msg(*s))?;
                        (v, sym_str(*s))
                    }
                    other => (other.clone(), write_to_string(other)),
                };
                if name == "trace" {
                    crate::eval::trace_add(&proc, label)?;
                } else {
                    crate::eval::trace_remove(&proc);
                }
            }
            ret(Value::Unspecified)
        }

        other if crate::rnrs_arith::is_primitive(other) => {
            ret(crate::rnrs_arith::dispatch(other, &args)?)
        }
        other if crate::records::is_primitive(other) => {
            ret(crate::records::dispatch(other, &args)?)
        }
        other if crate::hashtable::is_primitive(other) => {
            ret(crate::hashtable::dispatch(other, &args)?)
        }
        other if crate::conditions::is_primitive(other) => {
            ret(crate::conditions::dispatch(other, &args)?)
        }
        other if crate::syntax_case::is_primitive(other) => {
            let env = evaluator_env(m)?;
            ret(crate::syntax_case::dispatch_with_env(other, &args, &env)?)
        }
        other if bytevector::is_primitive(other) => ret(bytevector::dispatch(other, &args)?),
        other => cxr_dispatch(other, &args),
    }
}

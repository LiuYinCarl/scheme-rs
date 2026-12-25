//! Primitive dispatch group: io.

use std::cell::RefCell;
use std::rc::Rc;

use super::dispatch_r6rs_io;
use crate::builtins::{
    arity, arity_range, boolv, custom_write_step, evaluator_env, make_string, ret, want_char,
    want_port_in, want_port_out, want_str, PortSource,
};
use crate::error::{ErrorKind, EvalError};
use crate::eval::{ContKind, Machine, State};
use crate::port::{self, Port};
use crate::printer::{display_to_string, write_to_string};
use crate::reader;
use crate::value::Value;

pub(super) fn dispatch_io(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- io
        "input-port?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(&args[0], Value::Port(p) if p.input)))
        }
        "output-port?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(&args[0], Value::Port(p) if p.output)))
        }
        "current-input-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(port::current_input()))
        }
        "current-output-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(port::current_output()))
        }
        "open-input-file" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            ret(Value::Port(Port::open_input_file(&path)?))
        }
        "open-output-file" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            ret(Value::Port(Port::open_output_file(&path)?))
        }
        "close-input-port" => {
            arity(name, &args, 1)?;
            want_port_in(name, &args[0])?.close();
            ret(Value::Unspecified)
        }
        "close-output-port" => {
            arity(name, &args, 1)?;
            want_port_out(name, &args[0])?.close();
            ret(Value::Unspecified)
        }
        "read" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("read: port is closed".into());
            }
            let mut src = PortSource(p);
            let opts = reader::ReadOptions::for_dialect(evaluator_env(m)?.dialect());
            match reader::read_datum_with(&mut src, opts) {
                Ok(v) => ret(v),
                Err(reader::ReadError::Eof) => ret(Value::Eof),
                Err(reader::ReadError::Msg(m)) => Err(crate::error::tag(
                    ErrorKind::Lexical,
                    format!("read: {}", m),
                )),
            }
        }
        // R6RS (rnrs io ports): like `read`, but raises a &lexical condition.
        "get-datum" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("get-datum: port is closed".into());
            }
            let mut src = PortSource(p);
            let opts = reader::ReadOptions::for_dialect(evaluator_env(m)?.dialect());
            match reader::read_datum_with(&mut src, opts) {
                Ok(v) => ret(v),
                Err(reader::ReadError::Eof) => ret(Value::Eof),
                Err(reader::ReadError::Msg(m)) => Err(crate::error::tag(
                    ErrorKind::Lexical,
                    format!("get-datum: {}", m),
                )),
            }
        }
        "read-char" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("read-char: port is closed".into());
            }
            match p.read_char() {
                Some(c) => ret(Value::Char(c)),
                None => ret(Value::Eof),
            }
        }
        "peek-char" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_closed() {
                return Err("peek-char: port is closed".into());
            }
            match p.peek_char() {
                Some(c) => ret(Value::Char(c)),
                None => ret(Value::Eof),
            }
        }
        "eof-object" => {
            arity(name, &args, 0)?;
            ret(Value::Eof)
        }
        "eof-object?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(args[0], Value::Eof)))
        }
        "port?" => {
            arity(name, &args, 1)?;
            ret(boolv(matches!(&args[0], Value::Port(_))))
        }
        "char-ready?" => {
            arity_range(name, &args, 0, 1)?;
            let _p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            ret(Value::Bool(true))
        }
        "write" | "display" => {
            arity_range(name, &args, 1, 2)?;
            let p = if args.len() >= 2 {
                want_port_out(name, &args[1])?
            } else {
                port::current_output()
            };
            let s = if name == "write" {
                write_to_string(&args[0])
            } else {
                display_to_string(&args[0])
            };
            if p.is_custom() {
                let n = s.chars().count();
                return custom_write_step(m, p, make_string(s), 0, n);
            }
            p.write_str(&s)?;
            ret(Value::Unspecified)
        }
        "newline" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_output()
            } else {
                want_port_out(name, &args[0])?
            };
            if p.is_custom() {
                return custom_write_step(m, p, make_string("\n".to_string()), 0, 1);
            }
            p.write_str("\n")?;
            ret(Value::Unspecified)
        }
        "write-char" => {
            arity_range(name, &args, 1, 2)?;
            let c = want_char(name, &args[0])?;
            let p = if args.len() >= 2 {
                want_port_out(name, &args[1])?
            } else {
                port::current_output()
            };
            if p.is_custom() {
                return custom_write_step(m, p, make_string(c.to_string()), 0, 1);
            }
            p.write_str(&c.to_string())?;
            ret(Value::Unspecified)
        }
        "load" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let content =
                std::fs::read_to_string(&path).map_err(|e| format!("load: {}: {}", path, e))?;
            let env = evaluator_env(m)?;
            let (dialect, forms) =
                reader::read_program(&content, env.dialect()).map_err(|e| match e {
                    reader::ReadError::Eof => "load: unexpected end of input".to_string(),
                    reader::ReadError::Msg(m) => format!("load: {}", m),
                })?;
            if dialect != env.dialect() {
                env.set_dialect(dialect);
            }
            if forms.is_empty() {
                return ret(Value::Unspecified);
            }
            let mut f = forms;
            let first = f.remove(0);
            m.push(ContKind::Load {
                rest: f,
                env: env.clone(),
            });
            Ok(State::Eval(first, env))
        }
        "call-with-input-file" | "call-with-output-file" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let p = if name == "call-with-input-file" {
                Port::open_input_file(&path)?
            } else {
                Port::open_output_file(&path)?
            };
            m.push(ContKind::ClosePortAfter { port: p.clone() });
            Ok(State::Apply(args[1].clone(), vec![Value::Port(p)]))
        }
        "with-input-from-file" | "with-output-to-file" => {
            arity(name, &args, 2)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let is_input = name == "with-input-from-file";
            let new_port = if is_input {
                Port::open_input_file(&path)?
            } else {
                Port::open_output_file(&path)?
            };
            // 端口切换挂在 dynamic-wind 机制上：before 保存并切换端口，
            // after 恢复并关闭（close 内含 flush）。正常返回、call/cc
            // 逃逸、重入三种情况都会以正确时机执行 before/after——不像
            // 普通续延帧那样在逃逸时被丢弃而泄漏端口状态。
            let switch = Rc::new(crate::eval::PortSwitch {
                is_input,
                new_port,
                saved: RefCell::new(None),
            });
            let before = crate::eval::WindHook::PortEnter(switch.clone());
            m.push(ContKind::DynWindBefore {
                before: before.clone(),
                thunk: args[1].clone(),
                after: crate::eval::WindHook::PortLeave(switch),
            });
            Ok(crate::eval::apply_hook(&before))
        }
        "open-input-string" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            ret(Value::Port(Port::open_input_string(&t)))
        }
        "open-string-input-port" => {
            arity(name, &args, 1)?;
            let s = want_str(name, &args[0])?;
            let t = s.borrow().clone();
            ret(Value::Port(Port::open_input_string(&t)))
        }
        _ => dispatch_r6rs_io(m, name, args),
    }
}

//! Primitive dispatch group: r6rs_io.

use std::cell::RefCell;
use std::rc::Rc;

use num_bigint::BigInt;

use super::dispatch_misc;
use crate::builtins::{
    arity, arity_range, assert_err, boolv, custom_read_step, custom_write_step, display_to_string,
    evaluator_env, file_options_flags, intern, io_file_error_from_str, io_kind_error,
    io_kind_error_str, is_procedure_value, is_transcoder, list_from_vec, make_string, ret,
    transcoder_codec, want_bytevector, want_char, want_octet, want_port_in, want_port_out,
    want_str, want_usize, CustomOp,
};
use crate::error::{ErrorKind, EvalError};
use crate::eval::{ContKind, Machine, State};
use crate::port::{self, Port};
use crate::printer::write_to_string;
use crate::value::{proper_list, sym_str, Closure, Value};

pub(super) fn dispatch_r6rs_io(
    m: &mut Machine,
    name: &str,
    args: Vec<Value>,
) -> Result<State, EvalError> {
    match name {
        // ---- R6RS (rnrs io ports)
        "get-char" | "lookahead-char" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_binary() {
                return Err(assert_err(format!("{}: not a textual port", name)));
            }
            if p.is_custom() {
                return custom_read_step(
                    m,
                    p,
                    CustomOp::Char {
                        consume: name == "get-char",
                    },
                );
            }
            let r = if name == "get-char" {
                p.read_char_checked()
            } else {
                p.peek_char_checked()
            };
            match r {
                Ok(Some(c)) => ret(Value::Char(c)),
                Ok(None) => ret(Value::Eof),
                Err(m) => Err(io_kind_error(&p, &m, name, None)),
            }
        }
        "get-u8" | "lookahead-u8" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if !p.is_binary() {
                return Err(assert_err(format!("{}: not a binary port", name)));
            }
            if p.is_custom() {
                return custom_read_step(
                    m,
                    p,
                    CustomOp::U8 {
                        consume: name == "get-u8",
                    },
                );
            }
            let b = if name == "get-u8" {
                p.read_u8()
            } else {
                p.peek_u8()
            };
            ret(match b {
                Some(b) => Value::Int(num_bigint::BigInt::from(b)),
                None => Value::Eof,
            })
        }
        "put-char" => {
            // R6RS: (put-char port char)
            arity(name, &args, 2)?;
            let p = want_port_out(name, &args[0])?;
            if p.is_binary() {
                return Err(assert_err(format!("{}: not a textual port", name)));
            }
            let c = want_char(name, &args[1])?;
            if p.is_custom() {
                return custom_write_step(m, p, make_string(c.to_string()), 0, 1);
            }
            if let Err(m) = p.write_str(&c.to_string()) {
                return Err(io_kind_error(&p, &m, name, Some(Value::Char(c))));
            }
            ret(Value::Unspecified)
        }
        "put-u8" => {
            // R6RS: (put-u8 port byte)
            arity(name, &args, 2)?;
            let p = want_port_out(name, &args[0])?;
            if !p.is_binary() {
                return Err(assert_err(format!("{}: not a binary port", name)));
            }
            let b = want_octet(name, &args[1])?;
            if p.is_custom() {
                return custom_write_step(
                    m,
                    p,
                    Value::Bytevector(Rc::new(RefCell::new(vec![b]))),
                    0,
                    1,
                );
            }
            p.write_u8(b)?;
            ret(Value::Unspecified)
        }
        "put-string" => {
            // R6RS: (put-string port string [start [count]])
            arity_range(name, &args, 2, 4)?;
            let p = want_port_out(name, &args[0])?;
            if p.is_binary() {
                return Err(assert_err(format!("{}: not a textual port", name)));
            }
            let s = want_str(name, &args[1])?;
            let t = s.borrow().clone();
            let chars: Vec<char> = t.chars().collect();
            let start = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                0
            };
            let count = if args.len() >= 4 {
                want_usize(name, &args[3])?
            } else {
                chars.len().saturating_sub(start)
            };
            if start > chars.len() || count > chars.len() - start {
                return Err(assert_err("put-string: range out of bounds"));
            }
            if p.is_custom() {
                return custom_write_step(m, p, args[1].clone(), start, count);
            }
            let out: String = chars[start..start + count].iter().collect();
            if let Err(m) = p.write_str(&out) {
                return Err(io_kind_error(&p, &m, name, None));
            }
            ret(Value::Unspecified)
        }
        "put-bytevector" => {
            // R6RS: (put-bytevector port bytevector [start [count]])
            arity_range(name, &args, 2, 4)?;
            let p = want_port_out(name, &args[0])?;
            if !p.is_binary() {
                return Err(assert_err(format!("{}: not a binary port", name)));
            }
            let bv = want_bytevector(name, &args[1])?;
            let bytes = bv.borrow().clone();
            let start = if args.len() >= 3 {
                want_usize(name, &args[2])?
            } else {
                0
            };
            let count = if args.len() >= 4 {
                want_usize(name, &args[3])?
            } else {
                bytes.len().saturating_sub(start)
            };
            if start > bytes.len() || count > bytes.len() - start {
                return Err(assert_err("put-bytevector: range out of bounds"));
            }
            if p.is_custom() {
                return custom_write_step(m, p, args[1].clone(), start, count);
            }
            p.write_bytes(&bytes[start..start + count])?;
            ret(Value::Unspecified)
        }
        "get-string-n" => {
            arity(name, &args, 2)?;
            let p = want_port_in(name, &args[0])?;
            let n = want_usize(name, &args[1])?;
            if p.is_custom() {
                if p.is_binary() {
                    return Err(assert_err(format!("{}: not a textual port", name)));
                }
                return custom_read_step(
                    m,
                    p,
                    CustomOp::String {
                        want: n,
                        all: false,
                    },
                );
            }
            let mut out = String::new();
            for _ in 0..n {
                match p.read_char_checked() {
                    Ok(Some(c)) => out.push(c),
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if out.is_empty() && n > 0 {
                ret(Value::Eof)
            } else {
                ret(make_string(out))
            }
        }
        "get-bytevector-n" => {
            arity(name, &args, 2)?;
            let p = want_port_in(name, &args[0])?;
            let n = want_usize(name, &args[1])?;
            if p.is_custom() {
                if !p.is_binary() {
                    return Err(assert_err(format!("{}: not a binary port", name)));
                }
                return custom_read_step(
                    m,
                    p,
                    CustomOp::Bytes {
                        want: n,
                        all: false,
                    },
                );
            }
            let mut out = Vec::new();
            for _ in 0..n {
                match p.read_u8() {
                    Some(b) => out.push(b),
                    None => break,
                }
            }
            if out.is_empty() && n > 0 {
                ret(Value::Eof)
            } else {
                ret(Value::Bytevector(Rc::new(RefCell::new(out))))
            }
        }
        "get-line" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            let mut out = String::new();
            loop {
                match p.read_char_checked() {
                    Ok(Some('\n')) => break,
                    Ok(Some(c)) => out.push(c),
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if out.is_empty() && p.peek_char().is_none() {
                ret(Value::Eof)
            } else {
                ret(make_string(out))
            }
        }
        "get-string-all" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            if p.is_custom() {
                if p.is_binary() {
                    return Err(assert_err(format!("{}: not a textual port", name)));
                }
                return custom_read_step(m, p, CustomOp::String { want: 0, all: true });
            }
            let mut out = String::new();
            loop {
                match p.read_char_checked() {
                    Ok(Some(c)) => out.push(c),
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if out.is_empty() {
                ret(Value::Eof)
            } else {
                ret(make_string(out))
            }
        }
        "get-string-n!" => {
            arity(name, &args, 4)?;
            let p = want_port_in(name, &args[0])?;
            let s = want_str(name, &args[1])?;
            let start = want_usize(name, &args[2])?;
            let count = want_usize(name, &args[3])?;
            if p.is_custom() {
                if p.is_binary() {
                    return Err(assert_err(format!("{}: not a textual port", name)));
                }
                if start > s.borrow().chars().count() {
                    return Err(assert_err("get-string-n!: start out of range"));
                }
                return custom_read_step(
                    m,
                    p,
                    CustomOp::StringN {
                        target: args[1].clone(),
                        start,
                        remaining: count,
                        copied: 0,
                    },
                );
            }
            let mut chars: Vec<char> = s.borrow().chars().collect();
            if start > chars.len() {
                return Err(assert_err("get-string-n!: start out of range"));
            }
            let mut n = 0;
            while n < count && start + n < chars.len() {
                match p.read_char_checked() {
                    Ok(Some(c)) => {
                        chars[start + n] = c;
                        n += 1;
                    }
                    Ok(None) => break,
                    Err(m) => return Err(io_kind_error(&p, &m, name, None)),
                }
            }
            if n == 0 {
                ret(Value::Eof)
            } else {
                *s.borrow_mut() = chars.into_iter().collect();
                ret(Value::Int(BigInt::from(n)))
            }
        }
        "get-bytevector-all" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            if p.is_custom() {
                if !p.is_binary() {
                    return Err(assert_err(format!("{}: not a binary port", name)));
                }
                return custom_read_step(m, p, CustomOp::Bytes { want: 0, all: true });
            }
            let mut out = Vec::new();
            while let Some(b) = p.read_u8() {
                out.push(b);
            }
            if out.is_empty() {
                ret(Value::Eof)
            } else {
                ret(Value::Bytevector(Rc::new(RefCell::new(out))))
            }
        }
        "get-bytevector-some" => {
            arity(name, &args, 1)?;
            let p = want_port_in(name, &args[0])?;
            if p.is_custom() {
                if !p.is_binary() {
                    return Err(assert_err(format!("{}: not a binary port", name)));
                }
                return custom_read_step(m, p, CustomOp::U8 { consume: true });
            }
            match p.read_u8() {
                Some(b) => ret(Value::Bytevector(Rc::new(RefCell::new(vec![b])))),
                None => ret(Value::Eof),
            }
        }
        "put-datum" => {
            arity(name, &args, 2)?;
            let p = want_port_out(name, &args[0])?;
            let s = write_to_string(&args[1]);
            if p.is_custom() {
                let n = s.chars().count();
                return custom_write_step(m, p, make_string(s), 0, n);
            }
            p.write_str(&s)?;
            ret(Value::Unspecified)
        }
        "standard-input-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::stdin()))
        }
        "standard-output-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::stdout()))
        }
        "standard-error-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::stderr()))
        }
        "current-error-port" => {
            arity(name, &args, 0)?;
            ret(Value::Port(port::current_error()))
        }
        "native-eol-style" => {
            arity(name, &args, 0)?;
            ret(Value::Symbol(intern(match crate::port::NATIVE_EOL {
                crate::port::EolStyle::Lf => "lf",
                crate::port::EolStyle::Cr => "cr",
                crate::port::EolStyle::CrLf => "crlf",
                crate::port::EolStyle::Nel => "nel",
                crate::port::EolStyle::CrNel => "crnel",
                crate::port::EolStyle::Ls => "ls",
                crate::port::EolStyle::None => "none",
            })))
        }
        "buffer-mode?" => {
            arity(name, &args, 1)?;
            let ok = matches!(&args[0], Value::Symbol(s)
                if matches!(sym_str(*s).as_str(), "none" | "line" | "block"));
            ret(boolv(ok))
        }
        "output-port-buffer-mode" => {
            arity(name, &args, 1)?;
            let _ = want_port_out(name, &args[0])?;
            ret(Value::Symbol(intern("block")))
        }
        "call-with-string-output-port" => {
            arity(name, &args, 1)?;
            let p = Port::open_output_string();
            m.push(ContKind::GetOutputString { port: p.clone() });
            Ok(State::Apply(args[0].clone(), vec![Value::Port(p)]))
        }
        "call-with-bytevector-output-port" => {
            arity(name, &args, 1)?;
            let p = Port::open_bytevector_output();
            m.push(ContKind::GetOutputBytevector { port: p.clone() });
            Ok(State::Apply(args[0].clone(), vec![Value::Port(p)]))
        }
        "string->bytevector" | "bytevector->string" => {
            arity(name, &args, 2)?;
            let tc = match port::parse_transcoder(&args[1]) {
                Some(tc) => tc,
                None => return Err(assert_err(format!("{}: not a transcoder", name))),
            };
            if name == "string->bytevector" {
                let s = want_str(name, &args[0])?.borrow().clone();
                let bytes = port::encode_str(&s, &tc).map_err(|m| io_kind_error_str(&m, name))?;
                ret(Value::Bytevector(Rc::new(RefCell::new(bytes))))
            } else {
                let b = want_bytevector(name, &args[0])?;
                let bv = b.borrow().clone();
                let s =
                    port::transcode_to_string(&bv, &tc).map_err(|m| io_kind_error_str(&m, name))?;
                ret(make_string(s))
            }
        }
        "transcoder-codec" => {
            arity(name, &args, 1)?;
            ret(Value::Symbol(intern(&transcoder_codec(&args[0]))))
        }
        "transcoder-eol-style" => {
            arity(name, &args, 1)?;
            let eol = match &args[0] {
                Value::Pair(_) => proper_list(&args[0])
                    .and_then(|l| l.get(2).cloned())
                    .unwrap_or_else(|| Value::Symbol(intern("none"))),
                _ => Value::Symbol(intern("none")),
            };
            ret(eol)
        }
        "transcoder-error-handling-mode" => {
            arity(name, &args, 1)?;
            let m = match &args[0] {
                Value::Pair(_) => proper_list(&args[0])
                    .and_then(|l| l.get(3).cloned())
                    .unwrap_or_else(|| Value::Symbol(intern("replace"))),
                _ => Value::Symbol(intern("replace")),
            };
            ret(m)
        }
        "port-has-port-position?" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => {
                    return Err(assert_err(
                        "port-has-port-position?: not a port".to_string(),
                    ))
                }
            };
            ret(boolv(p.has_port_position() || p.custom_has_get_position()))
        }
        "port-has-set-port-position!?" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => {
                    return Err(assert_err(
                        "port-has-set-port-position!?: not a port".to_string(),
                    ))
                }
            };
            ret(boolv(
                p.has_set_port_position() || p.custom_has_set_position(),
            ))
        }
        "port-position" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("port-position: not a port".to_string())),
            };
            if p.is_custom() {
                let Some(g) = p.custom_get_position_proc() else {
                    return Err(assert_err("port-position: not supported for this port"));
                };
                m.push(ContKind::CustomPort {
                    port: p,
                    op: CustomOp::GetPos,
                    temp: None,
                });
                return Ok(State::Apply(g, vec![]));
            }
            ret(Value::Int(BigInt::from(p.port_position()?)))
        }
        "set-port-position!" => {
            arity(name, &args, 2)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("set-port-position!: not a port".to_string())),
            };
            let k = want_usize(name, &args[1])?;
            if p.is_custom() {
                let Some(sp) = p.custom_set_position_proc() else {
                    return Err(assert_err(
                        "set-port-position!: not supported for this port",
                    ));
                };
                m.push(ContKind::CustomPort {
                    port: p,
                    op: CustomOp::SetPos,
                    temp: None,
                });
                return Ok(State::Apply(sp, vec![args[1].clone()]));
            }
            p.set_port_position(k)?;
            ret(Value::Unspecified)
        }
        "port-eof?" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_input()
            } else {
                want_port_in(name, &args[0])?
            };
            if p.is_custom() {
                return custom_read_step(m, p, CustomOp::Eof);
            }
            ret(boolv(
                p.peek_char_checked().ok().flatten().is_none() && p.peek_u8().is_none(),
            ))
        }
        "flush-output-port" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_output()
            } else {
                want_port_out(name, &args[0])?
            };
            // Custom ports write through to `write!` immediately.
            if p.is_custom() {
                return ret(Value::Unspecified);
            }
            p.flush()?;
            ret(Value::Unspecified)
        }
        "close-port" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("close-port: not a port")),
            };
            if p.is_custom() {
                match p.custom_close_proc() {
                    Some(c) => {
                        m.push(ContKind::CustomPort {
                            port: p,
                            op: CustomOp::Close,
                            temp: None,
                        });
                        return Ok(State::Apply(c, vec![]));
                    }
                    None => {
                        p.close();
                        return ret(Value::Unspecified);
                    }
                }
            }
            p.close();
            ret(Value::Unspecified)
        }
        "call-with-port" => {
            arity(name, &args, 2)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("call-with-port: not a port")),
            };
            m.push(ContKind::ClosePortAfter { port: p.clone() });
            Ok(State::Apply(args[1].clone(), vec![Value::Port(p)]))
        }
        "open-bytevector-input-port" => {
            arity_range(name, &args, 1, 2)?;
            let bv = want_bytevector(name, &args[0])?;
            let bytes = bv.borrow().clone();
            let p = Port::open_bytevector_input(bytes);
            if args.len() == 2 {
                *p.transcoder.borrow_mut() = Some(args[1].clone());
            }
            ret(Value::Port(p))
        }
        "open-bytevector-output-port" => {
            arity_range(name, &args, 0, 1)?;
            let p = Port::open_bytevector_output();
            if let Some(t) = args.first() {
                *p.transcoder.borrow_mut() = Some(t.clone());
            }
            let extract = Value::Closure(Rc::new(Closure::new(
                Vec::new(),
                None,
                Rc::new(vec![list_from_vec(vec![
                    Value::sym("%%bytevector-port-extract"),
                    Value::Port(p.clone()),
                ])]),
                evaluator_env(m)?,
            )));
            ret(Value::Values(Rc::new(vec![Value::Port(p), extract])))
        }
        "%%bytevector-port-extract" => {
            arity(name, &args, 1)?;
            let p = want_port_out(name, &args[0])?;
            ret(Value::Bytevector(Rc::new(RefCell::new(
                p.get_output_bytevector()?,
            ))))
        }
        "get-output-bytevector" => {
            arity(name, &args, 1)?;
            let p = want_port_out(name, &args[0])?;
            ret(Value::Bytevector(Rc::new(RefCell::new(
                p.get_output_bytevector()?,
            ))))
        }
        "open-file-input-port" => {
            arity_range(name, &args, 1, 4)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            // file-options / buffer-mode have no effect on input ports.
            let p = Port::open_input_file(&path)
                .map_err(|e| io_file_error_from_str(name, &path, &e))?;
            if args.len() == 4 {
                *p.transcoder.borrow_mut() = Some(args[3].clone());
            }
            ret(Value::Port(p))
        }
        "open-file-output-port" | "open-file-input/output-port" => {
            arity_range(name, &args, 1, 4)?;
            let s = want_str(name, &args[0])?;
            let path = s.borrow().clone();
            let flags = if args.len() >= 2 {
                file_options_flags(name, &args[1])?
            } else {
                [false; 3]
            };
            let exists = std::path::Path::new(&path).exists();
            // Report §8.2.2: by default an existing file raises
            // &i/o-file-already-exists; no-create/no-fail inhibit it;
            // no-truncate keeps existing content.
            let truncate = if !exists {
                if flags[0] {
                    crate::conditions::set_io_data(vec![make_string(path.clone())]);
                    return Err(crate::error::tag(
                        ErrorKind::IoFileDoesNotExist,
                        format!("{}: no such file: {}", name, path),
                    ));
                }
                true
            } else {
                if !flags[0] && !flags[1] {
                    crate::conditions::set_io_data(vec![make_string(path.clone())]);
                    return Err(crate::error::tag(
                        ErrorKind::IoFileAlreadyExists,
                        format!("{}: file already exists: {}", name, path),
                    ));
                }
                !flags[2]
            };
            let p = if name == "open-file-output-port" {
                Port::open_output_file_opts(&path, truncate)
            } else {
                Port::open_file_input_output_opts(&path, truncate)
            }
            .map_err(|e| io_file_error_from_str(name, &path, &e))?;
            if args.len() == 4 {
                *p.transcoder.borrow_mut() = Some(args[3].clone());
            }
            ret(Value::Port(p))
        }
        "make-custom-binary-input-port" | "make-custom-textual-input-port" => {
            arity_range(name, &args, 2, 5)?;
            let _ = want_str(name, &args[0])?;
            if !is_procedure_value(&args[1]) {
                return Err(assert_err(format!("{}: read! must be a procedure", name)));
            }
            let opt = |i: usize| -> Result<Option<Value>, EvalError> {
                match args.get(i) {
                    None | Some(Value::Bool(false)) => Ok(None),
                    Some(p) if is_procedure_value(p) => Ok(Some(p.clone())),
                    Some(other) => Err(assert_err(format!(
                        "{}: expected a procedure or #f, got {}",
                        name,
                        write_to_string(other)
                    ))),
                }
            };
            let get_pos = opt(2)?;
            let set_pos = opt(3)?;
            let close = opt(4)?;
            ret(Value::Port(Port::custom_port(
                name.contains("binary"),
                true,
                false,
                Some(args[1].clone()),
                None,
                get_pos,
                set_pos,
                close,
            )))
        }
        "make-custom-binary-output-port" | "make-custom-textual-output-port" => {
            arity_range(name, &args, 2, 5)?;
            let _ = want_str(name, &args[0])?;
            if !is_procedure_value(&args[1]) {
                return Err(assert_err(format!("{}: write! must be a procedure", name)));
            }
            let opt = |i: usize| -> Result<Option<Value>, EvalError> {
                match args.get(i) {
                    None | Some(Value::Bool(false)) => Ok(None),
                    Some(p) if is_procedure_value(p) => Ok(Some(p.clone())),
                    Some(other) => Err(assert_err(format!(
                        "{}: expected a procedure or #f, got {}",
                        name,
                        write_to_string(other)
                    ))),
                }
            };
            let get_pos = opt(2)?;
            let set_pos = opt(3)?;
            let close = opt(4)?;
            ret(Value::Port(Port::custom_port(
                name.contains("binary"),
                false,
                true,
                None,
                Some(args[1].clone()),
                get_pos,
                set_pos,
                close,
            )))
        }
        "make-custom-binary-input/output-port" | "make-custom-textual-input/output-port" => {
            arity_range(name, &args, 3, 6)?;
            let _ = want_str(name, &args[0])?;
            if !is_procedure_value(&args[1]) {
                return Err(assert_err(format!("{}: read! must be a procedure", name)));
            }
            if !is_procedure_value(&args[2]) {
                return Err(assert_err(format!("{}: write! must be a procedure", name)));
            }
            let opt = |i: usize| -> Result<Option<Value>, EvalError> {
                match args.get(i) {
                    None | Some(Value::Bool(false)) => Ok(None),
                    Some(p) if is_procedure_value(p) => Ok(Some(p.clone())),
                    Some(other) => Err(assert_err(format!(
                        "{}: expected a procedure or #f, got {}",
                        name,
                        write_to_string(other)
                    ))),
                }
            };
            let get_pos = opt(3)?;
            let set_pos = opt(4)?;
            let close = opt(5)?;
            ret(Value::Port(Port::custom_port(
                name.contains("binary"),
                true,
                true,
                Some(args[1].clone()),
                Some(args[2].clone()),
                get_pos,
                set_pos,
                close,
            )))
        }
        "transcoded-port" => {
            arity(name, &args, 2)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("transcoded-port: not a port")),
            };
            // R6RS: the first argument must be a binary port.
            if !p.is_binary() {
                return Err(assert_err("transcoded-port: not a binary port"));
            }
            *p.transcoder.borrow_mut() = Some(args[1].clone());
            ret(Value::Port(p))
        }
        "port-transcoder" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return Err(assert_err("port-transcoder: not a port")),
            };
            let t = p.transcoder.borrow().clone();
            ret(t.unwrap_or(Value::Bool(false)))
        }
        "make-transcoder" => {
            arity_range(name, &args, 1, 3)?;
            if !matches!(&args[0], Value::Symbol(s) if crate::port::codec_symbol_valid(&sym_str(*s)))
            {
                return Err(assert_err("make-transcoder: not a codec"));
            }
            if let Some(a) = args.get(1) {
                if !matches!(a, Value::Symbol(s) if crate::port::eol_symbol_valid(&sym_str(*s))) {
                    return Err(assert_err("make-transcoder: not an eol-style"));
                }
            }
            if let Some(a) = args.get(2) {
                if !matches!(a,
                    Value::Symbol(s) if crate::port::err_mode_symbol_valid(&sym_str(*s)))
                {
                    return Err(assert_err("make-transcoder: not an error-handling-mode"));
                }
            }
            let mut items = vec![Value::sym("transcoder")];
            items.extend(args.iter().cloned());
            // Defaults per report: native eol style, replace error mode.
            // Stored explicitly so the accessors report them.
            if args.len() < 2 {
                items.push(Value::Symbol(intern("lf")));
            }
            if args.len() < 3 {
                items.push(Value::Symbol(intern("replace")));
            }
            ret(list_from_vec(items))
        }
        "transcoder?" => {
            arity(name, &args, 1)?;
            ret(boolv(is_transcoder(&args[0])))
        }
        "native-transcoder" => {
            arity(name, &args, 0)?;
            ret(Value::Symbol(intern("native-transcoder")))
        }
        "utf-8-codec" | "utf-16-codec" | "latin-1-codec" => {
            arity(name, &args, 0)?;
            ret(Value::Symbol(intern(name)))
        }
        "textual-port?" | "binary-port?" => {
            arity(name, &args, 1)?;
            let p = match &args[0] {
                Value::Port(p) => p.clone(),
                _ => return ret(Value::Bool(false)),
            };
            let binary = p.is_binary();
            ret(boolv(if name == "binary-port?" {
                binary
            } else {
                !binary
            }))
        }
        "open-output-string" => {
            arity(name, &args, 0)?;
            ret(Value::Port(Port::open_output_string()))
        }
        "get-output-string" => {
            arity(name, &args, 1)?;
            match &args[0] {
                Value::Port(p) => ret(make_string(p.get_output_string()?)),
                _ => Err("get-output-string: not a port".into()),
            }
        }
        "call-with-output-string" => {
            arity(name, &args, 1)?;
            let p = Port::open_output_string();
            m.push(ContKind::GetOutputString { port: p.clone() });
            Ok(State::Apply(args[0].clone(), vec![Value::Port(p)]))
        }
        "open-string-output-port" => {
            arity(name, &args, 0)?;
            let p = Port::open_output_string();
            let extract = Value::Closure(Rc::new(Closure::new(
                Vec::new(),
                None,
                Rc::new(vec![list_from_vec(vec![
                    Value::sym("%%string-port-extract"),
                    Value::Port(p.clone()),
                ])]),
                evaluator_env(m)?,
            )));
            ret(Value::Values(Rc::new(vec![Value::Port(p), extract])))
        }
        "%%string-port-extract" => {
            arity(name, &args, 1)?;
            let p = want_port_out(name, &args[0])?;
            ret(make_string(p.take_output_string()?))
        }
        "flush-output" => {
            arity_range(name, &args, 0, 1)?;
            let p = if args.is_empty() {
                port::current_output()
            } else {
                want_port_out(name, &args[0])?
            };
            p.flush()?;
            ret(Value::Unspecified)
        }
        "error" => {
            let mut msg = String::from("error:");
            for a in &args {
                msg.push(' ');
                msg.push_str(&display_to_string(a));
            }
            Err(msg.into())
        }

        _ => dispatch_misc(m, name, args),
    }
}

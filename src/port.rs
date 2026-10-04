//! Ports: stdin/stdout, files, string ports.
//!
//! 端口统一抽象为"可读字符/可写字符串"的对象，reader 通过 CharSource
//! 挂在任意输入端口上实现 `read`。当前输入/输出端口是动态绑定
//! （thread_local），`with-input-from-file` 等通过替换它们生效。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::rc::Rc;

pub enum PortInner {
    Stdin {
        buf: VecDeque<char>,
    },
    Stdout,
    FileIn {
        reader: BufReader<File>,
        peeked: Option<Option<char>>,
    },
    FileOut(BufWriter<File>),
    StringIn {
        chars: Vec<char>,
        pos: usize,
    },
    StringOut(String),
    Closed,
}

pub struct Port {
    pub inner: RefCell<PortInner>,
    pub input: bool,
    pub output: bool,
}

impl Port {
    pub fn stdin() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Stdin {
                buf: VecDeque::new(),
            }),
            input: true,
            output: false,
        })
    }
    pub fn stdout() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Stdout),
            input: false,
            output: true,
        })
    }
    pub fn open_input_file(path: &str) -> Result<Rc<Port>, String> {
        let f = File::open(path).map_err(|e| format!("open-input-file: {}: {}", path, e))?;
        Ok(Rc::new(Port {
            inner: RefCell::new(PortInner::FileIn {
                reader: BufReader::new(f),
                peeked: None,
            }),
            input: true,
            output: false,
        }))
    }
    pub fn open_output_file(path: &str) -> Result<Rc<Port>, String> {
        let f = File::create(path).map_err(|e| format!("open-output-file: {}: {}", path, e))?;
        Ok(Rc::new(Port {
            inner: RefCell::new(PortInner::FileOut(BufWriter::new(f))),
            input: false,
            output: true,
        }))
    }
    pub fn open_input_string(s: &str) -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::StringIn {
                chars: s.chars().collect(),
                pos: 0,
            }),
            input: true,
            output: false,
        })
    }
    pub fn open_output_string() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::StringOut(String::new())),
            input: false,
            output: true,
        })
    }

    pub fn is_closed(&self) -> bool {
        matches!(&*self.inner.borrow(), PortInner::Closed)
    }

    pub fn read_char(&self) -> Option<char> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Stdin { buf } => {
                if !fill_stdin_line(buf) {
                    return None;
                }
                buf.pop_front()
            }
            PortInner::FileIn { reader, peeked } => {
                if let Some(p) = peeked.take() {
                    return p;
                }
                read_one_char(reader)
            }
            PortInner::StringIn { chars, pos } => {
                let c = chars.get(*pos).copied();
                if c.is_some() {
                    *pos += 1;
                }
                c
            }
            _ => None,
        }
    }

    pub fn peek_char(&self) -> Option<char> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Stdin { buf } => {
                if !fill_stdin_line(buf) {
                    return None;
                }
                buf.front().copied()
            }
            PortInner::FileIn { reader, peeked } => {
                if peeked.is_none() {
                    *peeked = Some(read_one_char(reader));
                }
                peeked.unwrap()
            }
            PortInner::StringIn { chars, pos } => chars.get(*pos).copied(),
            _ => None,
        }
    }

    pub fn write_str(&self, s: &str) -> Result<(), String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Stdout => {
                let out = std::io::stdout();
                let mut h = out.lock();
                h.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                h.flush().map_err(|e| e.to_string())
            }
            PortInner::FileOut(w) => w.write_all(s.as_bytes()).map_err(|e| e.to_string()),
            PortInner::StringOut(buf) => {
                buf.push_str(s);
                Ok(())
            }
            _ => Err("write: not an output port".into()),
        }
    }

    pub fn flush(&self) -> Result<(), String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Stdout => {
                let out = std::io::stdout();
                let mut h = out.lock();
                h.flush().map_err(|e| e.to_string())
            }
            PortInner::FileOut(w) => w.flush().map_err(|e| e.to_string()),
            _ => Ok(()),
        }
    }

    pub fn close(&self) {
        let mut inner = self.inner.borrow_mut();
        if matches!(&*inner, PortInner::FileOut(_)) {
            // flush by replacing
            let old = std::mem::replace(&mut *inner, PortInner::Closed);
            if let PortInner::FileOut(mut w) = old {
                let _ = w.flush();
            }
        } else {
            *inner = PortInner::Closed;
        }
    }

    pub fn get_output_string(&self) -> Result<String, String> {
        let inner = self.inner.borrow();
        match &*inner {
            PortInner::StringOut(s) => Ok(s.clone()),
            _ => Err("get-output-string: not a string output port".into()),
        }
    }

    /// Return the accumulated text and reset the port (R6RS
    /// `open-string-output-port`'s extractor procedure).
    pub fn take_output_string(&self) -> Result<String, String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::StringOut(s) => Ok(std::mem::take(s)),
            _ => Err("string-port-extract: not a string output port".into()),
        }
    }
}

/// 缓冲区为空时从 stdin 读入一行填充；返回 false 表示 EOF 或读取出错。
fn fill_stdin_line(buf: &mut VecDeque<char>) -> bool {
    if buf.is_empty() {
        let mut s = String::new();
        match std::io::stdin().read_line(&mut s) {
            Ok(0) => return false,
            Ok(_) => buf.extend(s.chars()),
            Err(_) => return false,
        }
    }
    true
}

fn read_one_char(r: &mut BufReader<File>) -> Option<char> {
    // UTF-8 aware single char read。无效字节（孤立 continuation byte、
    // 截断序列）解成 U+FFFD 而不是当成 EOF，保证坏字节之后的内容不丢。
    let buf = match r.fill_buf() {
        Ok(b) => b,
        Err(_) => return None,
    };
    if buf.is_empty() {
        return None;
    }
    let b = buf[0];
    if b < 0x80 {
        r.consume(1);
        return Some(b as char);
    }
    let len = if (0xC2..=0xDF).contains(&b) {
        2
    } else if (0xE0..=0xEF).contains(&b) {
        3
    } else if (0xF0..=0xF4).contains(&b) {
        4
    } else {
        // 孤立 continuation byte 或非法 leading byte：只跳过这一个字节
        r.consume(1);
        return Some('\u{FFFD}');
    };
    if buf.len() < len {
        // BufReader 缓冲空时一次 read 通常取回剩余全部内容，因此缓冲里
        // 凑不齐 len 即序列在 EOF 处被截断；丢弃残余字节，返回 U+FFFD。
        let n = buf.len();
        r.consume(n);
        return Some('\u{FFFD}');
    }
    match std::str::from_utf8(&buf[..len]) {
        Ok(s) => {
            let c = s.chars().next();
            r.consume(len);
            c
        }
        Err(_) => {
            // continuation byte 非法：只跳过 leading byte，后续字节仍可读
            r.consume(1);
            Some('\u{FFFD}')
        }
    }
}

thread_local! {
    static CURRENT_IN: RefCell<Rc<Port>> = RefCell::new(Port::stdin());
    static CURRENT_OUT: RefCell<Rc<Port>> = RefCell::new(Port::stdout());
}

pub fn current_input() -> Rc<Port> {
    CURRENT_IN.with(|p| p.borrow().clone())
}

pub fn current_output() -> Rc<Port> {
    CURRENT_OUT.with(|p| p.borrow().clone())
}

pub fn set_current_input(p: Rc<Port>) {
    CURRENT_IN.with(|c| *c.borrow_mut() = p);
}

pub fn set_current_output(p: Rc<Port>) {
    CURRENT_OUT.with(|c| *c.borrow_mut() = p);
}

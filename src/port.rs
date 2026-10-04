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
    Stderr,
    FileIn {
        reader: BufReader<File>,
        peeked: Option<Option<char>>,
    },
    FileOut(BufWriter<File>),
    /// R6RS `open-file-input/output-port`: one file handle used for both
    /// directions.
    FileInOut {
        file: File,
        peeked: Option<Option<char>>,
    },
    StringIn {
        chars: Vec<char>,
        pos: usize,
    },
    StringOut(String),
    /// R6RS `(rnrs io ports)`: a binary input port over a bytevector.
    BytevectorIn {
        bytes: Vec<u8>,
        pos: usize,
    },
    /// R6RS `open-bytevector-output-port`.
    BytevectorOut(Vec<u8>),
    Closed,
}

pub struct Port {
    pub inner: RefCell<PortInner>,
    pub input: bool,
    pub output: bool,
    /// Transcoder attached by `transcoded-port`/`open-file-*-port`; stored as
    /// an opaque value so `port-transcoder` can return it.
    pub transcoder: RefCell<Option<crate::value::Value>>,
}

impl Port {
    pub fn stdin() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Stdin {
                buf: VecDeque::new(),
            }),
            input: true,
            output: false,
            transcoder: RefCell::new(None),
        })
    }
    pub fn stdout() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Stdout),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
        })
    }
    pub fn stderr() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Stderr),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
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
            transcoder: RefCell::new(None),
        }))
    }
    pub fn open_output_file(path: &str) -> Result<Rc<Port>, String> {
        let f = File::create(path).map_err(|e| format!("open-output-file: {}: {}", path, e))?;
        Ok(Rc::new(Port {
            inner: RefCell::new(PortInner::FileOut(BufWriter::new(f))),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
        }))
    }
    pub fn open_file_input_output(path: &str) -> Result<Rc<Port>, String> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| format!("open-file-input/output-port: {}: {}", path, e))?;
        Ok(Rc::new(Port {
            inner: RefCell::new(PortInner::FileInOut {
                file: f,
                peeked: None,
            }),
            input: true,
            output: true,
            transcoder: RefCell::new(None),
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
            transcoder: RefCell::new(None),
        })
    }
    pub fn open_output_string() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::StringOut(String::new())),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
        })
    }

    pub fn open_bytevector_input(bytes: Vec<u8>) -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::BytevectorIn { bytes, pos: 0 }),
            input: true,
            output: false,
            transcoder: RefCell::new(None),
        })
    }

    pub fn open_bytevector_output() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::BytevectorOut(Vec::new())),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
        })
    }

    /// A binary port deals in octets rather than characters.
    pub fn is_binary(&self) -> bool {
        matches!(
            &*self.inner.borrow(),
            PortInner::BytevectorIn { .. } | PortInner::BytevectorOut(_)
        )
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
            PortInner::FileInOut { file, peeked } => {
                if let Some(p) = peeked.take() {
                    return p;
                }
                read_one_char_unbuffered(file)
            }
            PortInner::StringIn { chars, pos } => {
                let c = chars.get(*pos).copied();
                if c.is_some() {
                    *pos += 1;
                }
                c
            }
            PortInner::BytevectorIn { bytes, pos } => {
                let (c, width) = decode_utf8_at(bytes, *pos)?;
                *pos += width;
                Some(c)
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
            PortInner::FileInOut { file, peeked } => {
                if peeked.is_none() {
                    *peeked = Some(read_one_char_unbuffered(file));
                }
                peeked.unwrap()
            }
            PortInner::StringIn { chars, pos } => chars.get(*pos).copied(),
            PortInner::BytevectorIn { bytes, pos } => decode_utf8_at(bytes, *pos).map(|(c, _)| c),
            _ => None,
        }
    }

    /// Like `read_char`, but reports invalid UTF-8 in a binary port (R6RS
    /// raises `&i/o-decoding`).
    pub fn read_char_checked(&self) -> Result<Option<char>, String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::BytevectorIn { bytes, pos } => {
                if *pos >= bytes.len() {
                    return Ok(None);
                }
                let (c, width) =
                    decode_utf8_at(bytes, *pos).ok_or_else(|| "invalid UTF-8".to_string())?;
                *pos += width;
                Ok(Some(c))
            }
            _ => {
                drop(inner);
                Ok(self.read_char())
            }
        }
    }

    pub fn peek_char_checked(&self) -> Result<Option<char>, String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::BytevectorIn { bytes, pos } => {
                if *pos >= bytes.len() {
                    return Ok(None);
                }
                let (c, _) =
                    decode_utf8_at(bytes, *pos).ok_or_else(|| "invalid UTF-8".to_string())?;
                Ok(Some(c))
            }
            _ => {
                drop(inner);
                Ok(self.peek_char())
            }
        }
    }

    pub fn read_u8(&self) -> Option<u8> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::BytevectorIn { bytes, pos } => {
                let b = bytes.get(*pos).copied();
                if b.is_some() {
                    *pos += 1;
                }
                b
            }
            PortInner::FileIn { reader, peeked } => {
                if let Some(p) = peeked.take() {
                    return p.map(|c| c as u8);
                }
                use std::io::Read;
                let mut buf = [0u8; 1];
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => None,
                    Ok(_) => Some(buf[0]),
                }
            }
            PortInner::FileInOut { file, peeked } => {
                if let Some(p) = peeked.take() {
                    return p.map(|c| c as u8);
                }
                use std::io::Read;
                let mut buf = [0u8; 1];
                match file.read(&mut buf) {
                    Ok(0) | Err(_) => None,
                    Ok(_) => Some(buf[0]),
                }
            }
            _ => None,
        }
    }

    pub fn peek_u8(&self) -> Option<u8> {
        let inner = self.inner.borrow();
        match &*inner {
            PortInner::BytevectorIn { bytes, pos } => bytes.get(*pos).copied(),
            _ => None,
        }
    }

    pub fn write_u8(&self, b: u8) -> Result<(), String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::BytevectorOut(buf) => {
                buf.push(b);
                Ok(())
            }
            PortInner::Stdout => {
                let out = std::io::stdout();
                out.lock().write_all(&[b]).map_err(|e| e.to_string())
            }
            PortInner::Stderr => {
                let out = std::io::stderr();
                out.lock().write_all(&[b]).map_err(|e| e.to_string())
            }
            PortInner::FileOut(w) => w.write_all(&[b]).map_err(|e| e.to_string()),
            PortInner::FileInOut { file, .. } => file.write_all(&[b]).map_err(|e| e.to_string()),
            _ => Err("put-u8: not an output port".into()),
        }
    }

    pub fn write_bytes(&self, bs: &[u8]) -> Result<(), String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::BytevectorOut(buf) => {
                buf.extend_from_slice(bs);
                Ok(())
            }
            _ => {
                drop(inner);
                self.write_str(&String::from_utf8_lossy(bs))
            }
        }
    }

    pub fn get_output_bytevector(&self) -> Result<Vec<u8>, String> {
        let inner = self.inner.borrow();
        match &*inner {
            PortInner::BytevectorOut(buf) => Ok(buf.clone()),
            _ => Err("get-output-bytevector: not a bytevector output port".into()),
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
            PortInner::Stderr => {
                let out = std::io::stderr();
                let mut h = out.lock();
                h.write_all(s.as_bytes()).map_err(|e| e.to_string())?;
                h.flush().map_err(|e| e.to_string())
            }
            PortInner::FileOut(w) => w.write_all(s.as_bytes()).map_err(|e| e.to_string()),
            PortInner::FileInOut { file, .. } => {
                file.write_all(s.as_bytes()).map_err(|e| e.to_string())
            }
            PortInner::StringOut(buf) => {
                buf.push_str(s);
                Ok(())
            }
            PortInner::BytevectorOut(buf) => {
                buf.extend_from_slice(s.as_bytes());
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
            PortInner::Stderr => {
                let out = std::io::stderr();
                let mut h = out.lock();
                h.flush().map_err(|e| e.to_string())
            }
            PortInner::FileOut(w) => w.flush().map_err(|e| e.to_string()),
            PortInner::FileInOut { file, .. } => file.flush().map_err(|e| e.to_string()),
            _ => Ok(()),
        }
    }

    /// Whether the port tracks a position usable by `port-position`.
    pub fn has_port_position(&self) -> bool {
        matches!(
            &*self.inner.borrow(),
            PortInner::StringIn { .. }
                | PortInner::BytevectorIn { .. }
                | PortInner::StringOut(_)
                | PortInner::BytevectorOut(_)
                | PortInner::FileInOut { .. }
        )
    }

    /// Whether `set-port-position!` is supported.
    pub fn has_set_port_position(&self) -> bool {
        matches!(
            &*self.inner.borrow(),
            PortInner::StringIn { .. }
                | PortInner::BytevectorIn { .. }
                | PortInner::FileInOut { .. }
        )
    }

    pub fn port_position(&self) -> Result<usize, String> {
        match &*self.inner.borrow() {
            PortInner::StringIn { pos, .. } | PortInner::BytevectorIn { pos, .. } => Ok(*pos),
            PortInner::StringOut(s) => Ok(s.chars().count()),
            PortInner::BytevectorOut(b) => Ok(b.len()),
            PortInner::FileInOut { file, .. } => {
                use std::io::Seek;
                let mut f = file;
                Ok(f.stream_position().map_err(|e| e.to_string())? as usize)
            }
            _ => Err("port-position: not supported for this port".into()),
        }
    }

    pub fn set_port_position(&self, p: usize) -> Result<(), String> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::StringIn { chars, pos } => {
                if p > chars.len() {
                    return Err("set-port-position!: out of range".into());
                }
                *pos = p;
                Ok(())
            }
            PortInner::BytevectorIn { bytes, pos } => {
                if p > bytes.len() {
                    return Err("set-port-position!: out of range".into());
                }
                *pos = p;
                Ok(())
            }
            PortInner::FileInOut { file, peeked } => {
                use std::io::Seek;
                file.seek(std::io::SeekFrom::Start(p as u64))
                    .map_err(|e| e.to_string())?;
                *peeked = None;
                Ok(())
            }
            _ => Err("set-port-position!: not supported for this port".into()),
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

/// Length of the UTF-8 sequence introduced by `b`, or `None` for a byte that
/// cannot start one.
fn utf8_leading_len(b: u8) -> Option<usize> {
    if b < 0x80 {
        Some(1)
    } else if (0xC2..=0xDF).contains(&b) {
        Some(2)
    } else if (0xE0..=0xEF).contains(&b) {
        Some(3)
    } else if (0xF0..=0xF4).contains(&b) {
        Some(4)
    } else {
        None
    }
}

/// Decode one UTF-8 scalar value at `pos`; `None` for an invalid or truncated
/// sequence (R6RS raises `&i/o-decoding` in that case).
fn decode_utf8_at(bytes: &[u8], pos: usize) -> Option<(char, usize)> {
    let b0 = *bytes.get(pos)?;
    let len = utf8_leading_len(b0)?;
    if len == 1 {
        return Some((b0 as char, 1));
    }
    let slice = bytes.get(pos..pos + len)?;
    std::str::from_utf8(slice)
        .ok()
        .and_then(|s| s.chars().next())
        .map(|c| (c, len))
}

/// UTF-8 aware single-character read from an unbuffered `File` (used by
/// read/write file ports, where the same handle must serve both directions).
fn read_one_char_unbuffered(f: &mut File) -> Option<char> {
    use std::io::Read;
    let mut first = [0u8; 1];
    match f.read(&mut first) {
        Ok(0) | Err(_) => return None,
        Ok(_) => {}
    }
    let b = first[0];
    let len = match utf8_leading_len(b) {
        Some(l) => l,
        None => return Some('\u{FFFD}'),
    };
    if len == 1 {
        return Some(b as char);
    }
    let mut buf = vec![b];
    for _ in 1..len {
        let mut nb = [0u8; 1];
        match f.read(&mut nb) {
            Ok(0) | Err(_) => return Some('\u{FFFD}'),
            Ok(_) => buf.push(nb[0]),
        }
    }
    match std::str::from_utf8(&buf) {
        Ok(s) => s.chars().next(),
        Err(_) => Some('\u{FFFD}'),
    }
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
    let len = match utf8_leading_len(b) {
        Some(l) => l,
        None => {
            // 孤立 continuation byte 或非法 leading byte：只跳过这一个字节
            r.consume(1);
            return Some('\u{FFFD}');
        }
    };
    if len == 1 {
        r.consume(1);
        return Some(b as char);
    }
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
    static CURRENT_ERR: RefCell<Rc<Port>> = RefCell::new(Port::stderr());
}

pub fn current_input() -> Rc<Port> {
    CURRENT_IN.with(|p| p.borrow().clone())
}

pub fn current_output() -> Rc<Port> {
    CURRENT_OUT.with(|p| p.borrow().clone())
}

pub fn current_error() -> Rc<Port> {
    CURRENT_ERR.with(|p| p.borrow().clone())
}

pub fn set_current_input(p: Rc<Port>) {
    CURRENT_IN.with(|c| *c.borrow_mut() = p);
}

pub fn set_current_output(p: Rc<Port>) {
    CURRENT_OUT.with(|c| *c.borrow_mut() = p);
}

pub fn set_current_error(p: Rc<Port>) {
    CURRENT_ERR.with(|c| *c.borrow_mut() = p);
}

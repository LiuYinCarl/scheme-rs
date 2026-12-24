//! Ports: stdin/stdout, files, string ports, bytevector ports, custom ports.
//!
//! 端口统一抽象为"可读字符/可写字符串"的对象，reader 通过 CharSource
//! 挂在任意输入端口上实现 `read`。当前输入/输出端口是动态绑定
//! （thread_local），`with-input-from-file` 等通过替换它们生效。
//!
//! R6RS 转码层：bytevector/文件端口附带 transcoder 时按 codec
//! （UTF-8/UTF-16/Latin-1）解码/编码字节，并按 eol-style 折叠/展开行尾，
//! 按 error-handling-mode 处理非法序列；无 transcoder 的字节端口是
//! binary 端口（报告 §8.2/§8.3）。R5RS 的旧端口走 legacy UTF-8 路径。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::rc::Rc;

// ---------------------------------------------------------------------------
// Transcoders (report §8.2.4)

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Codec {
    Utf8,
    Utf16,
    Latin1,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EolStyle {
    Lf,
    Cr,
    CrLf,
    Nel,
    CrNel,
    Ls,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrMode {
    Ignore,
    Replace,
    Raise,
}

/// A parsed transcoder: codec + eol style + error-handling mode.
#[derive(Clone, Copy, Debug)]
pub struct Transcode {
    pub codec: Codec,
    pub eol: EolStyle,
    pub err: ErrMode,
}

pub const NATIVE_EOL: EolStyle = EolStyle::Lf;

pub fn codec_symbol_valid(s: &str) -> bool {
    codec_of(s).is_some()
}

pub fn eol_symbol_valid(s: &str) -> bool {
    eol_of(s).is_some()
}

pub fn err_mode_symbol_valid(s: &str) -> bool {
    err_mode_of(s).is_some()
}

fn codec_of(s: &str) -> Option<Codec> {
    match s {
        "utf-8-codec" => Some(Codec::Utf8),
        "utf-16-codec" => Some(Codec::Utf16),
        "latin-1-codec" => Some(Codec::Latin1),
        _ => None,
    }
}

fn eol_of(s: &str) -> Option<EolStyle> {
    match s {
        "lf" => Some(EolStyle::Lf),
        "cr" => Some(EolStyle::Cr),
        "crlf" => Some(EolStyle::CrLf),
        "nel" => Some(EolStyle::Nel),
        "crnel" => Some(EolStyle::CrNel),
        "ls" => Some(EolStyle::Ls),
        "none" => Some(EolStyle::None),
        _ => None,
    }
}

fn err_mode_of(s: &str) -> Option<ErrMode> {
    match s {
        "ignore" => Some(ErrMode::Ignore),
        "replace" => Some(ErrMode::Replace),
        "raise" => Some(ErrMode::Raise),
        _ => None,
    }
}

fn sym_arg(items: &[crate::value::Value], idx: usize) -> Option<String> {
    items.get(idx).and_then(|v| match v {
        crate::value::Value::Symbol(s) => Some(crate::value::sym_str(*s)),
        _ => None,
    })
}

/// Parse a transcoder value: `native-transcoder`, a bare codec symbol, or a
/// `(transcoder <codec> [<eol>] [<mode>])` list as built by `make-transcoder`.
/// Returns `None` for values that are not transcoders.
pub fn parse_transcoder(v: &crate::value::Value) -> Option<Transcode> {
    use crate::value::Value;
    let (codec, eol, err) = match v {
        Value::Symbol(s) => {
            let name = crate::value::sym_str(*s);
            let codec = if name == "native-transcoder" {
                Codec::Utf8
            } else {
                codec_of(&name)?
            };
            (codec, NATIVE_EOL, ErrMode::Replace)
        }
        Value::Pair(_) => {
            let (items, _) = crate::value::list_to_vec(v)?;
            if sym_arg(&items, 0).as_deref() != Some("transcoder") {
                return None;
            }
            let codec = codec_of(&sym_arg(&items, 1)?)?;
            let eol = match sym_arg(&items, 2).as_deref() {
                Some(s) => eol_of(s)?,
                None => NATIVE_EOL,
            };
            let err = match sym_arg(&items, 3).as_deref() {
                Some(s) => err_mode_of(s)?,
                None => ErrMode::Replace,
            };
            (codec, eol, err)
        }
        _ => return None,
    };
    Some(Transcode { codec, eol, err })
}

/// EOL expansion on output (report §8.2.4): `\n` is encoded per the
/// transcoder's eol style; `none` and `lf` are equivalent.
fn expand_eol(s: &str, eol: EolStyle) -> String {
    if eol == EolStyle::Lf || eol == EolStyle::None {
        return s.to_string();
    }
    let out: String = match eol {
        EolStyle::Cr => "\r",
        EolStyle::CrLf => "\r\n",
        EolStyle::Nel => "\u{0085}",
        EolStyle::CrNel => "\r\u{0085}",
        EolStyle::Ls => "\u{2028}",
        _ => "\n",
    }
    .to_string();
    s.replace('\n', &out)
}

/// Collapse recognized line endings on input (report §8.2.4): with any
/// eol style other than `none`, `\n`, `\r`, `\r\n`, NEL, CR-NEL and LS all
/// read as a single linefeed.
fn is_eol_char(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{0085}' | '\u{2028}')
}

fn collapse_eol(c: char) -> char {
    if is_eol_char(c) {
        '\n'
    } else {
        c
    }
}

/// Output-direction encoding of `s` (before EOL expansion is applied by the
/// caller... it is applied here): returns the bytes per codec. Latin-1
/// characters beyond U+00FF follow the error-handling mode.
pub fn encode_str(s: &str, tc: &Transcode) -> Result<Vec<u8>, String> {
    let expanded = expand_eol(s, tc.eol);
    match tc.codec {
        Codec::Utf8 => Ok(expanded.into_bytes()),
        Codec::Latin1 => {
            let mut out = Vec::with_capacity(expanded.len());
            for c in expanded.chars() {
                let u = c as u32;
                if u <= 0xff {
                    out.push(u as u8);
                } else {
                    match tc.err {
                        ErrMode::Ignore => {}
                        ErrMode::Replace => out.push(b'?'),
                        ErrMode::Raise => {
                            return Err(format!(
                            "encoding error: character {} cannot be encoded by the latin-1 codec",
                            crate::printer::write_to_string(&crate::value::Value::Char(c))
                        ))
                        }
                    }
                }
            }
            Ok(out)
        }
        Codec::Utf16 => {
            let mut out = Vec::with_capacity(expanded.len() * 2);
            for u in expanded.encode_utf16() {
                out.extend_from_slice(&u.to_be_bytes());
            }
            Ok(out)
        }
    }
}

/// A `Transcode` for the lenient legacy paths: never raises, replaces invalid
/// sequences with U+FFFD.
fn lenient(tc: &Transcode) -> Transcode {
    Transcode {
        codec: tc.codec,
        eol: tc.eol,
        err: ErrMode::Replace,
    }
}

/// The transcoder value form `parse_transcoder` understands.
pub fn transcoder_value(tc: &Transcode) -> crate::value::Value {
    use crate::value::Value;
    let sym = |s: &str| Value::Symbol(crate::value::intern(s));
    let codec = match tc.codec {
        Codec::Utf8 => "utf-8-codec",
        Codec::Utf16 => "utf-16-codec",
        Codec::Latin1 => "latin-1-codec",
    };
    let eol = match tc.eol {
        EolStyle::Lf => "lf",
        EolStyle::Cr => "cr",
        EolStyle::CrLf => "crlf",
        EolStyle::Nel => "nel",
        EolStyle::CrNel => "crnel",
        EolStyle::Ls => "ls",
        EolStyle::None => "none",
    };
    let mode = match tc.err {
        ErrMode::Ignore => "ignore",
        ErrMode::Replace => "replace",
        ErrMode::Raise => "raise",
    };
    crate::value::list_from_vec(vec![sym("transcoder"), sym(codec), sym(eol), sym(mode)])
}

/// The input direction of `tc` applied to a whole byte buffer: what
/// `bytevector->string` computes. Uses the same decode machinery as ports.
pub fn transcode_to_string(bytes: &[u8], tc: &Transcode) -> Result<String, String> {
    let p = Port::open_bytevector_input(bytes.to_vec());
    *p.transcoder.borrow_mut() = Some(transcoder_value(tc));
    let mut out = String::new();
    loop {
        match p.read_char_checked()? {
            Some(c) => out.push(c),
            None => return Ok(out),
        }
    }
}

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
    /// R6RS custom ports (§8.2.7): the source/sink is a Scheme procedure
    /// (`read!`/`write!`) invoked through the evaluator; decoded units park
    /// in the buffers between calls.
    Custom {
        binary: bool,
        read: Option<crate::value::Value>,
        write: Option<crate::value::Value>,
        bytes: VecDeque<u8>,
        chars: VecDeque<char>,
        eof: bool,
        get_position: Option<crate::value::Value>,
        set_position: Option<crate::value::Value>,
        close: Option<crate::value::Value>,
    },
    Closed,
}

pub struct Port {
    pub inner: RefCell<PortInner>,
    pub input: bool,
    pub output: bool,
    /// Transcoder attached by `transcoded-port`/`open-file-*-port`; stored as
    /// an opaque value so `port-transcoder` can return it.
    pub transcoder: RefCell<Option<crate::value::Value>>,
    /// Bytes fetched by a transcode lookahead but not logically consumed yet
    /// (file ports can only fetch forward, so peeked bytes park here).
    pub pushback: RefCell<VecDeque<u8>>,
    /// UTF-16 byte order decided by the stream BOM (`None` = not yet seen).
    pub utf16_le: RefCell<Option<bool>>,
}

/// The byte-level decoder result for one transcode step.
enum Att {
    /// A decoded character; `skip` bytes precede it, then `width` bytes.
    Char { c: char, skip: usize, width: usize },
    /// End of the byte source.
    Eof,
    /// An invalid encoding starting `skip` bytes into the stream.
    Invalid { skip: usize },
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
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        })
    }
    pub fn stdout() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Stdout),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        })
    }
    pub fn stderr() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Stderr),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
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
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        }))
    }
    pub fn open_output_file(path: &str) -> Result<Rc<Port>, String> {
        Self::open_output_file_opts(path, true)
    }
    /// `open-file-output-port` variant honoring the `no-truncate` option.
    pub fn open_output_file_opts(path: &str, truncate: bool) -> Result<Rc<Port>, String> {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(truncate)
            .open(path)
            .map_err(|e| format!("open-file-output-port: {}: {}", path, e))?;
        Ok(Rc::new(Port {
            inner: RefCell::new(PortInner::FileOut(BufWriter::new(f))),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        }))
    }
    pub fn open_file_input_output(path: &str) -> Result<Rc<Port>, String> {
        Self::open_file_input_output_opts(path, false)
    }
    /// `open-file-input/output-port` variant honoring the `no-truncate`
    /// option (the port positions itself at the beginning either way).
    pub fn open_file_input_output_opts(path: &str, truncate: bool) -> Result<Rc<Port>, String> {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(truncate)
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
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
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
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        })
    }
    pub fn open_output_string() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::StringOut(String::new())),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        })
    }

    pub fn open_bytevector_input(bytes: Vec<u8>) -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::BytevectorIn { bytes, pos: 0 }),
            input: true,
            output: false,
            transcoder: RefCell::new(None),
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        })
    }

    pub fn open_bytevector_output() -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::BytevectorOut(Vec::new())),
            input: false,
            output: true,
            transcoder: RefCell::new(None),
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        })
    }

    /// R6RS `make-custom-*` ports. `read`/`write` are the Scheme procedures
    /// backing the byte/char source or sink; `None` where the direction is
    /// unsupported (input/output ports take both).
    #[allow(clippy::too_many_arguments)]
    pub fn custom_port(
        binary: bool,
        input: bool,
        output: bool,
        read: Option<crate::value::Value>,
        write: Option<crate::value::Value>,
        get_position: Option<crate::value::Value>,
        set_position: Option<crate::value::Value>,
        close: Option<crate::value::Value>,
    ) -> Rc<Port> {
        Rc::new(Port {
            inner: RefCell::new(PortInner::Custom {
                binary,
                read,
                write,
                bytes: VecDeque::new(),
                chars: VecDeque::new(),
                eof: false,
                get_position,
                set_position,
                close,
            }),
            input,
            output,
            transcoder: RefCell::new(None),
            pushback: RefCell::new(VecDeque::new()),
            utf16_le: RefCell::new(None),
        })
    }

    pub fn is_custom(&self) -> bool {
        matches!(&*self.inner.borrow(), PortInner::Custom { .. })
    }

    pub fn custom_has_get_position(&self) -> bool {
        matches!(
            &*self.inner.borrow(),
            PortInner::Custom {
                get_position: Some(_),
                ..
            }
        )
    }

    pub fn custom_has_set_position(&self) -> bool {
        matches!(
            &*self.inner.borrow(),
            PortInner::Custom {
                set_position: Some(_),
                ..
            }
        )
    }

    fn custom_state<R>(
        &self,
        f: impl FnOnce(&mut VecDeque<u8>, &mut VecDeque<char>, &mut bool) -> R,
    ) -> Option<R> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Custom {
                bytes, chars, eof, ..
            } => Some(f(bytes, chars, eof)),
            _ => None,
        }
    }

    pub fn custom_read_proc(&self) -> Option<crate::value::Value> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Custom { read, .. } => read.clone(),
            _ => None,
        }
    }

    pub fn custom_write_proc(&self) -> Option<crate::value::Value> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Custom { write, .. } => write.clone(),
            _ => None,
        }
    }

    pub fn custom_get_position_proc(&self) -> Option<crate::value::Value> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Custom { get_position, .. } => get_position.clone(),
            _ => None,
        }
    }

    pub fn custom_set_position_proc(&self) -> Option<crate::value::Value> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Custom { set_position, .. } => set_position.clone(),
            _ => None,
        }
    }

    pub fn custom_close_proc(&self) -> Option<crate::value::Value> {
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::Custom { close, .. } => close.clone(),
            _ => None,
        }
    }

    pub fn custom_buffered_bytes(&self) -> usize {
        self.custom_state(|b, _, _| b.len()).unwrap_or(0)
    }

    pub fn custom_buffered_chars(&self) -> usize {
        self.custom_state(|_, ch, _| ch.len()).unwrap_or(0)
    }

    pub fn custom_is_eof(&self) -> bool {
        self.custom_state(|_, _, eof| *eof).unwrap_or(false)
    }

    /// Buffer refill after a `read!` call returned `n` units in `temp`
    /// (a bytevector or string of `start + n` usable units).
    pub fn custom_fill(&self, temp: &crate::value::Value, n: usize) {
        match temp {
            crate::value::Value::Bytevector(bv) => {
                let data = bv.borrow();
                let take: Vec<u8> = data.iter().take(n).copied().collect();
                self.custom_state(|b, _, _| b.extend(take));
            }
            crate::value::Value::Str(s) => {
                let data: Vec<char> = s.borrow().chars().take(n).collect();
                self.custom_state(|_, ch, _| ch.extend(data));
            }
            _ => {}
        }
        if n == 0 {
            self.custom_set_eof();
        }
    }

    pub fn custom_set_eof(&self) {
        self.custom_state(|_, _, eof| *eof = true);
    }

    pub fn custom_pop_byte(&self) -> Option<u8> {
        self.custom_state(|b, _, _| b.pop_front()).flatten()
    }

    pub fn custom_peek_byte(&self) -> Option<u8> {
        self.custom_state(|b, _, _| b.front().copied()).flatten()
    }

    pub fn custom_pop_char(&self) -> Option<char> {
        self.custom_state(|_, ch, _| ch.pop_front()).flatten()
    }

    pub fn custom_peek_char(&self) -> Option<char> {
        self.custom_state(|_, ch, _| ch.front().copied()).flatten()
    }

    pub fn custom_take_bytes(&self, n: usize) -> Vec<u8> {
        self.custom_state(|b, _, _| {
            let take = n.min(b.len());
            b.drain(..take).collect()
        })
        .unwrap_or_default()
    }

    pub fn custom_take_chars(&self, n: usize) -> Vec<char> {
        self.custom_state(|_, ch, _| {
            let take = n.min(ch.len());
            ch.drain(..take).collect()
        })
        .unwrap_or_default()
    }

    pub fn custom_mark_closed(&self) {
        let mut inner = self.inner.borrow_mut();
        *inner = PortInner::Closed;
    }

    /// A binary port deals in octets rather than characters. Byte-backed
    /// ports (bytevector, file) are binary until a transcoder is attached,
    /// which turns them textual (report §8.3); custom ports carry their own
    /// kind flag.
    pub fn is_binary(&self) -> bool {
        if let PortInner::Custom { binary, .. } = &*self.inner.borrow() {
            return *binary;
        }
        if matches!(
            &*self.inner.borrow(),
            PortInner::BytevectorIn { .. }
                | PortInner::BytevectorOut(_)
                | PortInner::FileIn { .. }
                | PortInner::FileOut(_)
                | PortInner::FileInOut { .. }
        ) {
            self.transcoder.borrow().is_none()
        } else {
            false
        }
    }

    /// The effective transcode plan for byte-backed ports with a transcoder
    /// (string ports are already textual and keep their characters as-is).
    fn transcode_plan(&self) -> Option<Transcode> {
        if !matches!(
            &*self.inner.borrow(),
            PortInner::BytevectorIn { .. }
                | PortInner::FileIn { .. }
                | PortInner::FileInOut { .. }
                | PortInner::BytevectorOut(_)
                | PortInner::FileOut(_)
        ) {
            return None;
        }
        let t = self.transcoder.borrow().clone()?;
        parse_transcoder(&t)
    }

    pub fn is_closed(&self) -> bool {
        matches!(&*self.inner.borrow(), PortInner::Closed)
    }

    /// Peek the byte `off` bytes past the current position without consuming
    /// anything. File-backed ports park fetched bytes in `pushback`, so a
    /// later `consume_bytes` drains it first.
    fn fetch_byte(&self, off: usize) -> Result<Option<u8>, String> {
        {
            let pb = self.pushback.borrow();
            if off < pb.len() {
                return Ok(pb.get(off).copied());
            }
        }
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::BytevectorIn { bytes, pos } => Ok(bytes.get(*pos + off).copied()),
            PortInner::FileIn { reader, .. } => {
                // Pull bytes into the pushback until `off` is covered.
                while {
                    let pb = self.pushback.borrow();
                    pb.len() <= off
                } {
                    let buf = reader.fill_buf().map_err(|e| e.to_string())?;
                    if buf.is_empty() {
                        return Ok(None);
                    }
                    let need = off + 1 - self.pushback.borrow().len();
                    let take = buf.len().min(need);
                    let mut pb = self.pushback.borrow_mut();
                    pb.extend(buf[..take].iter().copied());
                    drop(pb);
                    let n = take;
                    reader.consume(n);
                }
                Ok(self.pushback.borrow().get(off).copied())
            }
            PortInner::FileInOut { file, .. } => {
                use std::io::Seek;
                let start = file.stream_position().map_err(|e| e.to_string())?;
                let mut got = Vec::with_capacity(off + 1);
                let mut tmp = [0u8; 1];
                while got.len() <= off {
                    match file.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(_) => got.push(tmp[0]),
                        Err(e) => return Err(e.to_string()),
                    }
                }
                file.seek(std::io::SeekFrom::Start(start))
                    .map_err(|e| e.to_string())?;
                Ok(got.get(off).copied())
            }
            _ => Ok(None),
        }
    }

    /// Logically consume `n` bytes (drains any pushback from lookaheads).
    fn consume_bytes(&self, n: usize) -> Result<(), String> {
        let mut remaining = n;
        {
            let mut pb = self.pushback.borrow_mut();
            let take = remaining.min(pb.len());
            pb.drain(..take);
            remaining -= take;
        }
        if remaining == 0 {
            return Ok(());
        }
        let mut inner = self.inner.borrow_mut();
        match &mut *inner {
            PortInner::BytevectorIn { pos, .. } => {
                *pos += remaining;
            }
            PortInner::FileIn { reader, .. } => {
                while remaining > 0 {
                    let buf = reader.fill_buf().map_err(|e| e.to_string())?;
                    if buf.is_empty() {
                        break;
                    }
                    let take = buf.len().min(remaining);
                    let n = take;
                    reader.consume(n);
                    remaining -= take;
                }
            }
            PortInner::FileInOut { file, .. } => {
                let mut tmp = [0u8; 1];
                while remaining > 0 {
                    match file.read(&mut tmp) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => remaining -= 1,
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Peek one unit of the byte stream for the codec at lookahead offset
    /// `off` (which includes any pushback): utf-8 leading byte, latin-1
    /// octet, or utf-16 BOM.
    fn decode_attempt(&self, tc: &Transcode, off: usize) -> Result<Att, String> {
        match tc.codec {
            Codec::Latin1 => match self.fetch_byte(off)? {
                None => Ok(Att::Eof),
                Some(b) => Ok(Att::Char {
                    c: b as char,
                    skip: off,
                    width: 1,
                }),
            },
            Codec::Utf8 => {
                let b0 = match self.fetch_byte(off)? {
                    None => return Ok(Att::Eof),
                    Some(b) => b,
                };
                let len = match utf8_leading_len(b0) {
                    Some(l) => l,
                    None => return Ok(Att::Invalid { skip: off + 1 }),
                };
                let mut bytes = vec![b0];
                for i in 1..len {
                    match self.fetch_byte(off + i)? {
                        None => {
                            // Truncated sequence at end of stream.
                            return Ok(Att::Invalid { skip: off + i });
                        }
                        Some(b) => bytes.push(b),
                    }
                }
                match std::str::from_utf8(&bytes) {
                    Ok(s) => Ok(Att::Char {
                        c: s.chars().next().unwrap_or('\u{FFFD}'),
                        skip: off,
                        width: len,
                    }),
                    Err(_) => Ok(Att::Invalid { skip: off + 1 }),
                }
            }
            Codec::Utf16 => {
                // BOM detection happens once, at the very first unit.
                if self.utf16_le.borrow().is_none() {
                    let b0 = self.fetch_byte(off)?;
                    let b1 = self.fetch_byte(off + 1)?;
                    let le = match (b0, b1) {
                        (Some(0xFE), Some(0xFF)) => Some(false),
                        (Some(0xFF), Some(0xFE)) => Some(true),
                        _ => Some(false), // no BOM: default big-endian
                    };
                    *self.utf16_le.borrow_mut() = le;
                }
                let little = self.utf16_le.borrow().unwrap_or(false);
                let mut o = off;
                // Skip the BOM itself if it is still ahead of us.
                if let (Some(0xFE), Some(0xFF)) | (Some(0xFF), Some(0xFE)) =
                    (self.fetch_byte(o)?, self.fetch_byte(o + 1)?)
                {
                    o += 2;
                }
                let unit = |p: &Self, base: usize| -> Result<Option<u16>, String> {
                    let h = p.fetch_byte(base)?;
                    let l = p.fetch_byte(base + 1)?;
                    match (h, l) {
                        (Some(h), Some(l)) => Ok(Some(if little {
                            u16::from_le_bytes([h, l])
                        } else {
                            u16::from_be_bytes([h, l])
                        })),
                        (Some(_), None) => Ok(None), // odd trailing byte
                        _ => Ok(None),
                    }
                };
                let u0 = match unit(self, o)? {
                    None => {
                        return if self.fetch_byte(o)?.is_some() {
                            Ok(Att::Invalid { skip: o + 1 })
                        } else {
                            Ok(Att::Eof)
                        }
                    }
                    Some(u) => u,
                };
                // A BOM in the middle of the stream (U+FEFF) decodes as-is.
                if (0xD800..0xDC00).contains(&u0) {
                    match unit(self, o + 2)? {
                        Some(u1) if (0xDC00..0xE000).contains(&u1) => {
                            let c = 0x10000 + (((u0 - 0xD800) as u32) << 10) + (u1 - 0xDC00) as u32;
                            Ok(Att::Char {
                                c: char::from_u32(c).unwrap_or('\u{FFFD}'),
                                skip: off,
                                width: o + 4 - off,
                            })
                        }
                        _ => Ok(Att::Invalid { skip: o + 2 }),
                    }
                } else if (0xDC00..0xE000).contains(&u0) {
                    Ok(Att::Invalid { skip: o + 2 })
                } else {
                    Ok(Att::Char {
                        c: char::from_u32(u0 as u32).unwrap_or('\u{FFFD}'),
                        skip: off,
                        width: o + 2 - off,
                    })
                }
            }
        }
    }

    /// Decode one character from the transcode plan. With `consume == false`
    /// nothing is consumed, so callers can look ahead (\r\n collapsing) and
    /// rewind by simply re-decoding.
    fn decode_one(&self, tc: &Transcode, consume: bool) -> Result<Option<char>, String> {
        let mut off = 0;
        loop {
            match self.decode_attempt(tc, off)? {
                Att::Eof => return Ok(None),
                Att::Char { c, skip, width } => {
                    if consume {
                        self.consume_bytes(skip + width)?;
                    }
                    return Ok(Some(c));
                }
                Att::Invalid { skip } => match tc.err {
                    ErrMode::Raise => {
                        return Err("decoding error: invalid byte sequence".into());
                    }
                    ErrMode::Replace => {
                        if consume {
                            self.consume_bytes(skip)?;
                        }
                        return Ok(Some('\u{FFFD}'));
                    }
                    ErrMode::Ignore => {
                        // Skip the offending bytes and try again. On a
                        // lookahead this only advances the virtual offset;
                        // the real skip happens on the consuming read.
                        if skip <= off {
                            // No progress possible (cannot happen: skip >= 1).
                            return Ok(Some('\u{FFFD}'));
                        }
                        off = skip;
                    }
                },
            }
        }
    }

    /// Reading a character from a transcode plan: line endings collapse to a
    /// single linefeed for any eol style other than `none`.
    fn read_char_transcoded(&self, tc: &Transcode) -> Result<Option<char>, String> {
        let c = match self.decode_one(tc, true)? {
            None => return Ok(None),
            Some(c) => c,
        };
        if tc.eol == EolStyle::None {
            return Ok(Some(c));
        }
        Ok(Some(match c {
            '\r' => {
                // \r\n and \r-NEL count as one line ending: consume the
                // continuation if present.
                if let Some(c2) = self.decode_one(tc, false)? {
                    if matches!(c2, '\n' | '\u{0085}') {
                        self.decode_one(tc, true)?;
                    }
                }
                '\n'
            }
            _ => collapse_eol(c),
        }))
    }

    fn peek_char_transcoded(&self, tc: &Transcode) -> Result<Option<char>, String> {
        match self.decode_one(tc, false)? {
            None => Ok(None),
            Some(c) => Ok(Some(if tc.eol == EolStyle::None {
                c
            } else {
                // \r\n still reads as one line ending, even when only
                // looking ahead.
                let _ = if c == '\r' {
                    self.decode_one(tc, false)?
                } else {
                    None
                };
                collapse_eol(c)
            })),
        }
    }

    pub fn read_char(&self) -> Option<char> {
        match self.transcode_plan() {
            Some(tc) => self.read_char_transcoded(&lenient(&tc)).ok().flatten(),
            None => self.read_char_legacy(),
        }
    }

    pub fn peek_char(&self) -> Option<char> {
        match self.transcode_plan() {
            Some(tc) => self.peek_char_transcoded(&lenient(&tc)).ok().flatten(),
            None => self.peek_char_legacy(),
        }
    }

    /// Like `read_char`, but reports invalid encodings per the transcoder's
    /// error-handling mode (R6RS raises `&i/o-decoding`).
    pub fn read_char_checked(&self) -> Result<Option<char>, String> {
        match self.transcode_plan() {
            Some(tc) => self.read_char_transcoded(&tc),
            None => Ok(self.read_char_legacy()),
        }
    }

    pub fn peek_char_checked(&self) -> Result<Option<char>, String> {
        match self.transcode_plan() {
            Some(tc) => self.peek_char_transcoded(&tc),
            None => Ok(self.peek_char_legacy()),
        }
    }

    fn read_char_legacy(&self) -> Option<char> {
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
            PortInner::Custom { chars, .. } => chars.pop_front(),
            _ => None,
        }
    }

    fn peek_char_legacy(&self) -> Option<char> {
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
            PortInner::Custom { chars, .. } => chars.front().copied(),
            _ => None,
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
            PortInner::Custom { bytes, .. } => bytes.pop_front(),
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
            PortInner::Custom { bytes, .. } => bytes.front().copied(),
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
                if emit_output(&String::from_utf8_lossy(&[b]), false) {
                    Ok(())
                } else {
                    let out = std::io::stdout();
                    out.lock().write_all(&[b]).map_err(|e| e.to_string())
                }
            }
            PortInner::Stderr => {
                if emit_output(&String::from_utf8_lossy(&[b]), true) {
                    Ok(())
                } else {
                    let out = std::io::stderr();
                    out.lock().write_all(&[b]).map_err(|e| e.to_string())
                }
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
            PortInner::Stdout => {
                if emit_output(&String::from_utf8_lossy(bs), false) {
                    Ok(())
                } else {
                    let out = std::io::stdout();
                    out.lock().write_all(bs).map_err(|e| e.to_string())
                }
            }
            PortInner::Stderr => {
                if emit_output(&String::from_utf8_lossy(bs), true) {
                    Ok(())
                } else {
                    let out = std::io::stderr();
                    out.lock().write_all(bs).map_err(|e| e.to_string())
                }
            }
            PortInner::FileOut(w) => w.write_all(bs).map_err(|e| e.to_string()),
            PortInner::FileInOut { file, .. } => file.write_all(bs).map_err(|e| e.to_string()),
            _ => Err("put-bytevector: not an output port".into()),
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
        // Textual output through a transcoder encodes per codec and eol
        // style; string ports stay character-native.
        let transcoded = match self.transcode_plan() {
            Some(tc) if !matches!(&*self.inner.borrow(), PortInner::StringOut(_)) => {
                Some(encode_str(s, &tc)?)
            }
            _ => None,
        };
        let mut inner = self.inner.borrow_mut();
        let owned: Vec<u8>;
        let bytes: &[u8] = match &transcoded {
            Some(b) => {
                owned = b.clone();
                &owned
            }
            None => s.as_bytes(),
        };
        match &mut *inner {
            PortInner::Stdout => {
                if emit_output(s, false) {
                    Ok(())
                } else {
                    let out = std::io::stdout();
                    let mut h = out.lock();
                    h.write_all(bytes).map_err(|e| e.to_string())?;
                    h.flush().map_err(|e| e.to_string())
                }
            }
            PortInner::Stderr => {
                if emit_output(s, true) {
                    Ok(())
                } else {
                    let out = std::io::stderr();
                    let mut h = out.lock();
                    h.write_all(bytes).map_err(|e| e.to_string())?;
                    h.flush().map_err(|e| e.to_string())
                }
            }
            PortInner::FileOut(w) => w.write_all(bytes).map_err(|e| e.to_string()),
            PortInner::FileInOut { file, .. } => file.write_all(bytes).map_err(|e| e.to_string()),
            PortInner::StringOut(buf) => {
                buf.push_str(s);
                Ok(())
            }
            PortInner::BytevectorOut(buf) => {
                buf.extend_from_slice(bytes);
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
                | PortInner::FileOut(_)
        )
    }

    /// Whether `set-port-position!` is supported.
    pub fn has_set_port_position(&self) -> bool {
        matches!(
            &*self.inner.borrow(),
            PortInner::StringIn { .. }
                | PortInner::BytevectorIn { .. }
                | PortInner::FileInOut { .. }
                | PortInner::FileOut(_)
        )
    }

    pub fn port_position(&self) -> Result<usize, String> {
        // FileOut needs flush (mutable) before reading the position.
        if matches!(&*self.inner.borrow(), PortInner::FileOut(_)) {
            let mut inner = self.inner.borrow_mut();
            if let PortInner::FileOut(w) = &mut *inner {
                w.flush().map_err(|e| e.to_string())?;
                use std::io::Seek;
                return Ok(w.get_ref().stream_position().map_err(|e| e.to_string())? as usize);
            }
        }
        let pending = self.pushback.borrow().len();
        match &*self.inner.borrow() {
            PortInner::StringIn { pos, .. } | PortInner::BytevectorIn { pos, .. } => Ok(*pos),
            PortInner::StringOut(s) => Ok(s.chars().count()),
            PortInner::BytevectorOut(b) => Ok(b.len()),
            PortInner::FileInOut { file, .. } => {
                use std::io::Seek;
                let mut f = file;
                let pos = f.stream_position().map_err(|e| e.to_string())? as usize;
                Ok(pos.saturating_sub(pending))
            }
            _ => Err("port-position: not supported for this port".into()),
        }
    }

    pub fn set_port_position(&self, p: usize) -> Result<(), String> {
        {
            self.pushback.borrow_mut().clear();
            *self.utf16_le.borrow_mut() = None;
        }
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
            PortInner::FileOut(w) => {
                w.flush().map_err(|e| e.to_string())?;
                use std::io::Seek;
                w.get_mut()
                    .seek(std::io::SeekFrom::Start(p as u64))
                    .map_err(|e| e.to_string())?;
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

type OutputHook = Rc<dyn Fn(&str, bool)>;

thread_local! {
    /// Optional sink for writes to the standard output/error ports. Used by
    /// the DAP adapter so Scheme `display`/`write` output becomes `output`
    /// events instead of corrupting the protocol stream on stdout.
    static OUTPUT_HOOK: RefCell<Option<OutputHook>> = const { RefCell::new(None) };
}

/// Install (or clear) a thread-local sink for `stdout`/`stderr` port writes.
/// `is_err` is true for the standard error port.
pub fn set_output_hook(hook: Option<OutputHook>) {
    OUTPUT_HOOK.with(|h| *h.borrow_mut() = hook);
}

fn emit_output(s: &str, is_err: bool) -> bool {
    OUTPUT_HOOK.with(|h| {
        if let Some(f) = h.borrow().as_ref() {
            f(s, is_err);
            true
        } else {
            false
        }
    })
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

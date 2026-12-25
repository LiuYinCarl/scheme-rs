//! DAP wire framing ({header, length-prefixed JSON}).

use std::io::{self, BufRead, Write};

use serde_json::Value as Json;

const MAX_CONTENT_LENGTH: usize = 16 * 1024 * 1024;
const MAX_HEADER_LINE: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;

fn read_header_line<R: BufRead>(r: &mut R, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let (consumed, done) = {
            let buf = r.fill_buf()?;
            if buf.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF in DAP header",
                ));
            }
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                if line.len() + pos + 1 > limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "DAP header line too long",
                    ));
                }
                line.extend_from_slice(&buf[..=pos]);
                (pos + 1, true)
            } else {
                if line.len() + buf.len() > limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "DAP header line too long",
                    ));
                }
                line.extend_from_slice(buf);
                (buf.len(), false)
            }
        };
        r.consume(consumed);
        if done {
            return Ok(Some(line));
        }
    }
}

pub fn read_message<R: BufRead>(r: &mut R) -> io::Result<Option<Json>> {
    let mut content_length: Option<usize> = None;
    let mut header_bytes = 0usize;
    loop {
        let Some(raw) = read_header_line(r, MAX_HEADER_LINE)? else {
            if content_length.is_none() {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "EOF in DAP header",
            ));
        };
        header_bytes = header_bytes.saturating_add(raw.len());
        if header_bytes > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "DAP headers too large",
            ));
        }
        let line =
            String::from_utf8(raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("Content-Length") {
                let parsed = value.trim().parse::<usize>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "bad Content-Length")
                })?;
                if parsed > MAX_CONTENT_LENGTH {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Content-Length too large",
                    ));
                }
                content_length = Some(parsed);
            }
        }
    }
    let len = content_length
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    let msg: Json =
        serde_json::from_slice(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(msg))
}

pub fn write_message<W: Write>(w: &mut W, msg: &Json) -> io::Result<()> {
    let body =
        serde_json::to_string(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write!(w, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::BufReader;

    #[test]
    fn framing_roundtrip() {
        let msg = json!({"seq": 1, "type": "request", "command": "initialize"});
        let mut buf = Vec::new();
        write_message(&mut buf, &msg).unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(text.starts_with("Content-Length: "));
        let mut reader = BufReader::new(text.as_bytes());
        let got = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(got, msg);
    }

    #[test]
    fn framing_rejects_oversized_frames_and_headers() {
        let mut huge_header = vec![b'X'; 9000];
        huge_header.extend_from_slice(b"\r\n\r\n");
        let mut r = BufReader::new(&huge_header[..]);
        assert!(read_message(&mut r).is_err());

        let bad = b"Content-Length: 18446744073709551615\r\n\r\n";
        let mut r = BufReader::new(&bad[..]);
        assert!(read_message(&mut r).is_err());

        let bad = b"Content-Length: 999999999999\r\n\r\n";
        let mut r = BufReader::new(&bad[..]);
        assert!(read_message(&mut r).is_err());
    }

    #[test]
    fn multi_messages_roundtrip() {
        let a = json!({"a": 1});
        let b = json!({"b": "x"});
        let mut buf = Vec::new();
        write_message(&mut buf, &a).unwrap();
        write_message(&mut buf, &b).unwrap();
        let mut reader = BufReader::new(&buf[..]);
        assert_eq!(read_message(&mut reader).unwrap().unwrap(), a);
        assert_eq!(read_message(&mut reader).unwrap().unwrap(), b);
        assert!(read_message(&mut reader).unwrap().is_none());
    }
}

//! Edge-case tests for reader/printer/port: cycle detection through quote
//! abbreviations, NUL escaping, pretty-printer width with multibyte chars,
//! lenient symbol tokens, and lossy UTF-8 decoding in file ports.

use scheme_rs::builtins::standard_env;
use scheme_rs::env::Env;
use scheme_rs::error::EvalError;
use scheme_rs::eval::eval_str;
use scheme_rs::port::Port;
use scheme_rs::printer::{pretty_to_string, write_to_string};
use scheme_rs::reader::read_all;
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
// printer: cycle detection through quote abbreviations

#[test]
fn quote_abbrev_cycle_does_not_stack_overflow() {
    // (quote x) where x is the pair itself: used to recurse forever because
    // the abbreviation branch never inserted the pair into `seen`.
    assert_eq!(
        one("(let ((x (list 'quote 'a))) (set-car! (cdr x) x) x)"),
        "'#<cycle>"
    );
    assert_eq!(
        one("(let ((x (list 'quasiquote 'a))) (set-car! (cdr x) x) x)"),
        "`#<cycle>"
    );
    assert_eq!(
        one("(let ((x (list 'unquote 'a))) (set-car! (cdr x) x) x)"),
        ",#<cycle>"
    );
}

#[test]
fn quote_abbrev_normal_and_shared_still_print() {
    // Non-cyclic abbreviations keep working.
    assert_eq!(one("'(quote a)"), "'a");
    assert_eq!(one("'(quasiquote (a (unquote b)))"), "`(a ,b)");
    // DAG sharing (not a cycle) through an abbreviation still expands twice.
    assert_eq!(one("(let ((x (list 'quote 'a))) (list x x))"), "('a 'a)");
}

// ---------------------------------------------------------------------------
// printer: NUL escaping in strings

#[test]
fn write_escapes_nul_in_strings() {
    assert_eq!(one("(string #\\a #\\null #\\b)"), "\"a\\0b\"");
}

#[test]
fn nul_string_roundtrip() {
    let printed = one("(string #\\a #\\null #\\b)");
    let read_back = read_all(&printed).unwrap();
    assert_eq!(read_back.len(), 1);
    assert_eq!(write_to_string(&read_back[0]), printed);
    // and the value is the same string
    assert_eq!(one(&format!("(string-length {})", printed)), "3");
}

// ---------------------------------------------------------------------------
// pretty printer: width counts chars, not bytes

#[test]
fn pretty_width_counts_chars_not_bytes() {
    // A vector whose flat form is well under 60 chars but over 60 bytes:
    // 20 CJK chars = 60 bytes in UTF-8.
    let v = eval_str(
        "(vector \"一二三四五六七八九十一二三四五六七八九十\" 1)",
        &standard_env(),
    )
    .unwrap();
    let flat = write_to_string(&v);
    assert!(flat.len() > 60, "flat form should exceed 60 bytes");
    assert!(flat.chars().count() <= 60);
    assert_eq!(pretty_to_string(&v), flat, "should stay on one line");
}

// ---------------------------------------------------------------------------
// reader: lenient symbol tokens (locked-in current behavior)

#[test]
fn reader_accepts_lenient_symbols() {
    // R5RS would reject these as identifiers; this reader intentionally
    // accepts them as symbols (teaching-oriented leniency).
    let cases = [(".", "."), ("+.", "+."), ("]", "]"), ("a]", "a]")];
    for (src, printed) in cases {
        let forms = read_all(src).unwrap();
        assert_eq!(forms.len(), 1, "{}", src);
        assert_eq!(write_to_string(&forms[0]), printed);
    }
    // '.' inside a list before a delimiter is still a dotted pair.
    let forms = read_all("(a . b)").unwrap();
    assert_eq!(write_to_string(&forms[0]), "(a . b)");
}

// ---------------------------------------------------------------------------
// port: lossy UTF-8 decoding in file input ports

fn write_tmp(name: &str, bytes: &[u8]) -> String {
    let dir = std::path::Path::new("target/tmp");
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_string()
}

fn read_all_chars(p: &Rc<Port>) -> String {
    let mut s = String::new();
    while let Some(c) = p.read_char() {
        s.push(c);
    }
    s
}

#[test]
fn file_port_lone_continuation_byte_is_lossy_not_eof() {
    // 0xFF is never valid UTF-8; 0x80 is a lone continuation byte. Content
    // after them must survive.
    let path = write_tmp("io_edge_bad1.bin", b"ab\xFFc\x80d");
    let p = Port::open_input_file(&path).unwrap();
    assert_eq!(read_all_chars(&p), "ab\u{FFFD}c\u{FFFD}d");
}

#[test]
fn file_port_invalid_continuation_keeps_following_bytes() {
    // 0xC3 expects one continuation byte but '(' follows: the '(' must not
    // be swallowed.
    let path = write_tmp("io_edge_bad2.bin", b"x\xC3(y");
    let p = Port::open_input_file(&path).unwrap();
    assert_eq!(read_all_chars(&p), "x\u{FFFD}(y");
}

#[test]
fn file_port_truncated_sequence_at_eof() {
    // 0xE4 0xB8 starts a 3-byte sequence that EOF cuts short: one U+FFFD,
    // then real EOF (not silent None on first bad read).
    let path = write_tmp("io_edge_bad3.bin", b"ok\xE4\xB8");
    let p = Port::open_input_file(&path).unwrap();
    assert_eq!(read_all_chars(&p), "ok\u{FFFD}");
}

#[test]
fn file_port_valid_multibyte_still_works() {
    let path = write_tmp("io_edge_ok.bin", "a中b\u{1F600}c".as_bytes());
    let p = Port::open_input_file(&path).unwrap();
    assert_eq!(read_all_chars(&p), "a中b\u{1F600}c");
}

#[test]
fn file_port_peek_matches_read_on_bad_bytes() {
    let path = write_tmp("io_edge_bad4.bin", b"\xFFz");
    let p = Port::open_input_file(&path).unwrap();
    assert_eq!(p.peek_char(), Some('\u{FFFD}'));
    assert_eq!(p.peek_char(), Some('\u{FFFD}'), "peek must not consume");
    assert_eq!(p.read_char(), Some('\u{FFFD}'));
    assert_eq!(p.peek_char(), Some('z'));
    assert_eq!(p.read_char(), Some('z'));
    assert_eq!(p.read_char(), None);
}

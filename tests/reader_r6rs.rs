//! Lexical regression tests for the R6RS reader mode.
//!
//! R5RS mode must stay byte-for-byte compatible with the historical reader
//! (case folding, permissive escapes, `|` as an ordinary symbol character),
//! so each R6RS feature gets a paired "R5RS still does the old thing" check
//! wherever the two dialects disagree.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;
use scheme_rs::reader::{
    self, read_all, read_all_strict, read_all_with, read_datum, ReadError, ReadOptions, StrSource,
};
use scheme_rs::value::Value;

fn r6rs(src: &str) -> Value {
    let mut forms =
        read_all_with(src, ReadOptions::for_dialect(Dialect::R6rs)).unwrap_or_else(|e| {
            panic!("R6RS read of {:?} failed: {:?}", src, e);
        });
    assert_eq!(forms.len(), 1, "expected exactly one datum from {:?}", src);
    forms.remove(0)
}

fn r6rs_all(src: &str) -> Vec<Value> {
    read_all_with(src, ReadOptions::for_dialect(Dialect::R6rs))
        .unwrap_or_else(|e| panic!("R6RS read of {:?} failed: {:?}", src, e))
}

fn r6rs_err(src: &str) -> String {
    match read_all_with(src, ReadOptions::for_dialect(Dialect::R6rs)) {
        Err(ReadError::Msg(m)) => m,
        _ => panic!("expected a read error from {:?}", src),
    }
}

fn shown(v: &Value) -> String {
    write_to_string(v)
}

fn assert_char(src: &str, expected: char) {
    assert_eq!(
        shown(&r6rs(src)),
        shown(&Value::Char(expected)),
        "src {:?}",
        src
    );
}

// ---------------------------------------------------------------------------
// R5RS mode is unchanged

#[test]
fn r5rs_still_folds_case() {
    assert_eq!(shown(&read_all("(Foo)").unwrap()[0]), "(foo)");
    let env = standard_env_with(Dialect::R5rs);
    let v = eval_str("(define Foo 41) (+ foo 1)", &env).unwrap();
    assert_eq!(shown(&v), "42");
}

#[test]
fn r5rs_still_accepts_legacy_char_names_and_escapes() {
    assert_eq!(
        shown(&read_all(r"#\SPACE").unwrap()[0]),
        shown(&Value::Char(' '))
    );
    assert_eq!(
        shown(&read_all(r"#\NULL").unwrap()[0]),
        shown(&Value::Char('\0'))
    );
    // Unknown escapes are permissive in R5RS: "\a" is just "a".
    assert_eq!(
        shown(&read_all(r#""\a""#).unwrap()[0]),
        shown(&Value::Str(std::rc::Rc::new(std::cell::RefCell::new(
            "a".to_string()
        ))))
    );
    // `|` is an ordinary symbol character in R5RS.
    assert_eq!(shown(&read_all("|foo|").unwrap()[0]), "|foo|");
    // `#\nul` is not an R5RS name.
    assert!(matches!(read_all(r"#\nul"), Err(ReadError::Msg(_))));
}

// ---------------------------------------------------------------------------
// R6RS mode

#[test]
fn r6rs_identifiers_are_case_sensitive() {
    assert_eq!(shown(&r6rs("(Foo)")), "(Foo)");
    let env = standard_env_with(Dialect::R6rs);
    let v = eval_str("(define Foo 41) (+ Foo 1)", &env).unwrap();
    assert_eq!(shown(&v), "42");
    assert!(
        eval_str("foo", &env).is_err(),
        "lowercase foo must stay unbound"
    );
}

#[test]
fn r6rs_character_names() {
    assert_char(r"#\nul", '\0');
    assert_char(r"#\alarm", '\u{7}');
    assert_char(r"#\backspace", '\u{8}');
    assert_char(r"#\linefeed", '\n');
    assert_char(r"#\esc", '\u{1b}');
    assert_char(r"#\delete", '\u{7f}');
    assert_char(r"#\λ", 'λ');
}

#[test]
fn r6rs_hex_character_literals() {
    assert_char(r"#\x41", 'A');
    assert_char(r"#\xff", '\u{ff}');
    assert_char(r"#\x00A0", '\u{a0}');
    assert_char(r"#\x00006587", '\u{6587}');
    // A bare `#\x` is the character x when delimited.
    assert_char(r"#\x", 'x');
}

#[test]
fn r6rs_bad_character_literals_are_errors() {
    assert!(r6rs_err(r"#\Alarm").contains("unknown character name"));
    assert!(r6rs_err(r"#\alert").contains("unknown character name"));
    assert!(r6rs_err(r"#\alarmx").contains("unknown character name"));
    assert!(r6rs_err(r"#\x0001z").contains("unknown character name"));
    assert!(r6rs_err(r"#\xD800").contains("bad character"));
    assert!(r6rs_err(r"#\x00110000").contains("bad character"));
    // A single-character literal must be delimited.
    assert!(matches!(
        read_all_with(r"#\(x)", ReadOptions::for_dialect(Dialect::R6rs)),
        Err(ReadError::Msg(_))
    ));
}

#[test]
fn r6rs_x_and_hex_are_distinguished_by_what_follows() {
    let forms = r6rs_all(r"#\x ff");
    assert_eq!(forms.len(), 2);
    assert_eq!(shown(&forms[0]), shown(&Value::Char('x')));
    assert_eq!(shown(&forms[1]), "ff");
    let forms = r6rs_all(r"#\x (ff)");
    assert_eq!(shown(&forms[0]), shown(&Value::Char('x')));
    assert_eq!(shown(&forms[1]), "(ff)");
}

#[test]
fn r6rs_string_escapes() {
    let v = r6rs(r##""\a\b\t\n\v\f\r\"\\""##);
    let s = match &v {
        Value::Str(s) => s.borrow().clone(),
        other => panic!("expected string, got {}", shown(other)),
    };
    assert_eq!(s, "\u{7}\u{8}\t\n\u{b}\u{c}\r\"\\");
}

#[test]
fn r6rs_hex_string_escape() {
    let v = r6rs(r##""\x41;Z""##);
    match v {
        Value::Str(s) => assert_eq!(&*s.borrow(), "AZ"),
        other => panic!("expected string, got {}", shown(&other)),
    }
}

#[test]
fn r6rs_string_line_continuation() {
    // Backslash, newline, intraline whitespace: all removed.
    let src = "\"a\\\n   b\"";
    let v = r6rs(src);
    match v {
        Value::Str(s) => assert_eq!(&*s.borrow(), "ab"),
        other => panic!("expected string, got {}", shown(&other)),
    }
}

#[test]
fn r6rs_block_comments_nest() {
    assert_eq!(shown(&r6rs("#| a #| b |# c |# 42")), "42");
}

#[test]
fn r6rs_datum_comments() {
    assert_eq!(shown(&r6rs("(1 #;2 3)")), "(1 3)");
    assert_eq!(shown(&r6rs("#; (a b) 7")), "7");
    assert_eq!(shown(&r6rs("(1 #;(2 #;3 4) 5)")), "(1 5)");
}

#[test]
fn r6rs_brackets_are_list_delimiters() {
    assert_eq!(shown(&r6rs("[1 2]")), "(1 2)");
    assert_eq!(shown(&r6rs("(a [b c] d)")), "(a (b c) d)");
}

#[test]
fn r6rs_syntax_quoting() {
    assert_eq!(shown(&r6rs("#'x")), "(syntax x)");
    assert_eq!(shown(&r6rs("#`x")), "(quasisyntax x)");
    assert_eq!(shown(&r6rs("#,x")), "(unsyntax x)");
    assert_eq!(shown(&r6rs("#,@x")), "(unsyntax-splicing x)");
}

#[test]
fn r6rs_bar_identifiers() {
    assert_eq!(shown(&r6rs("|foo bar|")), "foo bar");
    assert_eq!(shown(&r6rs(r"|a\x41;b|")), "aAb");
    assert_eq!(shown(&r6rs("|Foo|")), "Foo");
}

#[test]
fn r6rs_inf_and_nan_literals() {
    match r6rs("+inf.0") {
        Value::Real(f) => assert!(f.is_infinite() && f > 0.0),
        other => panic!("expected real, got {}", shown(&other)),
    }
    match r6rs("-inf.0") {
        Value::Real(f) => assert!(f.is_infinite() && f < 0.0),
        other => panic!("expected real, got {}", shown(&other)),
    }
    match r6rs("+nan.0") {
        Value::Real(f) => assert!(f.is_nan()),
        other => panic!("expected real, got {}", shown(&other)),
    }
}

#[test]
fn r6rs_program_directive() {
    let (dialect, forms) = reader::read_program("#!r6rs (Foo)", Dialect::R5rs).unwrap();
    assert_eq!(dialect, Dialect::R6rs);
    assert_eq!(shown(&forms[0]), "(Foo)");

    // Only at the start, and only once.
    assert!(reader::read_program("1 #!r6rs", Dialect::R5rs).is_err());
    assert!(reader::read_program("#!r6rs #!r6rs 1", Dialect::R5rs).is_err());

    // Runtime `read` does not accept directives.
    assert!(read_all_strict("#!r6rs 1").is_err());
    let mut src = StrSource::new("#!r6rs");
    assert!(read_datum(&mut src).is_err());
}

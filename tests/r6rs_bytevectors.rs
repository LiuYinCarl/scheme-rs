//! R6RS bytevector tests (R6RS 11.9).
//!
//! The vendored suites exercise these through the report examples; this file
//! pins the primitives directly, including the signed/unsigned conventions
//! and endianness handling that are easy to get subtly wrong.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, e),
    }
}

fn ev_err(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Err(e) => e.to_string(),
        Ok(v) => panic!(
            "expected an error for {:?}, got {}",
            src,
            write_to_string(&v)
        ),
    }
}

#[test]
fn literal_and_constructors() {
    assert_eq!(ev("#vu8(2 24 123)"), "#vu8(2 24 123)");
    assert_eq!(ev("'#vu8()"), "#vu8()");
    assert_eq!(ev("(bytevector 1 2 3)"), "#vu8(1 2 3)");
    assert_eq!(ev("(make-bytevector 3 7)"), "#vu8(7 7 7)");
    assert_eq!(ev("(make-bytevector 2)"), "#vu8(0 0)");
    assert_eq!(ev("(bytevector-length #vu8(1 2 3))"), "3");
    assert_eq!(ev("(bytevector? #vu8())"), "#t");
    assert_eq!(ev("(bytevector? 3)"), "#f");
    assert_eq!(
        ev("(bytevector=? #vu8(1 2) (u8-list->bytevector '(1 2)))"),
        "#t"
    );
    assert_eq!(ev("(bytevector=? #vu8(1 2) #vu8(1 3))"), "#f");
    // R6RS fill is an octet in either sign convention.
    assert_eq!(ev("(bytevector-u8-ref (make-bytevector 1 -127) 0)"), "129");
    assert_eq!(ev("(bytevector-s8-ref (make-bytevector 1 -127) 0)"), "-127");
}

#[test]
fn copy_fill_and_equal() {
    assert_eq!(
        ev("(let ((b (u8-list->bytevector '(1 2 3 4 5 6 7 8)))) \
              (bytevector-copy! b 0 b 3 4) \
              (bytevector->u8-list b))"),
        "(1 2 3 1 2 3 4 8)"
    );
    assert_eq!(
        ev("(let ((b (make-bytevector 4 0))) \
              (bytevector-fill! b 9) \
              (bytevector->u8-list b))"),
        "(9 9 9 9)"
    );
    assert_eq!(ev("(bytevector-copy #vu8(1 2 3 4) 1 3)"), "#vu8(2 3)");
    assert_eq!(ev("(bytevector-copy #vu8(1 2 3))"), "#vu8(1 2 3)");
}

#[test]
fn octet_refs_and_sets() {
    assert_eq!(ev("(bytevector-u8-ref #vu8(1 255) 1)"), "255");
    assert_eq!(ev("(bytevector-s8-ref #vu8(255) 0)"), "-1");
    assert_eq!(
        ev("(let ((b (make-bytevector 2 0))) \
              (bytevector-u8-set! b 1 246) \
              (bytevector->u8-list b))"),
        "(0 246)"
    );
    assert_eq!(
        ev("(let ((b (make-bytevector 1 0))) \
              (bytevector-s8-set! b 0 -126) \
              (bytevector-s8-ref b 0))"),
        "-126"
    );
}

#[test]
fn corpus_octet_conventions() {
    // r6rs-lib.scm "bv 1"/"bv 2"
    assert_eq!(
        ev(
            "(let ((b1 (make-bytevector 16 -127)) (b2 (make-bytevector 16 255))) \
              (list (bytevector-s8-ref b1 0) (bytevector-u8-ref b1 0) \
                    (bytevector-s8-ref b2 0) (bytevector-u8-ref b2 0)))"
        ),
        "(-127 129 -1 255)"
    );
    // r6rs-lib.scm "bv 3"/"bv 4"
    assert_eq!(
        ev("(let ((b (make-bytevector 16 -127))) \
              (bytevector-s8-set! b 0 -126) \
              (bytevector-u8-set! b 1 246) \
              (list (bytevector-s8-ref b 0) (bytevector-u8-ref b 0) \
                    (bytevector-s8-ref b 1) (bytevector-u8-ref b 1)))"),
        "(-126 130 -10 246)"
    );
}

#[test]
fn uint_sint_general() {
    assert_eq!(
        ev("(let ((b (make-bytevector 16 0))) \
              (bytevector-uint-set! b 0 (- (expt 2 128) 3) (endianness little) 16) \
              (list (bytevector-uint-ref b 0 (endianness little) 16) \
                    (bytevector-sint-ref b 0 (endianness little) 16)))"),
        "(340282366920938463463374607431768211453 -3)"
    );
    assert_eq!(
        ev("(let ((b (make-bytevector 16 0))) \
              (bytevector-sint-set! b 0 -3 (endianness big) 16) \
              (bytevector-uint-ref b 0 (endianness big) 16))"),
        "340282366920938463463374607431768211453"
    );
    assert_eq!(
        ev(
            "(let ((b (u8-list->bytevector '(255 255 255 255 255 255 255 255)))) \
              (bytevector-sint-ref b 0 (endianness big) 8))"
        ),
        "-1"
    );
}

#[test]
fn fixed_width_refs() {
    assert_eq!(
        ev("(let ((b (make-bytevector 2 0))) \
              (bytevector-u16-set! b 0 12345 (endianness little)) \
              (list (bytevector-u16-ref b 0 (endianness little)) \
                    (bytevector-u16-ref b 0 (endianness big))))"),
        "(12345 14640)"
    );
    assert_eq!(
        ev("(let ((b (make-bytevector 2 0))) \
              (bytevector-u16-native-set! b 0 12345) \
              (bytevector-u16-native-ref b 0))"),
        "12345"
    );
    assert_eq!(
        ev("(bytevector-s16-ref (u8-list->bytevector '(255 253)) 0 (endianness little))"),
        "-513"
    );
    assert_eq!(
        ev("(let ((b (make-bytevector 4 0))) \
              (bytevector-s32-set! b 0 -33554433 (endianness little)) \
              (bytevector-s32-ref b 0 (endianness little)))"),
        "-33554433"
    );
    assert_eq!(
        ev("(let ((b (make-bytevector 8 0))) \
              (bytevector-u64-set! b 0 18302628885633695743 (endianness big)) \
              (bytevector-u64-ref b 0 (endianness big)))"),
        "18302628885633695743"
    );
}

#[test]
fn list_conversions() {
    assert_eq!(ev("(bytevector->u8-list #vu8(1 2 255))"), "(1 2 255)");
    assert_eq!(
        ev("(bytevector->uint-list #vu8(1 2 3 4) (endianness big) 2)"),
        "(258 772)"
    );
    assert_eq!(
        ev("(bytevector->sint-list #vu8(255 254) (endianness big) 2)"),
        "(-2)"
    );
    assert_eq!(
        ev("(uint-list->bytevector '(258 772) (endianness big) 2)"),
        "#vu8(1 2 3 4)"
    );
    assert_eq!(
        ev("(sint-list->bytevector '(-2) (endianness big) 2)"),
        "#vu8(255 254)"
    );
}

#[test]
fn range_and_type_errors() {
    assert!(ev_err("(bytevector-u8-ref #vu8(1) 1)").contains("out of bounds"));
    assert!(ev_err("(bytevector-u8-ref #vu8(1) -1)").contains("bad index"));
    assert!(ev_err("(bytevector-u8-set! #vu8(1) 0 256)").contains("not an octet"));
    assert!(ev_err("(make-bytevector 2 -129)").contains("fill not in"));
    assert!(
        ev_err("(bytevector-uint-set! (make-bytevector 2 0) 0 65536 (endianness big) 2)")
            .contains("does not fit")
    );
    assert!(
        ev_err("(bytevector-sint-set! (make-bytevector 2 0) 0 32768 (endianness big) 2)")
            .contains("does not fit")
    );
    assert!(
        ev_err("(bytevector->uint-list #vu8(1 2 3) (endianness big) 2)").contains("not a multiple")
    );
    assert!(ev_err("(bytevector-uint-ref #vu8(1) 0 (endianness big) 0)").contains("positive"));
}

#[test]
fn ieee_754_accessors() {
    assert_eq!(
        ev("(bytevector-ieee-single-ref #vu8(63 128 0 0) 0 (endianness big))"),
        "1.0"
    );
    assert_eq!(
        ev("(bytevector-ieee-double-ref #vu8(63 240 0 0 0 0 0 0) 0 (endianness big))"),
        "1.0"
    );
    assert_eq!(
        ev("(let ((b (make-bytevector 8 0)))
              (bytevector-ieee-double-set! b 0 1.5 (endianness little))
              (bytevector-ieee-double-ref b 0 (endianness little)))"),
        "1.5"
    );
    // Native variants round-trip too.
    assert_eq!(
        ev("(let ((b (make-bytevector 4 0)))
              (bytevector-ieee-single-native-set! b 0 2.5)
              (bytevector-ieee-single-native-ref b 0))"),
        "2.5"
    );
}

#[test]
fn string_unicode_conversions() {
    assert_eq!(ev("(utf8->string (string->utf8 \"héllo\"))"), "\"héllo\"");
    assert_eq!(
        ev("(let ((b (string->utf8 \"abc\"))) (list (bytevector-length b) (bytevector-u8-ref b 0)))"),
        "(3 97)"
    );
    assert_eq!(
        ev("(utf16->string (string->utf16 \"abc\") (endianness big))"),
        "\"abc\""
    );
    assert_eq!(
        ev("(utf16->string (string->utf16 \"abc\" (endianness little)) (endianness little))"),
        "\"abc\""
    );
    assert_eq!(
        ev("(utf32->string (string->utf32 \"λμ\") (endianness big))"),
        "\"λμ\""
    );
    // A UTF-16 BOM selects the byte order when endianness-mandatory? is false.
    assert_eq!(
        ev("(utf16->string (bytevector 255 254 97 0) (endianness big))"),
        "\"a\""
    );
}

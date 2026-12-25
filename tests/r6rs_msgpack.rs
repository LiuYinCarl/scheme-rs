//! Runs the third-party r6rs-msgpack library (`tests/scm/r6rs/upstream-msgpack`).
//!
//! This is a real, non-trivial R6RS library: it leans on `syntax-case`,
//! `define-syntax`, `datum->syntax`, `eval`/`environment`, bytevectors and
//! bitwise operations, so it exercises a lot of the R6RS implementation.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::library;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let dir = format!(
        "{}/tests/scm/r6rs/upstream-msgpack",
        env!("CARGO_MANIFEST_DIR")
    );
    let env = standard_env_with(Dialect::R6rs);
    library::add_search_dir(&env, dir.into());
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!(
            "msgpack eval failed for {:?}: {}",
            src,
            scheme_rs::error::strip(&e)
        ),
    }
}

#[test]
fn pack_exact_encodings() {
    // Values taken from upstream's own test suite (which we can reproduce
    // without its SRFI-78 harness).
    assert_eq!(ev("(import (msgpack)) (pack #t)"), "#vu8(195)");
    assert_eq!(ev("(import (msgpack)) (pack #f)"), "#vu8(194)");
    assert_eq!(ev("(import (msgpack)) (pack 0)"), "#vu8(0)");
    assert_eq!(ev("(import (msgpack)) (pack 127)"), "#vu8(127)");
    assert_eq!(ev("(import (msgpack)) (pack 128)"), "#vu8(204 128)");
    assert_eq!(ev("(import (msgpack)) (pack #x1020)"), "#vu8(205 16 32)");
    assert_eq!(
        ev("(import (msgpack)) (pack #x1020304050)"),
        "#vu8(207 0 0 0 16 32 48 64 80)"
    );
    assert_eq!(
        ev("(import (msgpack)) (pack #xFFFFFFFF)"),
        "#vu8(206 255 255 255 255)"
    );
    assert_eq!(ev("(import (msgpack)) (pack #x-8000)"), "#vu8(209 128 0)");
    assert_eq!(
        ev("(import (msgpack)) (pack 3.14)"),
        "#vu8(203 64 9 30 184 81 235 133 31)"
    );
    assert_eq!(
        ev("(import (msgpack)) (pack \"abc\")"),
        "#vu8(163 97 98 99)"
    );
    assert_eq!(ev("(import (msgpack)) (pack '#(20))"), "#vu8(145 20)");
}

#[test]
fn unpack_exact_bytes() {
    assert_eq!(ev("(import (msgpack)) (unpack #vu8(1))"), "1");
    assert_eq!(ev("(import (msgpack)) (unpack #vu8(0 1) 1)"), "1");
    assert_eq!(ev("(import (msgpack)) (unpack #vu8(#xCC 128))"), "128");
    assert_eq!(
        ev("(import (msgpack)) (unpack #vu8(#xCD #x10 #x20))"),
        "4128"
    );
    assert_eq!(ev("(import (msgpack)) (unpack #vu8(#xFF))"), "-1");
    assert_eq!(ev("(import (msgpack)) (unpack #vu8(#xE0))"), "-32");
}

#[test]
fn pack_unpack_round_trip() {
    let src = "
      (import (rnrs) (msgpack))
      (define (rt x) (unpack (pack x)))
      (for-all (lambda (v) (equal? v (rt v)))
               (list 42 1000000 -1000 4.5 \"hello\"
                     '#(1 \"x\" 2.5) #vu8(1 2 3)
                     '((1 . 2) (3 . 4)) '() #t #f))";
    assert_eq!(ev(src), "#t");
}

#[test]
fn pack_size_matches_the_encoded_length() {
    let src = "
      (import (rnrs) (msgpack))
      (for-all (lambda (v) (= (pack-size v) (bytevector-length (pack v))))
               (list 42 -1000 3.14 \"hello\" '#(1 2 3) #vu8(1 2 3)
                     '((1 . 2)) '() #t #f))";
    assert_eq!(ev(src), "#t");
}

#[test]
fn user_extension_packers() {
    // `define-ext-pack`/`define-ext-unpack` are syntax-case macros; this is
    // upstream's own extension example.
    let src = "
      (import (rnrs) (msgpack))
      (define-record-type ext (fields a))
      (define-ext-pack (ext? #x01 m)
        (let ((bv (make-bytevector 1)))
          (bytevector-u8-set! bv 0 (ext-a m))
          bv))
      (define-ext-unpack (#x01 bv)
        (make-ext (bytevector-u8-ref bv 0)))
      (ext-a (unpack (pack (make-ext 42))))";
    assert_eq!(ev(src), "42");
}

//! R6RS `(rnrs io ports)` additions: bytevector ports, character/octet
//! accessors, transcoders and `call-with-port`.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let env = standard_env_with(Dialect::R6rs);
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!("eval failed for {:?}: {}", src, scheme_rs::error::strip(&e)),
    }
}

#[test]
fn bytevector_input_port_octets() {
    let src = "
      (define p (open-bytevector-input-port #vu8(1 2 3)))
      (list (get-u8 p) (lookahead-u8 p) (get-u8 p) (get-u8 p) (get-u8 p)
            (eof-object? (get-u8 p)))";
    assert_eq!(ev(src), "(1 2 2 3 #<eof> #t)");
}

#[test]
fn bytevector_port_decodes_characters() {
    // 0xCE 0xBB is UTF-8 for λ.
    let src = "
      (define p (open-bytevector-input-port #vu8(#xCE #xBB)))
      (list (lookahead-char p) (get-char p) (eof-object? (get-char p)))";
    assert_eq!(ev(src), "(#\\λ #\\λ #t)");
}

#[test]
fn invalid_utf8_raises_i_o_condition() {
    let src = "
      (guard (c ((i/o-error? c) 'i/o)) 
        (lookahead-char (open-bytevector-input-port #vu8(#xFC #x80 #x80))))";
    assert_eq!(ev(src), "i/o");
}

#[test]
fn bytevector_output_port() {
    let src = "
      (call-with-values
        (lambda () (open-bytevector-output-port))
        (lambda (p extract)
          (put-u8 p 1)
          (put-bytevector p #vu8(2 3))
          (put-string p \"ab\")
          (extract)))";
    assert_eq!(ev(src), "#vu8(1 2 3 97 98)");
}

#[test]
fn string_port_readers() {
    let src = "
      (define p (open-string-input-port \"hero\"))
      (list (get-string-n p 2) (get-char p) (port-eof? p) (get-char p)
            (port-eof? p))";
    assert_eq!(ev(src), "(\"he\" #\\r #f #\\o #t)");
}

#[test]
fn transcoders_and_port_transcoder() {
    assert_eq!(ev("(transcoder? (native-transcoder))"), "#t");
    assert_eq!(ev("(transcoder? (make-transcoder (utf-8-codec)))"), "#t");
    assert_eq!(ev("(transcoder? 5)"), "#f");
    let src = "
      (define p (transcoded-port (open-string-input-port \"x\")
                                 (native-transcoder)))
      (transcoder? (port-transcoder p))";
    assert_eq!(ev(src), "#t");
}

#[test]
fn port_kind_predicates_and_options() {
    assert_eq!(
        ev("(binary-port? (open-bytevector-input-port #vu8()))"),
        "#t"
    );
    assert_eq!(ev("(textual-port? (open-string-input-port \"\"))"), "#t");
    // `(file-options ...)` is an enum set over the file-options universe.
    assert_eq!(
        ev("(enum-set-member? 'no-create (file-options no-create no-fail))"),
        "#t"
    );
    assert_eq!(
        ev("(enum-set-member? 'no-truncate (file-options no-create))"),
        "#f"
    );
    assert_eq!(ev("(buffer-mode block)"), "block");
    assert_eq!(ev("(eol-style lf)"), "lf");
}

#[test]
fn call_with_port_closes_the_port() {
    let src = "
      (define p (open-string-input-port \"abc\"))
      (call-with-port p (lambda (q) (get-char q)))";
    assert_eq!(ev(src), "#\\a");
    let src = "
      (define p (open-string-input-port \"abc\"))
      (call-with-port p (lambda (q) q))
      (get-char p)";
    // The port was closed; reading returns the eof object rather than crashing.
    assert_eq!(ev(src), "#<eof>");
}

#[test]
fn file_input_port_with_transcoder() {
    std::fs::create_dir_all("target/tmp").unwrap();
    let path = format!("target/tmp/r6rs-io-{}.scm", std::process::id());
    std::fs::write(&path, "(1 2) foo").unwrap();
    let src = format!(
        "(define p (open-file-input-port \"{}\" (file-options) (buffer-mode block) (native-transcoder)))
         (list (get-datum p) (get-datum p))",
        path
    );
    assert_eq!(ev(&src), "((1 2) foo)");
}

#[test]
fn line_and_bulk_readers() {
    assert_eq!(
        ev("(get-line (open-string-input-port \"hello\\nworld\\n\"))"),
        "\"hello\""
    );
    assert_eq!(
        ev("(get-string-all (open-string-input-port \"a\\nb\"))"),
        "\"a\\nb\""
    );
    assert_eq!(
        ev("(eof-object? (get-string-all (open-string-input-port \"\")))"),
        "#t"
    );
    assert_eq!(
        ev("(let ((p (open-bytevector-input-port #vu8(1 2 3)))) (bytevector->u8-list (get-bytevector-all p)))"),
        "(1 2 3)"
    );
    // get-string-n! writes into an existing string and returns the count.
    assert_eq!(
        ev("(let ((s (make-string 3 #\\x)))
              (list (get-string-n! (open-string-input-port \"ab\") s 0 3) s))"),
        "(2 \"abx\")"
    );
}

#[test]
fn output_ports_and_transcoders() {
    assert_eq!(
        ev("(call-with-string-output-port (lambda (p) (display \"xy\" p)))"),
        "\"xy\""
    );
    assert_eq!(
        ev("(call-with-bytevector-output-port (lambda (p) (put-u8 p 65) (put-u8 p 66)))"),
        "#vu8(65 66)"
    );
    assert_eq!(
        ev("(transcoder-codec (make-transcoder (utf-8-codec) (eol-style none)))"),
        "utf-8-codec"
    );
    assert_eq!(
        ev("(transcoder-error-handling-mode (make-transcoder (utf-8-codec)))"),
        "replace"
    );
    assert_eq!(ev("(buffer-mode? (buffer-mode block))"), "#t");
    assert_eq!(
        ev("(bytevector->string (string->bytevector \"hé\" (native-transcoder)) (native-transcoder))"),
        "\"hé\""
    );
    assert_eq!(ev("(input-port? (standard-input-port))"), "#t");
}

#[test]
fn port_positions_on_string_and_bytevector_ports() {
    assert_eq!(
        ev("(let ((p (open-string-input-port \"abc\")))
              (get-char p)
              (list (port-has-port-position? p) (port-position p)))"),
        "(#t 1)"
    );
    assert_eq!(
        ev("(let ((p (open-bytevector-input-port #vu8(1 2 3))))
              (get-u8 p)
              (set-port-position! p 2)
              (get-u8 p))"),
        "3"
    );
    assert_eq!(
        ev("(port-has-set-port-position!? (open-string-input-port \"x\"))"),
        "#t"
    );
}

#[test]
fn file_input_output_port_round_trips() {
    std::fs::create_dir_all("target/tmp").unwrap();
    let path = format!("target/tmp/r6rs-inout-{}.txt", std::process::id());
    let src = format!(
        "(define p (open-file-input/output-port \"{}\" (file-options) (buffer-mode block) (native-transcoder)))
         (put-string p \"hello\")
         (flush-output-port p)
         (set-port-position! p 0)
         (let ((s (get-line p))) (close-port p) s)",
        path
    );
    assert_eq!(ev(&src), "\"hello\"");
}

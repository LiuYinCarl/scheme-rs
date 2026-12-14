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
    // 0xCE 0xBB is UTF-8 for λ. A bytevector port is binary until a
    // transcoder is attached (report §8.3).
    let src = "
      (define p (open-bytevector-input-port #vu8(#xCE #xBB) (native-transcoder)))
      (list (lookahead-char p) (get-char p) (eof-object? (get-char p)))";
    assert_eq!(ev(src), "(#\\λ #\\λ #t)");
    let src = "
      (guard (c ((assertion-violation? c) 'assertion))
        (lookahead-char (open-bytevector-input-port #vu8(#xCE #xBB))))";
    assert_eq!(ev(src), "assertion");
}

#[test]
fn invalid_utf8_raises_i_o_condition() {
    let src = "
      (guard (c ((i/o-decoding-error? c) 'i/o)) 
        (lookahead-char
          (open-bytevector-input-port #vu8(#xFC #x80 #x80)
            (make-transcoder (utf-8-codec) (eol-style none) (error-handling-mode raise)))))";
    assert_eq!(ev(src), "i/o");
}

#[test]
fn bytevector_output_port() {
    // Binary output: put-u8/put-bytevector on a bare port.
    let src = "
      (call-with-values
        (lambda () (open-bytevector-output-port))
        (lambda (p extract)
          (put-u8 p 1)
          (put-bytevector p #vu8(2 3))
          (extract)))";
    assert_eq!(ev(src), "#vu8(1 2 3)");
    // Textual output through a transcoder: put-string encodes to bytes.
    let src = "
      (call-with-values
        (lambda () (open-bytevector-output-port (native-transcoder)))
        (lambda (p extract)
          (put-string p \"ab\")
          (extract)))";
    assert_eq!(ev(src), "#vu8(97 98)");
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
      (define p (transcoded-port (open-bytevector-input-port #vu8(#xE9 #x82))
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

#[test]
fn codecs_round_trip() {
    // latin-1: one byte per char.
    assert_eq!(
        ev(
            "(bytevector->string (string->bytevector \"hé\" (make-transcoder (latin-1-codec)))
                                (make-transcoder (latin-1-codec)))"
        ),
        "\"hé\""
    );
    // utf-16 input detects the byte-order mark.
    assert_eq!(
        ev("(bytevector->string #vu8(#xFE #xFF #x00 #x68 #x00 #xE9)
                                (make-transcoder (utf-16-codec)))"),
        "\"hé\""
    );
    assert_eq!(
        ev("(bytevector->string #vu8(#xFF #xFE #x68 #x00 #xE9 #x00)
                                (make-transcoder (utf-16-codec)))"),
        "\"hé\""
    );
    // utf-8 remains the default for (native-transcoder).
    assert_eq!(
        ev("(bytevector->string (string->bytevector \"hé\" (native-transcoder)) (native-transcoder))"),
        "\"hé\""
    );
}

#[test]
fn error_handling_modes_apply_to_encoding() {
    assert_eq!(
        ev("(bytevector->u8-list (string->bytevector \"aλ\" (make-transcoder (latin-1-codec) (eol-style none) (error-handling-mode replace))))"),
        "(97 63)"
    );
    assert_eq!(
        ev("(bytevector->u8-list (string->bytevector \"aλ\" (make-transcoder (latin-1-codec) (eol-style none) (error-handling-mode ignore))))"),
        "(97)"
    );
    assert_eq!(
        ev("(guard (c ((i/o-encoding-error? c) (char->integer (i/o-encoding-error-char c))))
              (string->bytevector \"aλ\" (make-transcoder (latin-1-codec) (eol-style none) (error-handling-mode raise))))"),
        "955"
    );
}

#[test]
fn error_handling_modes_apply_to_decoding() {
    // replace: U+FFFD for the invalid leading byte.
    assert_eq!(
        ev("(let ((p (open-bytevector-input-port #vu8(#xFC #x68 #x69)
                      (make-transcoder (utf-8-codec) (eol-style none) (error-handling-mode replace)))))
              (let ((first (get-char p)) (rest (get-string-all p)))
                (list (char->integer first) rest)))"),
        "(65533 \"hi\")"
    );
    // ignore: the invalid byte vanishes.
    assert_eq!(
        ev(
            "(get-string-all (open-bytevector-input-port #vu8(#xFC #x68 #x69)
                  (make-transcoder (utf-8-codec) (eol-style none) (error-handling-mode ignore))))"
        ),
        "\"hi\""
    );
}

#[test]
fn eol_styles_translate_line_endings() {
    // Input: any non-`none` style recognizes all line-ending encodings.
    assert_eq!(
        ev("(get-string-all (open-bytevector-input-port
                  (string->bytevector \"a\\r\\nb\\rc\\x85;d\\x2028;\"
                                      (make-transcoder (utf-8-codec) (eol-style none)))
                  (make-transcoder (utf-8-codec) (eol-style crlf))))"),
        "\"a\\nb\\nc\\nd\\n\""
    );
    // Output: \n is encoded per the transcoder's eol style.
    assert_eq!(
        ev("(bytevector->u8-list (string->bytevector \"a\\nb\"
                                (make-transcoder (utf-8-codec) (eol-style crlf))))"),
        "(97 13 10 98)"
    );
    // none and lf are equivalent on output.
    assert_eq!(
        ev("(bytevector->u8-list (string->bytevector \"a\\nb\"
                                (make-transcoder (utf-8-codec) (eol-style none))))"),
        "(97 10 98)"
    );
}

#[test]
fn file_options_control_output_opening() {
    std::fs::create_dir_all("target/tmp").unwrap();
    let base = format!("target/tmp/r6rs-fileopt-{}", std::process::id());

    // Default on an existing file: &i/o-file-already-exists.
    std::fs::write(&base, "keep").unwrap();
    let src = format!(
        "(guard (c ((i/o-file-already-exists-error? c) (i/o-error-filename c)))
           (open-file-output-port \"{}\" (file-options)))",
        base
    );
    assert_eq!(ev(&src), format!("\"{}\"", base));

    // no-fail: existing file is truncated.
    let src = format!(
        "(define p (open-file-output-port \"{}\" (file-options no-fail) (buffer-mode block) (native-transcoder)))
         (put-string p \"x\")
         (close-port p)
         (call-with-input-file \"{}\" get-string-all)",
        base, base
    );
    assert_eq!(ev(&src), "\"x\"");

    // no-truncate: existing content survives, position at the beginning.
    std::fs::write(&base, "keep").unwrap();
    let src = format!(
        "(define p (open-file-output-port \"{}\" (file-options no-fail no-truncate) (buffer-mode block) (native-transcoder)))
         (put-string p \"X\")
         (close-port p)
         (call-with-input-file \"{}\" get-string-all)",
        base, base
    );
    assert_eq!(ev(&src), "\"Xeep\"");

    // no-create on a missing file: &i/o-file-does-not-exist.
    let missing = format!("{}-missing", base);
    let _ = std::fs::remove_file(&missing);
    let src = format!(
        "(guard (c ((i/o-file-does-not-exist-error? c) 'noent))
           (open-file-output-port \"{}\" (file-options no-create)))",
        missing
    );
    assert_eq!(ev(&src), "noent");

    // Input on a missing file: &i/o-file-does-not-exist with the filename.
    let src = format!(
        "(guard (c ((i/o-file-does-not-exist-error? c) (i/o-error-filename c)))
           (open-file-input-port \"{}\"))",
        missing
    );
    assert_eq!(ev(&src), format!("\"{}\"", missing));

    let _ = std::fs::remove_file(&base);
}

#[test]
fn transcoded_ports_report_kind() {
    // A bytevector port with a transcoder is textual; without one, binary.
    assert_eq!(
        ev("(list (binary-port? (open-bytevector-input-port #vu8()))
                  (textual-port? (open-bytevector-input-port #vu8() (native-transcoder))))"),
        "(#t #t)"
    );
}

#[test]
fn custom_textual_input_port() {
    let src = "
      (define pos 0)
      (define data \"abc\")
      (define p (make-custom-textual-input-port
                  \"src\"
                  (lambda (str start count)
                    (let ((n (min count (- (string-length data) pos))))
                      (do ((i 0 (+ i 1))) ((= i n))
                        (string-set! str (+ start i) (string-ref data (+ pos i))))
                      (set! pos (+ pos n))
                      n))))
      (list (get-char p) (get-string-n p 5) (eof-object? (get-char p)))";
    assert_eq!(ev(src), "(#\\a \"bc\" #t)");
}

#[test]
fn custom_binary_input_port() {
    let src = "
      (define pos 0)
      (define data '(1 2 3))
      (define p (make-custom-binary-input-port
                  \"bytes\"
                  (lambda (bv start count)
                    (let ((n (min count (- (length data) pos))))
                      (do ((i 0 (+ i 1))) ((= i n))
                        (bytevector-u8-set! bv (+ start i) (list-ref data (+ pos i))))
                      (set! pos (+ pos n))
                      n))))
      (list (get-u8 p) (bytevector->u8-list (get-bytevector-all p))
            (eof-object? (get-u8 p)) (port-eof? p))";
    assert_eq!(ev(src), "(1 (2 3) #t #t)");
}

#[test]
fn custom_textual_output_port_collects_writes() {
    let src = "
      (define out '())
      (define p (make-custom-textual-output-port
                  \"sink\"
                  (lambda (str start count)
                    (set! out (cons (substring str start (+ start count)) out))
                    count)))
      (display \"hi \" p)
      (write 42 p)
      (put-string p \"!\" 0 1)
      (newline p)
      out";
    assert_eq!(ev(src), "(\"\\n\" \"!\" \"42\" \"hi \")");
}

#[test]
fn custom_binary_output_port_sees_write_calls() {
    let src = "
      (define writes (quote ()))
      (define p (make-custom-binary-output-port
                  \"sink\"
                  (lambda (bv start count)
                    (set! writes (cons (list start count (bytevector->u8-list bv)) writes))
                    count)))
      (put-u8 p 7)
      (put-bytevector p #vu8(1 2 3) 1 2)
      writes";
    assert_eq!(ev(src), "((1 2 (1 2 3)) (0 1 (7)))");
}

#[test]
fn custom_port_positions_and_close() {
    let src = "
      (define saved #f)
      (define closed #f)
      (define p (make-custom-binary-input/output-port
                  \"io\"
                  (lambda (bv start count) 0)
                  (lambda (bv start count) count)
                  (lambda () 42)
                  (lambda (n) (set! saved n))
                  (lambda () (set! closed #t))))
      (list (port-position p)
            (port-has-port-position? p)
            (port-has-set-port-position!? p))";
    assert_eq!(ev(src), "(42 #t #t)");
    let src2 = "
      (define saved #f)
      (define closed #f)
      (define p (make-custom-binary-input/output-port
                  \"io\"
                  (lambda (bv start count) 0)
                  (lambda (bv start count) count)
                  (lambda () 42)
                  (lambda (n) (set! saved n))
                  (lambda () (set! closed #t))))
      (set-port-position! p 7)
      (define r (call-with-port p (lambda (q) 'ok)))
      (list saved r closed)";
    assert_eq!(ev(src2), "(7 ok #t)");
}

#[test]
fn custom_port_eof_tracking() {
    let src = "
      (define pos 0)
      (define p (make-custom-textual-input-port
                  \"one\"
                  (lambda (str start count)
                    (if (= pos 0)
                        (begin (string-set! str start #\\x) (set! pos 1) 1)
                        0))))
      (list (port-eof? p) (get-char p) (eof-object? (get-char p)) (port-eof? p))";
    assert_eq!(ev(src), "(#f #\\x #t #t)");
}

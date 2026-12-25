//! Regression tests for issues found by the three-subagent project review.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use scheme_rs::builtins::{standard_env, standard_env_with};
use scheme_rs::dialect::Dialect;
use scheme_rs::error::EvalError;
use scheme_rs::eval::eval_str;
use scheme_rs::printer::write_to_string;

fn try_eval(src: &str) -> Result<String, EvalError> {
    let env = standard_env_with(Dialect::R6rs);
    let r = catch_unwind(AssertUnwindSafe(|| eval_str(src, &env)));
    match r {
        Ok(Ok(v)) => Ok(write_to_string(&v)),
        Ok(Err(e)) => Err(e),
        Err(_) => panic!("interpreter panicked on {:?}", src),
    }
}

fn ok(src: &str) -> String {
    try_eval(src).unwrap_or_else(|e| panic!("eval failed for {:?}: {}", src, e))
}

#[test]
fn delegated_primitives_report_arity_errors_instead_of_panicking() {
    let cases = [
        "(fixnum?)",
        "(fixnum-width 1)",
        "(flonum?)",
        "(flatan)",
        "(bitwise-not)",
        "(bitwise-if 1 2)",
        "(record?)",
        "(record-constructor-descriptor)",
        "(record-type-descriptor?)",
        "(record-field-mutable? (record-type-descriptor?))",
        "(%%uncaught)",
        "(%%make-compound-condition)",
        "(%%native-hashtable?)",
        "(equal-hash)",
        "(syntax->datum)",
        "(identifier?)",
        "(datum->syntax (syntax x))",
    ];
    for src in cases {
        let res = try_eval(src);
        assert!(res.is_err(), "{:?} unexpectedly succeeded: {:?}", src, res);
        let msg = res.unwrap_err();
        assert!(
            msg.contains("expected") || msg.contains("args"),
            "wrong error for {:?}: {}",
            src,
            msg
        );
    }
}

#[test]
fn define_record_type_bad_sealed_clause_is_syntax_error() {
    let res = try_eval("(define-record-type t (fields) (sealed))");
    assert!(res.is_err());
    let res = try_eval("(define-record-type t (fields) (opaque))");
    assert!(res.is_err());
}

#[test]
fn put_string_and_bytevector_overflow_is_range_error() {
    let env = standard_env_with(Dialect::R6rs);
    let src = "(put-string (open-output-string) \"abc\" 1 18446744073709551615)";
    let r = catch_unwind(AssertUnwindSafe(|| eval_str(src, &env)));
    let err = match r.expect("put-string overflow panicked") {
        Err(e) => e,
        Ok(v) => panic!("expected range error, got {}", write_to_string(&v)),
    };
    assert!(err.contains("range"), "err: {}", err);

    let src = "(call-with-values open-bytevector-output-port
                  (lambda (p get)
                    (put-bytevector p #vu8(1 2 3) 1 18446744073709551615)))";
    let r = catch_unwind(AssertUnwindSafe(|| eval_str(src, &env)));
    let err = match r.expect("put-bytevector overflow panicked") {
        Err(e) => e,
        Ok(v) => panic!("expected range error, got {}", write_to_string(&v)),
    };
    assert!(err.contains("range"), "err: {}", err);
}

#[test]
fn custom_hashtable_copy_is_independent_and_immutable_by_default() {
    let src = "
      (define (my-hash x) 0)
      (define (same? a b) (equal? a b))
      (define ht (make-hashtable my-hash same?))
      (hashtable-set! ht \"ab\" 1)
      (define c (hashtable-copy ht))
      (define m (hashtable-copy ht #t))
      (hashtable-set! ht \"ab\" 3)
      (hashtable-set! m \"ab\" 4)
      (list (hashtable-mutable? c)
            (hashtable-ref c \"ab\" 'missing)
            (hashtable-mutable? m)
            (hashtable-ref m \"ab\" 'missing)
            (hashtable-ref ht \"ab\" 'missing))";
    assert_eq!(ok(src), "(#f 1 #t 4 3)");
    let err = try_eval(
        "(let ((h (make-hashtable (lambda (x) 0) equal?)))
           (hashtable-set! h 1 2)
           (let ((c (hashtable-copy h)))
             (hashtable-set! c 1 3)))",
    )
    .unwrap_err();
    assert!(err.contains("immutable"), "err: {}", err);
    let err = try_eval(
        "(let ((h (make-hashtable (lambda (x) 0) equal?)))
           (hashtable-set! h 1 2)
           (hashtable-clear! h)
           (hashtable-size h))",
    );
    assert_eq!(err.unwrap(), "0");
}

#[test]
fn binary_file_port_mixed_char_peek_and_byte_reads() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("regression_utf8_{}.bin", std::process::id()));
    std::fs::write(&path, [0xCEu8, 0xBB, 0x41]).unwrap();
    let p = path.to_string_lossy().replace('\\', "/");
    let src = format!(
        "(define p1 (open-file-input-port \"{p}\"))
         (define a (port-eof? p1))
         (define b (get-u8 p1))
         (define c (get-u8 p1))
         (define d (get-u8 p1))
         (define p2 (open-file-input-port \"{p}\"))
         (define e (peek-char p2))
         (define f (lookahead-u8 p2))
         (define g (get-u8 p2))
         (list a b c d e f g)"
    );
    assert_eq!(ok(&src), "(#f 206 187 65 #\\λ 206 206)");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn long_quasiquote_template_does_not_overflow_stack() {
    let mut src = String::with_capacity(400_000);
    src.push_str("(quasiquote (");
    for _ in 0..120_000 {
        src.push_str("1 ");
    }
    src.push_str("))");
    let env = standard_env();
    let r = catch_unwind(AssertUnwindSafe(|| eval_str(&src, &env)));
    let v = r
        .expect("quasiquote constant walker overflowed stack")
        .unwrap();
    let rendered = write_to_string(&v);
    assert!(rendered.starts_with("(1 1"));
}

#[test]
fn reader_spans_exclude_quoted_and_datum_commented_data() {
    let src = "(display '(1\n  2))\n";
    let (_d, _forms, spans) =
        scheme_rs::reader::read_program_with_spans(src, Dialect::R5rs, "quoted.scm").unwrap();
    let starts = spans.line_starts();
    assert!(starts.contains(&1));
    assert!(
        !starts.contains(&2),
        "quoted data leaked spans: {:?}",
        starts
    );

    let src = "#!r6rs\n#;(define (dead x)\n    (+ x 1))\n(display \"ok\")\n";
    let (_d, _forms, spans) =
        scheme_rs::reader::read_program_with_spans(src, Dialect::R5rs, "dead.scm").unwrap();
    let starts = spans.line_starts();
    assert_eq!(starts, [4].into_iter().collect(), "starts: {:?}", starts);
}

#[test]
fn cli_argument_validation() {
    use std::process::Command;
    let out = Command::new(env!("CARGO_BIN_EXE_scheme-rs"))
        .arg("--bogus")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown option"));

    let out = Command::new(env!("CARGO_BIN_EXE_scheme-rs"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("scheme-rs "));

    let out = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"))
        .args(["--stdio", "x.scm"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    let out = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"))
        .args(["--attach", "1", "--r6rs"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    let out = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage:"));

    let cases: [(&[&str], &str); 8] = [
        (&["--listen"], "--listen expects"),
        (&["--listen", "1234", "--stdio"], "mutually exclusive"),
        (&["--attach", "abc"], "invalid PID"),
        (&["--attach=abc"], "invalid PID"),
        (&["--bogus"], "unknown option"),
        (&["a.scm", "b.scm"], "unexpected argument"),
        (&["--listen", "0", "missing-file.scm"], "cannot read"),
        (&["--stdio", "x.scm"], "does not take a program"),
    ];
    for (args, needle) in cases {
        let out = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "args: {:?}", args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(needle),
            "args {:?}, stderr: {}",
            args,
            stderr
        );
    }
}

#[test]
fn all_delegated_dispatch_names_reject_wrong_arity_without_panicking() {
    use scheme_rs::value::Value;
    let args0: &[Value] = &[];
    let nil = [Value::Nil];
    for name in scheme_rs::rnrs_arith::NAMES {
        for args in [args0, &nil[..]] {
            let r = catch_unwind(AssertUnwindSafe(|| {
                scheme_rs::rnrs_arith::dispatch(name, args)
            }));
            assert!(
                r.is_ok(),
                "rnrs_arith::{} panicked with {} args",
                name,
                args.len()
            );
        }
    }
    for name in scheme_rs::records::NAMES {
        for args in [args0, &nil[..]] {
            let r = catch_unwind(AssertUnwindSafe(|| {
                scheme_rs::records::dispatch(name, args)
            }));
            assert!(
                r.is_ok(),
                "records::{} panicked with {} args",
                name,
                args.len()
            );
        }
    }
    for name in scheme_rs::hashtable::NAMES {
        for args in [args0, &nil[..]] {
            let r = catch_unwind(AssertUnwindSafe(|| {
                scheme_rs::hashtable::dispatch(name, args)
            }));
            assert!(
                r.is_ok(),
                "hashtable::{} panicked with {} args",
                name,
                args.len()
            );
        }
    }
    for name in scheme_rs::conditions::NAMES {
        for args in [args0, &nil[..]] {
            let r = catch_unwind(AssertUnwindSafe(|| {
                scheme_rs::conditions::dispatch(name, args)
            }));
            assert!(
                r.is_ok(),
                "conditions::{} panicked with {} args",
                name,
                args.len()
            );
        }
    }
    for name in scheme_rs::syntax_case::NAMES {
        for args in [args0, &nil[..]] {
            let r = catch_unwind(AssertUnwindSafe(|| {
                scheme_rs::syntax_case::dispatch(name, args)
            }));
            assert!(
                r.is_ok(),
                "syntax_case::{} panicked with {} args",
                name,
                args.len()
            );
        }
    }
}

#[test]
fn multiple_standard_environments_stay_isolated() {
    // A second standard environment used to overwrite thread-local
    // GLOBAL_ENV, breaking error handlers and reader dialect in the first.
    let e1 = standard_env_with(Dialect::R5rs);
    let e2 = standard_env_with(Dialect::R6rs);
    let handler = "(with-exception-handler (lambda (e) 'caught) (lambda () (car 5)))";
    assert_eq!(
        write_to_string(&eval_str(handler, &e1).expect("e1 handler")),
        "caught"
    );
    assert_eq!(
        write_to_string(&eval_str(handler, &e2).expect("e2 handler")),
        "caught"
    );
    // e1 remains R5RS: R6RS hex character syntax must not leak into its reader.
    assert!(eval_str("(read (open-input-string \"#\\\\x41\"))", &e1).is_err());
    assert_eq!(
        write_to_string(&eval_str("(read (open-input-string \"#\\\\x41\"))", &e2).unwrap()),
        "#\\A"
    );
}

#[test]
fn errors_are_typed_without_string_sentinels() {
    use scheme_rs::error::ErrorKind;
    let env = standard_env_with(Dialect::R6rs);
    let err = match eval_str("(car 5)", &env) {
        Err(e) => e,
        Ok(_) => panic!("expected an assertion error"),
    };
    assert_eq!(err.kind(), ErrorKind::Assertion);
    assert_eq!(err.to_string(), "car: not a pair: 5");
    assert!(!err.contains('\u{1}'));
    let err2 = eval_str("(read (open-input-string \"#\\\\x41\"))", &env);
    assert!(err2.is_ok());
    let abort = scheme_rs::debug::abort_error();
    assert!(scheme_rs::debug::is_abort(&abort));
    assert_eq!(scheme_rs::debug::parse_exit_error(&abort), None);
    let exit = scheme_rs::debug::exit_error(7);
    assert!(!scheme_rs::debug::is_abort(&exit));
    assert_eq!(scheme_rs::debug::parse_exit_error(&exit), Some(7));
}

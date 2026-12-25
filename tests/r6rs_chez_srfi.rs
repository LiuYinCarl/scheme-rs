//! Runs portable SRFI libraries vendored from chez-srfi
//! (`tests/scm/r6rs/chez-srfi`, MIT — see its `LICENSE`).
//!
//! The SRFI 5 `let` library is a good stress test: it renames the core `let`
//! away and defines its own `let` with a recursive procedure transformer that
//! threads syntax objects through `syntax-case`/`with-syntax`.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::library;
use scheme_rs::printer::write_to_string;

fn ev(src: &str) -> String {
    let dir = format!("{}/tests/scm/r6rs/chez-srfi", env!("CARGO_MANIFEST_DIR"));
    let env = standard_env_with(Dialect::R6rs);
    library::add_search_dir(&env, dir.into());
    match eval_str(src, &env) {
        Ok(v) => write_to_string(&v),
        Err(e) => panic!(
            "chez-srfi eval failed for {:?}: {}",
            src,
            scheme_rs::error::strip(&e)
        ),
    }
}

#[test]
fn srfi5_let_cases() {
    // The expectations are transcribed from chez-srfi's `tests/let.sps`.
    let src = "
      (import (except (rnrs) let) (rnrs eval) (srfi :5 let))
      (list
        (let () '())
        (let ((a 0) (b 1) (c 2)) (list a b c))
        (let ((a 0) (b 1) . (c* 2 3)) (list a b c*))
        (let lp () '())
        (let lp ((a 0) (b 1) (c 2))
          (if (= a 10) (list a b c) (lp (+ a 1) (+ b 1) (+ c 1))))
        (let lp ((a 0) (b 1) . (c* 2 3))
          (if (= a 10)
              (list a b c*)
              (lp (+ a 1) (+ b 1) (+ (car c*) 1) (+ (cadr c*) 1))))
        (let lp ((a 0) . (x))
          (if (= a 3) (list a x) (apply lp (+ a 1) (cons a x))))
        (let (lp) '())
        (let (lp (a 0) (b 1) (c 2))
          (if (= a 10) (list a b c) (lp (+ a 1) (+ b 1) (+ c 1))))
        (let (lp (a 0) (b 1) . (c* 2 3))
          (if (= a 10)
              (list a b c*)
              (lp (+ a 1) (+ b 1) (+ (car c*) 1) (+ (cadr c*) 1)))))";
    assert_eq!(
        ev(src),
        "(() (0 1 2) (0 1 (2 3)) () (10 11 12) (10 11 (12 13)) (3 (2 1 0)) () (10 11 12) (10 11 (12 13)))"
    );
}

#[test]
fn srfi5_let_via_prefixed_import() {
    // The `%3a`-encoded library layout and `prefix` import set both work.
    let src = "
      (import (rnrs) (prefix (srfi :5 let) s5:))
      (s5:let ((a 1) (b 2)) (list a b))";
    assert_eq!(ev(src), "(1 2)");
}

#[test]
fn srfi39_parameters() {
    let src = "
      (import (rnrs) (srfi :39 parameters))
      (define p (make-parameter 1))
      (list (p)
            (parameterize ((p 2)) (p))
            (p)
            (parameterize ((p 2)) (parameterize ((p 3)) (p)))
            (p))";
    assert_eq!(ev(src), "(1 2 1 3 1)");
}

//! R6RS library system: `library`, `import`/`export` and import sets.

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval::eval_str;
use scheme_rs::library;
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
fn import_rnrs_provides_the_standard_bindings() {
    assert_eq!(ev("(import (rnrs)) (car '(1 2))"), "1");
    assert_eq!(ev("(import (rnrs base)) (+ 1 2)"), "3");
    // Note: R6RS mode's top-level environment is pre-populated with the
    // `(rnrs)` bindings (an implicit `(import (rnrs))`), so `car` also works
    // without an explicit import. See docs/r6rs-plan.md for this deviation.
    assert_eq!(ev("(car '(1 2))"), "1");
}

#[test]
fn user_library_exports_variables_and_renames() {
    let src = "
        (library (my lib)
          (export f (rename g gg))
          (import (rnrs))
          (define (f x) (+ x 1))
          (define (g x) (* x 2)))
        (import (my lib))
        (list (f 1) (gg 3))";
    assert_eq!(ev(src), "(2 6)");
}

#[test]
fn import_sets_only_except_prefix_rename() {
    let libs = "
        (library (a) (export x y) (import (rnrs))
          (define x 1) (define y 2))";
    assert_eq!(ev(&format!("{} (import (only (a) x)) x", libs)), "1");
    assert!(ev_err(&format!("{} (import (only (a) x)) y", libs)).contains("unbound variable"));
    assert_eq!(ev(&format!("{} (import (except (a) x)) y", libs)), "2");
    assert_eq!(ev(&format!("{} (import (prefix (a) p:)) p:x", libs)), "1");
    assert_eq!(ev(&format!("{} (import (rename (a) (x z))) z", libs)), "1");
}

#[test]
fn exported_macros_stay_hygienic() {
    let src = "
        (library (m)
          (export twice)
          (import (rnrs))
          (define-syntax twice
            (syntax-rules ()
              ((_ e) (begin e e)))))
        (import (m))
        (let ((n 0)) (twice (set! n (+ n 1))) n)";
    assert_eq!(ev(src), "2");
}

#[test]
fn imported_binding_observes_library_mutation() {
    // R6RS makes the imported binding immutable, but the library's own
    // `set!` must be visible to importers; the location is shared.
    let src = "
        (library (counter)
          (export get bump!)
          (import (rnrs))
          (define n 0)
          (define (get) n)
          (define (bump!) (set! n (+ n 1))))
        (import (counter))
        (bump!)
        (bump!)
        (get)";
    assert_eq!(ev(src), "2");
}

#[test]
fn library_loaded_from_disk() {
    let dir = format!("{}/target/tmp/r6rs-libs", env!("CARGO_MANIFEST_DIR"));
    let libdir = format!("{}/foo", dir);
    std::fs::create_dir_all(&libdir).unwrap();
    std::fs::write(
        format!("{}/bar.sls", libdir),
        "(library (foo bar) (export double) (import (rnrs))
           (define (double x) (* x 2)))",
    )
    .unwrap();
    let env = standard_env_with(Dialect::R6rs);
    library::add_search_dir(&env, std::path::PathBuf::from(&dir));
    let v = eval_str("(import (foo bar)) (double 21)", &env).unwrap();
    assert_eq!(write_to_string(&v), "42");
}

#[test]
fn libraries_and_search_dirs_are_isolated_between_environments() {
    let env1 = standard_env_with(Dialect::R6rs);
    eval_str(
        "(library (one) (export x) (import (rnrs)) (define x 1))",
        &env1,
    )
    .unwrap();
    let env2 = standard_env_with(Dialect::R6rs);
    // Creating env2 must not clear env1's library registry.
    let v = eval_str("(import (one)) x", &env1).unwrap();
    assert_eq!(write_to_string(&v), "1");
    assert!(eval_str("(import (one)) x", &env2).is_err());

    let base = format!(
        "{}/target/tmp/r6rs-lib-isolation",
        env!("CARGO_MANIFEST_DIR")
    );
    let dir1 = format!("{}/d1", base);
    let dir2 = format!("{}/d2", base);
    std::fs::create_dir_all(format!("{}/alpha", dir1)).unwrap();
    std::fs::create_dir_all(format!("{}/beta", dir2)).unwrap();
    std::fs::write(
        format!("{}/alpha/only1.sls", dir1),
        "(library (alpha only1) (export a) (import (rnrs)) (define a 11))",
    )
    .unwrap();
    std::fs::write(
        format!("{}/beta/only2.sls", dir2),
        "(library (beta only2) (export b) (import (rnrs)) (define b 22))",
    )
    .unwrap();
    library::add_search_dir(&env1, std::path::PathBuf::from(&dir1));
    library::add_search_dir(&env2, std::path::PathBuf::from(&dir2));
    let v = eval_str("(import (alpha only1)) a", &env1).unwrap();
    assert_eq!(write_to_string(&v), "11");
    let v = eval_str("(import (beta only2)) b", &env2).unwrap();
    assert_eq!(write_to_string(&v), "22");
    assert!(eval_str("(import (beta only2)) b", &env1).is_err());
    assert!(eval_str("(import (alpha only1)) a", &env2).is_err());
}

#[test]
fn rnrs_eval_environment_procedure() {
    // (rnrs eval) `environment` returns an environment specifier; like the
    // rest of the library system it re-exports the whole standard environment.
    assert_eq!(ev("(eval '(+ 1 2) (environment '(rnrs base)))"), "3");
    assert_eq!(
        ev("(procedure? (eval 'bitwise-and (environment '(rnrs arithmetic bitwise))))"),
        "#t"
    );
}

#[test]
fn import_for_levels_are_accepted() {
    // `(for <import-set> <level> ...)`: the phase levels are accepted and
    // ignored because every standard sub-library re-exports the whole
    // standard environment.
    assert_eq!(
        ev("(import (for (rnrs base) run expand)) (car '(1 2))"),
        "1"
    );
    assert_eq!(
        ev("(import (for (rnrs) run expand (meta -1))) (car '(1 2))"),
        "1"
    );
}

#[test]
fn library_body_may_shadow_an_imported_binding() {
    // Deviation (see docs/r6rs-plan.md): a library's own definitions may
    // shadow what it imports, which the Ypsilon corpora rely on (e.g. an
    // alternate `define-values`). The library still exports its own binding.
    let src = "
        (library (alt)
          (export define-values)
          (import (rnrs))
          (define-syntax define-values
            (syntax-rules ()
              ((_ (a b) e) (begin (define a 1) (define b 2))))))
        (import (alt))
        (define-values (p q) (values 1 2))
        (list p q)";
    assert_eq!(ev(src), "(1 2)");
}

#[test]
fn derived_syntax_can_be_imported_renamed_and_prefixed() {
    // Built-in special forms are library bindings like any other, so
    // `rename`/`only`/`prefix` work on them (chez-srfi's `(srfi :5 let)`
    // relies on `(rename (rnrs) (let ...))`).
    assert_eq!(
        ev("(import (rename (rnrs) (let rnrs:let))) (rnrs:let ((x 1)) x)"),
        "1"
    );
    assert_eq!(
        ev("(import (prefix (only (rnrs) cond) r:)) (r:cond (#t 'yes) (else 'no))"),
        "yes"
    );
}

#[test]
fn sublibraries_export_only_the_reported_lists() {
    // The per-library export lists come from the report: inside a library
    // that imports only `(rnrs base)`, a hashtable procedure is unbound
    // (the top level stays implicitly `(rnrs)`; see the compliance doc).
    let src = "
        (library (m) (export f) (import (only (rnrs base) car))
          (define (f) (hashtable-ref #f #f #f)))
        (import (m))
        (f)";
    assert!(ev_err(src).contains("unbound variable"), "expected unbound");
    // NOTE: builtin special forms resolve by name (guard, do, with-syntax
    // …), so keyword-level strictness is not enforced; derived-form
    // expansions use hygienic standard-environment references, so they work
    // under narrow imports (see docs/r6rs-compliance.md).
    // Base-only code keeps working with its own exports.
    assert_eq!(
        ev("(library (e) (export f) (import (rnrs exceptions))
             (define (f) (guard (c (#t 'caught)) (raise 1))))
           (import (e))
           (f)"),
        "caught"
    );
    assert_eq!(
        ev("(library (b) (export f) (import (rnrs base))
             (define (f x) (car x)))
           (import (b))
           (f '(1 2))"),
        "1"
    );
}

#[test]
fn report_export_lists_resolve_in_the_standard_environment() {
    // Every report-listed binding must resolve to some binding in the
    // standard environment, except the names we intentionally do not define
    // as bindings (recognized by shape instead, or absent features).
    let env = standard_env_with(Dialect::R6rs);
    let mut missing: Vec<String> = Vec::new();
    for (name, list) in scheme_rs::library_exports::LIBRARY_EXPORTS {
        if *name == "rnrs" {
            continue;
        }
        for n in *list {
            let s = scheme_rs::value::intern(n);
            let ok = env.vars.borrow().contains_key(&s)
                || env.macros.borrow().contains_key(&s)
                || scheme_rs::env::KEYWORDS.contains(n)
                || scheme_rs::library::AUX_SYNTAX.contains(n);
            if !ok {
                missing.push(format!("{}: {}", name, n));
            }
        }
    }
    // `syntax-rules` is recognized by shape; `define-values` is not part of
    // R6RS but supported as an extension of the full environment.
    let intentional = ["syntax-rules", "define-values"];
    let unexpected: Vec<&String> = missing
        .iter()
        .filter(|m| {
            let n = m.rsplit(": ").next().unwrap();
            !intentional.contains(&n)
        })
        .collect();
    assert!(
        unexpected.is_empty(),
        "report exports missing from the environment: {:?}",
        unexpected
    );
}

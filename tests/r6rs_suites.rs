//! R6RS conformance suites (see `tests/scm/r6rs/README.md`).
//!
//! The corpora in `tests/scm/r6rs/upstream/` are the report-example suites
//! from Ypsilon (BSD-3-Clause, pinned by commit in the README). They are run
//! through `tests/scm/r6rs/prelude.scm`, a shim for the subset of Ypsilon's
//! `(test-lite)` API the suites use.
//!
//! Design points:
//!
//! * top-level forms are evaluated one at a time, so a single failing test
//!   does not abort the rest of the file (state still flows through the
//!   shared global environment, exactly as in a top-level program);
//! * the prelude reports machine-readable `#PASS` / `#FAIL` lines which are
//!   parsed here;
//! * `tests/scm/r6rs/baseline/<suite>.txt` pins the corpus hash and the set
//!   of tests that must keep passing. The test fails if the corpus changes
//!   without a baseline update, or if a baselined test regresses. Progress is
//!   always reported, even when the baseline is still empty.

use std::collections::BTreeSet;
use std::rc::Rc;

use scheme_rs::builtins::standard_env_with;
use scheme_rs::dialect::Dialect;
use scheme_rs::env::Env;
use scheme_rs::eval::{eval_program, eval_str};
use scheme_rs::port::{self, Port};
use scheme_rs::reader::{self, ReadError};

/// `(baseline name, corpus path)`; the baseline name is also the file stem
/// under `tests/scm/r6rs/baseline/`.
const SUITES: &[(&str, &str)] = &[
    ("r6rs-report-examples", "tests/scm/r6rs/upstream/r6rs.scm"),
    (
        "r6rs-stdlib-examples",
        "tests/scm/r6rs/upstream/r6rs-lib.scm",
    ),
    ("r6rs-more", "tests/scm/r6rs/upstream/r6rs-more.scm"),
];

fn manifest_path(rel: &str) -> String {
    format!("{}/{}", env!("CARGO_MANIFEST_DIR"), rel)
}

/// FNV-1a over the file bytes. Not cryptographic: it exists to catch a
/// truncated or accidentally edited corpus, not an adversary.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[derive(Default)]
struct Outcome {
    passes: BTreeSet<String>,
    fails: usize,
    fail_details: Vec<String>,
    errors: Vec<String>,
    read_error: Option<String>,
}

/// A fresh interpreter environment with the harness prelude loaded.
fn prelude_env() -> Rc<Env> {
    let env = standard_env_with(Dialect::R6rs);
    // The vendored suites start with `(import (core) (test-lite))`; `(core)`
    // is Ypsilon's core library, which we alias to the standard environment.
    scheme_rs::library::register_alias(&env, "core", "rnrs").expect("register (core) library");
    let prelude = std::fs::read_to_string(manifest_path("tests/scm/r6rs/prelude.scm"))
        .expect("read tests/scm/r6rs/prelude.scm");
    eval_str(&prelude, &env).unwrap_or_else(|e| panic!("r6rs prelude failed to load: {}", e));
    env
}

/// Read `src` and evaluate its top-level forms one at a time, capturing the
/// harness' `#PASS`/`#FAIL` output.
fn run_program(env: &Rc<Env>, src: &str) -> Outcome {
    let out = Port::open_output_string();
    let saved = port::current_output();
    port::set_current_output(out.clone());

    let mut outcome = Outcome::default();
    let (forms, read_error) =
        reader::read_all_strict_partial(src, reader::ReadOptions::for_dialect(env.dialect()));
    outcome.read_error = read_error.map(|e| match e {
        ReadError::Eof => format!(
            "unexpected end of input after {} datum(s); last datum: {}",
            forms.len(),
            forms
                .last()
                .map(last_datum_brief)
                .unwrap_or_else(|| "<none>".to_string())
        ),
        ReadError::Msg(m) => format!(
            "{} (after {} datum(s); last datum: {})",
            m,
            forms.len(),
            forms
                .last()
                .map(last_datum_brief)
                .unwrap_or_else(|| "<none>".to_string())
        ),
    });
    for (i, form) in forms.iter().enumerate() {
        if std::env::var("R6RS_TRACE").as_deref() == Ok("1") {
            let s = scheme_rs::printer::write_to_string(form);
            let brief: String = s.chars().take(160).collect();
            eprintln!("[r6rs] form {}: {}", i, brief);
        }
        if let Err(e) = eval_program(vec![form.clone()], env) {
            outcome.errors.push(format!("top-level form {}: {}", i, e));
        }
    }

    port::set_current_output(saved);
    let text = out.get_output_string().unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if let Some(rest) = line.strip_prefix("#PASS\t") {
            if let Some((section, name)) = rest.split_once('\t') {
                outcome.passes.insert(format!("{}/{}", section, name));
            }
        } else if let Some(rest) = line.strip_prefix("#FAIL\t") {
            outcome.fails += 1;
            let mut detail = rest.to_string();
            if let Some(e) = lines
                .get(i + 1)
                .and_then(|l| l.strip_prefix("; expected: "))
            {
                detail.push_str(&format!("  expected={}", e));
            }
            if let Some(g) = lines
                .get(i + 2)
                .and_then(|l| l.strip_prefix("; got:      "))
            {
                detail.push_str(&format!("  got={}", g));
            }
            outcome.fail_details.push(detail);
        }
    }
    outcome
}

/// One-line preview of the last successfully read datum, for the read-error
/// diagnostic. Long forms are truncated.
fn last_datum_brief(v: &scheme_rs::value::Value) -> String {
    let s = scheme_rs::printer::write_to_string(v);
    if s.chars().count() > 120 {
        let head: String = s.chars().take(120).collect();
        format!("{}...", head)
    } else {
        s
    }
}

struct Baseline {
    hash: u64,
    passes: BTreeSet<String>,
}

fn baseline_path(name: &str) -> String {
    manifest_path(&format!("tests/scm/r6rs/baseline/{}.txt", name))
}

fn load_baseline(name: &str) -> Baseline {
    let text = std::fs::read_to_string(baseline_path(name))
        .unwrap_or_else(|e| panic!("read baseline for {}: {}", name, e));
    let mut hash = None;
    let mut passes = BTreeSet::new();
    for line in text.lines() {
        // Do not trim test keys: the corpus has names with leading/trailing
        // spaces, and trimming them was silently corrupting the baseline.
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# fnv1a64 ") {
            hash = Some(
                u64::from_str_radix(rest.trim_start_matches("0x"), 16)
                    .unwrap_or_else(|e| panic!("bad baseline hash {:?}: {}", rest, e)),
            );
        } else if line.starts_with('#') {
            continue;
        } else {
            passes.insert(line.to_string());
        }
    }
    Baseline {
        hash: hash.unwrap_or_else(|| panic!("baseline {} has no hash line", name)),
        passes,
    }
}

fn store_baseline(name: &str, hash: u64, passes: &BTreeSet<String>) {
    let mut out = format!("# fnv1a64 0x{:016x}\n", hash);
    for p in passes {
        out.push_str(p);
        out.push('\n');
    }
    std::fs::write(baseline_path(name), out)
        .unwrap_or_else(|e| panic!("write baseline for {}: {}", name, e));
}

fn bless_mode() -> bool {
    std::env::var("R6RS_BLESS").as_deref() == Ok("1")
}

fn report(name: &str, outcome: &Outcome) {
    let discovered = outcome.passes.len() + outcome.fails;
    eprintln!(
        "[r6rs] {:<22} {}/{} assertions passing, {} failing, {} eval errors{}",
        name,
        outcome.passes.len(),
        discovered,
        outcome.fails,
        outcome.errors.len(),
        if outcome.read_error.is_some() {
            ", corpus not readable yet"
        } else {
            ""
        }
    );
    if let Some(e) = &outcome.read_error {
        eprintln!("[r6rs] {}: read error: {}", name, e);
    }
    if std::env::var("R6RS_VERBOSE").as_deref() == Ok("1") {
        for p in &outcome.passes {
            eprintln!("[r6rs] {}: PASS {}", name, p);
        }
    }
    for e in outcome.errors.iter().take(40) {
        eprintln!("[r6rs] {}: {}", name, scheme_rs::error::strip(e));
    }
    for f in outcome.fail_details.iter().take(20) {
        eprintln!("[r6rs] {}: FAIL {}", name, f);
    }
    if outcome.fail_details.len() > 20 {
        eprintln!(
            "[r6rs] {}: ... {} more failure(s)",
            name,
            outcome.fail_details.len() - 20
        );
    }
    if outcome.errors.len() > 8 {
        eprintln!(
            "[r6rs] {}: ... {} more eval error(s) (run with --nocapture)",
            name,
            outcome.errors.len() - 8
        );
    }
}

fn check_suite(name: &str, rel: &str) {
    let bytes =
        std::fs::read(manifest_path(rel)).unwrap_or_else(|e| panic!("read corpus {}: {}", rel, e));
    let hash = fnv1a64(&bytes);
    let src = String::from_utf8(bytes).expect("corpus must be UTF-8");

    if bless_mode() {
        let env = prelude_env();
        let outcome = run_program(&env, &src);
        store_baseline(name, hash, &outcome.passes);
        eprintln!(
            "[r6rs] blessed {}: {} passing test(s)",
            name,
            outcome.passes.len()
        );
        return;
    }

    let baseline = load_baseline(name);
    assert_eq!(
        hash, baseline.hash,
        "{}: corpus changed; if the vendor update is intentional, re-run with R6RS_BLESS=1",
        name
    );

    let env = prelude_env();
    let outcome = run_program(&env, &src);
    report(name, &outcome);

    let regressed: Vec<&String> = baseline.passes.difference(&outcome.passes).collect();
    assert!(
        regressed.is_empty(),
        "{}: {} baselined test(s) regressed:\n{}",
        name,
        regressed.len(),
        regressed
            .iter()
            .map(|s| format!("  {}", s))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The harness must work before the corpus numbers mean anything: this runs
/// a small program the current interpreter can already execute.
#[test]
fn r6rs_harness_selftest() {
    let env = prelude_env();
    let src = std::fs::read_to_string(manifest_path("tests/scm/r6rs/selftest.scm"))
        .expect("read tests/scm/r6rs/selftest.scm");
    let outcome = run_program(&env, &src);
    assert!(
        outcome.read_error.is_none(),
        "selftest read error: {:?}",
        outcome.read_error
    );
    assert!(
        outcome.errors.is_empty(),
        "selftest eval errors:\n{}",
        outcome.errors.join("\n")
    );
    assert_eq!(
        outcome.fails, 0,
        "selftest should not report failures (passes: {:?})",
        outcome.passes
    );
    assert_eq!(
        outcome.passes.len(),
        10,
        "selftest expected 10 passing assertions, got {:?}",
        outcome.passes
    );
}

#[test]
fn r6rs_report_examples() {
    check_suite(SUITES[0].0, SUITES[0].1);
}

#[test]
fn r6rs_stdlib_examples() {
    check_suite(SUITES[1].0, SUITES[1].1);
}

#[test]
fn r6rs_more() {
    check_suite(SUITES[2].0, SUITES[2].1);
}

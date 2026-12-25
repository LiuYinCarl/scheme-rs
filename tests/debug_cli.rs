use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn temp_program(name: &str, src: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("cli_{}_{}.scm", name, std::process::id()));
    std::fs::write(&path, src).unwrap();
    std::fs::canonicalize(&path)
        .unwrap()
        .to_string_lossy()
        .to_string()
}

fn run_cli(path: &str, input: &str) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"))
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cli debugger");
    {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.as_bytes()).unwrap();
    }
    let out = child.wait_with_output().expect("wait cli");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

#[test]
fn cli_break_backtrace_locals_print_quit() {
    let path = temp_program(
        "basic",
        "(define (add1 x)\n  (+ x 1))\n(display \"hello\\n\")\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let (code, out, err) = run_cli(&path, "b 2\nc\nbt\nlocals\np (+ x 10)\nlist\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("Stopped at entry."), "out: {}", out);
    assert_eq!(out.matches("Type `help`").count(), 1, "out: {}", out);
    assert!(out.contains("Breakpoint 1 at"), "out: {}", out);
    assert!(out.contains("hello"), "out: {}", out);
    assert!(out.contains("Breakpoint 1 hit."), "out: {}", out);
    assert!(out.contains("#0  + at"), "out: {}", out);
    assert!(out.contains("add1 at"), "out: {}", out);
    assert!(out.contains("x = 5"), "out: {}", out);
    assert!(out.contains("15"), "out: {}", out);
    assert!(out.contains(">    2:   (+ x 1)"), "out: {}", out);
    // Quit at the first breakpoint should not run to completion (no "7" line).
    assert!(!out.contains("\n7\n"), "out: {}", out);
}

#[test]
fn cli_conditional_breakpoint() {
    let path = temp_program(
        "cond",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let (code, out, err) = run_cli(&path, "b 2 if (= x 6)\nc\np x\nbt\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert_eq!(out.matches("Breakpoint 1 hit.").count(), 1, "out: {}", out);
    assert!(out.contains("6"), "out: {}", out);
    assert!(out.contains("#0  + at"), "out: {}", out);
}

#[test]
fn cli_next_and_delete_and_restart() {
    let path = temp_program(
        "restart",
        "(define (f x)\n  (+ x 1))\n(display (f 5))\n(newline)\n",
    );
    // At entry: set bp, continue -> hit; delete all; next; continue -> exit.
    let (code, out, err) = run_cli(&path, "b 2\nc\nd\ninfo b\nn\nc\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("Breakpoint 1 hit."), "out: {}", out);
    assert!(out.contains("Deleted 1 breakpoint(s)."), "out: {}", out);
    assert!(out.contains("No breakpoints."), "out: {}", out);
    assert!(out.contains("Program exited normally."), "out: {}", out);
    // Stepping shows the new location without a generic "Stopped." banner.
    assert!(!out.contains("\nStopped.\n"), "out: {}", out);

    let (code, out, err) = run_cli(&path, "r\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert_eq!(out.matches("Stopped at entry.").count(), 2, "out: {}", out);
    assert!(out.contains("Restarting program..."), "out: {}", out);
}

#[test]
fn cli_finish_and_exception() {
    let path = temp_program(
        "finish",
        "(define (f x)\n  (+ x 1))\n(define (g x)\n  (display (f x))\n  (+ x 2))\n(display (g 5))\n(newline)\n",
    );
    // Break inside f, finish returns to g line 5, continue to end.
    let (code, out, err) = run_cli(&path, "b 2\nc\no\nw\nc\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("Breakpoint 1 hit."), "out: {}", out);
    assert!(out.contains("6"), "out: {}", out);
    assert!(out.contains(":5:"), "out: {}", out);

    let bad = temp_program("bad", "(display \"start\\n\")\n(+ 1 'x)\n");
    let (code, out, err) = run_cli(&bad, "c\nbt\nc\n");
    assert_eq!(code, 1, "stderr: {}", err);
    assert!(
        out.contains("Stopped on uncaught exception:"),
        "out: {}",
        out
    );
    assert!(err.contains("Error:"), "err: {}", err);
}

#[test]
fn cli_dprintf_logpoint_and_new_navigation() {
    let path = temp_program(
        "dprintf",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n",
    );
    // dprintf logs at every hit without stopping; program runs to completion.
    let (code, out, err) = run_cli(&path, "dprintf 2 x={x} sum={(+ x 10)}\nc\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("[log] x=5 sum=15"), "out: {}", out);
    assert!(out.contains("[log] x=6 sum=16"), "out: {}", out);
    assert!(out.contains("Program exited normally."), "out: {}", out);

    // tbreak is removed after its first hit.
    let (code, out, err) = run_cli(&path, "tbreak 2\nc\ninfo b\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("Temporary breakpoint 1 hit."), "out: {}", out);
    assert!(out.contains("No breakpoints."), "out: {}", out);

    // until LINE uses a temporary breakpoint and continues.
    let (code, out, err) = run_cli(&path, "until 4\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("Temporary breakpoint 1 hit."), "out: {}", out);

    // display auto-prints at subsequent stops; up/down navigate; undisplay removes.
    let (code, out, err) = run_cli(
        &path,
        "b 2\nc\nup\nwhere\ndown\ndisplay x\nc\nundisplay 1\nq\n",
    );
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("1: x = 5"), "out: {}", out);
    assert_eq!(out.matches("1: x = 6").count(), 1, "out: {}", out);
    assert!(out.contains("#1 add1 at"), "out: {}", out);
    assert!(out.contains("Deleted display 1."), "out: {}", out);
}

#[test]
fn cli_function_breakpoints_condition_disable_and_line_slide() {
    // Function breakpoint + condition edit + enable/disable.
    let path = temp_program(
        "funcbp",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let script =
        "b add1\nc\np x\ncondition 1 (= x 6)\nc\np x\ndisable 1\ninfo b\nenable 1\ndisable 1\nc\n";
    let (code, out, err) = run_cli(&path, script);
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(
        out.contains("Breakpoint 1 at function add1"),
        "out: {}",
        out
    );
    assert!(
        out.contains("Condition of breakpoint 1 set to: (= x 6)"),
        "out: {}",
        out
    );
    assert!(out.matches("5").count() >= 1, "out: {}", out);
    assert!(out.contains("6"), "out: {}", out);
    assert!(out.contains("disabled"), "out: {}", out);
    assert!(out.contains("enabled"), "out: {}", out);
    assert!(out.contains("Program exited normally."), "out: {}", out);

    // Breakpoint on a comment-only line slides to the next expression line.
    let slide = temp_program(
        "slide",
        "(define (f x)\n  ; comment\n  (+ x 1))\n(display (f 5))\n(newline)\n",
    );
    let (code, out, err) = run_cli(&slide, "b 2\nc\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("using line 3"), "out: {}", out);
    assert!(out.contains("Breakpoint 1 hit."), "out: {}", out);
    assert!(out.contains(":3:"), "out: {}", out);
}

#[test]
fn cli_list_scrolling_and_rich_inspect() {
    let mut src = String::new();
    for i in 1..=12 {
        src.push_str(&format!("(define a{:<2} {})\n", i, i));
    }
    let path = temp_program("listing", &src);
    let (code, out, err) = run_cli(&path, "l\nlist\nlist -\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("(define a7  7)"), "out: {}", out);
    assert_eq!(out.matches("(define a7  7)").count(), 1, "out: {}", out);
    assert!(out.contains("(define a12 12)"), "out: {}", out);

    let (code, out, err) = run_cli(&path, "inspect '(1 (2 3))\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("[0] 1"), "out: {}", out);
    assert!(out.contains("[0] 2"), "out: {}", out);
    assert!(out.contains("[1] 3"), "out: {}", out);
}

#[test]
fn cli_pp_longlist_help_and_ls() {
    let path = temp_program(
        "pp_help",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 5))\n(newline)\n",
    );
    let script = "b 2\nc\nls\npp (list 'alpha 'beta 'gamma 'delta 'epsilon 'zeta 'eta 'theta 'iota 'kappa 'lambda 'mu)\nhelp b\nhelp nosuch\nq\n";
    let (code, out, err) = run_cli(&path, script);
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("x = 5"), "out: {}", out);
    assert!(out.contains("(alpha\n beta"), "out: {}", out);
    assert!(out.contains("break, b"), "out: {}", out);
    assert!(
        out.contains("usage: break LINE|NAME [if EXPR]"),
        "out: {}",
        out
    );
    assert!(
        out.contains("Error: help: unknown command: nosuch"),
        "out: {}",
        out
    );

    let mut src = String::new();
    for i in 1..=30 {
        src.push_str(&format!("(define a{:<2} {})\n", i, i));
    }
    let long_path = temp_program("longlist", &src);
    let (code, out, err) = run_cli(&long_path, "ll\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("(define a20 20)"), "out: {}", out);
    assert!(!out.contains("(define a25 25)"), "out: {}", out);

    let (code, out, err) = run_cli(&long_path, "ll 30\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("(define a10 10)"), "out: {}", out);
    assert!(out.contains("(define a30 30)"), "out: {}", out);
    assert!(!out.contains("(define a9  9)"), "out: {}", out);
}

#[test]
fn cli_ignore_breakpoint_hits() {
    let path = temp_program(
        "ignore",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let script = "b 2\nignore 1 1\ninfo b\nc\np (+ x 100)\nq\n";
    let (code, out, err) = run_cli(&path, script);
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(
        out.contains("Breakpoint 1 will ignore the next 1 hit(s)."),
        "out: {}",
        out
    );
    assert!(out.contains("ignore=1"), "out: {}", out);
    assert_eq!(out.matches("Breakpoint 1 hit.").count(), 1, "out: {}", out);
    assert!(out.contains("106"), "out: {}", out);

    // Function breakpoints share the same ignore mechanism.
    let script = "b add1\nignore 1 1\nc\np (+ x 100)\nq\n";
    let (code, out, err) = run_cli(&path, script);
    assert_eq!(code, 0, "stderr: {}", err);
    assert_eq!(out.matches("Breakpoint 1 hit.").count(), 1, "out: {}", out);
    assert!(out.contains("106"), "out: {}", out);
}

#[test]
fn cli_winds_dynamic_chain() {
    let path = temp_program(
        "winds",
        "(define (main)\n  (dynamic-wind\n    (lambda () (display \"before\\n\"))\n    (lambda ()\n      (display \"body\\n\")\n      (+ 1 2))\n    (lambda () (display \"after\\n\"))))\n(display (main))\n(newline)\n",
    );
    let (code, out, err) = run_cli(&path, "winds\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(
        out.contains("No active dynamic-wind frames."),
        "out: {}",
        out
    );

    let (code, out, err) = run_cli(&path, "b 6\nc\nwinds\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(
        out.contains("Dynamic-wind chain (outermost to innermost):"),
        "out: {}",
        out
    );
    assert!(out.contains("#0"), "out: {}", out);
    assert!(out.contains("before:"), "out: {}", out);
    assert!(out.contains("after:"), "out: {}", out);
    assert!(out.contains("display \"before"), "out: {}", out);
    assert!(out.contains("display \"after"), "out: {}", out);
}

#[test]
fn cli_step_expr_steps_subexpressions() {
    let path = temp_program("step_expr", "(display (+ 1 2))\n(newline)\n");
    let (code, out, err) = run_cli(&path, "sx\nsx\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("current: display"), "out: {}", out);
    assert!(out.contains("current: (+ 1 2)"), "out: {}", out);
}

#[test]
fn cli_tail_call_markers_and_call_history() {
    let path = temp_program(
        "tail",
        "(define (loop n)\n  (if (= n 0)\n      'done\n      (loop (- n 1))))\n(loop 3)\n",
    );
    let (code, out, err) = run_cli(&path, "b 4\nc\nbt\nc\nbt\ncalls\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("Call history (last"), "out: {}", out);
    assert!(out.contains("(tail call)"), "out: {}", out);
    assert!(out.matches("(tail call)").count() >= 2, "out: {}", out);
}

#[test]
fn cli_expand_macros() {
    let path = temp_program(
        "expand",
        "(define-syntax id\n  (syntax-rules ()\n    ((id x) x)))\n(define-syntax twice\n  (syntax-rules ()\n    ((twice x) (id (id x)))))\n(define (f)\n  (twice (+ 1 2)))\n(display (f))\n(newline)\n",
    );
    let (code, out, err) = run_cli(
        &path,
        "b 8\nc\nexpand\nexpand (twice 40)\nexpand (id 5)\nq\n",
    );
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("(dbg 2) (+ 1 2)"), "out: {}", out);
    assert!(out.contains("(dbg 2) 40"), "out: {}", out);
    assert!(out.contains("(dbg 2) 5"), "out: {}", out);
}

#[test]
fn cli_capture_and_resume_continuation() {
    let path = temp_program(
        "capture",
        "(define (f x)\n  (+ x 1))\n((lambda ()\n   (display (f 5))\n   (newline)\n   (display (f 10))\n   (newline)))\n",
    );
    let (code, out, err) = run_cli(
        &path,
        "b 2\nc\ncapture k\nc\nresume k 99\nresume k 100\nq\n",
    );
    assert_eq!(code, 0, "stderr: {}", err);
    assert!(out.contains("Captured continuation 'k'"), "out: {}", out);
    assert!(
        out.contains("Resuming continuation 'k' with 99."),
        "out: {}",
        out
    );
    assert!(
        out.contains("Resuming continuation 'k' with 100."),
        "out: {}",
        out
    );
    assert!(out.contains("\n99\n"), "out: {}", out);
    assert!(out.contains("\n100\n"), "out: {}", out);
}

#[test]
fn cli_resume_runs_dynamic_wind_steps() {
    let path = temp_program(
        "capture_wind",
        "(define (f x)\n  (+ x 1))\n(dynamic-wind\n  (lambda () (display \"before\\n\"))\n  (lambda ()\n    (display (f 5)))\n  (lambda () (display \"after\\n\")))\n(newline)\n(display (f 10))\n(newline)\n",
    );
    let (code, out, err) = run_cli(&path, "b 2\nc\ncapture k\nc\nresume k 99\nq\n");
    assert_eq!(code, 0, "stderr: {}", err);
    assert_eq!(out.matches("before").count(), 2, "out: {}", out);
    assert_eq!(out.matches("after").count(), 2, "out: {}", out);
    assert!(out.contains("\n99after"), "out: {}", out);
}

#[test]
fn cli_exit_builtin_returns_exit_code() {
    let path = temp_program("exit_code", "(display \"before\\n\")\n(exit 2)\n");
    let (code, out, err) = run_cli(&path, "c\n");
    assert_eq!(code, 2, "stderr: {}", err);
    assert!(out.contains("before"), "out: {}", out);
    assert!(out.contains("Program exited with code 2."), "out: {}", out);
}

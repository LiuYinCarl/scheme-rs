//! Formal end-to-end debugger regression suite.
//!
//! Modelled on GDB's DejaGnu expect scripts, CPython's scripted `test_pdb.py`
//! sessions, and Ruby debug integration tests: each test drives the real CLI
//! or DAP binary with scripted input, asserts protocol/stdout/stderr output,
//! and runs under a bounded timeout with process cleanup.

mod common;

use std::process::Command;

use common::{
    run_cli_debugger, run_command_with_input, spawn_listen_server, spawn_scheme_rs_target,
    temp_program, DapClient, TcpDap, WAIT_TIMEOUT,
};
use serde_json::json;

#[test]
fn cli_scripted_session_breakpoints_listing_and_evaluation() {
    let path = temp_program(
        "cli_flow",
        "(define (add1 x)\n  (+ x 1))\n(define (compute n)\n  (add1 (add1 n)))\n(display (compute 5))\n(newline)\n",
    );
    let script = "break 2 if (= x 6)\nlist\ncontinue\nwhere\nlocals\nprint (+ x 10)\npp (list 'alpha 'beta 'gamma 'delta 'epsilon 'zeta 'eta 'theta 'iota 'kappa 'lambda 'mu)\nstep-expr\ncontinue\n";
    let run = run_cli_debugger(&path, script);
    assert!(
        !run.timed_out,
        "CLI debugger timed out\nstdout:\n{}\nstderr:\n{}",
        run.stdout, run.stderr
    );
    assert_eq!(
        run.code,
        Some(0),
        "CLI debugger exit\nstdout:\n{}\nstderr:\n{}",
        run.stdout,
        run.stderr
    );
    assert!(run.stderr.is_empty(), "stderr: {}", run.stderr);
    assert!(run.stdout.contains("Stopped at entry."), "{}", run.stdout);
    assert!(
        run.stdout.contains("Breakpoint 1 at") && run.stdout.contains(":2"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("   1: (define"), "{}", run.stdout);
    assert!(run.stdout.contains("Breakpoint 1 hit."), "{}", run.stdout);
    assert!(run.stdout.contains("#0 + at"), "{}", run.stdout);
    assert!(run.stdout.contains("x = 6"), "{}", run.stdout);
    assert!(run.stdout.contains("(dbg 2) 16\n"), "{}", run.stdout);
    assert!(run.stdout.contains("(alpha\n beta"), "{}", run.stdout);
    assert!(run.stdout.contains("current: +"), "{}", run.stdout);
    assert!(run.stdout.contains("\n7\n"), "{}", run.stdout);
}

#[test]
fn cli_errors_do_not_kill_the_session() {
    let path = temp_program("cli_errors", "(display \"ok\")\n(newline)\n");
    let script = "help nosuch\nresume missing 1\n(+ 1 'x)\npp\nbogus\ncontinue\n";
    let run = run_cli_debugger(&path, script);
    run.assert_success("CLI error recovery");
    assert!(
        run.stdout.contains("Error: help: unknown command: nosuch"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("Error: resume: unknown continuation 'missing'"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("Error:"), "{}", run.stdout);
    assert!(run.stdout.contains("\nok\n"), "{}", run.stdout);
}

#[test]
fn dap_launch_breakpoints_scopes_variables_and_evaluate() {
    let path = temp_program(
        "dap_launch",
        "(define (add1 x)\n  (+ x 1))\n(define total 0)\n(set! total (add1 5))\n(display total)\n(newline)\n",
    );
    let mut c = DapClient::stdio();
    c.initialize(true);
    let r = c.request("launch", json!({"program": path}));
    assert_eq!(r["success"], json!(true), "launch failed: {}", r);
    let r = c.request(
        "setBreakpoints",
        json!({
            "source": {"path": path},
            "breakpoints": [{"line": 2, "condition": "(= x 5)", "hitCondition": ">=1"}]
        }),
    );
    assert_eq!(r["success"], json!(true), "setBreakpoints: {}", r);
    assert_eq!(r["body"]["breakpoints"][0]["verified"], json!(true));
    let bp_id = r["body"]["breakpoints"][0]["id"].clone();
    assert_eq!(
        c.request("setExceptionBreakpoints", json!({"filters": []}))["success"],
        json!(true)
    );
    assert_eq!(
        c.request("configurationDone", json!({}))["success"],
        json!(true)
    );

    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"), "{}", ev);
    assert_eq!(ev["body"]["hitBreakpointIds"], json!([bp_id]));

    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2), "{}", st);
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let scopes = c.request("scopes", json!({"frameId": fid}));
    let locals_ref = scopes["body"]["scopes"][0]["variablesReference"]
        .as_i64()
        .unwrap();
    let vars = c.request("variables", json!({"variablesReference": locals_ref}));
    let x = vars["body"]["variables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == json!("x"))
        .expect("local x");
    assert_eq!(x["value"], json!("5"));

    let eval = c.request(
        "evaluate",
        json!({"expression": "(+ x 10)", "frameId": fid}),
    );
    assert_eq!(eval["body"]["result"], json!("15"), "{}", eval);
    let sv = c.request(
        "setVariable",
        json!({"variablesReference": locals_ref, "name": "x", "value": "10"}),
    );
    assert_eq!(sv["success"], json!(true), "setVariable: {}", sv);
    let x_after = c.request("evaluate", json!({"expression": "x", "frameId": fid}));
    assert_eq!(x_after["body"]["result"], json!("10"));

    assert_eq!(
        c.request("continue", json!({"threadId": 1}))["success"],
        json!(true)
    );
    c.wait_event("terminated");
    assert!(c.drain_output().contains("11\n"), "missing program output");
    c.disconnect();
    assert!(c.wait_exit(WAIT_TIMEOUT).success());
}

#[test]
fn dap_stepping_and_exception_info() {
    let path = temp_program(
        "dap_step",
        "(define (f x)\n  (+ x 1))\n(define (g x)\n  (let ((y (f x)))\n    (display y)\n    (+ y 1)))\n(display (g 5))\n(newline)\n",
    );
    let mut c = DapClient::stdio();
    c.initialize(true);
    assert_eq!(
        c.request("launch", json!({"program": path}))["success"],
        json!(true)
    );
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 4}]}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));

    assert_eq!(
        c.request("stepIn", json!({"threadId": 1}))["success"],
        json!(true)
    );
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("step"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2), "{}", st);

    assert_eq!(
        c.request("stepOut", json!({"threadId": 1}))["success"],
        json!(true)
    );
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("step"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    let line = st["body"]["stackFrames"][0]["line"].as_i64().unwrap();
    assert!((5..=6).contains(&line), "unexpected line: {}", st);

    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    assert!(c.drain_output().contains("7"));
    c.disconnect();

    let bad = temp_program("dap_exception", "(display \"before\\n\")\n(+ 1 'oops)\n");
    let mut c = DapClient::stdio();
    c.initialize(true);
    assert_eq!(
        c.request("launch", json!({"program": bad}))["success"],
        json!(true)
    );
    c.request(
        "setBreakpoints",
        json!({"source": {"path": bad}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": ["uncaught"]}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("exception"), "{}", ev);
    let info = c.request("exceptionInfo", json!({"threadId": 1}));
    assert_eq!(info["success"], json!(true), "{}", info);
    assert!(info["body"]["description"].as_str().is_some());
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    let out = c.drain_output();
    assert!(out.contains("before\n"), "{}", out);
    assert!(out.contains("Error:"), "{}", out);
    c.disconnect();
}

#[test]
fn tcp_listen_attach_stop_on_entry_and_breakpoint() {
    let path = temp_program(
        "tcp_attach",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 5))\n(newline)\n",
    );
    let (mut server, addr) = spawn_listen_server(Some(&path));
    let mut c = TcpDap::connect(&addr);
    assert_eq!(
        c.request("initialize", json!({"adapterID": "scheme-rs"}))["success"],
        json!(true)
    );
    c.wait_event("initialized");
    let r = c.request("attach", json!({"stopOnEntry": true}));
    assert_eq!(r["success"], json!(true), "attach failed: {}", r);
    let bp = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    assert_eq!(bp["body"]["breakpoints"][0]["verified"], json!(true));
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));

    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("entry"), "{}", ev);
    c.request("continue", json!({"threadId": 1}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"), "{}", ev);
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2), "{}", st);
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let x = c.request("evaluate", json!({"expression": "x", "frameId": fid}));
    assert_eq!(x["body"]["result"], json!("5"));
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    c.request("disconnect", json!({}));
    let status = server.wait_exit(WAIT_TIMEOUT).expect("server exit");
    assert!(status.success(), "server exited with {:?}", status);
}

#[cfg(unix)]
#[test]
fn attach_pid_activation_in_desugared_loop_and_global_eval() {
    let path = temp_program("attach_do_global", "(define answer 41)\n(do () (#f))\n");
    let (mut target, sock) = spawn_scheme_rs_target(&path, &[], WAIT_TIMEOUT);
    let pid = target.id();
    let mut c = DapClient::attach(pid, &[], &[]);
    c.initialize(true);
    let r = c.request("attach", json!({}));
    assert_eq!(r["success"], json!(true), "attach failed: {}", r);
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("pause"), "{}", ev);

    let st = c.request("stackTrace", json!({"threadId": 1}));
    let frames = st["body"]["stackFrames"].as_array().unwrap();
    assert!(!frames.is_empty(), "expected a frame: {}", st);
    let ev_global = c.request("evaluate", json!({"expression": "(+ answer 1)"}));
    assert_eq!(
        ev_global["success"],
        json!(true),
        "global evaluate failed: {}",
        ev_global
    );
    assert_eq!(ev_global["body"]["result"], json!("42"));

    c.disconnect();
    c.wait_event("terminated");
    drop(c);
    assert!(target.is_alive(), "target should keep running after detach");
    let _ = std::fs::remove_file(&sock);
}

#[cfg(unix)]
#[test]
fn attach_pid_preconfigured_breakpoint_and_socket_fallback_with_stdio_flag() {
    let path = temp_program(
        "attach_fallback",
        "(define (spin n)\n  (if (= n 0) 'done (spin (- n 1))))\n(spin 1000000000)\n",
    );
    // Target without XDG_RUNTIME_DIR binds under the private temp directory.
    let (mut target, sock) =
        spawn_scheme_rs_target(&path, &[("XDG_RUNTIME_DIR", None)], WAIT_TIMEOUT);
    let pid = target.id();
    // Adapter has a different XDG_RUNTIME_DIR: it must fall back to the temp
    // candidate. Also pass the redundant --stdio flag some editors include.
    let fake_xdg = std::env::temp_dir().join(format!("scheme-rs-e2e-xdg-{}", std::process::id()));
    std::fs::create_dir_all(&fake_xdg).unwrap();
    let mut c = DapClient::attach(
        pid,
        &["--stdio"],
        &[("XDG_RUNTIME_DIR", Some(fake_xdg.to_str().unwrap()))],
    );
    c.initialize(true);
    let r = c.request("attach", json!({}));
    assert_eq!(r["success"], json!(true), "attach failed: {}", r);
    let bp = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    assert_eq!(bp["body"]["breakpoints"][0]["verified"], json!(true));
    let bp_id = bp["body"]["breakpoints"][0]["id"].clone();
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("pause"), "{}", ev);
    c.request("continue", json!({"threadId": 1}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"), "{}", ev);
    assert_eq!(ev["body"]["hitBreakpointIds"], json!([bp_id]));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2), "{}", st);
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let n = c.request("evaluate", json!({"expression": "n", "frameId": fid}));
    let nv: i64 = n["body"]["result"]
        .as_str()
        .expect("n should be a string result")
        .parse()
        .expect("n should be an integer");
    assert!(nv > 0, "n = {}", nv);
    c.disconnect();
    c.wait_event("terminated");
    drop(c);
    assert!(target.is_alive(), "target should keep running after detach");
    let _ = std::fs::remove_file(&sock);
    let _ = std::fs::remove_dir_all(&fake_xdg);
}

#[cfg(unix)]
#[test]
fn attach_nonexistent_pid_fails_fast_with_diagnostic() {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_scheme-rs-dap"));
    cmd.args(["--attach", "4294967295"]);
    let run = run_command_with_input(cmd, "", WAIT_TIMEOUT);
    assert!(!run.timed_out, "attach to missing PID hung");
    assert_eq!(
        run.code,
        Some(1),
        "stdout: {}\nstderr: {}",
        run.stdout,
        run.stderr
    );
    assert!(
        run.stderr.contains("cannot attach to PID 4294967295"),
        "stderr: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("tried:"),
        "stderr should list socket candidates: {}",
        run.stderr
    );
}

#[test]
fn dap_threads_source_modules_next_and_terminate() {
    let path = temp_program(
        "dap_misc",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 5))\n(newline)\n",
    );
    let mut c = DapClient::stdio();
    c.initialize(true);
    assert_eq!(
        c.request("launch", json!({"program": path}))["success"],
        json!(true)
    );
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"), "{}", ev);

    let threads = c.request("threads", json!({}));
    assert_eq!(threads["body"]["threads"][0]["id"], json!(1), "{}", threads);
    let modules = c.request("modules", json!({}));
    assert_eq!(modules["success"], json!(true), "{}", modules);
    assert_eq!(modules["body"]["modules"], json!([]));
    let source = c.request("source", json!({"source": {"path": path}}));
    assert_eq!(source["success"], json!(true), "{}", source);
    assert!(
        source["body"]["content"]
            .as_str()
            .is_some_and(|s| s.contains("add1")),
        "{}",
        source
    );

    assert_eq!(
        c.request("next", json!({"threadId": 1}))["success"],
        json!(true)
    );
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("step"), "{}", ev);
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert!(
        st["body"]["stackFrames"][0]["line"].as_i64().unwrap() >= 2,
        "{}",
        st
    );

    let term = c.request("terminate", json!({}));
    assert_eq!(term["success"], json!(true), "{}", term);
    let _ = c.wait_event("terminated");
    assert!(c.wait_exit(WAIT_TIMEOUT).success());
}

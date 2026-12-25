use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use scheme_rs::dap::{read_message, write_message};
use serde_json::{json, Value as Json};

fn test_command(program: &str) -> Command {
    Command::new(program)
}

/// Long-running test targets are terminated by the test instead of exiting
/// normally; discard their coverage profiles to avoid truncated `.profraw`
/// files breaking `cargo llvm-cov` merging.
fn killable_target_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    if std::env::var_os("LLVM_PROFILE_FILE").is_some() {
        cmd.env("LLVM_PROFILE_FILE", "/dev/null");
    }
    cmd
}

fn temp_program(name: &str, src: &str) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("dap_{}_{}.scm", name, std::process::id()));
    std::fs::write(&path, src).unwrap();
    std::fs::canonicalize(&path)
        .unwrap()
        .to_string_lossy()
        .to_string()
}

struct DapClient {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Json>,
    pending: VecDeque<Json>,
    seq: i64,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl DapClient {
    fn spawn() -> DapClient {
        DapClient::spawn_with_args(&[])
    }

    fn spawn_with_args(args: &[String]) -> DapClient {
        let mut child = test_command(env!("CARGO_BIN_EXE_scheme-rs-dap"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn scheme-rs-dap");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let stderr_pipe = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Ok(Some(msg)) = read_message(&mut reader) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let sink = stderr.clone();
        thread::spawn(move || {
            let mut reader = stderr_pipe;
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => sink.lock().unwrap().extend_from_slice(&buf[..n]),
                }
            }
        });
        DapClient {
            child,
            stdin: Some(stdin),
            rx,
            pending: VecDeque::new(),
            seq: 0,
            stderr,
        }
    }

    fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap().clone()).to_string()
    }

    fn request(&mut self, command: &str, args: Json) -> Json {
        self.seq += 1;
        let seq = self.seq;
        let msg = json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": args
        });
        let stdin = self.stdin.as_mut().expect("adapter stdin");
        write_message(stdin, &msg).unwrap();
        stdin.flush().unwrap();
        loop {
            let msg = self.next_message().unwrap_or_else(|| {
                panic!("no response to {}\nstderr: {}", command, self.stderr_text())
            });
            if msg.get("type").and_then(Json::as_str) == Some("response")
                && msg.get("request_seq").and_then(Json::as_i64) == Some(seq)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    fn next_message(&mut self) -> Option<Json> {
        self.rx.recv_timeout(Duration::from_secs(8)).ok()
    }

    fn wait_event(&mut self, name: &str) -> Json {
        loop {
            if let Some(pos) = self.pending.iter().position(|m| {
                m.get("type").and_then(Json::as_str) == Some("event")
                    && m.get("event").and_then(Json::as_str) == Some(name)
            }) {
                return self.pending.remove(pos).unwrap();
            }
            let msg = self.next_message().unwrap_or_else(|| {
                panic!(
                    "timed out waiting for event {}\nstderr: {}",
                    name,
                    self.stderr_text()
                )
            });
            if msg.get("type").and_then(Json::as_str) == Some("event")
                && msg.get("event").and_then(Json::as_str) == Some(name)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    fn drain_outputs(&mut self) -> String {
        while let Ok(m) = self.rx.try_recv() {
            self.pending.push_back(m);
        }
        let mut out = String::new();
        let mut keep = VecDeque::new();
        for m in self.pending.drain(..) {
            if m.get("event").and_then(Json::as_str) == Some("output") {
                if let Some(s) = m
                    .get("body")
                    .and_then(|b| b.get("output"))
                    .and_then(Json::as_str)
                {
                    out.push_str(s);
                }
            } else {
                keep.push_back(m);
            }
        }
        self.pending = keep;
        out
    }

    fn init(&mut self) -> Json {
        let r = self.request(
            "initialize",
            json!({"adapterID": "scheme-rs", "linesStartAt1": true, "columnsStartAt1": true}),
        );
        assert_eq!(r["success"], json!(true), "initialize failed: {}", r);
        self.wait_event("initialized");
        r
    }

    fn disconnect(&mut self) {
        let _ = self.request("disconnect", json!({}));
    }
}

impl Drop for DapClient {
    fn drop(&mut self) {
        self.stdin.take();
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(300) {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn dap_breakpoint_stack_locals_evaluate_and_output() {
    let path = temp_program(
        "breakpoint",
        "(define (add1 x)\n  (+ x 1))\n(display \"hello\\n\")\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    let r = c.request("launch", json!({"program": path}));
    assert_eq!(r["success"], json!(true), "launch failed: {}", r);
    let r = c.request(
        "setBreakpoints",
        json!({
            "source": {"path": path},
            "breakpoints": [{"line": 2}]
        }),
    );
    assert_eq!(r["success"], json!(true), "setBreakpoints failed: {}", r);
    assert_eq!(r["body"]["breakpoints"][0]["verified"], json!(true));
    let r = c.request("setExceptionBreakpoints", json!({"filters": []}));
    assert_eq!(r["success"], json!(true));
    let r = c.request("configurationDone", json!({}));
    assert_eq!(r["success"], json!(true));

    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    assert_eq!(ev["body"]["threadId"], json!(1));
    let hit_ids = ev["body"]["hitBreakpointIds"].as_array().unwrap();
    assert_eq!(hit_ids.len(), 1);

    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["success"], json!(true), "stackTrace failed: {}", st);
    let frames = st["body"]["stackFrames"].as_array().unwrap();
    assert_eq!(frames[0]["line"], json!(2));
    assert_eq!(frames[0]["name"], json!("+"));
    assert_eq!(frames[0]["source"]["path"], json!(path));
    assert!(frames.iter().any(|f| f["name"] == json!("add1")));
    let fid = frames[0]["id"].as_i64().unwrap();

    let sc = c.request("scopes", json!({"frameId": fid}));
    assert_eq!(sc["success"], json!(true), "scopes failed: {}", sc);
    let scopes = sc["body"]["scopes"].as_array().unwrap();
    let locals_ref = scopes[0]["variablesReference"].as_i64().unwrap();
    assert_eq!(scopes[0]["name"], json!("Locals"));

    let vars = c.request("variables", json!({"variablesReference": locals_ref}));
    assert_eq!(vars["success"], json!(true), "variables failed: {}", vars);
    let var_list = vars["body"]["variables"].as_array().unwrap();
    let x_var = var_list
        .iter()
        .find(|v| v["name"] == json!("x"))
        .expect("local x missing");
    assert_eq!(x_var["value"], json!("5"));

    let ev_res = c.request(
        "evaluate",
        json!({"expression": "x", "frameId": fid, "context": "watch"}),
    );
    assert_eq!(ev_res["success"], json!(true));
    assert_eq!(ev_res["body"]["result"], json!("5"));
    let ev_res = c.request(
        "evaluate",
        json!({"expression": "(+ x 10)", "frameId": fid}),
    );
    assert_eq!(ev_res["body"]["result"], json!("15"));

    let r = c.request("continue", json!({"threadId": 1}));
    assert_eq!(r["success"], json!(true));
    let ev2 = c.wait_event("stopped");
    assert_eq!(ev2["body"]["reason"], json!("breakpoint"));
    let st2 = c.request("stackTrace", json!({"threadId": 1}));
    let fid2 = st2["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let ev_x2 = c.request("evaluate", json!({"expression": "x", "frameId": fid2}));
    assert_eq!(ev_x2["body"]["result"], json!("6"));

    let r = c.request("continue", json!({"threadId": 1}));
    assert_eq!(r["success"], json!(true));
    let terminated = c.wait_event("terminated");
    assert_eq!(terminated["event"], json!("terminated"));
    let out = c.drain_outputs();
    assert!(out.contains("hello\n"), "output: {:?}", out);
    assert!(out.contains("7\n"), "output: {:?}", out);
    // exited may be pending or delivered before terminated; check pending too.
    let mut saw_exit_zero = false;
    for m in &c.pending {
        if m.get("event").and_then(Json::as_str) == Some("exited")
            && m["body"]["exitCode"] == json!(0)
        {
            saw_exit_zero = true;
        }
    }
    assert!(saw_exit_zero, "pending: {:?}", c.pending);
    c.disconnect();
}

#[test]
fn dap_conditional_breakpoint_and_set_variable() {
    let path = temp_program(
        "cond",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 6))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    assert_eq!(
        c.request("launch", json!({"program": path}))["success"],
        json!(true)
    );
    let r = c.request(
        "setBreakpoints",
        json!({
            "source": {"path": path},
            "breakpoints": [{"line": 2, "condition": "(= x 6)"}]
        }),
    );
    assert_eq!(r["body"]["breakpoints"][0]["verified"], json!(true));
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let sc = c.request("scopes", json!({"frameId": fid}));
    let locals_ref = sc["body"]["scopes"][0]["variablesReference"]
        .as_i64()
        .unwrap();
    let sv = c.request(
        "setVariable",
        json!({"variablesReference": locals_ref, "name": "x", "value": "10"}),
    );
    assert_eq!(sv["success"], json!(true), "setVariable failed: {}", sv);
    assert_eq!(sv["body"]["value"], json!("10"));
    let ev_x = c.request("evaluate", json!({"expression": "x", "frameId": fid}));
    assert_eq!(ev_x["body"]["result"], json!("10"));
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    let out = c.drain_outputs();
    assert!(out.contains("11\n"), "output: {:?}", out);
    c.disconnect();
}

#[test]
fn dap_step_in_and_step_out() {
    let path = temp_program(
        "step",
        "(define (f x)\n  (+ x 1))\n(define (g x)\n  (let ((y (f x)))\n    (display y)\n    (+ y 1)))\n(display (g 5))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({
            "source": {"path": path},
            "breakpoints": [{"line": 4}]
        }),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));

    let r = c.request("stepIn", json!({"threadId": 1}));
    assert_eq!(r["success"], json!(true));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("step"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2));

    let r = c.request("stepOut", json!({"threadId": 1}));
    assert_eq!(r["success"], json!(true));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("step"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    let line = st["body"]["stackFrames"][0]["line"].as_i64().unwrap();
    assert!(
        (5..=6).contains(&line),
        "unexpected line after stepOut: {}",
        st
    );

    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    let out = c.drain_outputs();
    assert!(out.contains("7"), "output: {:?}", out);
    c.disconnect();
}

#[test]
fn dap_exception_stops_and_reports() {
    let path = temp_program(
        "exception",
        "(define (boom x)\n  (+ x 'oops))\n(display \"before\\n\")\n(boom 1)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": ["uncaught"]}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("exception"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert!(!st["body"]["stackFrames"].as_array().unwrap().is_empty());
    let info = c.request("exceptionInfo", json!({"threadId": 1}));
    assert_eq!(info["success"], json!(true));
    assert!(info["body"]["description"].as_str().is_some());
    assert_eq!(
        info["body"]["details"]["message"],
        info["body"]["description"]
    );
    let sources = c.request("loadedSources", json!({}));
    assert_eq!(sources["success"], json!(true));
    assert_eq!(sources["body"]["sources"][0]["path"], json!(path));
    c.request("continue", json!({"threadId": 1}));
    let terminated = c.wait_event("terminated");
    assert_eq!(terminated["event"], json!("terminated"));
    let out = c.drain_outputs();
    assert!(out.contains("before\n"), "output: {:?}", out);
    assert!(out.contains("Error:"), "output: {:?}", out);
    let exited = c.pending.iter().find(|m| m["event"] == json!("exited"));
    assert_eq!(
        exited.map(|m| m["body"]["exitCode"].clone()),
        Some(json!(1)),
        "pending: {:?}",
        c.pending
    );
    c.disconnect();
}

#[test]
fn dap_pause_stops_infinite_loop() {
    let path = temp_program("pause", "(define (loop n)\n  (loop (+ n 1)))\n(loop 0)\n");
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    c.wait_event("thread");
    thread::sleep(Duration::from_millis(80));
    let r = c.request("pause", json!({"threadId": 1}));
    assert_eq!(r["success"], json!(true), "pause failed: {}", r);
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("pause"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert!(!st["body"]["stackFrames"].as_array().unwrap().is_empty());
    c.disconnect();
    let _ = c.wait_event("terminated");
}

#[test]
fn dap_zero_based_positions() {
    let path = temp_program(
        "zero",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 5))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    let r = c.request(
        "initialize",
        json!({"adapterID": "scheme-rs", "linesStartAt1": false, "columnsStartAt1": false}),
    );
    assert_eq!(r["success"], json!(true));
    c.wait_event("initialized");
    c.request("launch", json!({"program": path}));
    // 0-based line 1 means source line 2: (  + x 1))
    let r = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 1}]}),
    );
    assert_eq!(r["success"], json!(true), "setBreakpoints failed: {}", r);
    assert_eq!(r["body"]["breakpoints"][0]["verified"], json!(true));
    assert_eq!(r["body"]["breakpoints"][0]["line"], json!(1));
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["success"], json!(true), "stackTrace failed: {}", st);
    let f = &st["body"]["stackFrames"][0];
    assert_eq!(f["line"], json!(1));
    assert_eq!(f["column"], json!(2));
    c.disconnect();
    let _ = c.wait_event("terminated");
}

#[test]
fn dap_disconnect_race_while_stopping() {
    let path = temp_program(
        "race",
        "(define (f x)\n  (+ x 1))\n(display (f 5))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    // Do not wait for `stopped`: the worker may be entering its stop loop
    // concurrently with this disconnect request.
    let r = c.request("disconnect", json!({}));
    assert_eq!(r["success"], json!(true), "disconnect failed: {}", r);
    let ev = c.wait_event("terminated");
    assert_eq!(ev["event"], json!("terminated"));
}

#[test]
fn dap_logpoint_prints_and_does_not_stop() {
    let path = temp_program(
        "logpoint",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    let r = c.request(
        "setBreakpoints",
        json!({
            "source": {"path": path},
            "breakpoints": [{"line": 2, "logMessage": "x={x} next={(+ x 10)}"}]
        }),
    );
    assert_eq!(r["success"], json!(true), "setBreakpoints failed: {}", r);
    assert_eq!(r["body"]["breakpoints"][0]["verified"], json!(true));
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let terminated = c.wait_event("terminated");
    assert_eq!(terminated["event"], json!("terminated"));
    assert!(
        !c.pending
            .iter()
            .any(|m| m.get("event").and_then(Json::as_str) == Some("stopped")),
        "logpoint should not stop: {:?}",
        c.pending
    );
    let out = c.drain_outputs();
    assert!(out.contains("x=5 next=15"), "out: {:?}", out);
    assert!(out.contains("x=6 next=16"), "out: {:?}", out);
    assert!(out.contains("7\n"), "out: {:?}", out);
}

#[test]
fn dap_exception_all_stops_on_caught_error() {
    let path = temp_program(
        "guard",
        "(guard (e (#t (display \"caught\\n\")))\n  (+ 1 'oops))\n(display \"after\\n\")\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": ["all"]}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("exception"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert!(!st["body"]["stackFrames"].as_array().unwrap().is_empty());
    // Evaluating a failing expression while stopped must not dispatch into
    // the debuggee's active guard handler (handler stack is isolated).
    let bad = c.request("evaluate", json!({"expression": "(car 1)"}));
    assert_eq!(
        bad["success"],
        json!(false),
        "evaluate should fail: {}",
        bad
    );
    assert!(
        !c.drain_outputs().contains("caught"),
        "debugger evaluate ran program guard handler before continue"
    );
    c.request("continue", json!({"threadId": 1}));
    let terminated = c.wait_event("terminated");
    assert_eq!(terminated["event"], json!("terminated"));
    let out = c.drain_outputs();
    assert!(out.contains("caught\n"), "out: {:?}", out);
    assert!(out.contains("after\n"), "out: {:?}", out);
    let exited = c.pending.iter().find(|m| m["event"] == json!("exited"));
    assert_eq!(
        exited.map(|m| m["body"]["exitCode"].clone()),
        Some(json!(0)),
        "pending: {:?}",
        c.pending
    );
}

#[test]
fn dap_completions() {
    let path = temp_program(
        "complete",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 5))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    c.wait_event("stopped");
    let r = c.request("completions", json!({"text": "(dis", "column": 5}));
    assert_eq!(r["success"], json!(true), "completions failed: {}", r);
    let labels: Vec<&str> = r["body"]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["label"].as_str())
        .collect();
    assert!(labels.contains(&"display"), "labels: {:?}", labels);
    c.disconnect();
    let _ = c.wait_event("terminated");
}

#[test]
fn dap_record_and_hashtable_expansion() {
    let path = temp_program(
        "records",
        "#!r6rs\n(define-record-type (point make-point point?)\n  (fields x y))\n(define p (make-point 1 2))\n(define h (make-eq-hashtable))\n(hashtable-set! h 'a 42)\n(display \"ready\\n\")\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    let r = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 7}]}),
    );
    assert_eq!(
        r["body"]["breakpoints"][0]["verified"],
        json!(true),
        "{}",
        r
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let sc = c.request("scopes", json!({"frameId": fid}));
    let scopes = sc["body"]["scopes"].as_array().unwrap();
    let globals_ref = scopes
        .iter()
        .find(|s| s["name"] == json!("Globals"))
        .unwrap()["variablesReference"]
        .as_i64()
        .unwrap();
    let vars = c.request("variables", json!({"variablesReference": globals_ref}));
    let var_list = vars["body"]["variables"].as_array().unwrap();
    let p_ref = var_list
        .iter()
        .find(|v| v["name"] == json!("p"))
        .expect("p missing")["variablesReference"]
        .as_i64()
        .unwrap();
    let p_fields = c.request("variables", json!({"variablesReference": p_ref}));
    let fields = p_fields["body"]["variables"].as_array().unwrap();
    assert_eq!(fields.len(), 2, "record fields: {:?}", fields);
    assert_eq!(fields[0]["name"], json!("x"));
    assert_eq!(fields[0]["value"], json!("1"));
    assert_eq!(fields[1]["name"], json!("y"));
    assert_eq!(fields[1]["value"], json!("2"));
    let sv = c.request(
        "setVariable",
        json!({"variablesReference": p_ref, "name": "x", "value": "9"}),
    );
    assert_eq!(sv["success"], json!(true), "setVariable failed: {}", sv);
    let h_ref = var_list
        .iter()
        .find(|v| v["name"] == json!("h"))
        .expect("h missing")["variablesReference"]
        .as_i64()
        .unwrap();
    let entries = c.request("variables", json!({"variablesReference": h_ref}));
    let entries = entries["body"]["variables"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "hashtable entries: {:?}", entries);
    assert!(entries[0]["name"].as_str().unwrap().contains('a'));
    assert_eq!(entries[0]["value"], json!("42"));
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    assert!(c.drain_outputs().contains("ready\n"));
    c.disconnect();
}

#[test]
fn dap_breakpoint_slides_to_next_expression_line() {
    let path = temp_program(
        "slide",
        "(define (f x)\n  ; comment-only line\n  (+ x 1))\n(display (f 5))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    let r = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    assert_eq!(
        r["body"]["breakpoints"][0]["verified"],
        json!(true),
        "{}",
        r
    );
    assert_eq!(r["body"]["breakpoints"][0]["line"], json!(3), "{}", r);
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(3));
    c.disconnect();
    let _ = c.wait_event("terminated");
}

#[test]
fn dap_function_breakpoints_with_condition() {
    let path = temp_program(
        "funcbp",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    let r = c.request(
        "setFunctionBreakpoints",
        json!({"breakpoints": [{"name": "add1", "condition": "(= x 6)"}]}),
    );
    assert_eq!(
        r["success"],
        json!(true),
        "setFunctionBreakpoints failed: {}",
        r
    );
    assert_eq!(r["body"]["breakpoints"][0]["verified"], json!(true));
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    assert_eq!(ev["body"]["hitBreakpointIds"].as_array().unwrap().len(), 1);
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2));
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let x = c.request("evaluate", json!({"expression": "x", "frameId": fid}));
    assert_eq!(x["body"]["result"], json!("6"));
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    assert!(c.drain_outputs().contains("7\n"));
    c.disconnect();
}

#[test]
fn dap_restart_reuses_program_and_breakpoints() {
    let path = temp_program(
        "restart",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let _ = c.wait_event("stopped");
    let st = c.request("stackTrace", json!({"threadId": 1}));
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let x1 = c.request("evaluate", json!({"expression": "x", "frameId": fid}));
    assert_eq!(x1["body"]["result"], json!("5"));

    let r = c.request("restart", json!({}));
    assert_eq!(r["success"], json!(true), "restart failed: {}", r);
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let x1 = c.request("evaluate", json!({"expression": "x", "frameId": fid}));
    assert_eq!(x1["body"]["result"], json!("5"));
    // No stale terminated event from the replaced worker.
    assert!(
        !c.pending
            .iter()
            .any(|m| m.get("event").and_then(Json::as_str) == Some("terminated")),
        "stale event leaked: {:?}",
        c.pending
    );
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("stopped");
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    assert!(c.drain_outputs().contains("7\n"));
    c.disconnect();
}

struct TcpDap {
    stream: TcpStream,
    reader: BufReader<TcpStream>,
    pending: VecDeque<Json>,
    seq: i64,
}

impl TcpDap {
    fn connect(addr: &str) -> TcpDap {
        let stream = TcpStream::connect(addr).expect("connect debug server");
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        TcpDap {
            stream,
            reader,
            pending: VecDeque::new(),
            seq: 0,
        }
    }

    fn request(&mut self, command: &str, args: Json) -> Json {
        self.seq += 1;
        let seq = self.seq;
        let msg = json!({
            "seq": seq,
            "type": "request",
            "command": command,
            "arguments": args
        });
        write_message(&mut self.stream, &msg).unwrap();
        self.stream.flush().unwrap();
        loop {
            let msg = read_message(&mut self.reader)
                .unwrap()
                .expect("connection closed while waiting for response");
            if msg.get("type").and_then(Json::as_str) == Some("response")
                && msg.get("request_seq").and_then(Json::as_i64) == Some(seq)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    fn wait_event(&mut self, name: &str) -> Json {
        loop {
            if let Some(pos) = self.pending.iter().position(|m| {
                m.get("type").and_then(Json::as_str) == Some("event")
                    && m.get("event").and_then(Json::as_str) == Some(name)
            }) {
                return self.pending.remove(pos).unwrap();
            }
            let msg = read_message(&mut self.reader)
                .unwrap()
                .expect("connection closed while waiting for event");
            if msg.get("type").and_then(Json::as_str) == Some("event")
                && msg.get("event").and_then(Json::as_str) == Some(name)
            {
                return msg;
            }
            self.pending.push_back(msg);
        }
    }

    fn drain_outputs(&mut self) -> String {
        let mut out = String::new();
        let mut keep = VecDeque::new();
        for m in self.pending.drain(..) {
            if m.get("event").and_then(Json::as_str) == Some("output") {
                if let Some(s) = m
                    .get("body")
                    .and_then(|b| b.get("output"))
                    .and_then(Json::as_str)
                {
                    out.push_str(s);
                }
            } else {
                keep.push_back(m);
            }
        }
        self.pending = keep;
        out
    }
}

#[test]
fn dap_tcp_listen_and_attach() {
    let path = temp_program(
        "attach",
        "(define (add1 x)\n  (+ x 1))\n(display (add1 5))\n(newline)\n",
    );
    let mut child = test_command(env!("CARGO_BIN_EXE_scheme-rs-dap"))
        .args(["--listen", "127.0.0.1:0", &path])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn --listen server");
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let addr = line
        .split_whitespace()
        .last()
        .expect("listening address")
        .to_string();
    assert!(line.contains("listening on"), "line: {:?}", line);

    let mut c = TcpDap::connect(&addr);
    let r = c.request(
        "initialize",
        json!({"adapterID": "scheme-rs", "linesStartAt1": true, "columnsStartAt1": true}),
    );
    assert_eq!(r["success"], json!(true), "initialize failed: {}", r);
    c.wait_event("initialized");
    // The program is already loaded in the target interpreter; attach
    // instead of launch starts it on configurationDone.
    let r = c.request("attach", json!({"stopOnEntry": false}));
    assert_eq!(r["success"], json!(true), "attach failed: {}", r);
    let r = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    assert_eq!(
        r["body"]["breakpoints"][0]["verified"],
        json!(true),
        "{}",
        r
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2));
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let x = c.request("evaluate", json!({"expression": "x", "frameId": fid}));
    assert_eq!(x["body"]["result"], json!("5"));
    c.request("continue", json!({"threadId": 1}));
    c.wait_event("terminated");
    assert!(c.drain_outputs().contains("6\n"));
    c.request("disconnect", json!({}));
    let status = child.wait().unwrap();
    assert!(status.success(), "server exit: {:?}", status);
}

#[test]
fn dap_tcp_listen_remote_launch() {
    let path = temp_program("remote_launch", "(display \"remote\\n\")\n(newline)\n");
    let mut child = test_command(env!("CARGO_BIN_EXE_scheme-rs-dap"))
        .args(["--listen", "127.0.0.1:0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn --listen server");
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let addr = line.split_whitespace().last().unwrap().to_string();
    let mut c = TcpDap::connect(&addr);
    let r = c.request("initialize", json!({"adapterID": "scheme-rs"}));
    assert_eq!(r["success"], json!(true));
    c.wait_event("initialized");
    let r = c.request("launch", json!({"program": path}));
    assert_eq!(r["success"], json!(true), "remote launch failed: {}", r);
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    c.wait_event("terminated");
    assert!(c.drain_outputs().contains("remote\n"));
    c.request("disconnect", json!({}));
    let status = child.wait().unwrap();
    assert!(status.success(), "server exit: {:?}", status);
}

#[cfg(unix)]
#[test]
fn dap_attach_by_pid_to_running_scheme_rs() {
    let path = temp_program(
        "attach_pid",
        "(define (spin n)\n  (if (= n 0)\n      (begin (display \"done\") (newline))\n      (spin (- n 1))))\n(spin 1000000000)\n",
    );
    let mut target = killable_target_command(env!("CARGO_BIN_EXE_scheme-rs"))
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn scheme-rs target");
    let pid = target.id();
    let sock = scheme_rs::attach::socket_path(pid);
    for _ in 0..200 {
        if sock.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(sock.exists(), "attach socket missing: {}", sock.display());

    let mut c = DapClient::spawn_with_args(&["--attach".to_string(), pid.to_string()]);
    c.init();
    let r = c.request("attach", json!({}));
    assert_eq!(r["success"], json!(true), "attach failed: {}", r);
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("pause"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    let frames = st["body"]["stackFrames"].as_array().unwrap();
    assert!(!frames.is_empty());
    // The first evaluation event after arming can be a synthetic/span-less
    // form depending on timing (documented line 0); the breakpoint hit below
    // must still resolve to the source line.
    assert!(
        frames
            .iter()
            .any(|f| f["line"] == json!(0) || f["line"] == json!(2) || f["line"] == json!(4)),
        "unexpected stack frames: {:?}",
        frames
    );

    // Breakpoints can be installed while stopped and take effect on continue.
    let bp = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    assert_eq!(
        bp["body"]["breakpoints"][0]["verified"],
        json!(true),
        "{}",
        bp
    );
    c.request("continue", json!({"threadId": 1}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2));
    let fid = st["body"]["stackFrames"][0]["id"].as_i64().unwrap();
    let n = c.request("evaluate", json!({"expression": "n", "frameId": fid}));
    assert_eq!(n["success"], json!(true), "evaluate failed: {}", n);
    let nv: i64 = n["body"]["result"]
        .as_str()
        .unwrap()
        .parse()
        .expect("n should be an integer");
    assert!(nv > 0);

    // Disconnect detaches: the target process keeps running.
    c.request("disconnect", json!({}));
    let _ = c.wait_event("terminated");
    drop(c);
    thread::sleep(Duration::from_millis(100));
    assert!(
        target.try_wait().unwrap().is_none(),
        "target should keep running after detach"
    );
    let _ = target.kill();
    let _ = target.wait();
    let _ = std::fs::remove_file(&sock);
}

#[test]
fn dap_set_breakpoint_while_running_applies_immediately() {
    let path = temp_program(
        "bp_running",
        "(define (spin n)\n  (if (= n 0)\n      'done\n      (spin (- n 1))))\n(spin 1000000000)\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    c.wait_event("thread");
    thread::sleep(Duration::from_millis(60));
    let bp = c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 2}]}),
    );
    assert_eq!(
        bp["body"]["breakpoints"][0]["verified"],
        json!(true),
        "{}",
        bp
    );
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("breakpoint"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["body"]["stackFrames"][0]["line"], json!(2));
    c.request("disconnect", json!({}));
    let _ = c.wait_event("terminated");
}

#[test]
fn dap_exit_builtin_reports_exit_code() {
    let path = temp_program("exit_code", "(display \"bye\\n\")\n(exit 3)\n");
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let terminated = c.wait_event("terminated");
    assert_eq!(terminated["event"], json!("terminated"));
    let exited = c
        .pending
        .iter()
        .find(|m| m["event"] == json!("exited"))
        .expect("exited event missing");
    assert_eq!(exited["body"]["exitCode"], json!(3));
    assert!(c.drain_outputs().contains("bye\n"));
    c.disconnect();
}

#[test]
fn dap_function_breakpoint_does_not_use_outer_primitive_name() {
    let path = temp_program(
        "funcbp_map",
        "(define (cb x) x)\n(for-each cb '(1 2))\n(display \"done\\n\")\n",
    );
    let mut c = DapClient::spawn();
    c.init();
    c.request("launch", json!({"program": path}));
    let r = c.request(
        "setFunctionBreakpoints",
        json!({"breakpoints": [{"name": "for-each"}]}),
    );
    assert_eq!(r["body"]["breakpoints"][0]["verified"], json!(true));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": []}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let terminated = c.wait_event("terminated");
    assert_eq!(terminated["event"], json!("terminated"));
    assert!(
        !c.pending
            .iter()
            .any(|m| m.get("event").and_then(Json::as_str) == Some("stopped")),
        "false function breakpoint stop: {:?}",
        c.pending
    );
    assert!(c.drain_outputs().contains("done\n"));
    c.disconnect();
}

#[test]
fn dap_completions_zero_based_and_macro_hygiene() {
    let path = temp_program(
        "complete2",
        "(define-syntax my-mac\n  (syntax-rules ()\n    ((_ x) x)))\n(define (add1 x)\n  (+ x 1))\n(display (my-mac (add1 5)))\n(newline)\n",
    );
    let mut c = DapClient::spawn();
    let r = c.request(
        "initialize",
        json!({"adapterID": "scheme-rs", "linesStartAt1": true, "columnsStartAt1": false}),
    );
    assert_eq!(r["success"], json!(true));
    c.wait_event("initialized");
    c.request("launch", json!({"program": path}));
    c.request(
        "setBreakpoints",
        json!({"source": {"path": path}, "breakpoints": [{"line": 5}]}),
    );
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    c.wait_event("stopped");
    // 0-based column 3 means cursor after "(my".
    let r = c.request("completions", json!({"text": "(my", "column": 3}));
    assert_eq!(r["success"], json!(true), "completions failed: {}", r);
    let targets = r["body"]["targets"].as_array().unwrap();
    let labels: Vec<&str> = targets.iter().filter_map(|t| t["label"].as_str()).collect();
    assert!(labels.contains(&"my-mac"), "labels: {:?}", labels);
    assert!(
        labels.iter().all(|l| !l.contains(' ')),
        "hygienic renamed symbol leaked: {:?}",
        labels
    );
    c.disconnect();
    let _ = c.wait_event("terminated");
}

#[cfg(unix)]
#[test]
fn attach_socket_is_private_and_cleaned_up() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path = temp_program(
        "attach_lifecycle",
        "(define (spin n)\n  (if (= n 0)\n      'done\n      (spin (- n 1))))\n(spin 400000)\n",
    );
    let mut child = test_command(env!("CARGO_BIN_EXE_scheme-rs"))
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn scheme-rs");
    let pid = child.id();
    let sock = scheme_rs::attach::socket_path(pid);
    for _ in 0..200 {
        if sock.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(sock.exists(), "attach socket missing: {}", sock.display());
    let meta = std::fs::metadata(&sock).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    if let Some(dir) = sock.parent() {
        if dir
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("scheme-rs-"))
        {
            assert_eq!(std::fs::metadata(dir).unwrap().mode() & 0o777, 0o700);
        }
    }
    let _ = meta.uid();
    assert!(child.wait().unwrap().success());
    assert!(!sock.exists(), "socket was not cleaned up on exit");

    // Opt-out env var must not create an endpoint.
    let mut child = killable_target_command(env!("CARGO_BIN_EXE_scheme-rs"))
        .arg(&path)
        .env("SCHEME_RS_NO_ATTACH", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn scheme-rs (no attach)");
    let pid = child.id();
    let sock = scheme_rs::attach::socket_path(pid);
    thread::sleep(Duration::from_millis(50));
    assert!(
        child.try_wait().unwrap().is_none(),
        "spin program exited too fast for no-attach check"
    );
    assert!(!sock.exists(), "SCHEME_RS_NO_ATTACH still created socket");
    let _ = child.kill();
    let _ = child.wait();

    // (exit N) must propagate the exit code and still clean up the socket.
    let exit_path = temp_program("attach_exit", "(exit 7)\n");
    let mut child = test_command(env!("CARGO_BIN_EXE_scheme-rs"))
        .arg(&exit_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn scheme-rs exit");
    let pid = child.id();
    let sock = scheme_rs::attach::socket_path(pid);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(7));
    assert!(!sock.exists(), "socket leaked after (exit 7)");
}

#[cfg(unix)]
#[test]
fn dap_attach_activates_inside_desugared_loop() {
    // `do` desugars into synthetic loop code without its own source spans;
    // attach must still pause at the next evaluation event.
    let path = temp_program("attach_do", "(do () (#f))\n");
    let mut target = killable_target_command(env!("CARGO_BIN_EXE_scheme-rs"))
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn scheme-rs target");
    let pid = target.id();
    let sock = scheme_rs::attach::socket_path(pid);
    for _ in 0..200 {
        if sock.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(sock.exists(), "attach socket missing: {}", sock.display());

    let mut c = DapClient::spawn_with_args(&["--attach".to_string(), pid.to_string()]);
    c.init();
    let r = c.request("attach", json!({}));
    assert_eq!(r["success"], json!(true), "attach failed: {}", r);
    c.request("setExceptionBreakpoints", json!({"filters": []}));
    c.request("configurationDone", json!({}));
    let ev = c.wait_event("stopped");
    assert_eq!(ev["body"]["reason"], json!("pause"));
    let st = c.request("stackTrace", json!({"threadId": 1}));
    assert_eq!(st["success"], json!(true), "stackTrace failed: {}", st);
    assert!(
        !st["body"]["stackFrames"].as_array().unwrap().is_empty(),
        "expected a frame: {}",
        st
    );
    c.request("disconnect", json!({}));
    let _ = c.wait_event("terminated");
    drop(c);
    thread::sleep(Duration::from_millis(100));
    assert!(
        target.try_wait().unwrap().is_none(),
        "target should keep running after detach"
    );
    let _ = target.kill();
    let _ = target.wait();
}

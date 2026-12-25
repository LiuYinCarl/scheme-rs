use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use scheme_rs::builtins;
use scheme_rs::debug::{
    Breakpoint, DebugFrontend, DebugSession, ResumeAction, StopContext, StopReason,
};
use scheme_rs::dialect::Dialect;
use scheme_rs::eval;
use scheme_rs::reader;
use scheme_rs::value::Value;

#[derive(Clone, Debug)]
struct StopRecord {
    reason: String,
    line: u32,
    frames: Vec<(String, Option<u32>)>,
    eval_x: Option<String>,
}

struct ScriptFrontend {
    actions: VecDeque<ResumeAction>,
    stops: Rc<RefCell<Vec<StopRecord>>>,
}

impl DebugFrontend for ScriptFrontend {
    fn on_stop(&mut self, ctx: &mut StopContext, reason: StopReason) -> ResumeAction {
        let frames = ctx
            .frames()
            .iter()
            .map(|f| (f.name.clone(), f.span.as_ref().map(|s| s.start_line)))
            .collect();
        let line = ctx
            .frames()
            .first()
            .and_then(|f| f.span.as_ref())
            .map(|s| s.start_line)
            .unwrap_or(0);
        let eval_x = ctx
            .evaluate_at(Some(0), "x")
            .ok()
            .map(|v| scheme_rs::printer::write_to_string(&v));
        self.stops.borrow_mut().push(StopRecord {
            reason: reason.dap_reason().to_string(),
            line,
            frames,
            eval_x,
        });
        self.actions.pop_front().unwrap_or(ResumeAction::Continue)
    }
}

struct RunResult {
    value: Result<Value, String>,
    stops: Vec<StopRecord>,
}

fn run_program(
    source: &str,
    bps: Vec<(i64, u32)>,
    actions: Vec<ResumeAction>,
    stop_on_entry: bool,
) -> RunResult {
    let file = "/tmp/debug-test.scm";
    let (dialect, forms, spans) =
        reader::read_program_with_spans(source, Dialect::R5rs, file).expect("read");
    let env = builtins::standard_env_with(dialect);
    let breakpoints = bps
        .into_iter()
        .map(|(id, line)| Breakpoint {
            id,
            file: file.to_string(),
            line,
            condition: None,
            hit_condition: None,
            log_message: None,
            enabled: true,
            hits: 0,
            ignore: 0,
        })
        .collect();
    let stops = Rc::new(RefCell::new(Vec::new()));
    let frontend = ScriptFrontend {
        actions: actions.into_iter().collect(),
        stops: stops.clone(),
    };
    let pause = Arc::new(AtomicBool::new(false));
    let abort = Arc::new(AtomicBool::new(false));
    let session = Rc::new(DebugSession::new(
        spans,
        env.clone(),
        dialect,
        breakpoints,
        vec![],
        stop_on_entry,
        Box::new(frontend),
        pause,
        abort,
    ));
    let value = scheme_rs::debug::with_session(session, || eval::eval_program(forms, &env))
        .map_err(|e| e.to_string());
    let stops = stops.borrow().clone();
    RunResult { value, stops }
}

#[test]
fn breakpoint_hits_and_frame_eval() {
    let src = "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n";
    let out = run_program(
        src,
        vec![(1, 2)],
        vec![ResumeAction::Continue, ResumeAction::Continue],
        false,
    );
    assert!(
        out.value.is_ok(),
        "eval failed: {:?}",
        out.value.as_ref().err()
    );
    assert_eq!(out.stops.len(), 2, "stops: {:?}", out.stops);
    for (stop, x) in out.stops.iter().zip(["5", "6"]) {
        assert_eq!(stop.reason, "breakpoint");
        assert_eq!(stop.line, 2);
        assert_eq!(stop.eval_x.as_deref(), Some(x));
        assert_eq!(stop.frames[0].0, "+");
        assert!(
            stop.frames
                .iter()
                .any(|(n, l)| n == "add1" && *l == Some(3)),
            "frames: {:?}",
            stop.frames
        );
    }
}

#[test]
fn step_over_and_step_in_to_function() {
    // Line 4 calls f; stepping in from line 4 should reach line 2.
    let src = "(define (f x)\n  (+ x 1))\n(define (g x)\n  (let ((y (f x)))\n    (display y)\n    (+ y 1)))\n(display (g 5))\n(newline)\n";
    let out = run_program(
        src,
        vec![(1, 4)],
        vec![
            ResumeAction::StepIn,  // enter f -> line 2
            ResumeAction::StepOut, // back to g after f returns
            ResumeAction::Continue,
        ],
        false,
    );
    assert!(
        out.value.is_ok(),
        "eval failed: {:?}",
        out.value.as_ref().err()
    );
    assert_eq!(out.stops.len(), 3, "stops: {:?}", out.stops);
    assert_eq!(out.stops[0].line, 4);
    assert_eq!(out.stops[1].line, 2, "stops: {:?}", out.stops);
    assert_eq!(out.stops[1].reason, "step");
    assert_eq!(out.stops[1].eval_x.as_deref(), Some("5"));
    assert_eq!(out.stops[2].line, 5, "stops: {:?}", out.stops);
    assert_eq!(out.stops[2].reason, "step");
}

#[test]
fn conditional_breakpoint() {
    let src = "(define (add1 x)\n  (+ x 1))\n(display (add1 (add1 5)))\n(newline)\n";
    let file = "/tmp/debug-test.scm";
    let (dialect, forms, spans) =
        reader::read_program_with_spans(src, Dialect::R5rs, file).unwrap();
    let env = builtins::standard_env_with(dialect);
    let bps = vec![Breakpoint {
        id: 7,
        file: file.to_string(),
        line: 2,
        condition: Some("(= x 6)".into()),
        hit_condition: None,
        log_message: None,
        enabled: true,
        hits: 0,
        ignore: 0,
    }];
    let stops = Rc::new(RefCell::new(Vec::new()));
    let fe = ScriptFrontend {
        actions: VecDeque::new(),
        stops: stops.clone(),
    };
    let session = Rc::new(DebugSession::new(
        spans,
        env.clone(),
        dialect,
        bps,
        vec![],
        false,
        Box::new(fe),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    ));
    let res = scheme_rs::debug::with_session(session, || eval::eval_program(forms, &env));
    assert!(res.is_ok());
    let stops = stops.borrow();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].eval_x.as_deref(), Some("6"));
}

#[test]
fn exception_filter_stops_on_error() {
    let src = "(display \"before\")\n(+ 1 'oops)\n";
    let file = "/tmp/debug-test.scm";
    let (dialect, forms, spans) =
        reader::read_program_with_spans(src, Dialect::R5rs, file).unwrap();
    let env = builtins::standard_env_with(dialect);
    let stops = Rc::new(RefCell::new(Vec::new()));
    let fe = ScriptFrontend {
        actions: VecDeque::new(),
        stops: stops.clone(),
    };
    let session = Rc::new(DebugSession::new(
        spans,
        env.clone(),
        dialect,
        vec![],
        vec!["uncaught".into()],
        false,
        Box::new(fe),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    ));
    let res = scheme_rs::debug::with_session(session, || eval::eval_program(forms, &env));
    assert!(res.is_err());
    let stops = stops.borrow();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].reason, "exception");
}

#[test]
fn source_spans_track_lines_and_columns() {
    use scheme_rs::value::{list_to_vec, Value};
    let src = "; comment\n(define x\n  (+ 1\n     2))\n(display x)\n";
    let file = "/tmp/debug-spans.scm";
    let (_dialect, forms, spans) =
        reader::read_program_with_spans(src, Dialect::R5rs, file).unwrap();
    let define_span = spans.span_of(&forms[0]).unwrap();
    assert_eq!(define_span.start_line, 2);
    assert_eq!(define_span.start_col, 1);
    assert_eq!(define_span.end_line, 4);
    let (items, _) = list_to_vec(&forms[0]).unwrap();
    // (define x (+ 1 2)): the init list is the fourth element.
    let init = items.last().unwrap();
    let init_span = spans.span_of(init).unwrap();
    assert_eq!(init_span.start_line, 3);
    assert_eq!(init_span.start_col, 3);
    assert_eq!(init_span.end_line, 4);
    assert!(matches!(init, Value::Pair(_)));
    let display_span = spans.span_of(&forms[1]).unwrap();
    assert_eq!(display_span.start_line, 5);
    assert_eq!(spans.line_starts().len(), 3);
}

#[test]
fn next_skips_subexpressions_and_calls() {
    let src = "(define (f x)\n  (+ x 1))\n(define (g x)\n  (let ((y (f x)))\n    (display y)\n    (+ y 1)))\n(display (g 5))\n(newline)\n";
    let out = run_program(
        src,
        vec![(1, 5)],
        vec![
            ResumeAction::Next, // line 5 -> line 6, skipping display internals
            ResumeAction::Continue,
        ],
        false,
    );
    assert!(
        out.value.is_ok(),
        "eval failed: {:?}",
        out.value.as_ref().err()
    );
    assert_eq!(out.stops.len(), 2, "stops: {:?}", out.stops);
    assert_eq!(out.stops[0].line, 5);
    assert_eq!(out.stops[1].line, 6, "stops: {:?}", out.stops);
    assert_eq!(out.stops[1].reason, "step");
    assert_eq!(out.stops[1].eval_x.as_deref(), Some("5"));
}

#[test]
fn breakpoint_survives_continuation_reentry() {
    let src = "(define saved #f)\n(define (f)\n  (let ((v (call/cc (lambda (k) (set! saved k) 1))))\n    (display v)\n    (+ v 1)))\n(f)\n(if saved (let ((k saved)) (set! saved #f) (k 2)))\n";
    let out = run_program(
        src,
        vec![(1, 4)],
        vec![ResumeAction::Continue, ResumeAction::Continue],
        false,
    );
    assert!(
        out.value.is_ok(),
        "eval failed: {:?}",
        out.value.as_ref().err()
    );
    assert_eq!(out.stops.len(), 2, "stops: {:?}", out.stops);
    assert!(out.stops.iter().all(|s| s.line == 4));
    assert_eq!(out.stops[0].frames[0].0, "display");
}

#[test]
fn top_level_call_frames_cleared_between_forms() {
    let src = "(define (f)\n  1)\n(f)\n(+ 1 'x)\n";
    let out = run_program(src, vec![(1, 4)], vec![ResumeAction::Continue], false);
    assert!(out.value.is_err());
    assert_eq!(out.stops.len(), 1, "stops: {:?}", out.stops);
    let stop = &out.stops[0];
    assert_eq!(stop.line, 4);
    assert_eq!(
        stop.frames.len(),
        1,
        "stale frame leaked: {:?}",
        stop.frames
    );
    assert!(!stop.frames.iter().any(|(n, _)| n == "f"));
}

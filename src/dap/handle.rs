//! DAP request dispatch (`initialize`, `launch`, breakpoints, stepping, ...).

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value as Json};

use super::{DapBp, DapFunctionBp, InspectRequest, ServerState};
use crate::debug::ResumeAction;
use crate::dialect::Dialect;
use crate::error::EvalError;

struct LaunchArgs {
    program: String,
    cwd: Option<String>,
    stop_on_entry: bool,
}

fn parse_launch(args: &Json) -> Result<LaunchArgs, EvalError> {
    let program = args
        .get("program")
        .and_then(Json::as_str)
        .ok_or_else(|| "launch: missing 'program'".to_string())?
        .to_string();
    let cwd = args
        .get("cwd")
        .and_then(Json::as_str)
        .map(|s| s.to_string());
    let stop_on_entry = args
        .get("stopOnEntry")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    Ok(LaunchArgs {
        program,
        cwd,
        stop_on_entry,
    })
}

fn normalize_path(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string())
}

pub(super) fn handle_client(state: &mut ServerState, msg: Json) {
    if msg.get("type").and_then(Json::as_str) != Some("request") {
        return;
    }
    let command = msg
        .get("command")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let args = msg.get("arguments").cloned().unwrap_or(json!({}));

    match command.as_str() {
        "initialize" => {
            state.one_based_lines = args
                .get("linesStartAt1")
                .and_then(Json::as_bool)
                .unwrap_or(true);
            state.one_based_columns = args
                .get("columnsStartAt1")
                .and_then(Json::as_bool)
                .unwrap_or(true);
            let caps = json!({
                "supportsConfigurationDoneRequest": true,
                "supportsConditionalBreakpoints": true,
                "supportsHitConditionalBreakpoints": true,
                "supportsEvaluateForHovers": true,
                "supportsTerminateRequest": true,
                "supportsSetVariable": true,
                "supportsExceptionInfoRequest": true,
                "supportsCompletionsRequest": true,
                "supportsRestartRequest": true,
                "supportsStepBack": false,
                "supportsFunctionBreakpoints": true,
                "supportsBreakpointLocationsRequest": false,
                "exceptionBreakpointFilters": [
                    {"filter": "uncaught", "label": "Uncaught Exceptions", "default": true},
                    {"filter": "all", "label": "All Exceptions", "default": false}
                ]
            });
            state.respond_ok(&msg, Some(caps));
            state.send_event("initialized", json!({}));
        }
        "launch" => {
            if state.program.is_some() {
                state.respond_err(&msg, "launch: already launched");
                return;
            }
            let la = match parse_launch(&args) {
                Ok(la) => la,
                Err(e) => {
                    state.respond_err(&msg, e.message());
                    return;
                }
            };
            let mut path = Path::new(&la.program).to_path_buf();
            if path.is_relative() {
                if let Some(cwd) = &la.cwd {
                    path = Path::new(cwd).join(path);
                }
            }
            let canonical = normalize_path(&path.to_string_lossy());
            let content = match std::fs::read_to_string(&canonical) {
                Ok(c) => c,
                Err(e) => {
                    state.respond_err(&msg, format!("cannot read program {}: {}", canonical, e));
                    return;
                }
            };
            let default_dialect = if state.default_dialect.is_r6rs()
                || canonical.ends_with(".sls")
                || canonical.ends_with(".r6rs")
            {
                Dialect::R6rs
            } else {
                Dialect::R5rs
            };
            state.default_dialect = default_dialect;
            state.program = Some(canonical);
            state.content = Some(content);
            state.stop_on_entry = la.stop_on_entry;
            state.respond_ok(&msg, None);
        }
        "attach" => {
            if state.program.is_none() || state.content.is_none() {
                state.respond_err(
                    &msg,
                    "attach: no target program; start `scheme-rs-dap --listen ADDR program.scm`",
                );
                return;
            }
            if let Some(b) = args.get("stopOnEntry").and_then(Json::as_bool) {
                state.stop_on_entry = b;
            }
            state.respond_ok(&msg, None);
        }
        "configurationDone" => {
            if state.program.is_none() || state.content.is_none() {
                state.respond_err(&msg, "configurationDone: launch first");
                return;
            }
            if state.configured {
                state.respond_ok(&msg, None);
                return;
            }
            if state.attached {
                // Publish breakpoints/filters to the passive live session,
                // arm it, and stop at the next safe point (GDB-style attach).
                state.sync_worker_config();
                state.pause.store(true, Ordering::SeqCst);
                if let Some(flag) = &state.attach_active {
                    flag.store(true, Ordering::SeqCst);
                }
                state.configured = true;
                state.respond_ok(&msg, None);
                state.send_event("thread", json!({"reason": "started", "threadId": 1}));
                return;
            }
            if let Err(e) = state.start_worker() {
                state.respond_err(&msg, e.message());
                return;
            }
            state.respond_ok(&msg, None);
            state.send_event("thread", json!({"reason": "started", "threadId": 1}));
        }
        "setBreakpoints" => {
            let raw_source = args.get("source").cloned().unwrap_or(json!({}));
            let Some(path) = raw_source.get("path").and_then(Json::as_str) else {
                state.respond_err(&msg, "setBreakpoints: missing source.path");
                return;
            };
            let file = normalize_path(path);
            let lines = state.ensure_source_lines(&file);
            let requested = args
                .get("breakpoints")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default();
            let mut stored = Vec::new();
            let mut response = Vec::new();
            for bp in requested {
                let raw_line = bp.get("line").and_then(Json::as_u64).unwrap_or(0) as u32;
                let requested_line = if state.one_based_lines {
                    raw_line
                } else {
                    raw_line.saturating_add(1)
                };
                let resolved = crate::source_map::resolve_line_from_starts(&lines, requested_line);
                let line = resolved.unwrap_or(requested_line);
                let out_line = if state.one_based_lines {
                    line
                } else {
                    line.saturating_sub(1)
                };
                let condition = bp
                    .get("condition")
                    .and_then(Json::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string());
                let hit_condition = bp
                    .get("hitCondition")
                    .and_then(Json::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string());
                let log_message = bp
                    .get("logMessage")
                    .and_then(Json::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let id = state.next_bp_id;
                state.next_bp_id += 1;
                let verified = resolved.is_some();
                stored.push(DapBp {
                    id,
                    line,
                    condition,
                    hit_condition,
                    log_message,
                });
                response.push(json!({
                    "id": id,
                    "verified": verified,
                    "line": out_line,
                    "source": {"path": file, "name": Path::new(&file).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()}
                }));
            }
            state.breakpoints.insert(file, stored);
            if state.configured {
                state.sync_worker_config();
            }
            state.respond_ok(&msg, Some(json!({"breakpoints": response})));
        }
        "setExceptionBreakpoints" => {
            let filters: Vec<String> = args
                .get("filters")
                .and_then(Json::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Json::as_str)
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            state.exception_filters = filters.clone();
            if state.configured {
                state.sync_worker_config();
            }
            let bps: Vec<Json> = filters
                .iter()
                .map(|f| json!({"verified": true, "message": f}))
                .collect();
            state.respond_ok(&msg, Some(json!({"breakpoints": bps})));
        }
        "setFunctionBreakpoints" => {
            let requested = args
                .get("breakpoints")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default();
            let mut stored = Vec::new();
            let mut response = Vec::new();
            for bp in requested {
                let name = bp
                    .get("name")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let condition = bp
                    .get("condition")
                    .and_then(Json::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string());
                let hit_condition = bp
                    .get("hitCondition")
                    .and_then(Json::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.to_string());
                let log_message = bp
                    .get("logMessage")
                    .and_then(Json::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                let id = state.next_bp_id;
                state.next_bp_id += 1;
                let verified = !name.is_empty();
                stored.push(DapFunctionBp {
                    id,
                    name,
                    condition,
                    hit_condition,
                    log_message,
                });
                response.push(json!({"id": id, "verified": verified}));
            }
            state.function_breakpoints = stored;
            if state.configured {
                state.sync_worker_config();
            }
            state.respond_ok(&msg, Some(json!({"breakpoints": response})));
        }
        "threads" => {
            state.respond_ok(&msg, Some(json!({"threads": [{"id": 1, "name": "main"}]})));
        }
        "stackTrace" => {
            let start_frame = args.get("startFrame").and_then(Json::as_u64).unwrap_or(0) as usize;
            let levels = args
                .get("levels")
                .and_then(Json::as_u64)
                .map(|n| n as usize);
            state.forward_inspect(
                &msg,
                InspectRequest::StackTrace {
                    start_frame,
                    levels,
                    one_based_lines: state.one_based_lines,
                    one_based_columns: state.one_based_columns,
                },
            );
        }
        "scopes" => {
            let frame_id = args.get("frameId").and_then(Json::as_u64).unwrap_or(0) as usize;
            state.forward_inspect(&msg, InspectRequest::Scopes { frame_id });
        }
        "variables" => {
            let reference = args
                .get("variablesReference")
                .and_then(Json::as_i64)
                .unwrap_or(0) as i32;
            state.forward_inspect(&msg, InspectRequest::Variables { reference });
        }
        "evaluate" => {
            let expression = args
                .get("expression")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            let frame_id = args
                .get("frameId")
                .and_then(Json::as_u64)
                .map(|n| n as usize);
            state.forward_inspect(
                &msg,
                InspectRequest::Evaluate {
                    expression,
                    frame_id,
                },
            );
        }
        "setVariable" => {
            let reference = args
                .get("variablesReference")
                .and_then(Json::as_i64)
                .unwrap_or(0) as i32;
            let name = args
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            let value = args
                .get("value")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            state.forward_inspect(
                &msg,
                InspectRequest::SetVariable {
                    reference,
                    name,
                    value,
                },
            );
        }
        "completions" => {
            let text = args.get("text").and_then(Json::as_str).unwrap_or("");
            let col = args
                .get("column")
                .and_then(Json::as_u64)
                .map(|c| {
                    if state.one_based_columns {
                        c.saturating_sub(1) as usize
                    } else {
                        c as usize
                    }
                })
                .unwrap_or_else(|| text.chars().count());
            let upto: String = text.chars().take(col).collect();
            let start = upto
                .rfind(|c: char| {
                    c.is_whitespace() || matches!(c, '(' | ')' | '\'' | '`' | ',' | '"')
                })
                .map(|i| i + 1)
                .unwrap_or(0);
            let prefix = upto[start..].to_string();
            let frame_id = args
                .get("frameId")
                .and_then(Json::as_u64)
                .map(|n| n as usize);
            state.forward_inspect(&msg, InspectRequest::Completions { prefix, frame_id });
        }
        "continue" => {
            state.resume(
                &msg,
                ResumeAction::Continue,
                Some(json!({"allThreadsContinued": true})),
            );
        }
        "next" => state.resume(&msg, ResumeAction::Next, None),
        "stepIn" => state.resume(&msg, ResumeAction::StepIn, None),
        "stepOut" => state.resume(&msg, ResumeAction::StepOut, None),
        "pause" => {
            if state.stopped {
                state.respond_ok(&msg, None);
            } else if !state.configured || state.terminated {
                state.respond_err(&msg, "no running debuggee");
            } else {
                state.pause.store(true, Ordering::SeqCst);
                state.respond_ok(&msg, None);
            }
        }
        "restart" => {
            if state.attached {
                state.respond_err(&msg, "restart is not supported for attached processes");
                return;
            }
            if state.program.is_none() || state.content.is_none() {
                state.respond_err(&msg, "restart: launch first");
                return;
            }
            // Stop the old worker; its events carry the old worker id and are
            // ignored while the fresh worker starts with the same config.
            state.abort_worker();
            if let Some(handle) = state.worker.take() {
                // Best-effort bounded wait so the old evaluator normally
                // unwinds before the replacement starts running; a worker
                // stuck in a long native builtin is still detached after the
                // timeout instead of blocking restart forever.
                let (done_tx, done_rx) = mpsc::channel();
                thread::spawn(move || {
                    let _ = handle.join();
                    let _ = done_tx.send(());
                });
                let _ = done_rx.recv_timeout(Duration::from_millis(500));
            }
            match state.start_worker() {
                Ok(_) => {
                    state.respond_ok(&msg, None);
                    state.send_event("thread", json!({"reason": "started", "threadId": 1}));
                }
                Err(e) => state.respond_err(&msg, e.message()),
            }
        }
        "terminate" | "disconnect" => {
            state.abort_worker();
            state.shutdown_after_terminate = true;
            state.respond_ok(&msg, None);
            if state.terminated || state.worker.is_none() {
                if !state.terminated {
                    state.terminated = true;
                    state.send_event("exited", json!({"exitCode": 0}));
                    state.send_event("terminated", json!({}));
                }
                state.exit_now = true;
            }
        }
        "source" => {
            let source_path = args
                .get("source")
                .and_then(|s| s.get("path"))
                .and_then(Json::as_str)
                .map(|s| s.to_string());
            match source_path {
                Some(p) => match std::fs::read_to_string(&p) {
                    Ok(content) => {
                        state.respond_ok(
                            &msg,
                            Some(json!({"content": content, "mimeType": "text/x-scheme"})),
                        );
                    }
                    Err(e) => state.respond_err(&msg, format!("cannot read {}: {}", p, e)),
                },
                None => state.respond_err(&msg, "source: missing source.path"),
            }
        }
        "exceptionInfo" => match &state.last_exception {
            Some(msg_text) => {
                let text = msg_text.clone();
                let mode = state.last_exception_mode.clone();
                state.respond_ok(
                    &msg,
                    Some(json!({
                        "exceptionId": "scheme-error",
                        "description": text,
                        "breakMode": mode,
                        "details": {
                            "message": text,
                            "typeName": "scheme-error",
                            "fullTypeName": "scheme-error"
                        }
                    })),
                );
            }
            None => state.respond_err(&msg, "no exception"),
        },
        "loadedSources" => {
            let sources: Vec<Json> = state
                .program
                .iter()
                .map(|p| {
                    let name = Path::new(p)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| p.clone());
                    json!({"name": name, "path": p})
                })
                .collect();
            state.respond_ok(&msg, Some(json!({"sources": sources})));
        }
        "modules" => {
            state.respond_ok(&msg, Some(json!({"modules": [], "totalModules": 0})));
        }
        other => {
            state.respond_err(&msg, format!("unsupported request: {}", other));
        }
    }
}

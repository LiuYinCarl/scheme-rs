//! DAP inspection request handlers (stack, scopes, variables, evaluate, completions).

use crate::error::EvalError;
use std::path::Path;

use serde_json::{json, Value as Json};

use super::{InspectRequest, StopContext};

fn variable_json(v: &crate::debug::VariableInfo) -> Json {
    let mut obj = serde_json::Map::new();
    obj.insert("name".into(), json!(v.name));
    obj.insert("value".into(), json!(v.value));
    if let Some(t) = &v.type_name {
        obj.insert("type".into(), json!(t));
    }
    obj.insert("variablesReference".into(), json!(v.variables_reference));
    if let Some(n) = v.indexed_variables {
        obj.insert("indexedVariables".into(), json!(n));
    }
    Json::Object(obj)
}

pub(super) fn handle_inspect(ctx: &StopContext, req: InspectRequest) -> Result<Json, EvalError> {
    match req {
        InspectRequest::StackTrace {
            start_frame,
            levels,
            one_based_lines,
            one_based_columns,
        } => {
            let frames = ctx.frames();
            let total = frames.len();
            let end = match levels {
                Some(n) => start_frame.saturating_add(n).min(total),
                None => total,
            };
            let start = start_frame.min(total);
            let slice = &frames[start..end.max(start)];
            let arr: Vec<Json> = slice
                .iter()
                .map(|f| {
                    let mut o = serde_json::Map::new();
                    o.insert("id".into(), json!(f.id));
                    o.insert("name".into(), json!(f.name));
                    if let Some(s) = &f.span {
                        let line = if one_based_lines {
                            s.start_line
                        } else {
                            s.start_line.saturating_sub(1)
                        };
                        let col = if one_based_columns {
                            s.start_col
                        } else {
                            s.start_col.saturating_sub(1)
                        };
                        o.insert("line".into(), json!(line));
                        o.insert("column".into(), json!(col));
                        let path = s.file.to_string();
                        let name = Path::new(&path)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.clone());
                        o.insert("source".into(), json!({"name": name, "path": path}));
                    } else {
                        o.insert("line".into(), json!(0));
                        o.insert("column".into(), json!(0));
                    }
                    Json::Object(o)
                })
                .collect();
            Ok(json!({"stackFrames": arr, "totalFrames": total}))
        }
        InspectRequest::Scopes { frame_id } => {
            let scopes = ctx.scopes(frame_id)?;
            let arr: Vec<Json> = scopes
                .iter()
                .map(|s| {
                    json!({
                        "name": s.name,
                        "variablesReference": s.variables_reference,
                        "expensive": s.expensive
                    })
                })
                .collect();
            Ok(json!({"scopes": arr}))
        }
        InspectRequest::Variables { reference } => {
            let vars = ctx.variables(reference)?;
            let arr: Vec<Json> = vars.iter().map(variable_json).collect();
            Ok(json!({"variables": arr}))
        }
        InspectRequest::Evaluate {
            expression,
            frame_id,
        } => {
            let info = ctx.evaluate_info(frame_id, &expression)?;
            Ok(json!({
                "result": info.result,
                "type": info.type_name,
                "variablesReference": info.variables_reference
            }))
        }
        InspectRequest::SetVariable {
            reference,
            name,
            value,
        } => {
            let v = ctx.set_variable(reference, &name, &value)?;
            Ok(json!({
                "value": v.value,
                "type": v.type_name,
                "variablesReference": v.variables_reference
            }))
        }
        InspectRequest::Completions { prefix, frame_id } => {
            let targets: Vec<Json> = ctx
                .completion_candidates(frame_id, &prefix)
                .into_iter()
                .map(|w| json!({"label": w, "text": w, "type": "variable"}))
                .collect();
            Ok(json!({"targets": targets}))
        }
    }
}

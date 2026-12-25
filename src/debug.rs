//! Debug engine shared by the DAP adapter and the interactive CLI debugger.
//!
//! Design: docs/dap-debugger.md. The engine runs on the evaluator's thread
//! (Scheme values are `Rc`, not `Send`) and is split into three modules:
//!
//! - [`session`]: active-session storage, breakpoints, stepping, config
//!   mailbox and the [`DebugFrontend`] interface;
//! - [`hooks`]: `before_eval`, `on_closure_enter`, `on_exception` and
//!   [`capture_frame`], called from `eval.rs`;
//! - [`context`]: [`StopContext`] frame/scope/variable inspection, evaluation
//!   in a selected frame, value previews and variable editing.
//!
//! Public items are re-exported here so callers keep using `crate::debug::*`.
//! With no session installed the hooks check the `ACTIVE_FLAG` fast path and
//! return immediately; ordinary evaluation is unaffected.

mod context;
mod hooks;
mod session;

pub use context::{
    is_expandable, EvaluateInfo, FrameInfo, ScopeInfo, StopContext, VariableInfo, WindInfo,
};
pub use hooks::{before_eval, capture_frame, on_closure_enter, on_exception};
pub use session::{
    abort_error, exit_error, has_session, install_session, is_abort, is_active, parse_exit_error,
    uninstall_session, with_session, with_suppressed, Breakpoint, CallRecord, ConfigMailbox,
    DebugConfigUpdate, DebugFrame, DebugFrontend, DebugSession, FunctionBreakpoint, ResumeAction,
    StopReason,
};

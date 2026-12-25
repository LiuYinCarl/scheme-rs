//! Live local attach support (GDB-style "attach by PID" for the interpreter).
//!
//! GDB uses ptrace; a language-level debugger instead needs the target
//! interpreter to expose an endpoint. `scheme-rs` starts a tiny Unix-socket
//! DAP endpoint for its own PID; `scheme-rs-dap --attach PID` pipes a DAP
//! stdio client to that socket. A passive (unarmed) debug pre-session is
//! installed on the evaluator thread from the start so breakpoints and the
//! call stack work immediately after attach, while normal runs pay only for
//! location/call-stack tracking and keep normal error tracing.
//!
//! Unix only (falls back to a no-op elsewhere).

use crate::dialect::Dialect;
use crate::env::Env;
use crate::source_map::SourceMap;
use std::path::PathBuf;
use std::rc::Rc;

#[cfg(not(unix))]
pub struct AttachGuard;

#[cfg(not(unix))]
pub fn install(
    _env: Rc<Env>,
    _source_map: Option<SourceMap>,
    _dialect: Dialect,
    _program_path: String,
    _program_content: String,
) -> Option<AttachGuard> {
    None
}

#[cfg(not(unix))]
pub fn socket_path(pid: u32) -> PathBuf {
    std::env::temp_dir().join(format!("scheme-rs-attach-{}.sock", pid))
}

#[cfg(unix)]
mod imp {
    use super::*;
    use crate::dap::{self, Event, WorkerCommand};
    use crate::debug::{self, DebugSession};
    use std::io::BufReader;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;

    pub struct AttachGuard {
        path: PathBuf,
    }

    impl Drop for AttachGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            debug::uninstall_session();
        }
    }

    pub fn socket_path(pid: u32) -> PathBuf {
        std::env::temp_dir().join(format!("scheme-rs-attach-{}.sock", pid))
    }

    /// Install the PID-keyed attach endpoint and a passive debug pre-session
    /// on the current evaluator thread. Returns `None` when disabled or
    /// binding failed; normal execution must continue regardless.
    pub fn install(
        env: Rc<Env>,
        source_map: Option<SourceMap>,
        dialect: Dialect,
        program_path: String,
        program_content: String,
    ) -> Option<AttachGuard> {
        if std::env::var_os("SCHEME_RS_NO_ATTACH").is_some() {
            return None;
        }
        let pid = std::process::id();
        let path = socket_path(pid);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));

        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
        let pause = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));

        // Passive pre-session: tracks source location and call stack but is
        // not armed for breakpoints/steps/frames until a client configures.
        let frontend = dap::live_frontend(cmd_rx, event_tx.clone());
        let session = Rc::new(DebugSession::new(
            source_map.unwrap_or_default(),
            env,
            dialect,
            Vec::new(),
            Vec::new(),
            false,
            frontend,
            pause.clone(),
            abort.clone(),
        ));
        let active = session.arm_control();
        active.store(false, Ordering::SeqCst);
        debug::install_session(session);

        let listener_path = path.clone();
        let thread_tx = event_tx.clone();
        std::thread::spawn(move || {
            let Ok((stream, _peer)) = listener.accept() else {
                let _ = std::fs::remove_file(&listener_path);
                return;
            };
            let Ok(read_stream) = stream.try_clone() else {
                let _ = std::fs::remove_file(&listener_path);
                return;
            };
            let Ok(write_stream) = stream.try_clone() else {
                let _ = std::fs::remove_file(&listener_path);
                return;
            };
            dap::run_attached_io(
                BufReader::new(read_stream),
                write_stream,
                thread_tx,
                event_rx,
                cmd_tx,
                program_path,
                program_content,
                dialect,
                active,
                pause,
                abort,
            );
            // Close both directions so the attached client/proxy sees EOF and
            // the reader thread terminates.
            let _ = stream.shutdown(std::net::Shutdown::Both);
            let _ = std::fs::remove_file(&listener_path);
        });

        Some(AttachGuard { path })
    }
}

#[cfg(unix)]
pub use imp::{install, socket_path, AttachGuard};

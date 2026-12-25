//! Live local attach support (GDB-style "attach by PID" for the interpreter).
//!
//! GDB uses ptrace; a language-level debugger instead needs the target
//! interpreter to expose an endpoint. `scheme-rs` starts a tiny Unix-socket
//! DAP endpoint for its own PID; `scheme-rs-dap --attach PID` pipes a DAP
//! stdio client to that socket. Until a client arms the endpoint, `install`
//! only binds the PID socket and keeps a pending endpoint; `maybe_activate`
//! creates the DebugSession on the evaluator thread at the next `Eval` event,
//! so normal runs pay only a thread-local `has_attach` check per evaluation.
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
pub fn has_attach() -> bool {
    false
}

#[cfg(not(unix))]
pub fn maybe_activate(_expr: &crate::value::Value) -> bool {
    false
}

#[cfg(not(unix))]
pub fn socket_path(pid: u32) -> PathBuf {
    std::env::temp_dir().join(format!("scheme-rs-attach-{}.sock", pid))
}

#[cfg(not(unix))]
pub fn socket_candidates(pid: u32) -> Vec<PathBuf> {
    vec![socket_path(pid)]
}

#[cfg(unix)]
mod imp {
    use super::*;
    use crate::dap::{self, Event, WorkerCommand};
    use crate::debug::{self, ConfigMailbox, DebugSession};
    use crate::value::Value;
    use std::cell::{Cell, RefCell};
    use std::io::BufReader;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::Arc;

    struct PendingAttach {
        source_map: Option<SourceMap>,
        root_env: Rc<Env>,
        dialect: Dialect,
        cmd_rx: Receiver<WorkerCommand>,
        event_tx: Sender<Event>,
        pause: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
        active: Arc<AtomicBool>,
        mailbox: Arc<ConfigMailbox>,
    }

    thread_local! {
        static PENDING: RefCell<Option<PendingAttach>> = const { RefCell::new(None) };
        static HAS_ATTACH: Cell<bool> = const { Cell::new(false) };
    }

    pub struct AttachGuard {
        path: PathBuf,
    }

    impl Drop for AttachGuard {
        fn drop(&mut self) {
            HAS_ATTACH.with(|c| c.set(false));
            PENDING.with(|p| *p.borrow_mut() = None);
            let _ = std::fs::remove_file(&self.path);
            debug::uninstall_session();
        }
    }

    fn runtime_dir() -> Option<PathBuf> {
        let uid = unsafe { libc::geteuid() };
        if let Some(xdg) = std::env::var_os("XDG_RUNTIME_DIR") {
            let p = PathBuf::from(xdg);
            if p.is_absolute() && p.is_dir() {
                if let Ok(meta) = std::fs::symlink_metadata(&p) {
                    use std::os::unix::fs::MetadataExt;
                    if meta.is_dir() && meta.uid() == uid {
                        return Some(p);
                    }
                }
            }
        }
        let dir = std::env::temp_dir().join(format!("scheme-rs-{}", uid));
        if std::fs::create_dir_all(&dir).is_err() {
            return None;
        }
        let meta = std::fs::symlink_metadata(&dir).ok()?;
        use std::os::unix::fs::MetadataExt;
        if !meta.is_dir() || meta.uid() != uid {
            return None;
        }
        if std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).is_err() {
            return None;
        }
        Some(dir)
    }

    fn cleanup_stale_sockets(dir: &std::path::Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let current = std::process::id() as i32;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some(pid_str) = name
                .strip_prefix("scheme-rs-attach-")
                .and_then(|s| s.strip_suffix(".sock"))
            else {
                continue;
            };
            let Ok(pid) = pid_str.parse::<i32>() else {
                continue;
            };
            if pid <= 0 || pid == current {
                continue;
            }
            let rc = unsafe { libc::kill(pid, 0) };
            if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    pub fn socket_path(pid: u32) -> PathBuf {
        let dir = runtime_dir().unwrap_or_else(std::env::temp_dir);
        dir.join(format!("scheme-rs-attach-{}.sock", pid))
    }

    /// Paths a client may use to reach a target PID. The target binds in
    /// `XDG_RUNTIME_DIR` when available and otherwise under the private temp
    /// directory; try both so an editor launched with a different environment
    /// from the target can still attach.
    pub fn socket_candidates(pid: u32) -> Vec<PathBuf> {
        let mut out = vec![socket_path(pid)];
        let uid = unsafe { libc::geteuid() };
        let tmp = std::env::temp_dir()
            .join(format!("scheme-rs-{}", uid))
            .join(format!("scheme-rs-attach-{}.sock", pid));
        if !out.contains(&tmp) {
            out.push(tmp);
        }
        out
    }

    pub fn has_attach() -> bool {
        HAS_ATTACH.with(|c| c.get())
    }

    /// Called from `before_eval` while no debug session exists yet. Activates
    /// the live session after a client has armed the endpoint, at the very
    /// next evaluation event. We intentionally do not require the current
    /// expression to carry a source span: macro-expanded/desugared code (for
    /// example a `do` loop) can execute synthetically generated forms forever
    /// without a span, and requiring one would make attach hang.
    pub fn maybe_activate(_expr: &Value) -> bool {
        PENDING.with(|cell| {
            let mut borrow = cell.borrow_mut();
            let Some(pending) = borrow.as_ref() else {
                return false;
            };
            if !pending.active.load(Ordering::Acquire) {
                return false;
            }
            let pending = borrow.take().unwrap();
            let frontend = dap::live_frontend(pending.cmd_rx, pending.event_tx);
            let session = Rc::new(DebugSession::new(
                pending.source_map.unwrap_or_default(),
                pending.root_env,
                pending.dialect,
                Vec::new(),
                Vec::new(),
                false,
                frontend,
                pending.pause,
                pending.abort,
            ));
            session.set_config_mailbox(pending.mailbox);
            debug::install_session(session);
            true
        })
    }

    /// Install the PID-keyed attach endpoint (but no evaluator hooks until a
    /// client connects and arms it). Returns `None` when disabled or binding
    /// failed; normal execution must continue regardless.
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
        let dir = runtime_dir()?;
        cleanup_stale_sockets(&dir);
        let path = dir.join(format!("scheme-rs-attach-{}.sock", pid));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;
        if std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).is_err() {
            let _ = std::fs::remove_file(&path);
            return None;
        }

        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
        let pause = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(false));
        let mailbox = ConfigMailbox::new();

        PENDING.with(|p| {
            *p.borrow_mut() = Some(PendingAttach {
                source_map,
                root_env: env,
                dialect,
                cmd_rx,
                event_tx: event_tx.clone(),
                pause: pause.clone(),
                abort: abort.clone(),
                active: active.clone(),
                mailbox: mailbox.clone(),
            })
        });
        HAS_ATTACH.with(|c| c.set(true));

        let listener_path = path.clone();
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
                event_tx,
                event_rx,
                cmd_tx,
                program_path,
                program_content,
                dialect,
                active,
                pause,
                abort,
                mailbox,
            );
            // Close both directions so the attached client/proxy sees EOF and
            // the reader thread terminates.
            let _ = stream.shutdown(std::net::Shutdown::Both);
            let _ = std::fs::remove_file(&listener_path);
        });

        Some(AttachGuard { path })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn pending(active: bool) -> PendingAttach {
            let (event_tx, _event_rx) = mpsc::channel::<Event>();
            let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
            let _ = cmd_tx;
            PendingAttach {
                source_map: None,
                root_env: crate::builtins::standard_env(),
                dialect: Dialect::R5rs,
                cmd_rx,
                event_tx,
                pause: Arc::new(AtomicBool::new(false)),
                abort: Arc::new(AtomicBool::new(false)),
                active: Arc::new(AtomicBool::new(active)),
                mailbox: ConfigMailbox::new(),
            }
        }

        #[test]
        fn attach_helpers_cleanup_and_activation_branches() {
            assert!(!has_attach());
            PENDING.with(|p| *p.borrow_mut() = None);
            assert!(!maybe_activate(&Value::Unspecified));

            let pid = 12345;
            let path = socket_path(pid);
            assert_eq!(
                path.file_name().unwrap().to_string_lossy(),
                format!("scheme-rs-attach-{}.sock", pid)
            );
            let candidates = socket_candidates(pid);
            assert!(!candidates.is_empty());
            assert_eq!(candidates[0], path);

            // Pending but not yet armed: no session is created.
            PENDING.with(|p| *p.borrow_mut() = Some(pending(false)));
            assert!(!maybe_activate(&Value::Unspecified));
            assert!(!crate::debug::has_session());

            // Armed pending endpoint: the next Eval activates the session.
            PENDING.with(|p| *p.borrow_mut() = Some(pending(true)));
            assert!(maybe_activate(&Value::Unspecified));
            assert!(crate::debug::has_session());
            crate::debug::uninstall_session();
            PENDING.with(|p| *p.borrow_mut() = None);

            // Stale-socket cleanup removes only dead PID files.
            let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/tmp/attach-clean-test");
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let dead_pid = 2_147_483_647i32;
            let stale = dir.join(format!("scheme-rs-attach-{}.sock", dead_pid));
            let other = dir.join("not-a-socket.sock");
            let bad = dir.join("scheme-rs-attach-notpid.sock");
            let current = dir.join(format!("scheme-rs-attach-{}.sock", std::process::id()));
            let zero = dir.join("scheme-rs-attach-0.sock");
            for f in [&stale, &other, &bad, &current, &zero] {
                std::fs::write(f, b"").unwrap();
            }
            cleanup_stale_sockets(&dir);
            assert!(!stale.exists());
            assert!(other.exists());
            assert!(bad.exists());
            assert!(current.exists());
            assert!(zero.exists());

            // Dropping the guard clears the pending state and removes its socket.
            HAS_ATTACH.with(|c| c.set(true));
            let guard_path = dir.join("guard.sock");
            std::fs::write(&guard_path, b"").unwrap();
            {
                let _g = AttachGuard {
                    path: guard_path.clone(),
                };
            }
            assert!(!guard_path.exists());
            assert!(!has_attach());
            PENDING.with(|p| assert!(p.borrow().is_none()));
        }
    }
}

#[cfg(unix)]
pub use imp::{has_attach, install, maybe_activate, socket_candidates, socket_path, AttachGuard};

//! Standalone debugger for scheme-rs.
//!
//! - No program argument / `--stdio`: DAP adapter over stdio (for editors
//!   and IDEs: VS Code, Emacs dap-mode, Neovim dap, etc.).
//! - `--listen [HOST:]PORT [program.scm]`: serve DAP over TCP so a client can
//!   attach to this interpreter process (debugpy --listen / rdbg --open /
//!   --attach style). With a program, the server waits for the client and
//!   DAP `attach` starts that program; without one, a remote `launch` request
//!   supplies it.
//! - `scheme-rs-dap program.scm`: interactive terminal debugger with common
//!   commands, completion, inline hints and history (see docs/dap-debugger.md).

use std::io::Write;
use std::net::TcpListener;
use std::process::ExitCode;

use scheme_rs::{dap, debug_cli};

fn usage() {
    println!("Usage:");
    println!("  scheme-rs-dap [--stdio] [--r6rs]");
    println!(
        "      Run as a Debug Adapter Protocol server on stdin/stdout (default with no program)."
    );
    println!("  scheme-rs-dap [--listen [HOST:]PORT] [--r6rs] [program.scm]");
    println!("      Serve DAP over TCP. With a program, clients `attach` to the waiting");
    println!("      interpreter process; without one, clients send a remote `launch`.");
    println!("  scheme-rs-dap [--r6rs] [--no-highlight] [--no-hint] [--no-color] program.scm");
    println!("      Run the interactive terminal debugger on program.scm.");
    println!("  -h, --help   show this help");
}

/// "12345" -> "127.0.0.1:12345"; host:port and IPv6 forms are kept as-is.
fn listen_addr(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_digit()) && !s.is_empty() {
        format!("127.0.0.1:{}", s)
    } else {
        s.to_string()
    }
}

fn main() -> ExitCode {
    let mut highlight = true;
    let mut hint = true;
    let mut color = true;
    let mut r6rs = false;
    let mut force_dap = false;
    let mut listen: Option<String> = None;
    let mut program: Option<String> = None;

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < argv.len() {
        let a = argv[i].as_str();
        match a {
            "--stdio" | "--dap" => force_dap = true,
            "--r6rs" => r6rs = true,
            "--no-highlight" => highlight = false,
            "--no-hint" => hint = false,
            "--no-color" => color = false,
            "--listen" => {
                i += 1;
                if i >= argv.len() {
                    eprintln!("scheme-rs-dap: --listen expects [HOST:]PORT");
                    return ExitCode::from(2);
                }
                listen = Some(argv[i].clone());
            }
            "-h" | "--help" => {
                usage();
                return ExitCode::SUCCESS;
            }
            other if other.starts_with("--listen=") => {
                listen = Some(other["--listen=".len()..].to_string());
            }
            other if other.starts_with('-') => {
                eprintln!("scheme-rs-dap: unknown option: {}", other);
                return ExitCode::from(2);
            }
            other => {
                if program.is_none() {
                    program = Some(other.to_string());
                } else {
                    eprintln!("scheme-rs-dap: unexpected argument: {}", other);
                    return ExitCode::from(2);
                }
            }
        }
        i += 1;
    }

    if listen.is_some() && force_dap {
        eprintln!("scheme-rs-dap: --listen and --stdio are mutually exclusive");
        return ExitCode::from(2);
    }

    if let Some(addr) = listen {
        // Optional preset program: read it now so attach works without a
        // `launch` request and reports missing files immediately.
        let preset = match &program {
            Some(prog) => {
                let canonical = std::fs::canonicalize(prog)
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|_| prog.clone());
                match std::fs::read_to_string(&canonical) {
                    Ok(content) => Some((canonical, content)),
                    Err(e) => {
                        eprintln!("scheme-rs-dap: cannot read {}: {}", prog, e);
                        return ExitCode::from(2);
                    }
                }
            }
            None => None,
        };
        let listener = match TcpListener::bind(listen_addr(&addr)) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("scheme-rs-dap: cannot listen on {}: {}", addr, e);
                return ExitCode::from(1);
            }
        };
        let local = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("scheme-rs-dap: cannot get local address: {}", e);
                return ExitCode::from(1);
            }
        };
        println!("scheme-rs-dap: listening on {}", local);
        let _ = std::io::stdout().flush();
        match listener.accept() {
            Ok((stream, peer)) => {
                eprintln!("scheme-rs-dap: client connected from {}", peer);
                let code = dap::run_tcp(stream, r6rs, preset);
                return ExitCode::from(code as u8);
            }
            Err(e) => {
                eprintln!("scheme-rs-dap: accept failed: {}", e);
                return ExitCode::from(1);
            }
        }
    }

    if !force_dap {
        if let Some(prog) = program {
            let code = debug_cli::run_cli(&prog, r6rs, highlight, hint, color);
            return ExitCode::from(code as u8);
        }
    }
    let code = dap::run_stdio(r6rs);
    ExitCode::from(code as u8)
}

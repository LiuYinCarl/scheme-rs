//! Standalone debugger for scheme-rs.
//!
//! - No program argument / `--stdio`: DAP adapter over stdio (for editors
//!   and IDEs: VS Code, Emacs dap-mode, Neovim dap, etc.).
//! - `scheme-rs-dap program.scm`: interactive terminal debugger with common
//!   commands, completion, inline hints and history (see docs/dap-debugger.md).

use std::process::ExitCode;

use scheme_rs::{dap, debug_cli};

fn usage() {
    println!("Usage:");
    println!("  scheme-rs-dap [--stdio] [--r6rs]");
    println!(
        "      Run as a Debug Adapter Protocol server on stdin/stdout (default with no program)."
    );
    println!("  scheme-rs-dap [--r6rs] [--no-highlight] [--no-hint] [--no-color] program.scm");
    println!("      Run the interactive terminal debugger on program.scm.");
    println!("  -h, --help   show this help");
}

fn main() -> ExitCode {
    let mut highlight = true;
    let mut hint = true;
    let mut color = true;
    let mut r6rs = false;
    let mut force_dap = false;
    let mut program: Option<String> = None;

    for a in std::env::args().skip(1) {
        match a.as_str() {
            "--stdio" | "--dap" => force_dap = true,
            "--r6rs" => r6rs = true,
            "--no-highlight" => highlight = false,
            "--no-hint" => hint = false,
            "--no-color" => color = false,
            "-h" | "--help" => {
                usage();
                return ExitCode::SUCCESS;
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

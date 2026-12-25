//! 命令行入口：`scheme-rs file.scm` 执行文件（出错即非零退出），
//! 无参数进入 REPL（见 repl.rs）。

use std::process::ExitCode;

use scheme_rs::builtins;
use scheme_rs::dialect::Dialect;
use scheme_rs::eval;
use scheme_rs::reader;
use scheme_rs::repl;

fn main() -> ExitCode {
    repl::install_panic_hook();
    let mut highlight = true;
    let mut hint = true;
    let mut r6rs = false;
    let mut file: Option<String> = None;
    let mut positional_only = false;
    for a in std::env::args().skip(1) {
        if !positional_only {
            match a.as_str() {
                "--no-highlight" => highlight = false,
                "--no-hint" => hint = false,
                "--r6rs" => r6rs = true,
                "--" => {
                    positional_only = true;
                    continue;
                }
                "-h" | "--help" => {
                    println!(
                        "Usage: scheme-rs [--no-highlight] [--no-hint] [--r6rs] [--] [file.scm]"
                    );
                    println!("  --no-highlight  关闭 REPL 语法高亮（默认开启）");
                    println!("  --no-hint       关闭 REPL 实时错误提示（默认开启）");
                    println!("  --r6rs          以 R6RS 模式读取/求值（.sls/.r6rs 后缀自动启用）");
                    println!("  --version       打印版本");
                    println!("  --              结束选项解析（后续参数即使以 - 开头也按文件名）");
                    println!("  file.scm        执行文件；缺省进入 REPL");
                    return ExitCode::SUCCESS;
                }
                "-V" | "--version" => {
                    println!("scheme-rs {}", env!("CARGO_PKG_VERSION"));
                    return ExitCode::SUCCESS;
                }
                other if other.starts_with('-') && other != "-" => {
                    eprintln!("scheme-rs: unknown option: {}", other);
                    return ExitCode::from(2);
                }
                _ => {}
            }
        }
        if file.is_none() {
            file = Some(a);
        } else {
            eprintln!("scheme-rs: unexpected argument: {}", a);
            return ExitCode::from(2);
        }
    }
    let dialect = if r6rs
        || file
            .as_deref()
            .is_some_and(|f| f.ends_with(".sls") || f.ends_with(".r6rs"))
    {
        Dialect::R6rs
    } else {
        Dialect::R5rs
    };
    let env = builtins::standard_env_with(dialect);
    match file {
        Some(f) => run_file(&f, &env),
        None => {
            repl::run(&env, highlight, hint);
            ExitCode::SUCCESS
        }
    }
}

fn run_file(path: &str, env: &std::rc::Rc<scheme_rs::env::Env>) -> ExitCode {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("scheme-rs: cannot read {}: {}", path, e);
            return ExitCode::from(2);
        }
    };
    // 用严格版读取：文件末尾 datum 未闭合必须报错（read_all 会把末尾
    // 未写完的 datum 静默丢弃，导致残缺脚本"成功"退出）。同时记录源码
    // span，供 `scheme-rs-dap --attach PID` 实时附加调试使用。
    let canonical = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string());
    let (dialect, forms, spans) =
        match reader::read_program_with_spans(&content, env.dialect(), &canonical) {
            Ok(f) => f,
            Err(reader::ReadError::Eof) => {
                eprintln!("scheme-rs: unexpected end of input in {}", path);
                return ExitCode::from(2);
            }
            Err(reader::ReadError::Msg(m)) => {
                eprintln!("scheme-rs: read error in {}: {}", path, m);
                return ExitCode::from(2);
            }
        };
    if dialect != env.dialect() {
        env.set_dialect(dialect);
    }
    // 默认开启本地 attach endpoint（按 PID / Unix socket）；可用
    // SCHEME_RS_NO_ATTACH=1 关闭，绑定失败则静默跳过，不影响正常运行。
    let _attach = scheme_rs::attach::install(env.clone(), Some(spans), dialect, canonical, content);
    // 与 REPL 同一层 panic 兜底：解释器内部 bug 降级为普通错误，非零退出
    match repl::catch_internal(|| eval::eval_program(forms, env)) {
        Ok(Ok(_)) => ExitCode::SUCCESS,
        Ok(Err(e)) if scheme_rs::debug::parse_exit_error(&e).is_some() => {
            ExitCode::from(scheme_rs::debug::parse_exit_error(&e).unwrap_or(0) as u8)
        }
        Ok(Err(e)) | Err(e) => {
            eprintln!("Error: {}", scheme_rs::error::strip(&e));
            ExitCode::FAILURE
        }
    }
}

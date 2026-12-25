//! R6RS library system: `library`, `import`/`export` and import sets.
//!
//! A library owns a fresh `Env` and a map of exported bindings. Importing a
//! library aliases the exported locations into the importing environment, so
//! mutation inside the library stays visible (R6RS makes the *imported*
//! binding immutable, but our environment model cannot express that
//! separately yet — documented in docs/r6rs-plan.md).
//!
//! The built-in `(rnrs)` library is the standard environment itself. The
//! `(rnrs ...)` sub-libraries use the report export lists in
//! `src/library_exports.rs`; unknown or shape-recognized bindings are simply
//! skipped when the list is registered.
//!
//! Library registries, the disk-loading stack and extra search directories
//! live on the standard root `Env` (via [`crate::env::Env::library_ctx`]),
//! so multiple standard environments on one thread remain isolated.

use crate::error::EvalError;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::dialect::Dialect;
use crate::env::{resolve, Env, Meaning};
use crate::eval::eval_program;
use crate::printer::write_to_string;
use crate::reader;
use crate::syntax_rules::Transformer;
use crate::value::{intern, proper_list, sym_str, Sym, Value};

#[derive(Clone)]
pub enum Binding {
    Var(Rc<RefCell<Value>>),
    Macro(Rc<Transformer>),
    /// A builtin special form (`let`, `cond`, …): importable and renameable,
    /// but not a variable or macro.
    Keyword(Sym),
}

pub struct Library {
    pub name: String,
    pub exports: RefCell<HashMap<Sym, Binding>>,
}

/// Per-standard-environment library state. Stored on the standard root
/// environment; frames reach it through `Env::standard_root`.
#[derive(Default)]
pub struct LibraryContext {
    registry: HashMap<String, Rc<Library>>,
    /// Library names currently being loaded from disk (cycle detection).
    loading: Vec<String>,
    /// Extra library search directories (test/embedding hook).
    search_dirs: Vec<std::path::PathBuf>,
}

fn library_root(env: &Rc<Env>) -> Rc<Env> {
    env.standard_root()
        .unwrap_or_else(|| crate::env::root_of(env))
}

/// Add a directory searched (first) when resolving a library from disk.
/// The directory belongs to the standard root of `env`, so separate
/// environments and parallel tests do not interfere.
pub fn add_search_dir(env: &Rc<Env>, dir: std::path::PathBuf) {
    library_root(env)
        .library_ctx
        .borrow_mut()
        .search_dirs
        .push(dir);
}

/// R6RS standard library names (export lists live in `library_exports.rs`).
pub const STANDARD_LIBRARIES: &[&str] = &[
    "rnrs",
    "rnrs base",
    "rnrs unicode",
    "rnrs bytevectors",
    "rnrs lists",
    "rnrs sorting",
    "rnrs control",
    "rnrs records syntactic",
    "rnrs records procedural",
    "rnrs records inspection",
    "rnrs exceptions",
    "rnrs conditions",
    "rnrs io ports",
    "rnrs io simple",
    "rnrs files",
    "rnrs programs",
    "rnrs arithmetic fixnums",
    "rnrs arithmetic flonums",
    "rnrs arithmetic bitwise",
    "rnrs syntax-case",
    "rnrs hashtables",
    "rnrs enums",
    "rnrs eval",
    "rnrs mutable-pairs",
    "rnrs mutable-strings",
    "rnrs r5rs",
];

/// Auxiliary syntax exported by the report's libraries but recognized by
/// name (`aux_name`) rather than through environment bindings.
pub const AUX_SYNTAX: &[&str] = &["else", "=>", "_", "...", "unquote", "unquote-splicing"];

/// Register `(rnrs ...)` as the bindings of `env`. Called whenever a fresh
/// standard environment is created; only this root environment's registry
/// is reset, so other standard environments keep their own libraries.
pub fn install_standard_libraries(env: &Rc<Env>) {
    let mut exports: HashMap<Sym, Binding> = HashMap::new();
    for (k, v) in env.vars.borrow().iter() {
        exports.insert(*k, Binding::Var(v.clone()));
    }
    for (k, t) in env.macros.borrow().iter() {
        exports.insert(*k, Binding::Macro(t.clone()));
    }
    // Built-in special forms are part of `(rnrs)` and can be imported,
    // renamed, or restricted like any other binding.
    for k in crate::env::KEYWORDS {
        let s = intern(k);
        exports.insert(s, Binding::Keyword(s));
    }
    // Auxiliary syntax (`else`, `=>`, `_`, `...`, `unquote`, …) is recognized
    // by name rather than through bindings, but the report lists it among the
    // library exports, so make it importable too (as a keyword-shaped
    // binding; `aux_name` ignores keyword bindings, so cond/quasiquote keep
    // recognizing it).
    for k in AUX_SYNTAX {
        let s = intern(k);
        exports.insert(s, Binding::Keyword(s));
    }
    env.set_standard_names(exports.keys().copied());
    let full = Rc::new(Library {
        name: "rnrs".to_string(),
        exports: RefCell::new(exports),
    });
    let root = library_root(env);
    {
        let mut ctx = root.library_ctx.borrow_mut();
        ctx.registry.clear();
        ctx.loading.clear();
        ctx.registry.insert("rnrs".to_string(), full);
        // Sublibraries export only what the report gives them; names the
        // implementation does not define (or recognizes only by shape, like
        // `syntax-rules`) resolve to nothing at import time.
        for (name, list) in crate::library_exports::LIBRARY_EXPORTS {
            if *name == "rnrs" {
                continue;
            }
            let mut exports: HashMap<Sym, Binding> = HashMap::new();
            for n in *list {
                let s = intern(n);
                if let Some(b) = env.vars.borrow().get(&s) {
                    exports.insert(s, Binding::Var(b.clone()));
                } else if let Some(t) = env.macros.borrow().get(&s) {
                    exports.insert(s, Binding::Macro(t.clone()));
                } else if crate::env::KEYWORDS.contains(n) || AUX_SYNTAX.contains(n) {
                    exports.insert(s, Binding::Keyword(s));
                }
            }
            ctx.registry.insert(
                (*name).to_string(),
                Rc::new(Library {
                    name: (*name).to_string(),
                    exports: RefCell::new(exports),
                }),
            );
        }
    }
}

/// Register a library in the standard root of `env`.
pub fn register(env: &Rc<Env>, lib: Rc<Library>) {
    library_root(env)
        .library_ctx
        .borrow_mut()
        .registry
        .insert(lib.name.clone(), lib);
}

/// Register `alias` as another name for an already-registered library in the
/// standard root of `env`. Used by the test harness to expose Ypsilon's
/// `(core)` as the standard environment.
pub fn register_alias(env: &Rc<Env>, alias: &str, target: &str) -> Result<(), EvalError> {
    let lib = lookup(env, target).ok_or_else(|| format!("library alias: unknown {}", target))?;
    library_root(env)
        .library_ctx
        .borrow_mut()
        .registry
        .insert(alias.to_string(), lib);
    Ok(())
}

pub fn lookup(env: &Rc<Env>, name: &str) -> Option<Rc<Library>> {
    library_root(env)
        .library_ctx
        .borrow()
        .registry
        .get(name)
        .cloned()
}

fn library_name(v: &Value) -> Result<String, EvalError> {
    let items = proper_list(v).ok_or_else(|| "library: bad name".to_string())?;
    if items.is_empty() {
        return Err("library: empty name".to_string().into());
    }
    Ok(items
        .iter()
        .map(|x| match x {
            Value::Symbol(s) => sym_str(*s),
            Value::Int(i) => i.to_string(),
            other => write_to_string(other),
        })
        .collect::<Vec<_>>()
        .join(" "))
}

fn binding_of(env: &Rc<Env>, s: Sym) -> Result<Binding, EvalError> {
    match resolve(env, s) {
        Meaning::Var(loc) => Ok(Binding::Var(loc)),
        Meaning::Macro(t) => Ok(Binding::Macro(t)),
        Meaning::Keyword(k) => Ok(Binding::Keyword(k)),
        _ => Err(format!("library: exported identifier is not bound: {}", sym_str(s)).into()),
    }
}

/// `(library <name> (export ...) (import ...) body ...)`.
pub fn eval_library_form(
    args: &[Value],
    dialect: Dialect,
    caller_std: &Rc<Env>,
) -> Result<(), EvalError> {
    if args.len() < 3 {
        return Err("library: malformed".into());
    }
    let name = library_name(&args[0])?;
    let mut export_specs: Option<Vec<Value>> = None;
    let mut import_specs: Option<Vec<Value>> = None;
    let mut i = 1;
    while i < args.len() {
        if let Some(items) = proper_list(&args[i]) {
            if let Some(Value::Symbol(head)) = items.first() {
                match sym_str(*head).as_str() {
                    "export" if export_specs.is_none() && import_specs.is_none() => {
                        export_specs = Some(items[1..].to_vec());
                        i += 1;
                        continue;
                    }
                    "import" if import_specs.is_none() => {
                        import_specs = Some(items[1..].to_vec());
                        i += 1;
                        continue;
                    }
                    _ => {}
                }
            }
        }
        break;
    }
    let export_specs =
        export_specs.ok_or_else(|| format!("library {}: missing export clause", name))?;
    let import_specs =
        import_specs.ok_or_else(|| format!("library {}: missing import clause", name))?;
    let body = args[i..].to_vec();

    let lib_env = Env::new(None);
    lib_env.set_dialect(dialect);
    lib_env.set_library();
    lib_env.set_standard_root(caller_std);
    for spec in &import_specs {
        import_into(&lib_env, spec)?;
    }
    eval_program(body, &lib_env)?;

    let mut exports = HashMap::new();
    for spec in &export_specs {
        match spec {
            Value::Symbol(s) => {
                exports.insert(*s, binding_of(&lib_env, *s)?);
            }
            Value::Pair(_) => {
                let parts = proper_list(spec).ok_or_else(|| {
                    format!(
                        "library {}: bad export spec: {}",
                        name,
                        write_to_string(spec)
                    )
                })?;
                if parts.is_empty() {
                    return Err(format!("library {}: bad rename export", name).into());
                }
                let rename = matches!(&parts[0], Value::Symbol(s) if sym_str(*s) == "rename");
                if !rename {
                    return Err(format!("library {}: bad export spec", name).into());
                }
                // R6RS: `(rename <internal> <external>)`; the report examples
                // also use the multi-pair form `(rename (a b) (c d) ...)`.
                let pairs: Vec<(Sym, Sym)> = if parts.len() == 3
                    && matches!((&parts[1], &parts[2]), (Value::Symbol(_), Value::Symbol(_)))
                {
                    match (&parts[1], &parts[2]) {
                        (Value::Symbol(a), Value::Symbol(b)) => vec![(*a, *b)],
                        _ => unreachable!(),
                    }
                } else {
                    let mut out = Vec::new();
                    for p in &parts[1..] {
                        let pair = proper_list(p)
                            .ok_or_else(|| format!("library {}: bad rename export", name))?;
                        if pair.len() != 2 {
                            return Err(format!("library {}: bad rename export", name).into());
                        }
                        match (&pair[0], &pair[1]) {
                            (Value::Symbol(a), Value::Symbol(b)) => out.push((*a, *b)),
                            _ => return Err(format!("library {}: bad rename export", name).into()),
                        }
                    }
                    out
                };
                for (internal, external) in pairs {
                    exports.insert(external, binding_of(&lib_env, internal)?);
                }
            }
            _ => return Err(format!("library {}: bad export spec", name).into()),
        }
    }

    register(
        caller_std,
        Rc::new(Library {
            name,
            exports: RefCell::new(exports),
        }),
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Import sets

fn import_set(spec: &Value, std_env: &Rc<Env>) -> Result<HashMap<Sym, Binding>, EvalError> {
    let items = proper_list(spec)
        .ok_or_else(|| format!("import: bad import set: {}", write_to_string(spec)))?;
    let head = match items.first() {
        Some(Value::Symbol(s)) => sym_str(*s),
        _ => String::new(),
    };
    match head.as_str() {
        "only" => {
            if items.len() < 2 {
                return Err("import: bad only".into());
            }
            let base = import_set(&items[1], std_env)?;
            let mut out = HashMap::new();
            for id in &items[2..] {
                let s = as_identifier(id, "only")?;
                let b = base
                    .get(&s)
                    .ok_or_else(|| format!("import: only: {} is not exported", sym_str(s)))?;
                out.insert(s, b.clone());
            }
            Ok(out)
        }
        "except" => {
            if items.len() < 2 {
                return Err("import: bad except".into());
            }
            let mut base = import_set(&items[1], std_env)?;
            for id in &items[2..] {
                let s = as_identifier(id, "except")?;
                base.remove(&s);
            }
            Ok(base)
        }
        "prefix" => {
            if items.len() != 3 {
                return Err("import: bad prefix".into());
            }
            let base = import_set(&items[1], std_env)?;
            let p = as_identifier(&items[2], "prefix")?;
            let p = sym_str(p);
            Ok(base
                .into_iter()
                .map(|(k, v)| (intern(&format!("{}{}", p, sym_str(k))), v))
                .collect())
        }
        "rename" => {
            if items.len() < 2 {
                return Err("import: bad rename".into());
            }
            let mut base = import_set(&items[1], std_env)?;
            for r in &items[2..] {
                let pair = proper_list(r)
                    .ok_or_else(|| format!("import: bad rename: {}", write_to_string(r)))?;
                if pair.len() != 2 {
                    return Err("import: bad rename pair".into());
                }
                let old = as_identifier(&pair[0], "rename")?;
                let new = as_identifier(&pair[1], "rename")?;
                let b = base
                    .remove(&old)
                    .ok_or_else(|| format!("import: rename: {} is not exported", sym_str(old)))?;
                base.insert(new, b);
            }
            Ok(base)
        }
        "for" => {
            // `(for <import-set> <import-level> ...)`: the library system
            // re-exports the whole standard environment regardless of phase,
            // so the levels are accepted and ignored.
            if items.len() < 2 {
                return Err("import: bad for".into());
            }
            import_set(&items[1], std_env)
        }
        _ => {
            // A reference to a library by name.
            let name = library_name(spec)?;
            let lib = resolve_library(&name, std_env)?;
            let exports = lib.exports.borrow().clone();
            Ok(exports)
        }
    }
}

fn as_identifier(v: &Value, what: &str) -> Result<Sym, EvalError> {
    match v {
        Value::Symbol(s) => Ok(*s),
        _ => Err(format!(
            "import: {}: not an identifier: {}",
            what,
            write_to_string(v)
        )
        .into()),
    }
}

/// Import every spec into `env`.
pub fn import_into(env: &Rc<Env>, spec: &Value) -> Result<(), EvalError> {
    let std_env = env
        .standard_root()
        .unwrap_or_else(|| crate::env::root_of(env));
    let bindings = import_set(spec, &std_env)?;
    for (name, b) in bindings {
        match b {
            Binding::Var(loc) => env.define_alias(name, loc),
            Binding::Macro(t) => env.define_macro(name, t),
            // Keywords live in the global keyword table, so a rename just
            // records the alias; the identity case needs nothing.
            Binding::Keyword(k) if name != k => {
                crate::value::register_rename(name, k, Env::new(None));
            }
            Binding::Keyword(_) => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Disk libraries

fn search_dirs(std_env: &Rc<Env>) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    dirs.extend(
        library_root(std_env)
            .library_ctx
            .borrow()
            .search_dirs
            .iter()
            .cloned(),
    );
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.join("lib"));
        }
    }
    dirs.push(std::path::PathBuf::from("lib"));
    dirs.push(std::path::PathBuf::from("src/libs"));
    dirs.push(std::path::PathBuf::from("."));
    dirs
}

fn resolve_library(name: &str, std_env: &Rc<Env>) -> Result<Rc<Library>, EvalError> {
    if let Some(lib) = lookup(std_env, name) {
        return Ok(lib);
    }
    let root = library_root(std_env);
    if root.library_ctx.borrow().loading.iter().any(|n| n == name) {
        return Err(format!("import: cyclic library dependency: {}", name).into());
    }
    // Try both the plain path (`srfi/:1/lists.sls`) and the scheme-libraries
    // convention that percent-encodes the colon (`srfi/%3a1/lists.sls`), which
    // is what chez-srfi's `include/resolve` paths and most installed SRFI
    // trees use.
    let rels: Vec<std::path::PathBuf> = [":", "%3a"]
        .iter()
        .map(|enc| {
            name.split(' ')
                .map(|p| p.replace(':', enc))
                .collect::<Vec<_>>()
                .iter()
                .collect()
        })
        .collect();
    let mut found = None;
    for dir in search_dirs(std_env) {
        for rel in &rels {
            for ext in ["sls", "scm"] {
                let p = dir.join(rel).with_extension(ext);
                if p.is_file() {
                    found = Some(p);
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let path = found.ok_or_else(|| format!("import: unknown library: ({})", name))?;
    let src =
        std::fs::read_to_string(&path).map_err(|e| format!("import: {}: {}", path.display(), e))?;
    let (_dialect, forms) = reader::read_program(&src, Dialect::R6rs)
        .map_err(|e| format!("import: {}: {:?}", path.display(), e))?;

    root.library_ctx.borrow_mut().loading.push(name.to_string());
    let result = (|| -> Result<(), EvalError> {
        let host = Env::new(None);
        host.set_dialect(Dialect::R6rs);
        host.set_standard_root(std_env);
        // The host environment needs the standard bindings so that the
        // `library` special form itself is recognised.
        for (k, v) in std_env.vars.borrow().iter() {
            host.define_alias(*k, v.clone());
        }
        crate::library::install_host_syntax(&host, std_env)?;
        eval_program(forms, &host).map(|_| ())
    })();
    root.library_ctx.borrow_mut().loading.pop();
    result?;
    lookup(std_env, name)
        .ok_or_else(|| format!("import: {}: no library defined in file", name).into())
}

/// Copy the standard environment's macro bindings into a host environment so
/// that a disk-loaded library can use `define-syntax` etc.
pub fn install_host_syntax(host: &Rc<Env>, std_env: &Rc<Env>) -> Result<(), EvalError> {
    for (k, t) in std_env.macros.borrow().iter() {
        host.define_macro(*k, t.clone());
    }
    Ok(())
}

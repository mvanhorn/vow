//! The `vow` command.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::json;
use vow_diag::render::{self, Sources};
use vow_diag::{catalog, Diagnostic, Location, Safety, Severity};

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Exit codes (spec 16.6).
mod api;
mod build;
mod native;
mod query;

const EXIT_ERRORS: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_BUG: u8 = 3;
/// Stack for the compiler thread: 256 MiB, reserved rather than committed.
const STACK_SIZE: usize = 256 << 20;

const HELP: &str = "\
vow: the Vow toolchain

Usage: vow <command> [options]

Commands:
  build     compile a program
  run       compile and run a program
  check     type check without building
  test      run test blocks
  fmt       format source files
  fix       apply safe fixes
  explain   explain a diagnostic code
  api       show a standard library module, type or member: vow api MODULE [TYPE [MEMBER]]
  query     list symbols and retrieve their callers
  help      print this message

Options:
  -V, --version   print the version
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V" | "version") => {
            println!("vow {VERSION}");
            ExitCode::SUCCESS
        }
        Some("help" | "--help" | "-h") => {
            print!("{HELP}");
            ExitCode::SUCCESS
        }
        None => {
            eprint!("{HELP}");
            ExitCode::from(EXIT_USAGE)
        }
        Some("api") => api::run(&args[1..]),
        Some("check") => guarded(&args[1..], "check", check),
        Some("query") if args.get(1).map(String::as_str) == Some("symbols") => {
            guarded(&args[2..], "query symbols", query::symbols)
        }
        Some("query") if args.get(1).map(String::as_str) == Some("change") => {
            guarded(&args[2..], "query change", query::change)
        }
        Some("query") => usage("expected vow query symbols [path] or vow query change --symbol PACKAGE::MODULE::ITEM [--symbol ID ...] [--include-source] [--rename-to NAME] [path]"),
        Some("fix") => guarded(&args[1..], "fix", fix),
        Some("explain") => explain(&args[1..]),
        Some("run") => match build::parse(&args[1..], "run") {
            Ok(o) => build::run(o),
            Err(e) => usage(&e),
        },
        Some("test") => match build::parse(&args[1..], "test") {
            Ok(o) => build::test(o),
            Err(e) => usage(&e),
        },
        Some("build") => match build::parse(&args[1..], "build") {
            Ok(o) => build::build(o),
            Err(e) => usage(&e),
        },
        Some(cmd) => {
            eprintln!("error: `vow {cmd}` is not implemented yet");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

/// Parsed options shared by `check` and `fix`.
struct Opts {
    json: bool,
    max: usize,
    plan: bool,
    code: Option<String>,
    symbols: Vec<String>,
    include_source: bool,
    rename_to: Option<String>,
    path: PathBuf,
}

fn usage(msg: &str) -> ExitCode {
    eprintln!("error: {msg}");
    ExitCode::from(EXIT_USAGE)
}

fn parse_opts(args: &[String], cmd: &str) -> Result<Opts, String> {
    let mut o = Opts {
        json: false,
        max: render::DEFAULT_MAX,
        plan: false,
        code: None,
        symbols: Vec::new(),
        include_source: false,
        rename_to: None,
        path: PathBuf::from("."),
    };
    let mut path = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--include-source" if cmd == "query change" => o.include_source = true,
            flag @ ("--rename-to" | "--symbol") if cmd == "query change" => {
                i += 1;
                let value = args
                    .get(i)
                    .filter(|v| !v.trim().is_empty() && !v.starts_with('-'))
                    .ok_or_else(|| format!("{flag} requires a value"))?;
                if flag == "--rename-to" {
                    if o.rename_to.replace(value.clone()).is_some() {
                        return Err("--rename-to may appear only once".into());
                    }
                } else {
                    let mut parts = value.splitn(3, "::");
                    if !(0..3).all(|_| parts.next().is_some_and(|part| !part.trim().is_empty())) {
                        return Err(format!("invalid symbol {value:?}: use --symbol PACKAGE::MODULE::ITEM for each item"));
                    }
                    if !o.symbols.contains(value) {
                        o.symbols.push(value.clone());
                    }
                }
            }
            "--json" => o.json = true,
            "--max" if cmd == "check" => {
                i += 1;
                o.max = args
                    .get(i)
                    .and_then(|v| v.parse().ok())
                    .ok_or("`--max` needs a number")?;
            }
            "--plan" if cmd == "fix" => o.plan = true,
            "--code" if cmd == "fix" => {
                i += 1;
                o.code = Some(
                    args.get(i)
                        .cloned()
                        .ok_or("`--code` needs a diagnostic code")?,
                );
            }
            a if a.starts_with('-') => return Err(format!("unknown option `{a}` for `vow {cmd}`")),
            a => {
                if path.is_some() {
                    return Err(format!("`vow {cmd}` takes one path"));
                }
                path = Some(PathBuf::from(a));
            }
        }
        i += 1;
    }
    if let Some(p) = path {
        o.path = p;
    }
    Ok(o)
}

/// Runs a command, turning a panic in the compiler into an internal
/// compiler error report (16.10).
fn guarded(args: &[String], cmd: &str, f: fn(Opts) -> ExitCode) -> ExitCode {
    let opts = match parse_opts(args, cmd) {
        Ok(o) => o,
        Err(e) => return usage(&e),
    };
    let json = opts.json;
    let path = opts.path.display().to_string();
    std::panic::set_hook(Box::new(|_| {}));
    // The passes walk the syntax tree recursively; the parser bounds its
    // depth (MAX_NESTING), and a large stack keeps every pass well inside
    // that bound on every platform.
    let run = std::thread::Builder::new()
        .name("vow".into())
        .stack_size(STACK_SIZE)
        .spawn(move || {
            // Lets tests exercise the internal fault path on demand.
            if std::env::var_os("VOW_FORCE_INTERNAL_FAULT").is_some() {
                panic!("forced internal fault (VOW_FORCE_INTERNAL_FAULT is set)");
            }
            f(opts)
        });
    let result = match run {
        Ok(handle) => handle.join(),
        Err(e) => Err(Box::new(format!("cannot start the compiler thread: {e}"))
            as Box<dyn std::any::Any + Send>),
    };
    match result {
        Ok(code) => code,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown failure".into());
            if json {
                let doc = json!({
                    "kind": "compiler_bug",
                    "message": message,
                    "version": VERSION,
                    "location": path,
                });
                println!("{doc}");
            } else {
                eprintln!("internal compiler error: {message}");
                eprintln!("while checking {path}");
                eprintln!("This is a bug in vow {VERSION}. Please report it with the input that caused it.");
            }
            ExitCode::from(EXIT_BUG)
        }
    }
}

fn analyze(path: &Path) -> Result<vow_types::driver::Analysis, ExitCode> {
    vow_types::driver::analyze(path).map_err(|e| usage(&e.0))
}

fn has_errors(diags: &[Diagnostic<Location>]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

fn print_diagnostics(sources: &Sources, diags: &[Diagnostic<Location>], json: bool, max: usize) {
    let mut out = std::io::stdout().lock();
    if json {
        let _ = writeln!(out, "{}", render::json(sources, diags, max));
        return;
    }
    let mut err = std::io::stderr().lock();
    for d in diags.iter().take(max) {
        let _ = writeln!(err, "{}", render::text(sources, d));
    }
    if diags.len() > max {
        let _ = writeln!(err, "... and {} more", diags.len() - max);
    }
    let _ = writeln!(err, "{}", render::summary(diags));
}

fn check(o: Opts) -> ExitCode {
    let a = match analyze(&o.path) {
        Ok(a) => a,
        Err(c) => return c,
    };
    print_diagnostics(&a.sources, &a.diagnostics, o.json, o.max);
    if has_errors(&a.diagnostics) {
        ExitCode::from(EXIT_ERRORS)
    } else {
        ExitCode::SUCCESS
    }
}

/// The fixes `vow fix` applies: every safe fix, optionally of one code.
fn chosen_fixes<'a>(
    diags: &'a [Diagnostic<Location>],
    code: Option<&str>,
) -> Vec<(&'a Diagnostic<Location>, &'a vow_diag::Fix<Location>)> {
    let mut out = Vec::new();
    for d in diags {
        if code.is_some_and(|c| c != d.code) {
            continue;
        }
        if let Some(f) = d.fixes.iter().find(|f| f.safety == Safety::Safe) {
            out.push((d, f));
        }
    }
    out
}

/// Applies non-overlapping fixes per file. Returns how many were applied.
fn apply_round(
    sources: &Sources,
    fixes: &[(&Diagnostic<Location>, &vow_diag::Fix<Location>)],
    write: &mut BTreeMap<String, String>,
) -> usize {
    let mut by_file: BTreeMap<String, Vec<(vow_diag::Span, String)>> = BTreeMap::new();
    // The files each accepted fix edits.
    let mut accepted: Vec<BTreeSet<String>> = Vec::new();
    for (_, f) in fixes {
        // A fix is applied whole or not at all.
        let mut ok = true;
        for e in &f.edits {
            let taken = by_file.get(&e.loc.file).is_some_and(|v| {
                v.iter().any(|(s, _)| {
                    s.start < e.loc.span.end.max(e.loc.span.start + 1)
                        && e.loc.span.start < s.end.max(s.start + 1)
                })
            });
            if taken {
                ok = false;
            }
        }
        if !ok {
            continue;
        }
        for e in &f.edits {
            by_file
                .entry(e.loc.file.clone())
                .or_default()
                .push((e.loc.span, e.text.clone()));
        }
        accepted.push(f.edits.iter().map(|e| e.loc.file.clone()).collect());
    }
    let mut out = BTreeMap::new();
    let mut failed = BTreeSet::new();
    for (file, edits) in by_file {
        let new = sources.get(&file).and_then(|(text, _)| {
            let refs: Vec<(vow_diag::Span, &str)> =
                edits.iter().map(|(s, t)| (*s, t.as_str())).collect();
            vow_diag::fix::apply(text, &refs).ok()
        });
        match new {
            Some(new) => {
                out.insert(file, new);
            }
            None => {
                failed.insert(file);
            }
        }
    }
    // A fix is applied whole or not at all: a file that could not take its
    // edits drops every fix that touched it, and with them their other files.
    loop {
        let spread: BTreeSet<String> = accepted
            .iter()
            .filter(|files| !files.is_disjoint(&failed))
            .flatten()
            .cloned()
            .collect();
        if spread.is_subset(&failed) {
            break;
        }
        failed.extend(spread);
    }
    for f in &failed {
        out.remove(f);
        eprintln!("warning: could not apply the fixes to {f}");
    }
    write.extend(out);
    accepted
        .iter()
        .filter(|files| files.is_disjoint(&failed))
        .count()
}

fn fix(o: Opts) -> ExitCode {
    let a = match analyze(&o.path) {
        Ok(a) => a,
        Err(c) => return c,
    };
    if o.plan {
        let fixes = chosen_fixes(&a.diagnostics, o.code.as_deref());
        if o.json {
            let list: Vec<serde_json::Value> = fixes
                .iter()
                .map(|(d, f)| {
                    let edits: Vec<serde_json::Value> = f
                        .edits
                        .iter()
                        .map(|e| {
                            let r = a.sources.resolve(&e.loc);
                            json!({"file": e.loc.file, "start_byte": e.loc.span.start, "end_byte": e.loc.span.end, "line": r.line, "column": r.column, "text": e.text})
                        })
                        .collect();
                    json!({"code": d.code, "message": f.message, "safety": f.safety.as_str(), "edits": edits})
                })
                .collect();
            println!(
                "{}",
                json!({"schema": render::SCHEMA_VERSION, "kind": "fix_plan", "fixes": list})
            );
        } else {
            for (d, f) in &fixes {
                let r = a.sources.resolve(&d.primary.loc);
                println!(
                    "{}:{}:{}: {} {}",
                    d.primary.loc.file, r.line, r.column, d.code, f.message
                );
                for e in &f.edits {
                    let er = a.sources.resolve(&e.loc);
                    println!(
                        "    {}:{}:{}: replace with {:?}",
                        e.loc.file, er.line, er.column, e.text
                    );
                }
            }
            if fixes.is_empty() {
                println!("no safe fixes");
            }
        }
        return ExitCode::SUCCESS;
    }
    // Apply in rounds until nothing changes (16.8).
    let mut current = a;
    let mut total = 0;
    for _ in 0..10 {
        let fixes = chosen_fixes(&current.diagnostics, o.code.as_deref());
        if fixes.is_empty() {
            break;
        }
        let mut writes = BTreeMap::new();
        let n = apply_round(&current.sources, &fixes, &mut writes);
        if n == 0 || writes.is_empty() {
            break;
        }
        for (file, text) in &writes {
            // Shown paths are relative to the program's root.
            let target = current.root.join(file);
            if let Err(e) = std::fs::write(&target, text) {
                eprintln!("error: cannot write {}: {e}", target.display());
                return ExitCode::from(EXIT_ERRORS);
            }
        }
        total += n;
        current = match analyze(&o.path) {
            Ok(a) => a,
            Err(c) => return c,
        };
    }
    if !o.json {
        eprintln!("applied {total} fix{}", if total == 1 { "" } else { "es" });
    }
    print_diagnostics(
        &current.sources,
        &current.diagnostics,
        o.json,
        render::DEFAULT_MAX,
    );
    if has_errors(&current.diagnostics) {
        ExitCode::from(EXIT_ERRORS)
    } else {
        ExitCode::SUCCESS
    }
}

fn explain(args: &[String]) -> ExitCode {
    let json = args.iter().any(|a| a == "--json");
    let codes: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    if let Some(bad) = args.iter().find(|a| a.starts_with('-') && *a != "--json") {
        return usage(&format!("unknown option `{bad}` for `vow explain`"));
    }
    let [code] = codes.as_slice() else {
        return usage("`vow explain` takes one diagnostic code, for example `vow explain E0301`");
    };
    let code = code.to_uppercase();
    match catalog::lookup(&code) {
        Some(e) => {
            if json {
                let mut v = serde_json::to_value(e).unwrap_or_default();
                if let Some(o) = v.as_object_mut() {
                    o.insert("kind".into(), json!("explain"));
                    o.insert("schema".into(), json!(render::SCHEMA_VERSION));
                }
                println!("{v}");
            } else {
                print!("{}", catalog::render(e));
            }
            ExitCode::SUCCESS
        }
        None => {
            let close =
                vow_diag::close_matches(&code, catalog::entries().iter().map(|e| e.code.as_str()));
            match close.first() {
                Some(c) => usage(&format!(
                    "unknown diagnostic code `{code}`; did you mean `{c}`?"
                )),
                None => usage(&format!("unknown diagnostic code `{code}`")),
            }
        }
    }
}

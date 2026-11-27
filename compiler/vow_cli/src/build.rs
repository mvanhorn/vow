//! `vow run`, `vow build` and `vow test`: compiling checked programs.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use vow_hir::items::ItemKind;

use crate::{has_errors, print_diagnostics, usage, EXIT_BUG, EXIT_ERRORS};

/// Options of the build commands.
pub struct BuildOpts {
    pub backend: String,
    pub target: Option<String>,
    pub output: Option<PathBuf>,
    pub path: PathBuf,
    pub args: Vec<String>,
    pub release: bool,
    /// `vow test --filter text`: only tests whose name contains it.
    pub filter: Option<String>,
}

pub fn parse(args: &[String], cmd: &str) -> Result<BuildOpts, String> {
    let mut o = BuildOpts {
        backend: "cranelift".into(),
        target: None,
        output: None,
        path: PathBuf::from("."),
        args: Vec::new(),
        release: false,
        filter: None,
    };
    let mut path = None;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--backend" => {
                i += 1;
                o.backend = args.get(i).cloned().ok_or("`--backend` needs a name")?;
                if !["cranelift", "llvm", "interp"].contains(&o.backend.as_str()) {
                    return Err(format!(
                        "unknown backend `{}`: use `cranelift`, `llvm` or `interp`",
                        o.backend
                    ));
                }
            }
            "--target" => {
                i += 1;
                o.target = Some(args.get(i).cloned().ok_or("`--target` needs a triple")?);
            }
            "-o" | "--output" if cmd == "build" => {
                i += 1;
                o.output = Some(PathBuf::from(
                    args.get(i).cloned().ok_or("`-o` needs a path")?,
                ));
            }
            "--release" => o.release = true,
            "--filter" if cmd == "test" => {
                i += 1;
                o.filter = Some(args.get(i).cloned().ok_or("`--filter` needs text")?);
            }
            // Contract checking in tests (14.8) is not implemented yet.
            "--check-contracts" | "--deny-vacuous" if cmd == "test" => {
                eprintln!("warning: `{a}` is not implemented yet; contracts are not mutation-tested in this run");
            }
            "--" => {
                o.args.extend(args[i + 1..].iter().cloned());
                break;
            }
            _ if path.is_some() && cmd == "run" => {
                o.args.extend(args[i..].iter().cloned());
                break;
            }
            _ if a.starts_with('-') => return Err(format!("unknown option `{a}` for `vow {cmd}`")),
            _ => {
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

/// Checks a program; diagnostics are printed and `Err` carries the exit code.
fn analyze(path: &Path) -> Result<vow_types::driver::Analysis, ExitCode> {
    let a = vow_types::driver::analyze(path).map_err(|e| usage(&e.0))?;
    if has_errors(&a.diagnostics) {
        print_diagnostics(
            &a.sources,
            &a.diagnostics,
            false,
            vow_diag::render::DEFAULT_MAX,
        );
        return Err(ExitCode::from(EXIT_ERRORS));
    }
    Ok(a)
}

/// How traces show a source path: relative to the program's root.
fn shower(root: PathBuf) -> Box<dyn Fn(&str) -> String> {
    Box::new(move |p: &str| -> String {
        let pp = Path::new(p);
        let abs = std::fs::canonicalize(pp).unwrap_or_else(|_| pp.to_path_buf());
        let r = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        match abs.strip_prefix(&r) {
            Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
            Err(_) => vow_types::driver::display_path(p),
        }
    })
}

/// Runs the passes after lowering, or reports lowering errors.
fn finish(r: Result<vow_ir::ir::Program, Vec<String>>) -> Result<vow_ir::ir::Program, ExitCode> {
    match r {
        Ok(mut p) => {
            vow_ir::rc::run(&mut p);
            if std::env::var_os("VOW_DUMP_IR").is_some() {
                eprintln!("{p}");
            }
            Ok(p)
        }
        Err(errors) => {
            for e in &errors {
                eprintln!("error: {e}");
            }
            Err(ExitCode::from(EXIT_BUG))
        }
    }
}

/// Checks and lowers a program from its `main`.
pub fn lower(path: &Path) -> Result<vow_ir::ir::Program, ExitCode> {
    let a = analyze(path)?;
    let db = &a.db;
    // `main` in the program's entry module.
    let ws = vow_db::Workspace::get(db);
    let mut main = None;
    if let Some(e) = ws.entry(db) {
        let file = ws.modules(db)[e as usize].file;
        let items = vow_hir::items::file_items(db, file);
        main = items
            .top_level()
            .find(|e| e.kind == ItemKind::Fn && e.name == "main")
            .map(|e| e.id);
    }
    let Some(main) = main else {
        eprintln!("error: the program has no `main` function");
        return Err(ExitCode::from(EXIT_ERRORS));
    };
    let lowerer = vow_ir::lower::Lowerer::new(db, shower(a.root.clone()));
    finish(lowerer.program(main))
}

/// `vow test`: runs each test on its own, capturing its output, and prints
/// the report of 14.3.
pub fn test(o: BuildOpts) -> ExitCode {
    if let Err(c) = backend_ready(&o, "test") {
        return c;
    }
    let a = match analyze(&o.path) {
        Ok(a) => a,
        Err(c) => return c,
    };
    let db = &a.db;
    let mut tests = Vec::new();
    // A single file holds its own tests; a directory or package, all of its
    // modules' tests.
    let ws = vow_db::Workspace::get(db);
    let files: Vec<vow_db::SourceFile> = match ws.entry(db) {
        Some(e) if o.path.is_file() => vec![ws.modules(db)[e as usize].file],
        _ => a.files.iter().map(|(_, f)| *f).collect(),
    };
    for file in &files {
        for e in vow_hir::items::file_items(db, *file).top_level() {
            if e.kind == ItemKind::Test {
                let keep = o.filter.as_deref().is_none_or(|f| e.name.contains(f));
                if keep {
                    tests.push(e.id);
                }
            }
        }
    }
    if tests.is_empty() {
        println!("no tests matched");
        println!("result: 0 passed, 0 failed");
        return ExitCode::from(1);
    }
    let lowerer = vow_ir::lower::Lowerer::new(db, shower(a.root.clone()));
    let p = match finish(lowerer.tests(&tests)) {
        Ok(p) => p,
        Err(c) => return c,
    };
    let leak_check = std::env::var_os("VOW_LEAK_CHECK").is_some();
    let mut failures = Vec::new();
    let mut passed = 0;
    for (name, f) in &p.tests {
        let it = vow_ir::interp::Interp::new(&p);
        let out = match it.run_entry(*f) {
            Ok(out) => out,
            Err(e) => {
                eprintln!("internal compiler error: {e}");
                return ExitCode::from(EXIT_BUG);
            }
        };
        if leak_check && out.code == 0 && out.live_cells != 0 {
            eprintln!(
                "leak check: {} cells still allocated after test {name}",
                out.live_cells
            );
            return ExitCode::from(EXIT_BUG);
        }
        if out.code == 0 {
            passed += 1;
            println!("test {name} ... ok");
        } else {
            println!("test {name} ... FAILED");
            let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&out.stderr));
            failures.push((name.clone(), text));
        }
    }
    if !failures.is_empty() {
        println!();
        println!("failures:");
        for (name, text) in &failures {
            println!();
            println!("--- {name}");
            print!("{text}");
            if !text.is_empty() && !text.ends_with('\n') {
                println!();
            }
        }
    }
    println!();
    println!("result: {passed} passed, {} failed", failures.len());
    ExitCode::from(if failures.is_empty() { 0 } else { 1 })
}

/// Only the reference interpreter runs programs so far.
fn backend_ready(o: &BuildOpts, cmd: &str) -> Result<(), ExitCode> {
    if o.backend == "interp" {
        return Ok(());
    }
    eprintln!(
        "error: `vow {cmd}` with the {} backend is not implemented yet; use `--backend interp`",
        o.backend
    );
    Err(ExitCode::from(EXIT_BUG))
}

pub fn run(o: BuildOpts) -> ExitCode {
    if let Err(c) = backend_ready(&o, "run") {
        return c;
    }
    let p = match lower(&o.path) {
        Ok(p) => p,
        Err(c) => return c,
    };
    let mut it = vow_ir::interp::Interp::new(&p);
    it.passthrough = true;
    match it.run_main() {
        Ok(out) => {
            // A program that panicked or exited early keeps what it held.
            let leak_check = std::env::var_os("VOW_LEAK_CHECK").is_some();
            if leak_check && out.code == 0 && out.live_cells != 0 {
                eprintln!(
                    "leak check: {} cells still allocated at exit",
                    out.live_cells
                );
                return ExitCode::from(EXIT_BUG);
            }
            ExitCode::from(out.code as u8)
        }
        Err(e) => {
            eprintln!("internal compiler error: {e}");
            ExitCode::from(EXIT_BUG)
        }
    }
}

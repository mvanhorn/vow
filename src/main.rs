//! The `vow` command-line tool.

mod ast;
mod check;
mod check_body;
mod codegen;
mod diag;
mod driver;
mod effects;
mod explain;
mod fmt;
mod lexer;
mod parser;
mod patterns;
mod source;
mod types;

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};
use std::time::Instant;

const USAGE: &str = "vow - a programming language for agents

usage:
  vow run <file.vow> [args...]     compile and run
  vow build <file.vow> [-o out]    compile to an executable (--release for -O2)
  vow check <file.vow> [--json]    type-check only
  vow test [file.vow] [filter]     run `test` blocks, each in its own process
  vow fmt <file.vow>... [--check]  format in place (one canonical style)
  vow fix <file.vow>               apply machine-applicable fixes from diagnostics
  vow explain <CODE>               explain an error code, e.g. vow explain E0301
  vow api <module>                 list a module's public API (prelude, io, fs, json, ...)
  vow guide                        print the language guide for agents
  vow new <name>                   create a project
  vow version

flags:
  --json        diagnostics as JSON lines on stdout
  --release     optimize (-O2)
  --unchecked   skip `requires`/`ensures` checks (overflow and bounds checks stay on)
  --time        print phase timings to stderr
";

struct Flags {
    json: bool,
    release: bool,
    unchecked: bool,
    time: bool,
    out: Option<PathBuf>,
    check_only: bool,
    rest: Vec<String>,
}

fn parse_flags(args: &[String], run: bool) -> Flags {
    let mut f = Flags { json: false, release: false, unchecked: false, time: false, out: None, check_only: false, rest: vec![] };
    let mut i = 0;
    let mut passthrough = false;
    while i < args.len() {
        let a = &args[i];
        if passthrough {
            f.rest.push(a.clone());
        } else {
            match a.as_str() {
                "--json" => f.json = true,
                "--release" => f.release = true,
                "--unchecked" => f.unchecked = true,
                "--time" => f.time = true,
                "--check" => f.check_only = true,
                "--" => passthrough = true,
                "-o" => {
                    i += 1;
                    f.out = args.get(i).map(PathBuf::from);
                }
                _ => {
                    f.rest.push(a.clone());
                    // after the source file, everything goes to the program
                    if run && a.ends_with(".vow") {
                        passthrough = true;
                    }
                }
            }
        }
        i += 1;
    }
    f
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print!("{USAGE}");
        exit(2);
    }
    let cmd = args[0].as_str();
    let flags = parse_flags(&args[1..], cmd == "run");
    match cmd {
        "run" | "build" | "check" | "test" => {
            let file = match flags.rest.first() {
                Some(f) => PathBuf::from(f),
                None if cmd == "test" => match find_default_entry() {
                    Some(p) => p,
                    None => {
                        eprintln!("error: no .vow file given and no main.vow or src/main.vow found");
                        exit(2);
                    }
                },
                None => {
                    eprintln!("error: `vow {cmd}` needs a .vow file");
                    exit(2);
                }
            };
            let file = if file.is_dir() { file.join("main.vow") } else { file };
            exit(compile_cmd(cmd, &file, &flags));
        }
        "fmt" => exit(fmt::cmd(&flags.rest, flags.check_only)),
        "fix" => {
            let Some(f) = flags.rest.first() else {
                eprintln!("error: `vow fix` needs a .vow file");
                exit(2)
            };
            exit(fix_cmd(Path::new(f)));
        }
        "explain" => {
            let Some(code) = flags.rest.first() else {
                eprintln!("usage: vow explain E0301");
                exit(2)
            };
            match explain::explain(code) {
                Some(t) => println!("{t}"),
                None => {
                    eprintln!("unknown error code `{code}`. Codes look like E0301; see `vow explain list`.");
                    exit(2);
                }
            }
        }
        "guide" => print!("{}", include_str!("../docs/guide.md")),
        "api" => {
            let m = flags.rest.first().map(|s| s.as_str()).unwrap_or("prelude");
            exit(api_cmd(m));
        }
        "new" => {
            let Some(name) = flags.rest.first() else {
                eprintln!("usage: vow new <name>");
                exit(2)
            };
            exit(new_cmd(name));
        }
        "version" | "--version" | "-V" => println!("vow {}", env!("CARGO_PKG_VERSION")),
        "help" | "--help" | "-h" => print!("{USAGE}"),
        other => {
            if other.ends_with(".vow") {
                let mut f2 = parse_flags(&args, true);
                f2.rest.insert(0, other.to_string());
                f2.rest.dedup();
                exit(compile_cmd("run", Path::new(other), &f2));
            }
            eprintln!("error: unknown command `{other}`\n");
            eprint!("{USAGE}");
            exit(2);
        }
    }
}

fn find_default_entry() -> Option<PathBuf> {
    ["main.vow", "src/main.vow"].iter().map(PathBuf::from).find(|p| p.exists())
}

fn report(sm: &source::SourceMap, diags: &mut diag::Diagnostics, json: bool) -> bool {
    diags.sort();
    let color = !json && std::io::stderr().is_terminal() && std::env::var("NO_COLOR").is_err();
    // Show warnings only when there are no errors, to keep output focused.
    let has_err = diags.has_errors();
    let mut shown = 0;
    for d in &diags.list {
        if has_err && d.severity == diag::Severity::Warning {
            continue;
        }
        // Skip std-internal diagnostics unless something is badly wrong.
        if json {
            println!("{}", diag::render_json(sm, d));
        } else {
            eprint!("{}", diag::render_text(sm, d, color));
            eprintln!();
        }
        shown += 1;
        if !json && shown >= 30 {
            eprintln!("... and {} more", diags.list.len() - shown);
            break;
        }
    }
    if has_err && !json {
        let n = diags.error_count();
        eprintln!("{n} error{} found; `vow explain <CODE>` describes each code", if n == 1 { "" } else { "s" });
    }
    has_err
}

fn compile_cmd(cmd: &str, file: &Path, flags: &Flags) -> i32 {
    let t0 = Instant::now();
    let loaded = driver::load(file);
    let driver::Loaded { sm, mut diags, modules, next_id, policy, .. } = loaded;
    let t_parse = t0.elapsed();
    let sm_ref = &sm;
    let mut check_diags = diag::Diagnostics::default();
    std::mem::swap(&mut check_diags, &mut diags);
    let mut ck = driver::check(sm_ref, &mut check_diags, modules, next_id, policy);
    let t_check = t0.elapsed();
    if ck.diags.has_errors() || cmd == "check" {
        let failed = {
            let d: &mut diag::Diagnostics = ck.diags;
            report(sm_ref, d, flags.json)
        };
        if failed {
            return 1;
        }
        if cmd == "check" {
            if !flags.json {
                eprintln!("ok");
            }
            return 0;
        }
    } else if !flags.json {
        // warnings
        let d: &mut diag::Diagnostics = ck.diags;
        if !d.list.is_empty() {
            report(sm_ref, d, false);
        }
    }
    let opts = codegen::Options { tests: cmd == "test", unchecked: flags.unchecked };
    let cg = codegen::Cg::new(&mut ck, &opts);
    let c_src = match cg.generate() {
        Ok(s) => s,
        Err(errs) => {
            for e in errs {
                eprintln!("error: {e}");
            }
            return 1;
        }
    };
    let t_gen = t0.elapsed();
    if let Ok(p) = std::env::var("VOW_EMIT_C") {
        let _ = std::fs::write(p, &c_src);
    }
    let out = if cmd == "build" {
        Some(flags.out.clone().unwrap_or_else(|| PathBuf::from(file.file_stem().unwrap())))
    } else {
        None
    };
    let bin = match driver::compile_c(&c_src, flags.release, out.as_deref()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let t_cc = t0.elapsed();
    if flags.time {
        eprintln!(
            "parse {:.1}ms, check {:.1}ms, codegen {:.1}ms, cc {:.1}ms",
            t_parse.as_secs_f64() * 1e3,
            (t_check - t_parse).as_secs_f64() * 1e3,
            (t_gen - t_check).as_secs_f64() * 1e3,
            (t_cc - t_gen).as_secs_f64() * 1e3
        );
    }
    match cmd {
        "build" => {
            eprintln!("built {}", bin.display());
            0
        }
        "run" => {
            let prog_args: Vec<String> = flags.rest.iter().skip(1).cloned().collect();
            run_bin(&bin, file, &prog_args)
        }
        "test" => {
            let filter: Vec<String> = flags.rest.iter().skip(1).cloned().collect();
            run_bin(&bin, file, &filter)
        }
        _ => 0,
    }
}

fn run_bin(bin: &Path, file: &Path, args: &[String]) -> i32 {
    let mut c = Command::new(bin);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.arg0(file.display().to_string());
    }
    let status = c.args(args).status();
    match status {
        Ok(s) => s.code().unwrap_or_else(|| {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(sig) = s.signal() {
                    eprintln!("program killed by signal {sig}");
                    return 128 + sig;
                }
            }
            1
        }),
        Err(e) => {
            eprintln!("error: cannot run program: {e}");
            1
        }
    }
}

fn fix_cmd(file: &Path) -> i32 {
    let loaded = driver::load(file);
    let driver::Loaded { sm, mut diags, modules, next_id, policy, .. } = loaded;
    let mut d2 = diag::Diagnostics::default();
    std::mem::swap(&mut d2, &mut diags);
    let ck = driver::check(&sm, &mut d2, modules, next_id, policy);
    drop(ck);
    let target = sm.files.iter().position(|f| f.path == file).map(|i| i as u32);
    let Some(fid) = target else { return 1 };
    let mut edits: Vec<diag::Edit> = Vec::new();
    for d in &d2.list {
        for fx in &d.fixes {
            if fx.applicable && fx.edits.iter().all(|e| e.span.file == fid) {
                edits.extend(fx.edits.iter().cloned());
                break;
            }
        }
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.span.lo));
    let mut text = sm.file(fid).text.clone();
    let mut last = u32::MAX;
    let mut applied = 0;
    for e in edits {
        if e.span.hi > last {
            continue; // overlapping
        }
        text.replace_range(e.span.lo as usize..e.span.hi as usize, &e.replacement);
        last = e.span.lo;
        applied += 1;
    }
    if applied > 0 {
        if let Err(e) = std::fs::write(file, text) {
            eprintln!("error: cannot write {}: {e}", file.display());
            return 1;
        }
    }
    eprintln!("applied {applied} fix{}", if applied == 1 { "" } else { "es" });
    0
}

fn api_cmd(m: &str) -> i32 {
    let src = if m == "prelude" {
        driver::PRELUDE
    } else {
        match driver::STD_MODULES.iter().find(|(n, _)| *n == m) {
            Some((_, s)) => s,
            None => {
                eprintln!("unknown module `{m}`. Modules: prelude, {}", driver::STD_MODULES.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", "));
                return 2;
            }
        }
    };
    println!("{}", fmt::api_summary(src));
    0
}

fn new_cmd(name: &str) -> i32 {
    let dir = Path::new(name);
    if dir.exists() {
        eprintln!("error: `{name}` already exists");
        return 1;
    }
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join("vow.toml"), format!("name = \"{name}\"\n# Effects this package may use. Code needing others will not compile.\neffects = [\"io\"]\n"));
    let _ = std::fs::write(
        dir.join("main.vow"),
        "fn greet(name: Str) -> Str {\n    \"Hello, {name}!\"\n}\n\nfn main() uses io {\n    print(greet(\"world\"))\n}\n\ntest \"greet\" {\n    assert_eq(greet(\"Vow\"), \"Hello, Vow!\")\n}\n",
    );
    println!("created {name}/ (run it with: cd {name} && vow run main.vow)");
    0
}

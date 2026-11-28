//! Runs the conformance suite against a `vow` binary.
//!
//! Exit codes: 0 when every result matches `conformance/expected-fail.toml`
//! and the lint is clean, 1 otherwise, 2 for a usage error.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use vow_test::conformance::{self, Config, Target, VowBinary, EXPECTED_FAIL_FILE};

const USAGE: &str = "\
Usage: vow-conformance [options]

Options:
  --vow PATH       compiler to test (default: the `vow` next to this runner)
  --suite DIR      suite directory (default: the nearest conformance/ above the current directory)
  --spec DIR       specification directory (default: spec/ beside the suite)
  --target NAME    cranelift, llvm, interp, check or fmt; repeat for several (default: cranelift, llvm, check, fmt)
  --filter TEXT    only run tests whose id contains TEXT
  --bless          rewrite expected outputs from actual outputs
  --json           print the report as JSON
  --jobs N         parallel invocations (default: number of CPUs)
  --lint-only      check the suite and expected-fail list without running tests
";

fn main() -> ExitCode {
    match real_main() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(msg) => {
            eprintln!("vow-conformance: {msg}\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn real_main() -> Result<bool, String> {
    let mut vow: Option<PathBuf> = None;
    let mut suite: Option<PathBuf> = None;
    let mut spec: Option<PathBuf> = None;
    let mut targets = Vec::new();
    let mut filter = None;
    let mut bless = false;
    let mut json = false;
    let mut jobs = None;
    let mut lint_only = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--vow" => vow = Some(PathBuf::from(value("--vow")?)),
            "--suite" => suite = Some(PathBuf::from(value("--suite")?)),
            "--spec" => spec = Some(PathBuf::from(value("--spec")?)),
            "--target" => {
                let name = value("--target")?;
                targets
                    .push(Target::parse(&name).ok_or_else(|| format!("unknown target `{name}`"))?);
            }
            "--filter" => filter = Some(value("--filter")?),
            "--bless" => bless = true,
            "--json" => json = true,
            "--jobs" => {
                let n = value("--jobs")?;
                jobs = Some(
                    n.parse::<usize>()
                        .map_err(|_| format!("--jobs takes a number, got `{n}`"))?,
                );
            }
            "--lint-only" => lint_only = true,
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(true);
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    let suite = match suite {
        Some(s) => s,
        None => find_suite()
            .ok_or("no conformance/ directory found above the current directory; pass --suite")?,
    };
    let spec = spec.or_else(|| {
        suite
            .parent()
            .map(|p| p.join("spec"))
            .filter(|p| p.is_dir())
    });
    let vow = match vow {
        Some(v) => v,
        None => sibling_vow().ok_or("no `vow` binary next to this runner; pass --vow")?,
    };

    let mut cfg = Config::new(suite);
    cfg.spec = spec;
    cfg.targets = targets;
    cfg.filter = filter;
    cfg.bless = bless;
    cfg.lint_only = lint_only;
    if let Some(n) = jobs {
        cfg.jobs = n.max(1);
    }

    let report = conformance::run(&cfg, &VowBinary { path: vow }).map_err(|e| e.to_string())?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report.to_json()).unwrap_or_default()
        );
    } else {
        print!("{}", report.render());
    }
    Ok(report.ok())
}

fn find_suite() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let candidate = dir.join("conformance");
        if candidate.join(EXPECTED_FAIL_FILE).is_file() {
            return Some(candidate);
        }
        if !dir.pop() {
            return None;
        }
    }
}

fn sibling_vow() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir: &Path = exe.parent()?;
    let candidate = dir.join(format!("vow{}", std::env::consts::EXE_SUFFIX));
    candidate.is_file().then_some(candidate)
}

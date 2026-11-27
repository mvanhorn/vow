//! Golden tests.
//!
//! - `tests/run/*.vow`: compiled and run; stdout must equal the sibling `.out`
//!   file. A `// exit: N` line sets the expected exit code (default 0) and
//!   `// stderr: text` lines must each appear in stderr.
//! - `tests/errors/*.vow`: checked with `--json`; every `// error: CODE` comment
//!   expects a diagnostic with that code on that line, and no other errors may
//!   appear.
//! Set `VOW_BLESS=1` to rewrite `.out` files.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn vow() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_vow"));
    let cache = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("vow-cache");
    c.env("VOW_CACHE", cache);
    c.env("NO_COLOR", "1");
    c
}

fn files(dir: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(dir))
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "vow"))
        .collect();
    v.sort();
    v
}

#[test]
fn run_tests() {
    let mut failures = Vec::new();
    for f in files("tests/run") {
        let src = std::fs::read_to_string(&f).unwrap();
        let want_exit: i32 = src.lines().find_map(|l| l.trim().strip_prefix("// exit:")).map(|s| s.trim().parse().unwrap()).unwrap_or(0);
        let want_err: Vec<String> = src.lines().filter_map(|l| l.trim().strip_prefix("// stderr:")).map(|s| s.trim().to_string()).collect();
        let out = vow().arg("run").arg(&f).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        let out_file = f.with_extension("out");
        if std::env::var("VOW_BLESS").is_ok() {
            std::fs::write(&out_file, &stdout).unwrap();
        }
        let want = std::fs::read_to_string(&out_file).unwrap_or_default();
        let code = out.status.code().unwrap_or(-1);
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        if stdout != want {
            failures.push(format!("{name}: stdout differs\n--- want\n{want}\n--- got\n{stdout}\n--- stderr\n{stderr}"));
        } else if code != want_exit {
            failures.push(format!("{name}: exit {code}, want {want_exit}\n{stderr}"));
        } else {
            for w in &want_err {
                if !stderr.contains(w.as_str()) {
                    failures.push(format!("{name}: stderr missing `{w}`\n{stderr}"));
                }
            }
        }
    }
    if !failures.is_empty() {
        panic!("{} failing:\n\n{}", failures.len(), failures.join("\n\n"));
    }
}

#[test]
fn error_tests() {
    let mut failures = Vec::new();
    for f in files("tests/errors") {
        let src = std::fs::read_to_string(&f).unwrap();
        let mut want: Vec<(usize, String)> = Vec::new();
        for (i, l) in src.lines().enumerate() {
            if let Some(pos) = l.find("// error: ") {
                for code in l[pos + 10..].split(',') {
                    want.push((i + 1, code.trim().to_string()));
                }
            }
        }
        let out = vow().arg("check").arg("--json").arg(&f).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let mut got: Vec<(usize, String)> = Vec::new();
        for line in stdout.lines() {
            if !line.contains("\"severity\":\"error\"") {
                continue;
            }
            let code = line.split("\"code\":\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("").to_string();
            let ln: usize = line.split("\"line\":").nth(1).and_then(|s| s.split(',').next()).and_then(|s| s.parse().ok()).unwrap_or(0);
            got.push((ln, code));
        }
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        for w in &want {
            if !got.contains(w) {
                failures.push(format!("{name}: expected {} on line {}, got {:?}", w.1, w.0, got));
            }
        }
        for g in &got {
            if !want.contains(g) {
                failures.push(format!("{name}: unexpected {} on line {}", g.1, g.0));
            }
        }
    }
    if !failures.is_empty() {
        panic!("{} failing:\n{}", failures.len(), failures.join("\n"));
    }
}

/// Every ```vow block in docs/guide.md and README.md must compile and run cleanly.
#[test]
fn guide_examples() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let guide = fs::read_to_string(root.join("docs/guide.md")).unwrap() + &fs::read_to_string(root.join("README.md")).unwrap();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("guide");
    fs::create_dir_all(&dir).unwrap();
    let mut failures = Vec::new();
    for (i, block) in guide.split("```vow\n").skip(1).enumerate() {
        let code = block.split("```").next().unwrap();
        let path = dir.join(format!("example{i}.vow"));
        fs::write(&path, code).unwrap();
        let out = vow().arg("run").arg(&path).output().unwrap();
        if !out.status.success() {
            failures.push(format!("example {i}:\n{code}\n{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

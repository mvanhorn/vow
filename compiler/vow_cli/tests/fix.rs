//! `vow fix` on mistakes agents make (16.8): each case in `fix_cases/` is
//! fixed to its `.fixed` file in one run, a second run changes nothing, and
//! the result type-checks with no errors and no safe fixes left.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn vow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vow"))
        .args(args)
        .env_remove("VOW_FORCE_INTERNAL_FAULT")
        .output()
        .expect("run vow")
}

fn cases() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fix_cases");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("tests/fix_cases")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "vow"))
        .collect();
    v.sort();
    v
}

fn scratch(case: &Path) -> PathBuf {
    let stem = case.file_stem().unwrap().to_string_lossy().to_string();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("vow-fix-test-{}-{stem}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("main.vow");
    std::fs::copy(case, &p).unwrap();
    p
}

fn normalize(s: &str) -> String {
    s.replace("\r\n", "\n")
}

#[test]
fn fix_cases_are_idempotent_and_check() {
    let all = cases();
    assert!(
        all.len() >= 15,
        "expected at least 15 cases, found {}",
        all.len()
    );
    let mut failures = Vec::new();
    for case in &all {
        let name = case.file_name().unwrap().to_string_lossy().to_string();
        let want = normalize(
            &std::fs::read_to_string(case.with_extension("fixed"))
                .unwrap_or_else(|e| panic!("{name}: missing .fixed file: {e}")),
        );
        let p = scratch(case);
        let ps = p.to_str().unwrap();

        // The input has something to fix.
        let before = vow(&["check", "--json", ps]);
        let input = normalize(&std::fs::read_to_string(&p).unwrap());

        let first = vow(&["fix", ps]);
        let once = normalize(&std::fs::read_to_string(&p).unwrap());
        if first.status.code() != Some(0) {
            failures.push(format!(
                "{name}: `vow fix` exited {:?}: {}",
                first.status.code(),
                String::from_utf8_lossy(&first.stderr)
            ));
            continue;
        }
        if once == input {
            failures.push(format!(
                "{name}: `vow fix` changed nothing (check said: {})",
                String::from_utf8_lossy(&before.stdout)
            ));
        }
        if once != want {
            failures.push(format!(
                "{name}: fixed text differs\n--- want\n{want}--- got\n{once}"
            ));
        }

        let second = vow(&["fix", ps]);
        let twice = normalize(&std::fs::read_to_string(&p).unwrap());
        if second.status.code() != Some(0) || twice != once {
            failures.push(format!(
                "{name}: a second `vow fix` changed the file\n{twice}"
            ));
        }

        let check = vow(&["check", "--json", ps]);
        let doc: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
        let errors: Vec<String> = doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["severity"] == "error")
            .map(|d| d["code"].to_string())
            .collect();
        if check.status.code() != Some(0) || !errors.is_empty() {
            failures.push(format!(
                "{name}: the fixed program does not check: {errors:?}"
            ));
        }

        let plan = vow(&["fix", "--plan", "--json", ps]);
        let doc: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
        if !doc["fixes"].as_array().unwrap().is_empty() {
            failures.push(format!(
                "{name}: safe fixes remain after fixing: {}",
                doc["fixes"]
            ));
        }
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

//! The `vow` command as a program sees it: exit codes, JSON output,
//! `explain` and `fix`.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn vow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vow"))
        .args(args)
        .output()
        .expect("run vow")
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("exit code")
}

fn file(name: &str, text: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vow-cli-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&o.stdout)))
}

const OK: &str = "fn main() uses io {\n    print(1)\n}\n";
const BAD: &str = "fn main() uses io {\n    let x = 1\n    x = 2\n    print(x)\n}\n";

#[test]
fn check_exits_zero_on_a_clean_program() {
    let p = file("ok.vow", OK);
    let o = vow(&["check", p.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn check_exits_one_on_errors_and_reports_them_as_json() {
    let p = file("bad.vow", BAD);
    let o = vow(&["check", "--json", p.to_str().unwrap()]);
    assert_eq!(code(&o), 1);
    let v = json(&o);
    let text = v.to_string();
    assert!(text.contains("E0601"), "{text}");
    assert!(text.contains("\"safe\""), "the E0601 fix is safe: {text}");
}

#[test]
fn warnings_alone_do_not_fail_the_check() {
    let p = file(
        "warn.vow",
        "fn main() uses io {\n    let unused = 1\n    print(2)\n}\n",
    );
    let o = vow(&["check", p.to_str().unwrap()]);
    assert_eq!(code(&o), 0);
    assert!(String::from_utf8_lossy(&o.stderr).contains("W0001"));
}

#[test]
fn usage_errors_exit_two() {
    assert_eq!(code(&vow(&[])), 2);
    assert_eq!(code(&vow(&["check"])), 2);
    assert_eq!(code(&vow(&["check", "/no/such/file.vow"])), 2);
    assert_eq!(code(&vow(&["explain"])), 2);
    assert_eq!(code(&vow(&["explain", "--bogus", "E0301"])), 2);
}

#[test]
fn explain_prints_a_catalog_entry() {
    let o = vow(&["explain", "E0601"]);
    assert_eq!(code(&o), 0);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(
        text.contains("assignment to an immutable variable"),
        "{text}"
    );
    // Codes are case-insensitive.
    assert_eq!(code(&vow(&["explain", "e0601"])), 0);
}

#[test]
fn explain_json_has_the_fields_an_agent_needs() {
    let o = vow(&["explain", "--json", "E0306"]);
    assert_eq!(code(&o), 0);
    let v = json(&o);
    for k in [
        "code",
        "title",
        "explanation",
        "example",
        "fix",
        "fix_safety",
        "kind",
        "schema",
    ] {
        assert!(v.get(k).is_some(), "missing `{k}` in {v}");
    }
}

#[test]
fn explain_suggests_a_close_code() {
    let o = vow(&["explain", "E9999"]);
    assert_eq!(code(&o), 2);
    let o = vow(&["explain", "E030"]);
    assert_eq!(code(&o), 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains("did you mean"));
}

#[test]
fn fix_plan_lists_safe_edits_without_writing() {
    let p = file("plan.vow", BAD);
    let o = vow(&["fix", "--plan", "--json", p.to_str().unwrap()]);
    assert_eq!(code(&o), 0);
    let v = json(&o);
    assert_eq!(v["kind"], "fix_plan");
    assert_eq!(v["fixes"][0]["code"], "E0601");
    assert_eq!(
        std::fs::read_to_string(&p).unwrap(),
        BAD,
        "--plan must not write"
    );
}

#[test]
fn fix_applies_safe_fixes_and_the_program_then_checks() {
    let p = file("fixme.vow", BAD);
    let o = vow(&["fix", p.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", String::from_utf8_lossy(&o.stderr));
    let fixed = std::fs::read_to_string(&p).unwrap();
    assert!(fixed.contains("var x = 1"), "{fixed}");
    assert_eq!(code(&vow(&["check", p.to_str().unwrap()])), 0);
}

#[test]
fn fix_removes_an_unused_import() {
    let p = file(
        "imports.vow",
        "import json\n\nfn main() uses io {\n    print(1)\n}\n",
    );
    let o = vow(&["fix", p.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", String::from_utf8_lossy(&o.stderr));
    let fixed = std::fs::read_to_string(&p).unwrap();
    assert!(!fixed.contains("import"), "{fixed}");
}

#[test]
fn a_bare_file_name_is_checked_and_fixed_in_place() {
    let p = file("bare.vow", BAD);
    let dir = p.parent().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
    };
    assert_eq!(code(&run(&["check", "bare.vow"])), 1);
    assert_eq!(code(&run(&["fix", "bare.vow"])), 0);
    assert!(std::fs::read_to_string(&p).unwrap().contains("var x = 1"));
}

/// Runs `vow fix` then `vow check` on a file and returns the fixed text.
fn fix_then_check(name: &str, text: &str) -> String {
    let p = file(name, text);
    let o = vow(&["fix", p.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", String::from_utf8_lossy(&o.stderr));
    let fixed = std::fs::read_to_string(&p).unwrap();
    let o = vow(&["check", p.to_str().unwrap()]);
    assert_eq!(
        code(&o),
        0,
        "fixed program still has errors:\n{fixed}\n{}",
        String::from_utf8_lossy(&o.stderr)
    );
    fixed
}

#[test]
fn a_block_comment_with_code_after_it_keeps_the_code() {
    let p = file(
        "inline_comment.vow",
        "fn main() uses io {\n    let x = /* note */ 5\n    print(x)\n}\n",
    );
    let before = std::fs::read_to_string(&p).unwrap();
    vow(&["fix", p.to_str().unwrap()]);
    let after = std::fs::read_to_string(&p).unwrap();
    assert!(
        after.contains("5"),
        "the initializer was commented out:\n{after}"
    );
    assert_eq!(after, before, "no safe fix applies here:\n{after}");
}

#[test]
fn a_block_comment_on_its_own_line_is_converted() {
    let fixed = fix_then_check(
        "own_line_comment.vow",
        "fn main() uses io {\n    /* note */\n    print(1)\n}\n",
    );
    assert!(fixed.contains("// note"), "{fixed}");
}

#[test]
fn the_var_fix_changes_the_innermost_let() {
    let fixed = fix_then_check(
        "nested_let.vow",
        "fn main() uses io {\n    let f = fn() -> Int {\n        let x = 1\n        x = 2\n        x\n    }\n    print(f())\n}\n",
    );
    assert!(fixed.contains("let f"), "{fixed}");
    assert!(fixed.contains("var x"), "{fixed}");
}

fn package(manifest: &str) -> PathBuf {
    let main = file("main.vow", OK);
    let dir = main.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::rename(&main, dir.join("src/main.vow")).unwrap();
    std::fs::write(dir.join("vow.toml"), manifest).unwrap();
    dir
}

const MANIFEST: &str =
    "[package]\nname = \"demo/app\"\nversion = \"0.1.0\"\nvow = \"1.0\"\n\n[effects]\n";

#[test]
fn a_misspelled_effect_in_the_manifest_is_fixed_in_either_quote_style() {
    for (allow, want) in [
        ("allow = [\"io\", \"netw\"]\n", "\"net\""),
        ("allow = ['io', 'netw']\n", "'net'"),
    ] {
        let dir = package(&format!("{MANIFEST}{allow}"));
        let d = dir.to_str().unwrap();
        assert_eq!(code(&vow(&["check", d])), 1, "{allow}");
        let o = vow(&["fix", d]);
        assert_eq!(code(&o), 0, "{}", String::from_utf8_lossy(&o.stderr));
        let manifest = std::fs::read_to_string(dir.join("vow.toml")).unwrap();
        assert!(manifest.starts_with("[package]"), "{manifest}");
        assert!(manifest.contains(want), "{manifest}");
        let o = vow(&["check", d]);
        assert_eq!(
            code(&o),
            0,
            "{manifest}\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

//! Behavior of the conformance runner, driven through its public API with
//! in-process fake compilers.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use vow_test::conformance::{self, Compiler, Config, Invocation, ProcessOutput, Target, Verdict};

struct Fake<F>(F);

impl<F: Fn(&Invocation) -> ProcessOutput + Sync> Compiler for Fake<F> {
    fn invoke(&self, inv: &Invocation) -> std::io::Result<ProcessOutput> {
        Ok((self.0)(inv))
    }
}

fn ok(stdout: &str) -> ProcessOutput {
    ProcessOutput {
        status: Some(0),
        stdout: stdout.as_bytes().to_vec(),
        ..Default::default()
    }
}

/// A `vow check --json` document holding `(severity, code, file, line)` entries.
fn diagnostics(entries: &[(&str, &str, &str, u32)]) -> ProcessOutput {
    let diags: Vec<serde_json::Value> = entries
        .iter()
        .map(|(sev, code, file, line)| {
            serde_json::json!({
                "code": code,
                "severity": sev,
                "message": "m",
                "primary": { "file": file, "line": line, "column": 1, "end_line": line, "end_column": 2 },
                "fixes": [],
            })
        })
        .collect();
    let errors = entries.iter().filter(|e| e.0 == "error").count();
    let warnings = entries.iter().filter(|e| e.0 == "warning").count();
    let doc = serde_json::json!({
        "schema": 1,
        "diagnostics": diags,
        "errors": errors,
        "warnings": warnings,
        "truncated": false,
    });
    ProcessOutput {
        status: Some(if errors > 0 { 1 } else { 0 }),
        stdout: doc.to_string().into_bytes(),
        ..Default::default()
    }
}

/// A fresh suite directory holding `files` (path relative to the suite).
fn suite(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("runner-{}", std::process::id()))
        .join(name);
    let _ = fs::remove_dir_all(&root);
    for (path, text) in files {
        let p = root.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    root
}

fn config(suite: &Path) -> Config {
    let mut cfg = Config::new(suite);
    cfg.jobs = 2;
    cfg
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut m = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                m.insert(p.clone(), fs::read(&p).unwrap());
            }
        }
    }
    m
}

const HELLO: &str = "// spec: 4.2\nfn main() uses io {\n    print(\"hi\")\n}\n";

#[test]
fn wrong_output_fails_with_a_diff_naming_the_spec_section() {
    let root = suite(
        "wrong_output",
        &[("run/hello.vow", HELLO), ("run/hello.out", "hi\n")],
    );
    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok("bye\n"))).unwrap();
    assert!(!report.ok());
    let text = report.render();
    assert!(
        text.contains("FAIL run/hello.vow [cranelift] (spec 4.2)"),
        "{text}"
    );
    assert!(text.contains("stdout differs"), "{text}");
    assert!(
        text.contains("--- want\n    hi") && text.contains("--- got\n    bye"),
        "{text}"
    );

    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok("hi\n"))).unwrap();
    assert!(report.ok(), "{}", report.render());
    assert_eq!(
        report.results.len(),
        2,
        "a program test runs on both backends"
    );
}

#[test]
fn run_tests_pass_the_backend_and_compare_exit_code_and_stderr() {
    let src = "// spec: 10.4\n// exit: 101\n// stderr: panic: boom\nfn main() {\n    panic(\"boom\")\n}\n";
    let root = suite("exit_code", &[("run/panic.vow", src)]);
    let fake = Fake(|inv: &Invocation| {
        assert_eq!(&inv.args[..2], ["run", "--backend"]);
        assert!(inv.args[2] == "cranelift" || inv.args[2] == "llvm");
        ProcessOutput {
            status: Some(101),
            stderr: b"panic: boom\n  at panic.vow:5:5\n".to_vec(),
            ..Default::default()
        }
    });
    assert!(conformance::run(&config(&root), &fake).unwrap().ok());

    let wrong_exit = Fake(|_: &Invocation| ProcessOutput {
        status: Some(1),
        ..Default::default()
    });
    let report = conformance::run(&config(&root), &wrong_exit).unwrap();
    assert!(
        report.render().contains("exit code 1, want 101"),
        "{}",
        report.render()
    );
}

#[test]
fn an_error_directive_without_its_span_fails_the_lint() {
    let src = "// spec: 3.2\nfn main() {\n    x = 2 // error: E0601\n}\n";
    let root = suite("no_span", &[("errors/bare.vow", src)]);
    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok(""))).unwrap();
    assert!(!report.ok());
    assert!(
        report
            .lint
            .iter()
            .any(|l| l.contains("needs its full span")),
        "{:?}",
        report.lint
    );
}

#[test]
fn an_error_on_the_right_line_with_the_wrong_columns_fails() {
    let src = "// spec: 3.2\nfn main() {\n    x = 2 // error: E0601 @5-6\n}\n";
    let root = suite("wrong_columns", &[("errors/cols.vow", src)]);
    let fake = Fake(|_: &Invocation| diagnostics(&[("error", "E0601", "cols.vow", 3)]));
    let report = conformance::run(&config(&root), &fake).unwrap();
    assert!(!report.ok());
    assert!(
        report
            .render()
            .contains("expected error E0601 on cols.vow:3:5-6"),
        "{}",
        report.render()
    );
}

#[test]
fn a_warning_alone_does_not_make_an_error_test() {
    let src = "// spec: 3.2\nfn main() {\n    let x = 2 // warning: W0001 @9-10\n}\n";
    let root = suite("warning_only", &[("errors/warn.vow", src)]);
    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok(""))).unwrap();
    assert!(!report.ok());
    assert!(
        report
            .lint
            .iter()
            .any(|l| l.contains("need at least one `// error: CODE` directive")),
        "{:?}",
        report.lint
    );
}

#[test]
fn an_expected_warning_reported_as_an_error_fails() {
    let src =
        "// spec: 3.2\n// mode: check\nfn main() {\n    let x = 2 // warning: W0001 @1-2\n}\n";
    let root = suite("warning_severity", &[("accepts/warn.vow", src)]);
    let fake = Fake(|_: &Invocation| diagnostics(&[("error", "W0001", "warn.vow", 4)]));
    let report = conformance::run(&config(&root), &fake).unwrap();
    assert!(!report.ok());
    let text = report.render();
    assert!(
        text.contains("expected warning W0001 on warn.vow:4:1-2"),
        "{text}"
    );
    assert!(text.contains("unexpected error W0001"), "{text}");
}

#[test]
fn a_test_without_a_spec_tag_fails_the_lint() {
    let root = suite("no_spec", &[("run/untagged.vow", "fn main() {}\n")]);
    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok(""))).unwrap();
    assert!(!report.ok());
    assert!(
        report
            .lint
            .iter()
            .any(|l| l.contains("run/untagged.vow: missing a `// spec:")),
        "{:?}",
        report.lint
    );
}

#[test]
fn an_error_test_passes_only_when_that_code_is_reported_on_that_line() {
    let src = "// spec: 3.2\nfn main() {\n    let x = 1\n    x = 2 // error: E0601 @1-2\n}\n";
    let root = suite("error_line", &[("errors/immutable.vow", src)]);
    let cfg = config(&root);

    let right = Fake(|inv: &Invocation| {
        assert_eq!(&inv.args[..2], ["check", "--json"]);
        diagnostics(&[
            ("error", "E0601", "/abs/errors/immutable.vow", 4),
            ("warning", "W0001", "immutable.vow", 3),
        ])
    });
    let report = conformance::run(&cfg, &right).unwrap();
    assert!(report.ok(), "{}", report.render());
    assert_eq!(report.results.len(), 1);
    assert_eq!(report.results[0].target, Target::Check);

    let wrong_line = Fake(|_: &Invocation| diagnostics(&[("error", "E0601", "immutable.vow", 3)]));
    let text = conformance::run(&cfg, &wrong_line).unwrap().render();
    assert!(
        text.contains("expected error E0601 on immutable.vow:4:1-2, not reported"),
        "{text}"
    );
    assert!(
        text.contains("unexpected error E0601 on immutable.vow:3:1-2"),
        "{text}"
    );

    let wrong_code = Fake(|_: &Invocation| diagnostics(&[("error", "E0602", "immutable.vow", 4)]));
    assert!(!conformance::run(&cfg, &wrong_code).unwrap().ok());

    let extra = Fake(|_: &Invocation| {
        diagnostics(&[
            ("error", "E0601", "immutable.vow", 4),
            ("error", "E0227", "immutable.vow", 2),
        ])
    });
    let text = conformance::run(&cfg, &extra).unwrap().render();
    assert!(
        text.contains("unexpected error E0227 on immutable.vow:2:1-2"),
        "{text}"
    );

    let not_json = Fake(|_: &Invocation| ok("error: not implemented"));
    let text = conformance::run(&cfg, &not_json).unwrap().render();
    assert!(
        text.contains("did not print a diagnostics document"),
        "{text}"
    );
}

#[test]
fn errors_in_any_file_of_a_directory_test_are_expected_in_that_file() {
    let main = "// spec: 11.3\nimport util\nfn main() {\n    util.hidden()\n}\n";
    let util = "fn hidden() {} // error: E0807 @1-2\n";
    let root = suite(
        "dir_errors",
        &[
            ("errors/private/main.vow", main),
            ("errors/private/util.vow", util),
        ],
    );
    let fake = Fake(|inv: &Invocation| {
        assert!(
            inv.args.last().unwrap().ends_with("private"),
            "a directory test passes its directory"
        );
        diagnostics(&[("error", "E0807", "C:\\x\\private\\util.vow", 1)])
    });
    let report = conformance::run(&config(&root), &fake).unwrap();
    assert!(report.ok(), "{}", report.render());
}

#[test]
fn a_package_directory_is_one_test_with_its_entry_in_src() {
    let manifest = "[package]\nname = \"t/app\"\nversion = \"0.1.0\"\nvow = \"1.0\"\n\n[dependencies]\n\"t/kit\" = { path = \"kit\" }\n";
    let kit_manifest = "[package]\nname = \"t/kit\"\nversion = \"1.0.0\"\nvow = \"1.0\"\n";
    let main = "// spec: 12.3\nimport kit\nfn main() uses io {\n    print(kit.answer())\n}\n";
    let root = suite(
        "package_dir",
        &[
            ("packages/app/vow.toml", manifest),
            ("packages/app/src/main.vow", main),
            ("packages/app/src/main.out", "42\n"),
            ("packages/app/kit/vow.toml", kit_manifest),
            (
                "packages/app/kit/src/lib.vow",
                "pub fn answer() -> Int {\n    42\n}\n",
            ),
            ("packages/bad/vow.toml", manifest),
            (
                "packages/bad/src/main.vow",
                "// spec: 12.7\nimport kit\nfn main() {}\n",
            ),
            ("packages/bad/kit/vow.toml", kit_manifest),
            (
                "packages/bad/kit/src/lib.vow",
                "pub fn load() uses fs {\n    fs.remove(\"x\") // error: E0808 @1-2\n}\n",
            ),
        ],
    );
    let fake = Fake(|inv: &Invocation| {
        let target = inv.args.last().unwrap();
        if target.ends_with("app") {
            assert_eq!(inv.args[0], "run");
            ok("42\n")
        } else {
            assert!(target.ends_with("bad"), "{target}");
            diagnostics(&[("error", "E0808", "/abs/bad/kit/src/lib.vow", 2)])
        }
    });
    let report = conformance::run(&config(&root), &fake).unwrap();
    assert!(report.ok(), "{}", report.render());
    let mut tests: Vec<&str> = report.results.iter().map(|r| r.test.as_str()).collect();
    tests.dedup();
    assert_eq!(
        tests,
        ["packages/app", "packages/bad"],
        "the nested kit package is part of its test, not a test of its own"
    );
}

#[test]
fn bless_rewrites_expected_outputs_and_changes_nothing_else() {
    let root = suite(
        "bless",
        &[
            ("run/a.vow", HELLO),
            ("run/a.out", "old\n"),
            ("run/b.vow", "// spec: 4.3\nfn main() {}\n"),
            ("run/b.out", "keep\n"),
            (
                "errors/e.vow",
                "// spec: 3.2\nfn main() { x } // error: E0227 @1-2\n",
            ),
            ("fmt/f.vow", "// spec: 17.1\nfn main() {}\n"),
            ("fmt/f.out", "// spec: 17.1\nfn main() {}\n"),
            (
                "expected-fail.toml",
                "[cranelift]\ntests = [\"run/b.vow\"]\n[llvm]\ntests = [\"run/b.vow\"]\n",
            ),
            ("README.md", "suite\n"),
        ],
    );
    let before = snapshot(&root);
    let fake = Fake(|inv: &Invocation| match inv.args[0].as_str() {
        "run" => ok("new\n"),
        "check" => diagnostics(&[("error", "E0227", "e.vow", 2)]),
        _ => ok(&String::from_utf8_lossy(
            inv.stdin.as_deref().unwrap_or_default(),
        )),
    });
    let mut cfg = config(&root);
    cfg.bless = true;
    let report = conformance::run(&cfg, &fake).unwrap();
    assert!(report.ok(), "{}", report.render());

    let after = snapshot(&root);
    assert_eq!(fs::read_to_string(root.join("run/a.out")).unwrap(), "new\n");
    assert_eq!(
        fs::read_to_string(root.join("run/b.out")).unwrap(),
        "keep\n",
        "expected-fail tests are not blessed"
    );
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>(),
        "no file added or removed"
    );
    for (path, bytes) in &before {
        if !path.ends_with("run/a.out") {
            assert_eq!(&after[path], bytes, "{} changed", path.display());
        }
    }
}

#[test]
fn a_listed_test_that_passes_fails_the_run_until_its_entry_is_removed() {
    let root = suite(
        "unexpected_pass",
        &[
            ("run/hello.vow", HELLO),
            ("run/hello.out", "hi\n"),
            (
                "expected-fail.toml",
                "[cranelift]\ntests = [\"run/hello.vow\"]\n",
            ),
        ],
    );
    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok("hi\n"))).unwrap();
    assert!(!report.ok());
    let verdicts: Vec<(Target, Verdict)> = report
        .results
        .iter()
        .map(|r| (r.target, r.verdict()))
        .collect();
    assert!(verdicts.contains(&(Target::Cranelift, Verdict::UnexpectedPass)));
    assert!(verdicts.contains(&(Target::Llvm, Verdict::Pass)));
    assert!(report
        .render()
        .contains("UNEXPECTED PASS run/hello.vow [cranelift]"));
}

#[test]
fn an_unlisted_test_that_fails_fails_the_run() {
    let root = suite(
        "unlisted_fail",
        &[("run/hello.vow", HELLO), ("run/hello.out", "hi\n")],
    );
    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok(""))).unwrap();
    assert!(!report.ok());
    assert!(report
        .results
        .iter()
        .all(|r| r.verdict() == Verdict::UnexpectedFail));
}

#[test]
fn a_listed_section_covers_every_test_under_it() {
    let root = suite(
        "sections",
        &[
            ("run/a.vow", "// spec: 13.2.1\nfn main() {}\n"),
            ("run/b.vow", "// spec: 13.4, 4.1\nfn main() {}\n"),
            (
                "expected-fail.toml",
                "[cranelift]\nsections = [\"13\"]\n[llvm]\nsections = [\"13\"]\n",
            ),
        ],
    );
    let failing = Fake(|_: &Invocation| ProcessOutput {
        status: Some(2),
        ..Default::default()
    });
    let report = conformance::run(&config(&root), &failing).unwrap();
    assert!(report.ok(), "{}", report.render());
    assert!(report
        .results
        .iter()
        .all(|r| r.verdict() == Verdict::ExpectedFail));
    let counts = report.counts();
    assert_eq!(counts[&(13, Target::Cranelift)], [0, 2, 0]);
    assert_eq!(counts[&(4, Target::Llvm)], [0, 1, 0]);
}

#[test]
fn stale_expected_fail_entries_fail_the_lint() {
    let root = suite(
        "stale",
        &[
            ("run/a.vow", "// spec: 4.1\nfn main() {}\n"),
            (
                "expected-fail.toml",
                "[cranelift]\nsections = [\"9\"]\ntests = [\"run/gone.vow\"]\n[check]\ntests = [\"run/a.vow\"]\n",
            ),
        ],
    );
    let mut cfg = config(&root);
    cfg.lint_only = true;
    let report = conformance::run(&cfg, &Fake(|_: &Invocation| ok(""))).unwrap();
    let lint = report.lint.join("\n");
    assert!(
        lint.contains("[cranelift] section `9` matches no test"),
        "{lint}"
    );
    assert!(
        lint.contains("[cranelift] lists test `run/gone.vow`"),
        "{lint}"
    );
    assert!(
        lint.contains("[check] lists test `run/a.vow`"),
        "a run test never runs on the check target: {lint}"
    );
    assert!(report.results.is_empty());

    let bad = suite(
        "bad_toml",
        &[
            ("run/a.vow", "// spec: 4.1\nfn main() {}\n"),
            ("expected-fail.toml", "[gpu]\n"),
        ],
    );
    let report = conformance::run(&config(&bad), &Fake(|_: &Invocation| ok(""))).unwrap();
    assert!(
        report.lint.iter().any(|l| l.contains("expected-fail.toml")),
        "{:?}",
        report.lint
    );
}

#[test]
fn cited_sections_must_exist_and_every_chapter_needs_a_test() {
    let root = suite(
        "spec_lint",
        &[
            ("conformance/run/a.vow", "// spec: 1.2, 1.9\nfn main() {}\n"),
            (
                "spec/01-lexical.md",
                "# 1. Lexical structure\n\n## 1.1 Source\n\n## 1.2 Comments\n",
            ),
            ("spec/02-types.md", "# 2. Types\n\n## 2.1 Integers\n"),
        ],
    );
    let mut cfg = config(&root.join("conformance"));
    cfg.spec = Some(root.join("spec"));
    cfg.lint_only = true;
    let report = conformance::run(&cfg, &Fake(|_: &Invocation| ok(""))).unwrap();
    let lint = report.lint.join("\n");
    assert!(
        lint.contains("run/a.vow: `// spec: 1.9` names a section that is not in the specification"),
        "{lint}"
    );
    assert!(
        lint.contains("spec chapter 2 has no conformance test"),
        "{lint}"
    );
    assert!(!lint.contains("spec chapter 1 "), "{lint}");
}

#[test]
fn formatting_tests_compare_output_and_check_idempotence() {
    let input = "// spec: 17.2\nfn main(){}\n";
    let want = "// spec: 17.2\nfn main() {}\n";
    let root = suite("fmt", &[("fmt/space.vow", input), ("fmt/space.out", want)]);
    let canonical = Fake(|inv: &Invocation| {
        assert_eq!(inv.args, ["fmt", "--print", "-"]);
        ok(&String::from_utf8_lossy(inv.stdin.as_deref().unwrap()).replace("(){}", "() {}"))
    });
    let report = conformance::run(&config(&root), &canonical).unwrap();
    assert!(report.ok(), "{}", report.render());
    assert_eq!(report.results[0].target, Target::Fmt);

    // A formatter that keeps adding a blank line is caught on the second pass.
    let unstable = Fake(|inv: &Invocation| {
        let input = String::from_utf8_lossy(inv.stdin.as_deref().unwrap()).into_owned();
        let text = input.replace("(){}", "() {}");
        if input == want {
            ok(&format!("{want}\n"))
        } else {
            ok(&text)
        }
    });
    let text = conformance::run(&config(&root), &unstable)
        .unwrap()
        .render();
    assert!(text.contains("not idempotent"), "{text}");
}

#[test]
fn mode_test_runs_through_vow_test_with_extra_args_and_stdin() {
    let src = "// spec: 14.1\n// mode: test\n// args: --sim --seed 7\ntest \"t\" {}\n";
    let root = suite(
        "mode_test",
        &[
            ("testing/t.vow", src),
            ("testing/t.in", "input\n"),
            ("testing/t.out", "ok\n"),
        ],
    );
    let fake = Fake(|inv: &Invocation| {
        assert_eq!(inv.args[0], "test");
        assert_eq!(&inv.args[3..6], ["--sim", "--seed", "7"]);
        assert_eq!(inv.stdin.as_deref(), Some(&b"input\n"[..]));
        ok("ok\r\n")
    });
    let report = conformance::run(&config(&root), &fake).unwrap();
    assert!(report.ok(), "{}", report.render());
}

#[test]
fn the_json_report_carries_every_result() {
    let root = suite(
        "json",
        &[("run/hello.vow", HELLO), ("run/hello.out", "hi\n")],
    );
    let report = conformance::run(&config(&root), &Fake(|_: &Invocation| ok("hi\n"))).unwrap();
    let json = report.to_json();
    assert_eq!(json["ok"], true);
    assert_eq!(json["results"].as_array().unwrap().len(), 2);
    assert_eq!(json["results"][0]["sections"][0], "4.2");
    assert_eq!(json["results"][0]["verdict"], "pass");
}

#[test]
fn bless_leaves_the_expected_output_alone_when_the_exit_code_is_wrong() {
    let root = suite(
        "bless_wrong_exit",
        &[("run/a.vow", HELLO), ("run/a.out", "hi\n")],
    );
    let fake = Fake(|_: &Invocation| ProcessOutput {
        status: Some(101),
        stdout: b"partial".to_vec(),
        ..Default::default()
    });
    let mut cfg = config(&root);
    cfg.bless = true;
    let report = conformance::run(&cfg, &fake).unwrap();
    assert!(!report.ok());
    assert_eq!(fs::read_to_string(root.join("run/a.out")).unwrap(), "hi\n");
}

#[test]
fn bless_uses_a_selected_target() {
    let root = suite(
        "bless_target",
        &[("run/a.vow", HELLO), ("run/a.out", "old\n")],
    );
    let mut cfg = config(&root);
    cfg.bless = true;
    cfg.targets = vec![Target::Llvm];
    let report = conformance::run(&cfg, &Fake(|_: &Invocation| ok("new\n"))).unwrap();
    assert!(report.ok(), "{}", report.render());
    assert_eq!(fs::read_to_string(root.join("run/a.out")).unwrap(), "new\n");
}

#[cfg(unix)]
mod process {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    use super::*;
    use vow_test::conformance::VowBinary;

    fn script(name: &str, body: &str) -> VowBinary {
        let dir = suite(&format!("process_{name}"), &[]);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vow");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        VowBinary { path }
    }

    fn invocation(stdin: Option<&str>, timeout: Duration) -> Invocation {
        Invocation {
            args: vec![],
            stdin: stdin.map(|s| s.as_bytes().to_vec()),
            cwd: std::env::temp_dir(),
            timeout,
        }
    }

    #[test]
    fn output_exit_code_and_stdin_reach_the_runner() {
        let vow = script(
            "echo",
            "read line; echo \"got $line\"; echo oops >&2; exit 2",
        );
        let out = vow
            .invoke(&invocation(Some("hello\n"), Duration::from_secs(30)))
            .unwrap();
        assert_eq!(out.status, Some(2));
        assert!(!out.timed_out);
        assert_eq!(out.stdout, b"got hello\n");
        assert_eq!(out.stderr, b"oops\n");
    }

    #[test]
    fn a_hung_compiler_is_killed_at_the_timeout() {
        let vow = script("hang", "sleep 30");
        let start = Instant::now();
        let out = vow
            .invoke(&invocation(None, Duration::from_secs(1)))
            .unwrap();
        assert!(out.timed_out);
        assert_eq!(out.status, None);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_descendant_holding_the_output_open_cannot_outlast_the_timeout() {
        let vow = script("grandchild", "sleep 30 &\necho started");
        let start = Instant::now();
        let out = vow
            .invoke(&invocation(None, Duration::from_secs(1)))
            .unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert!(out.timed_out);
        assert_eq!(out.stdout, b"started\n");
    }
}

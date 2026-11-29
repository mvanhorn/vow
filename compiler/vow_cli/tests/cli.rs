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

#[test]
fn an_internal_fault_exits_three_with_a_compiler_bug_record() {
    let p = file("ice.vow", OK);
    let o = Command::new(env!("CARGO_BIN_EXE_vow"))
        .args(["check", "--json", p.to_str().unwrap()])
        .env("VOW_FORCE_INTERNAL_FAULT", "1")
        .output()
        .unwrap();
    assert_eq!(code(&o), 3);
    let v = json(&o);
    assert_eq!(v["kind"], "compiler_bug", "{v}");
    assert!(v["message"].as_str().is_some_and(|m| !m.is_empty()), "{v}");
}

#[test]
fn fix_leaves_a_suggestion_only_fix_alone() {
    let text = "fn get(x: &Int) -> Int {\n    x\n}\n\nfn main() uses io {\n    print(get(1))\n}\n";
    let p = file("suggestion.vow", text);
    let plan = json(&vow(&["check", "--json", p.to_str().unwrap()]));
    assert!(plan.to_string().contains("E0118"), "{plan}");
    assert!(plan.to_string().contains("\"suggestion\""), "{plan}");
    vow(&["fix", p.to_str().unwrap()]);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
}

fn error_tests(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            error_tests(&p, out);
        } else if p.extension().is_some_and(|x| x == "vow") {
            out.push(p);
        }
    }
}

fn is_code(s: &str) -> bool {
    s.len() == 5
        && (s.starts_with('E') || s.starts_with('W'))
        && s[1..].bytes().all(|b| b.is_ascii_digit())
}

/// Checks one `vow check --json` document against the published shape
/// (spec 16.5) and returns what is wrong with it.
fn schema_problems(v: &serde_json::Value) -> Vec<String> {
    let mut bad = Vec::new();
    let mut need = |ok: bool, what: &str| {
        if !ok {
            bad.push(what.to_string());
        }
    };
    need(v["schema"] == 1, "schema version 1");
    need(v["kind"] == "diagnostics", "kind");
    need(v["errors"].is_u64() && v["warnings"].is_u64(), "counts");
    need(v["truncated"].is_boolean(), "truncated");
    let Some(diags) = v["diagnostics"].as_array() else {
        need(false, "diagnostics array");
        return bad;
    };
    for d in diags {
        let code = d["code"].as_str().unwrap_or("");
        need(is_code(code), "code");
        need(
            matches!(d["severity"].as_str(), Some("error" | "warning")),
            "severity",
        );
        need(
            d["message"].as_str().is_some_and(|m| !m.is_empty()),
            "message",
        );
        need(d["explain"] == format!("vow explain {code}"), "explain");
        need(d["notes"].is_array(), "notes");
        let locs =
            std::iter::once(&d["primary"]).chain(d["secondary"].as_array().into_iter().flatten());
        for l in locs {
            need(l["file"].is_string(), "location file");
            for k in [
                "line",
                "column",
                "end_line",
                "end_column",
                "start_byte",
                "end_byte",
            ] {
                need(l[k].is_u64(), k);
            }
            need(l["line"].as_u64().is_some_and(|n| n >= 1), "1-based line");
        }
        for f in d["fixes"].as_array().into_iter().flatten() {
            need(
                matches!(f["safety"].as_str(), Some("safe" | "suggestion")),
                "fix safety",
            );
            need(f["message"].is_string(), "fix message");
            need(
                f["edits"].as_array().is_some_and(|e| !e.is_empty()),
                "fix edits",
            );
        }
    }
    bad
}

#[test]
fn check_json_matches_the_schema_for_every_error_test() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/errors");
    let mut files = Vec::new();
    error_tests(&root, &mut files);
    assert!(files.len() > 50, "found only {} error tests", files.len());
    let mut failures = Vec::new();
    for f in &files {
        let o = vow(&["check", "--json", f.to_str().unwrap()]);
        let v = json(&o);
        let bad = schema_problems(&v);
        if code(&o) != 1 || v["errors"].as_u64() == Some(0) {
            failures.push(format!(
                "{}: expected errors, exit {}",
                f.display(),
                code(&o)
            ));
        }
        if !bad.is_empty() {
            failures.push(format!("{}: {bad:?}", f.display()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn change_query_traces_typed_calls_and_returns_exact_identifier_edits() {
    let main = "import jobs\nfn main() uses io { print(jobs.amount()) }\n";
    let jobs = "pub fn amount() -> Int { 2 }\n";
    let path = file("main.vow", main);
    let dir = path.parent().unwrap();
    std::fs::write(dir.join("jobs.vow"), jobs).unwrap();
    let query = |new: &str| {
        vow(&[
            "query",
            "change",
            "--symbol",
            "main::jobs::amount",
            "--rename-to",
            new,
            dir.to_str().unwrap(),
        ])
    };
    let out = query("total");
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stderr));
    let v = json(&out);
    assert_eq!(v["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(v["calls"][0]["from"], "main::main::main");
    assert_eq!(
        v["nodes"][0]["declared_effects"]["names"],
        serde_json::json!([])
    );
    let edits = v["rename"]["edits"].as_array().unwrap();
    assert_eq!(edits.len(), 2);
    for edit in edits {
        let source = std::fs::read_to_string(dir.join(edit[0].as_str().unwrap())).unwrap();
        assert_eq!(
            &source[edit[1].as_u64().unwrap() as usize..edit[2].as_u64().unwrap() as usize],
            "amount"
        );
    }
    assert_ne!(code(&query("jobs")), 0);
    std::fs::write(
        &path,
        "import jobs\nfn main() uses io { let f = jobs.amount; print(f()) }\n",
    )
    .unwrap();
    assert_ne!(code(&query("total")), 0);
}

#[test]
fn batched_change_query_returns_each_shared_caller_once_with_exact_source() {
    let source = "// café\nfn left() -> Int { 1 }\nfn right() -> Int { 2 }\nfn main() uses io { print(\"雪\"); print(left() + right()) }\n";
    let path = file("main.vow", source);
    let args = [
        "query",
        "change",
        "--symbol",
        "main::main::left",
        "--symbol",
        "main::main::right",
        path.to_str().unwrap(),
    ];
    let plain = json(&vow(&args));
    let mut args = args.to_vec();
    args.push("--include-source");
    let mut rich = json(&vow(&args));
    assert_eq!(
        rich["targets"],
        serde_json::json!(["main::main::left", "main::main::right"])
    );
    for edge in rich["calls"].as_array().unwrap() {
        let range = &edge["byte_range"];
        let call =
            &source[range[0].as_u64().unwrap() as usize..range[1].as_u64().unwrap() as usize];
        let name = edge["to"].as_str().unwrap().rsplit("::").next().unwrap();
        assert_eq!(call, format!("{name}()"));
    }
    let nodes = rich["nodes"].as_array_mut().unwrap();
    assert_eq!(nodes.len(), 3);
    for node in nodes {
        let range = &node["byte_range"];
        let decl = node["declaration_byte"].as_u64().unwrap() as usize;
        let name = node["id"].as_str().unwrap().rsplit("::").next().unwrap();
        assert!(source[decl..].starts_with(name));
        let expected =
            &source[range[0].as_u64().unwrap() as usize..range[1].as_u64().unwrap() as usize];
        assert_eq!(
            node.as_object_mut().unwrap().remove("source").unwrap(),
            expected
        );
    }
    assert_eq!(plain, rich);
    assert_eq!(plain["calls"].as_array().unwrap().len(), 2);
    args.extend(["--rename-to", "replacement"]);
    assert_eq!(code(&vow(&args)), 2);
}

#[test]
fn discovered_symbol_ids_round_trip_across_modules() {
    let path = file(
        "main.vow",
        "import jobs\nfn main() uses io { print(jobs.amount()) }\n",
    );
    let dir = path.parent().unwrap();
    std::fs::write(dir.join("jobs.vow"), "pub fn amount() -> Int { 2 }\n").unwrap();
    std::fs::write(dir.join("unimported.vow"), "fn () {}\n").unwrap();
    let dir = dir.to_str().unwrap();
    let output = vow(&["query", "symbols", dir]);
    assert_eq!(code(&output), 0);
    let symbols = json(&output);
    assert_eq!(symbols["schema"], 1);
    assert_eq!(
        symbols["symbols"],
        serde_json::json!(["main::jobs::amount", "main::main::main"])
    );
    for id in symbols["symbols"].as_array().unwrap() {
        let slice = json(&vow(&[
            "query",
            "change",
            "--symbol",
            id.as_str().unwrap(),
            dir,
        ]));
        assert_eq!(&slice["target"], id);
    }
}

#[test]
fn symbols_include_method_const_and_test_bodies() {
    let path = file(
        "main.vow",
        r#"const N: Int = 7
interface Counter {
    fn count(self) -> Int { N }
}
struct Box { n: Int }
impl Counter for Box {
    fn count(self) -> Int { self.n }
}
test "counter" { assert_eq(N, 7) }
fn main() {}
"#,
    );
    let dir = path.parent().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_vow"))
        .current_dir(dir)
        .args(["query", "symbols"])
        .output()
        .unwrap();
    assert_eq!(code(&out), 0);
    let names = [
        "main::main::Counter::count",
        "main::main::N",
        "main::main::impl Counter for Box::count",
        "main::main::main",
        "main::main::test \"counter\"",
    ];
    assert_eq!(json(&out)["symbols"], serde_json::json!(names));
    for id in names {
        let out = vow(&["query", "change", "--symbol", id, dir.to_str().unwrap()]);
        assert_eq!(code(&out), 0);
        assert_eq!(json(&out)["target"], id);
    }
    for options in [
        vec!["--symbol", "main::main::main"],
        vec!["--include-source"],
        vec!["--rename-to", "next"],
        vec![".", "."],
    ] {
        let mut args = vec!["query", "symbols"];
        args.extend(options);
        assert_eq!(code(&vow(&args)), 2);
    }
}

#[test]
fn symbol_queries_check_package_identity_and_report_program_errors() {
    let unnamed = package("[effects]\nallow = [\"io\"]\n");
    let unnamed = unnamed.to_str().unwrap();
    for args in [
        vec!["query", "symbols", unnamed],
        vec!["query", "change", "--symbol", "pkg::main::main", unnamed],
    ] {
        let out = vow(&args);
        assert_eq!(code(&out), 2);
        assert!(String::from_utf8_lossy(&out.stderr).contains("package name"));
    }
    let named = package(&format!("{MANIFEST}allow = [\"io\"]\n"));
    let dir = named.to_str().unwrap();
    let result = vow(&["query", "symbols", dir]);
    assert_eq!(code(&result), 0);
    assert_eq!(
        json(&result)["symbols"],
        serde_json::json!(["demo/app::main::main"])
    );
    std::fs::write(named.join("src/main.vow"), BAD).unwrap();
    let errors = vow(&["query", "symbols", dir]);
    assert_eq!(code(&errors), 1);
    assert!(json(&errors).to_string().contains("E0601"));
}

#[test]
fn query_validates_flags_and_preserves_distinct_target_order() {
    let path = file("main.vow", "fn a() {}\nfn main() { a() }\n");
    let query = |options: &[&str]| {
        let mut args = vec!["query", "change", path.to_str().unwrap()];
        args.extend_from_slice(options);
        vow(&args)
    };
    let a = "main::main::a";
    let b = "main::main::main";
    let single = json(&query(&[
        "--symbol",
        a,
        "--symbol",
        a,
        "--include-source",
        "--rename-to",
        "renamed",
    ]));
    assert_eq!(single["target"], a);
    assert_eq!(single["targets"], serde_json::json!([a]));
    let batch = json(&query(&["--symbol", b, "--symbol", a, "--symbol", b]));
    assert_eq!(batch["targets"], serde_json::json!([b, a]));
    let missing = query(&["--symbol", "p::m::absent", "--symbol", "p::m::other"]);
    assert_eq!(code(&missing), 2);
    let errors = String::from_utf8(missing.stderr).unwrap();
    assert!(errors.contains("p::m::absent") && errors.contains("p::m::other"));
    for options in [
        vec!["--symbol", ""],
        vec!["--symbol", "--include-source"],
        vec!["--symbol", "bare"],
        vec!["--symbol", a, "--rename-to", "--include-source"],
        vec!["--symbol", a, "--rename-to", "x", "--rename-to", "y"],
    ] {
        assert_eq!(code(&query(&options)), 2);
    }
}

#[test]
fn api_reports_embedded_public_signatures_and_effects() {
    let env = vow(&["api", "env"]);
    assert_eq!(code(&env), 0);
    let env = String::from_utf8(env.stdout).unwrap();
    assert!(env.contains("pub fn args() -> [Str] uses env"));
    assert!(env.contains("pub enum EnvError\n    NotFound(Str)"));

    let io = vow(&["api", "io"]);
    assert_eq!(code(&io), 0);
    let io = String::from_utf8(io.stdout).unwrap();
    assert!(io.contains("pub fn write_bytes(bytes: [Byte]) uses io"));
    assert!(!io.contains("__write_bytes"));

    let proc = vow(&["api", "proc"]);
    assert!(String::from_utf8(proc.stdout)
        .unwrap()
        .contains("pub fn exit(code: Int) -> Never uses proc"));
    let text = vow(&["api", "prelude", "Str"]);
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("impl Str\n"));
    assert!(text.contains("    pub fn bytes(self) -> [Byte]\n"));
    assert!(!text.contains("__") && !text.contains("impl StrBuilder"));
    let byte = vow(&["api", "prelude", "Byte"]);
    assert_eq!(
        String::from_utf8(byte.stdout).unwrap().trim(),
        "pub type Byte = UInt8"
    );
    let path = vow(&["api", "path"]);
    assert!(!String::from_utf8(path.stdout)
        .unwrap()
        .contains("PathParts"));
}

#[test]
fn api_names_unknown_modules_and_types() {
    let missing = vow(&["api", "unknown"]);
    assert_eq!(code(&missing), 2);
    let message = String::from_utf8(missing.stderr).unwrap();
    assert!(message.contains("unknown standard module") && message.contains("prelude"));
    assert_eq!(code(&vow(&["api", "env", "Unknown"])), 2);
}

#[test]
fn api_member_lookup_returns_exact_declaration_with_its_owner() {
    for (module, ty, member, expected) in [
        (
            "hash",
            "Str",
            "to_bytes",
            "impl ByteSource for Str\n    fn to_bytes(self) -> [Byte]\n",
        ),
        (
            "prelude",
            "Iterator",
            "Item",
            "pub interface Iterator\n    type Item\n",
        ),
        (
            "fs",
            "Metadata",
            "size",
            "pub struct Metadata\n    pub size: Int\n",
        ),
        (
            "time",
            "Duration",
            "ZERO",
            "impl Duration\n    pub const ZERO: Duration\n",
        ),
        (
            "prelude",
            "Str",
            "parse_int",
            "impl Str\n    pub fn parse_int(self) -> Int?\n",
        ),
        (
            "task",
            "Scope",
            "spawn",
            "impl Scope\n    pub fn spawn[T](self, f: fn() -> T uses *) -> Task[T] uses task\n",
        ),
        (
            "env",
            "EnvError",
            "NotFound",
            "pub enum EnvError\n    NotFound(Str)\n",
        ),
    ] {
        let out = vow(&["api", module, ty, member]);
        assert_eq!(code(&out), 0);
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
    }
    let missing = vow(&["api", "prelude", "Str", "parse"]);
    for args in [
        &["api", "prelude", "Hasher", "__mix"][..],
        &["api", "env", "", "args"],
        &["api", "prelude", "Str", "parse_int", "extra"],
    ] {
        let rejected = vow(args);
        assert_eq!(code(&rejected), 2, "{args:?}");
        assert!(rejected.stdout.is_empty());
    }
    assert_eq!(code(&missing), 2);
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8(missing.stderr)
        .unwrap()
        .contains("unknown public member"));
}

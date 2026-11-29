//! Diagnostics as an agent sees them: every code the checker can report is
//! documented, the documented examples report their code, valid programs
//! report nothing, and safe fixes never make a program worse.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use vow_diag::catalog::{self, ExampleKind};
use vow_diag::{Location, Safety, Severity};
use vow_types::driver::analyze;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const PREFIX: &str = "vow-diag-test";

/// Where this test binary puts its scratch directories: one directory per
/// run under Cargo's target tmp dir, so nothing lands in the system temp dir.
/// Runs older than an hour are removed the first time this is called.
fn scratch_root() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(PREFIX);
        if let Ok(entries) = std::fs::read_dir(&base) {
            for e in entries.flatten() {
                let old = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > 3600);
                if old {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        base.join(std::process::id().to_string())
    })
}

/// A fresh directory for one test file.
fn scratch(name: &str, text: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = scratch_root().join(N.fetch_add(1, Ordering::SeqCst).to_string());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn error_codes(path: &Path) -> Vec<String> {
    let a = analyze(path).unwrap_or_else(|e| panic!("{}: {}", path.display(), e.0));
    a.diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.to_string())
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Every `"E1234"` or `"W1234"` string literal in the compiler sources.
fn emitted_codes() -> BTreeSet<String> {
    let mut files = Vec::new();
    for c in ["vow_syntax", "vow_hir", "vow_types", "vow_cli", "vow_db"] {
        let src = root().join("compiler").join(c).join("src");
        if src.exists() {
            rust_files(&src, &mut files);
        }
    }
    let mut codes = BTreeSet::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        let b = text.as_bytes();
        for i in 0..b.len().saturating_sub(6) {
            let lead = b[i + 1];
            if b[i] == b'"'
                && (lead == b'E' || lead == b'W')
                && b[i + 2..i + 6].iter().all(u8::is_ascii_digit)
                && b[i + 6] == b'"'
            {
                codes.insert(text[i + 1..i + 6].to_string());
            }
        }
    }
    codes
}

#[test]
fn every_emitted_code_has_a_catalog_entry() {
    let codes = emitted_codes();
    assert!(codes.len() > 100, "found only {} codes", codes.len());
    let missing: Vec<&String> = codes
        .iter()
        .filter(|c| catalog::lookup(c).is_none())
        .collect();
    assert!(
        missing.is_empty(),
        "codes without a catalog entry: {missing:?}"
    );
}

/// Codes whose single-file example needs more than the front end, such as
/// a manifest, another module, or running the program.
fn needs_more_than_check(code: &str) -> bool {
    matches!(code.as_bytes().get(1), Some(b'8'))
}

#[test]
fn single_file_examples_report_their_code() {
    let mut failures = Vec::new();
    for e in catalog::entries() {
        if e.example_kind != ExampleKind::Single || e.retired || needs_more_than_check(&e.code) {
            continue;
        }
        let path = scratch("example.vow", &e.example);
        let codes = error_codes(&path);
        let warns = analyze(&path)
            .map(|a| {
                a.diagnostics
                    .iter()
                    .map(|d| d.code.to_string())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !codes.contains(&e.code) && !warns.contains(&e.code) {
            failures.push(format!("{}: example reports {warns:?}", e.code));
        }
    }
    assert!(
        failures.is_empty(),
        "examples that miss their code:\n{}",
        failures.join("\n")
    );
}

#[test]
fn fixed_examples_report_no_errors() {
    let mut failures = Vec::new();
    for e in catalog::entries() {
        if e.example_kind != ExampleKind::Single
            || e.retired
            || e.fixed.trim().is_empty()
            || needs_more_than_check(&e.code)
        {
            continue;
        }
        let path = scratch("fixed.vow", &e.fixed);
        let codes = error_codes(&path);
        if !codes.is_empty() {
            failures.push(format!("{}: fixed example reports {codes:?}", e.code));
        }
    }
    assert!(
        failures.is_empty(),
        "fixed examples with errors:\n{}",
        failures.join("\n")
    );
}

/// The valid conformance programs: every `.vow` file outside `errors/`
/// without an expected error, and every module or package directory.
fn valid_programs() -> Vec<PathBuf> {
    let conf = root().join("conformance");
    let mut out = Vec::new();
    for dir in ["run", "concurrency", "testing", "ffi"] {
        let mut files = Vec::new();
        collect_vow(&conf.join(dir), &mut files);
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            if !text.contains("// error:") {
                out.push(f);
            }
        }
    }
    out.sort();
    out
}

fn collect_vow(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_vow(&p, out);
        } else if p.extension().is_some_and(|x| x == "vow") {
            out.push(p);
        }
    }
}

#[test]
fn valid_programs_report_no_errors() {
    let programs = valid_programs();
    assert!(
        programs.len() > 50,
        "found only {} programs",
        programs.len()
    );
    let mut failures = Vec::new();
    for p in &programs {
        let codes = error_codes(p);
        if !codes.is_empty() {
            failures.push(format!("{}: {codes:?}", p.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "valid programs with errors:\n{}",
        failures.join("\n")
    );
}

/// Applies every safe fix of one round to a single-file program.
fn apply_safe_fixes(path: &Path) -> Option<String> {
    let a = analyze(path).ok()?;
    let mut edits: Vec<(vow_diag::Span, String)> = Vec::new();
    for d in &a.diagnostics {
        let Some(f) = d.fixes.iter().find(|f| f.safety == Safety::Safe) else {
            continue;
        };
        let clash = f.edits.iter().any(|e: &vow_diag::Edit<Location>| {
            edits.iter().any(|(s, _)| {
                s.start < e.loc.span.end.max(e.loc.span.start + 1)
                    && e.loc.span.start < s.end.max(s.start + 1)
            })
        });
        if !clash {
            edits.extend(f.edits.iter().map(|e| (e.loc.span, e.text.clone())));
        }
    }
    if edits.is_empty() {
        return None;
    }
    let text = std::fs::read_to_string(path).unwrap();
    let refs: Vec<(vow_diag::Span, &str)> = edits.iter().map(|(s, t)| (*s, t.as_str())).collect();
    vow_diag::fix::apply(&text, &refs).ok()
}

#[test]
fn discarded_break_suggestions_preserve_label_and_sibling_break_types() {
    for body in [
        "outer: loop { for _ in 0..3 { if b { continue outer } }; break x }",
        "loop { if b { break loop { break x } }; break number() }",
        "loop { break match b { true => x, false => x } }",
        "loop { break select { default => x } }",
    ] {
        let src = format!("import task\nfn number() -> Int uses io {{ print(1); 1 }}\nfn f(b: Bool, x: Int) uses task, io {{ let _ = b; {body} }}\nfn main() {{}}");
        let path = scratch("break.vow", &src);
        let analysis = analyze(&path).unwrap();
        let diag = analysis
            .diagnostics
            .iter()
            .find(|d| d.code == "E0310")
            .expect(body);
        let edits: Vec<_> = diag.fixes[0]
            .edits
            .iter()
            .map(|e| (e.loc.span, e.text.as_str()))
            .collect();
        std::fs::write(&path, vow_diag::fix::apply(&src, &edits).unwrap()).unwrap();
        assert!(error_codes(&path).is_empty(), "{body}");
    }
}

#[test]
fn enum_variant_member_lookups_report_unknown_names() {
    for call in [
        "Color.Red.missing(1)",
        "Color.Red.missing[Int](1)",
        "Color.Red.missing",
    ] {
        let src = format!("enum Color {{ Red, Blue }}\nfn main() {{ let _ = {call} }}\n");
        let path = scratch("main.vow", &src);
        assert!(!error_codes(&path).is_empty(), "{call}");
    }
}

#[test]
fn missing_generic_receiver_preserves_qualified_call() {
    let src = "import task\nfn run(s: task.Scope) uses task { let _ = s; let _ = task.Scope.spawn[Int](fn() => 1) }\nfn main() {}\n";
    let path = scratch("main.vow", src);
    assert_eq!(error_codes(&path), ["E0230"]);
    assert!(apply_safe_fixes(&path).is_none());
    std::fs::write(&path, src.replace("spawn[Int](", "spawn[Int](s, ")).unwrap();
    assert!(error_codes(&path).is_empty());
}

#[test]
fn safe_fixes_introduce_no_new_errors() {
    let mut files = Vec::new();
    collect_vow(&root().join("conformance/errors"), &mut files);
    files.sort();
    assert!(!files.is_empty());
    let mut fixed = 0;
    let mut failures = Vec::new();
    for f in &files {
        let Some(new_text) = apply_safe_fixes(f) else {
            continue;
        };
        fixed += 1;
        let before: BTreeMap<String, usize> =
            error_codes(f)
                .into_iter()
                .fold(BTreeMap::new(), |mut m, c| {
                    *m.entry(c).or_default() += 1;
                    m
                });
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        let after_path = scratch(&name, &new_text);
        let mut after: BTreeMap<String, usize> = BTreeMap::new();
        for c in error_codes(&after_path) {
            *after.entry(c).or_default() += 1;
        }
        // A safe fix may remove errors but never add one, not even another
        // instance of a code the program already had.
        let new: Vec<(&String, usize)> = after
            .iter()
            .filter(|(c, n)| **n > before.get(*c).copied().unwrap_or(0))
            .map(|(c, n)| (c, *n))
            .collect();
        if !new.is_empty() {
            failures.push(format!(
                "{}: safe fixes introduced {new:?}\n{new_text}",
                f.display()
            ));
        }
    }
    assert!(
        fixed > 10,
        "only {fixed} conformance errors have safe fixes"
    );
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn safe_fixes_resolve_catalog_examples() {
    let mut failures = Vec::new();
    let mut tried = 0;
    for e in catalog::entries() {
        if e.example_kind != ExampleKind::Single
            || e.retired
            || e.fix_safety != "safe"
            || needs_more_than_check(&e.code)
        {
            continue;
        }
        let path = scratch("example.vow", &e.example);
        let Some(new_text) = apply_safe_fixes(&path) else {
            failures.push(format!("{}: no safe fix offered", e.code));
            continue;
        };
        tried += 1;
        let after_path = scratch("example.vow", &new_text);
        let a = analyze(&after_path).unwrap();
        let left: Vec<String> = a
            .diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error || d.code == e.code)
            .map(|d| d.code.to_string())
            .collect();
        if !left.is_empty() {
            failures.push(format!(
                "{}: after the safe fixes: {left:?}\n{new_text}",
                e.code
            ));
        }
    }
    assert!(tried > 5, "only {tried} examples have safe fixes");
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

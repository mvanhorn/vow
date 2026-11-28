//! The parser against every source file of the conformance suite: the tree
//! reproduces each file byte for byte, valid programs parse without errors,
//! and the lexical and syntax error tests report exactly the diagnostics
//! their directives list.

use std::path::{Path, PathBuf};

use vow_diag::LineIndex;
use vow_syntax::{parse, Mode, SyntaxNode};

fn suite() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

fn vow_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            vow_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "vow") {
            out.push(p);
        }
    }
}

fn all_files() -> Vec<PathBuf> {
    let mut v = Vec::new();
    vow_files(&suite(), &mut v);
    assert!(v.len() > 100, "conformance suite not found");
    v
}

/// `(line, code)` for each `// error:` directive.
fn expected_errors(text: &str) -> Vec<(u32, String)> {
    let mut v = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(at) = line.find("// error:") {
            // Each entry is `CODE @span`; only the code matters here.
            for item in line[at + 9..].split(',') {
                let code = item.split('@').next().unwrap_or("").trim();
                v.push((i as u32 + 1, code.to_string()));
            }
        }
    }
    v.sort();
    v
}

fn rel(p: &Path) -> String {
    p.strip_prefix(suite())
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

/// Tests whose E01 error depends on types: whether an integer literal fits
/// is decided by the checker, which knows the literal's type.
const CHECKER_RANGE_TESTS: &[&str] = &[
    "errors/lexical/integer_out_of_range.vow",
    "errors/patterns/pattern_literal_out_of_range.vow",
    "errors/types/int_widths_convert_explicitly.vow",
];

#[test]
fn every_file_round_trips() {
    for path in all_files() {
        let text = std::fs::read_to_string(&path).unwrap();
        let r = std::panic::catch_unwind(|| parse(&text, Mode::User));
        let Ok(parsed) = r else {
            panic!("parser panicked on {}", rel(&path))
        };
        let root = SyntaxNode::new_root(parsed.green.clone());
        assert_eq!(root.text(), text, "{} does not round trip", rel(&path));
    }
}

#[test]
fn syntax_tests_match_their_directives() {
    let mut failures = Vec::new();
    for path in all_files() {
        let text = std::fs::read_to_string(&path).unwrap();
        let id = rel(&path);
        if id.starts_with("fmt/") {
            continue;
        }
        let mut expected = expected_errors(&text);
        if CHECKER_RANGE_TESTS.contains(&id.as_str()) {
            expected.clear();
        }
        let parsed = parse(&text, Mode::User);
        let index = LineIndex::new(&text);
        let mut got: Vec<(u32, String)> = parsed
            .errors
            .iter()
            .filter(|d| d.is_error())
            .map(|d| {
                (
                    index.line_col(&text, d.primary.loc.start).line,
                    d.code.to_string(),
                )
            })
            .collect();
        got.sort();
        // Syntax errors are E01xx; every other expected error belongs to
        // later stages and must not be preceded by a syntax error.
        let want: Vec<(u32, String)> = expected
            .into_iter()
            .filter(|(_, c)| c.starts_with("E01"))
            .collect();
        if got != want {
            let msgs: Vec<String> = parsed
                .errors
                .iter()
                .map(|d| format!("{} {}", d.code, d.message))
                .collect();
            failures.push(format!(
                "{}: want {want:?}, got {got:?}\n    {}",
                rel(&path),
                msgs.join("\n    ")
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} files:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

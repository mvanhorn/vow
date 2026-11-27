//! The standard library declaration files: each parses in std mode without
//! errors and the tree reproduces the file byte for byte.

use std::path::{Path, PathBuf};

use vow_diag::LineIndex;
use vow_syntax::{parse, Mode, SyntaxNode};

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../vow_hir/std")
}

fn std_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(std_dir())
        .expect("std declaration directory not found")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "vow"))
        .collect();
    files.sort();
    files
}

/// Every module of spec 15.23, plus the prelude.
const MODULES: &[&str] = &[
    "prelude",
    "collections",
    "str",
    "fmt",
    "json",
    "regex",
    "time",
    "fs",
    "path",
    "proc",
    "env",
    "net",
    "http",
    "tls",
    "hash",
    "cli",
    "log",
    "rand",
    "math",
    "io",
    "task",
    "testing",
    "ffi",
];

#[test]
fn every_module_has_a_declaration_file() {
    let names: Vec<String> = std_files()
        .iter()
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    for m in MODULES {
        assert!(names.iter().any(|n| n == m), "missing std/{m}.vow");
    }
}

#[test]
fn declarations_parse_without_errors_and_round_trip() {
    let mut failures = Vec::new();
    for path in std_files() {
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed = parse(&text, Mode::Std);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let index = LineIndex::new(&text);
        for d in &parsed.errors {
            let lc = index.line_col(&text, d.primary.loc.start);
            failures.push(format!(
                "{name}:{}:{}: {} {}",
                lc.line, lc.column, d.code, d.message
            ));
        }
        let root = SyntaxNode::new_root(parsed.green);
        if root.text() != text {
            failures.push(format!("{name}: the tree does not reproduce the file"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

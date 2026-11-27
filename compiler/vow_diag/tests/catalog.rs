//! The explain catalog matches the code table of the specification.

use std::path::Path;

use vow_diag::catalog;

/// `(code, title, fix column)` for each row of the 16.11 table.
fn spec_table() -> Vec<(String, String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/16-diagnostics.md");
    let text = std::fs::read_to_string(path).unwrap();
    let table = &text[text.find("## 16.11").expect("16.11 heading")..];
    table
        .lines()
        .filter(|l| l.starts_with("| E") || l.starts_with("| W"))
        .map(|l| {
            let cells: Vec<&str> = l.trim_matches('|').split('|').map(str::trim).collect();
            (
                cells[0].to_string(),
                cells[1].to_string(),
                cells[3].to_string(),
            )
        })
        .collect()
}

#[test]
fn every_spec_code_has_exactly_one_entry() {
    let table = spec_table();
    assert!(table.len() > 100);
    let entries = catalog::entries();
    let codes: Vec<&str> = entries.iter().map(|e| e.code.as_str()).collect();
    let mut seen = std::collections::HashSet::new();
    for c in &codes {
        assert!(seen.insert(*c), "duplicate catalog entry {c}");
    }
    for (code, title, fix) in &table {
        let e = catalog::lookup(code).unwrap_or_else(|| panic!("{code} has no catalog entry"));
        assert_eq!(&e.title, title, "{code} title differs from the spec");
        let want = if fix.starts_with("safe") {
            "safe"
        } else if fix.starts_with("suggestion") {
            "suggestion"
        } else {
            "none"
        };
        assert_eq!(
            e.fix_safety, want,
            "{code} fix safety differs from the spec"
        );
    }
    for e in entries {
        assert!(
            table.iter().any(|(c, ..)| c == &e.code),
            "{} is not in the spec table",
            e.code
        );
        assert!(
            !e.summary.is_empty() && !e.explanation.is_empty(),
            "{} is incomplete",
            e.code
        );
    }
}

#[test]
fn explain_renders_every_entry() {
    for e in catalog::entries() {
        let text = catalog::render(e);
        assert!(
            text.contains(&e.code) && text.contains(&e.title),
            "{}",
            e.code
        );
    }
}

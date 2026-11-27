//! The explain catalog: one entry per diagnostic code (spec 16.9, 16.11).
//!
//! Entries live in `catalog/*.toml`, embedded at build time. `vow explain`
//! prints them, and tests check that every code the compiler emits has one.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

const FILES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/catalog_files.rs"));

/// How an entry's example can be checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExampleKind {
    /// One complete file that reports exactly this code.
    Single,
    /// Several files or a manifest; the example is illustrative.
    Project,
    /// The condition cannot be shown in source.
    None,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub code: String,
    pub title: String,
    pub sections: Vec<String>,
    pub summary: String,
    pub explanation: String,
    pub example: String,
    pub fix: String,
    pub fixed: String,
    /// `safe`, `suggestion` or `none`.
    pub fix_safety: String,
    pub example_kind: ExampleKind,
    #[serde(default)]
    pub retired: bool,
}

#[derive(Deserialize)]
struct File {
    entry: Vec<Entry>,
}

/// Every entry, sorted by code. Panics if a catalog file is malformed,
/// which the catalog tests catch before release.
pub fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        let mut all = Vec::new();
        for (name, text) in FILES {
            let file: File = toml::from_str(text)
                .unwrap_or_else(|e| panic!("catalog file {name} is malformed: {e}"));
            all.extend(file.entry);
        }
        all.sort_by(|a, b| a.code.cmp(&b.code));
        all
    })
}

pub fn lookup(code: &str) -> Option<&'static Entry> {
    let entries = entries();
    entries
        .binary_search_by(|e| e.code.as_str().cmp(code))
        .ok()
        .map(|i| &entries[i])
}

/// The entry as `vow explain` prints it.
pub fn render(e: &Entry) -> String {
    let mut out = format!(
        "{}: {}\n\n{}\n\n{}\n",
        e.code,
        e.title,
        e.summary,
        e.explanation.trim_end()
    );
    out.push_str("\nExample:\n\n");
    for line in e.example.trim_end().lines() {
        out.push_str("    ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&format!("\nHow to fix: {}\n", e.fix.trim_end()));
    if !e.fixed.trim().is_empty() {
        out.push_str("\nFixed:\n\n");
        for line in e.fixed.trim_end().lines() {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    }
    let sections: Vec<String> = e.sections.iter().map(|s| format!("spec {s}")).collect();
    out.push_str(&format!("\nSee {}.\n", sections.join(", ")));
    out
}

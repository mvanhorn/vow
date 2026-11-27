//! Rendering diagnostics as terminal text (spec 16.4) and as the versioned
//! JSON document (spec 16.5). Both read the same [`Diagnostic`] value.

use std::collections::HashMap;
use std::fmt::Write as _;

use serde_json::{json, Value};

use crate::{Diagnostic, LineIndex, Location, Severity};

/// The version of the JSON document. Fields are only added within a
/// version; removing or changing one increments it.
pub const SCHEMA_VERSION: u32 = 1;

/// The default `--max`: how many diagnostics the JSON document lists.
pub const DEFAULT_MAX: usize = 200;

/// The source texts diagnostics point into, by the file path they carry.
#[derive(Default)]
pub struct Sources {
    files: HashMap<String, (String, LineIndex)>,
}

impl Sources {
    pub fn new() -> Sources {
        Sources::default()
    }

    pub fn add(&mut self, file: impl Into<String>, text: impl Into<String>) {
        let text = text.into();
        let idx = LineIndex::new(&text);
        self.files.insert(file.into(), (text, idx));
    }

    pub fn get(&self, file: &str) -> Option<(&str, &LineIndex)> {
        self.files.get(file).map(|(t, i)| (t.as_str(), i))
    }

    /// 1-based line and column of both ends of a location. Unknown files
    /// give line 1, column 1.
    pub fn resolve(&self, loc: &Location) -> Resolved {
        match self.get(&loc.file) {
            Some((text, idx)) => {
                let a = idx.line_col(text, loc.span.start);
                let b = idx.line_col(text, loc.span.end);
                Resolved {
                    line: a.line,
                    column: a.column,
                    end_line: b.line,
                    end_column: b.column,
                }
            }
            None => Resolved {
                line: 1,
                column: 1,
                end_line: 1,
                end_column: 1,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// Sorts diagnostics into the order every renderer prints them: by file,
/// then position, then code.
pub fn sort(diags: &mut [Diagnostic<Location>]) {
    diags.sort_by(|a, b| {
        (
            &a.primary.loc.file,
            a.primary.loc.span.start,
            a.code,
            &a.message,
        )
            .cmp(&(
                &b.primary.loc.file,
                b.primary.loc.span.start,
                b.code,
                &b.message,
            ))
    });
}

fn location_json(sources: &Sources, loc: &Location, label: &str) -> Value {
    let r = sources.resolve(loc);
    json!({
        "file": loc.file,
        "line": r.line,
        "column": r.column,
        "end_line": r.end_line,
        "end_column": r.end_column,
        "start_byte": loc.span.start,
        "end_byte": loc.span.end,
        "label": label,
    })
}

/// One diagnostic as the JSON object of spec 16.5.
pub fn diagnostic_json(sources: &Sources, d: &Diagnostic<Location>) -> Value {
    let fixes: Vec<Value> = d
        .fixes
        .iter()
        .map(|f| {
            let edits: Vec<Value> = f
                .edits
                .iter()
                .map(|e| {
                    let r = sources.resolve(&e.loc);
                    json!({
                        "file": e.loc.file,
                        "start_byte": e.loc.span.start,
                        "end_byte": e.loc.span.end,
                        "line": r.line,
                        "column": r.column,
                        "text": e.text,
                    })
                })
                .collect();
            json!({ "message": f.message, "safety": f.safety.as_str(), "edits": edits })
        })
        .collect();
    json!({
        "code": d.code,
        "severity": d.severity.as_str(),
        "message": d.message,
        "primary": location_json(sources, &d.primary.loc, &d.primary.label),
        "secondary": d.secondary.iter().map(|s| location_json(sources, &s.loc, &s.label)).collect::<Vec<_>>(),
        "notes": d.notes,
        "fixes": fixes,
        "explain": format!("vow explain {}", d.code),
    })
}

/// The whole `--json` document. `diags` must already be sorted; at most
/// `max` are listed, and `truncated` says whether any were cut. The counts
/// cover every diagnostic.
pub fn json(sources: &Sources, diags: &[Diagnostic<Location>], max: usize) -> Value {
    let errors = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warnings = diags.len() - errors;
    let listed: Vec<Value> = diags
        .iter()
        .take(max)
        .map(|d| diagnostic_json(sources, d))
        .collect();
    json!({
        "schema": SCHEMA_VERSION,
        "diagnostics": listed,
        "errors": errors,
        "warnings": warnings,
        "truncated": diags.len() > max,
        "kind": "diagnostics",
    })
}

/// One diagnostic as terminal text (spec 16.4), without color.
pub fn text(sources: &Sources, d: &Diagnostic<Location>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}[{}]: {}", d.severity.as_str(), d.code, d.message);
    let r = sources.resolve(&d.primary.loc);
    let gutter = r.end_line.max(r.line).to_string().len().max(2);
    let pad = " ".repeat(gutter);
    let _ = writeln!(
        out,
        "{pad}--> {}:{}:{}",
        d.primary.loc.file, r.line, r.column
    );
    if let Some((src, idx)) = sources.get(&d.primary.loc.file) {
        let _ = writeln!(out, "{pad} |");
        snippet(
            &mut out,
            src,
            idx,
            &d.primary.loc,
            &d.primary.label,
            gutter,
            '^',
        );
        for s in &d.secondary {
            if s.loc.file == d.primary.loc.file {
                snippet(&mut out, src, idx, &s.loc, &s.label, gutter, '-');
            }
        }
        let _ = writeln!(out, "{pad} |");
    }
    for s in &d.secondary {
        if s.loc.file != d.primary.loc.file {
            let r = sources.resolve(&s.loc);
            let label = if s.label.is_empty() {
                String::new()
            } else {
                format!(": {}", s.label)
            };
            let _ = writeln!(
                out,
                "{pad} = see {}:{}:{}{label}",
                s.loc.file, r.line, r.column
            );
        }
    }
    for n in &d.notes {
        let _ = writeln!(out, "{pad} = note: {n}");
    }
    for f in &d.fixes {
        let _ = writeln!(out, "{pad} = fix ({}): {}", f.safety.as_str(), f.message);
    }
    out
}

fn snippet(
    out: &mut String,
    src: &str,
    idx: &LineIndex,
    loc: &Location,
    label: &str,
    gutter: usize,
    mark: char,
) {
    let a = idx.line_col(src, loc.span.start);
    let b = idx.line_col(src, loc.span.end);
    let line = idx.line_text(src, a.line);
    let _ = writeln!(out, "{:>gutter$} | {}", a.line, line.replace('\t', " "));
    let width = if b.line == a.line {
        (b.column.saturating_sub(a.column)).max(1) as usize
    } else {
        (line.chars().count() as u32 + 1)
            .saturating_sub(a.column)
            .max(1) as usize
    };
    let mut marks = " ".repeat(a.column as usize - 1);
    marks.extend(std::iter::repeat_n(mark, width));
    if !label.is_empty() {
        marks.push(' ');
        marks.push_str(label);
    }
    let _ = writeln!(out, "{:gutter$} | {}", "", marks);
}

/// The summary line after text diagnostics.
pub fn summary(diags: &[Diagnostic<Location>]) -> String {
    let errors = diags.iter().filter(|d| d.is_error()).count();
    let warnings = diags.len() - errors;
    let plural = |n: usize, w: &str| {
        if n == 1 {
            format!("1 {w}")
        } else {
            format!("{n} {w}s")
        }
    };
    format!(
        "{}, {}",
        plural(errors, "error"),
        plural(warnings, "warning")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Safety, Span};

    fn sample() -> (Sources, Diagnostic<Location>) {
        let mut s = Sources::new();
        s.add("a.vow", "fn f() {\n    print(1)\n}\n");
        let loc = |a, b| Location {
            file: "a.vow".into(),
            span: Span::new(a, b),
        };
        let d = Diagnostic::error("E0404", loc(13, 21), "call to `print` needs effect `io`")
            .label("needs `io`")
            .note("`f` declares no effects")
            .fix_edit(
                Safety::Suggestion,
                "add `io` to the effects of `f`",
                loc(7, 7),
                "uses io ",
            );
        (s, d)
    }

    #[test]
    fn text_shows_the_line_and_underline() {
        let (s, d) = sample();
        let t = text(&s, &d);
        assert!(t.starts_with("error[E0404]: call to `print` needs effect `io`\n"));
        assert!(t.contains("  --> a.vow:2:5\n"));
        assert!(t.contains(" 2 |     print(1)\n"));
        assert!(t.contains("   |     ^^^^^^^^ needs `io`\n"));
        assert!(t.contains("= fix (suggestion): add `io` to the effects of `f`"));
    }

    #[test]
    fn json_matches_the_schema_shape() {
        let (s, d) = sample();
        let v = json(&s, &[d.clone(), d], 1);
        assert_eq!(v["schema"], 1);
        assert_eq!(v["errors"], 2);
        assert_eq!(v["truncated"], true);
        assert_eq!(v["diagnostics"].as_array().unwrap().len(), 1);
        let p = &v["diagnostics"][0]["primary"];
        assert_eq!(
            (p["line"].as_u64(), p["column"].as_u64()),
            (Some(2), Some(5))
        );
        assert_eq!(p["end_column"], 13);
        assert_eq!(v["diagnostics"][0]["fixes"][0]["safety"], "suggestion");
        assert_eq!(v["diagnostics"][0]["explain"], "vow explain E0404");
    }
}

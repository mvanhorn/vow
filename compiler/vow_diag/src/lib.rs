//! Diagnostics as data.
//!
//! A [`Diagnostic`] is one structured value: a stable code, a severity, a
//! message, a primary location, labeled secondary locations, notes and fix
//! plans. Every front end renders the same value: terminal text
//! ([`render::text`]), the versioned JSON document ([`render::json`]), and
//! later the language server and the MCP server.
//!
//! Diagnostics are generic over their location type. The parser reports
//! byte spans in one file (`Diagnostic<Span>`); the checker reports spans
//! anchored to items so that cached results survive edits elsewhere in the
//! file; the command line resolves both to [`Location`] before rendering.

pub mod catalog;
pub mod fix;
pub mod render;

use std::fmt;

/// A half-open byte range `start..end` in one source text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: u32, end: u32) -> Span {
        debug_assert!(start <= end, "span {start}..{end} is reversed");
        Span { start, end }
    }

    /// An empty span at `at`, the place an insertion goes.
    pub fn at(at: u32) -> Span {
        Span { start: at, end: at }
    }

    pub fn len(self) -> u32 {
        self.end - self.start
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// The smallest span covering both.
    pub fn cover(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }

    pub fn contains(self, offset: u32) -> bool {
        self.start <= offset && offset < self.end
    }

    /// This span moved right by `by` bytes.
    pub fn shift(self, by: u32) -> Span {
        Span {
            start: self.start + by,
            end: self.end + by,
        }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

/// How much a fix may be trusted (spec 16.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Safety {
    /// Applying it to a program with only this error removes the error,
    /// adds none, and changes the meaning of nothing that already compiled.
    Safe,
    /// Likely right, but it changes an interface or behavior, so someone
    /// must decide.
    Suggestion,
}

impl Safety {
    pub fn as_str(self) -> &'static str {
        match self {
            Safety::Safe => "safe",
            Safety::Suggestion => "suggestion",
        }
    }
}

/// A location with a short label shown under it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Label<L> {
    pub loc: L,
    pub label: String,
}

/// Replace the text at `loc` with `text`. An insertion has an empty span.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Edit<L> {
    pub loc: L,
    pub text: String,
}

/// A set of non-overlapping edits that resolves the diagnostic.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Fix<L> {
    pub message: String,
    pub safety: Safety,
    pub edits: Vec<Edit<L>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Diagnostic<L> {
    pub code: &'static str,
    pub severity: Severity,
    /// One sentence, lowercase first word, in the program's terms.
    pub message: String,
    pub primary: Label<L>,
    pub secondary: Vec<Label<L>>,
    pub notes: Vec<String>,
    pub fixes: Vec<Fix<L>>,
}

impl<L> Diagnostic<L> {
    /// An error. Codes starting with `W` are warnings; see [`Diagnostic::new`].
    pub fn error(code: &'static str, loc: L, message: impl Into<String>) -> Self {
        Self::new(code, loc, message)
    }

    /// A diagnostic whose severity follows from its code: `W` codes are
    /// warnings, `E` codes errors.
    pub fn new(code: &'static str, loc: L, message: impl Into<String>) -> Self {
        let severity = if code.starts_with('W') {
            Severity::Warning
        } else {
            Severity::Error
        };
        Diagnostic {
            code,
            severity,
            message: message.into(),
            primary: Label {
                loc,
                label: String::new(),
            },
            secondary: Vec::new(),
            notes: Vec::new(),
            fixes: Vec::new(),
        }
    }

    /// The label under the primary location.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.primary.label = label.into();
        self
    }

    pub fn secondary(mut self, loc: L, label: impl Into<String>) -> Self {
        self.secondary.push(Label {
            loc,
            label: label.into(),
        });
        self
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn fix(mut self, fix: Fix<L>) -> Self {
        self.fixes.push(fix);
        self
    }

    /// A fix made of one edit.
    pub fn fix_edit(
        self,
        safety: Safety,
        message: impl Into<String>,
        loc: L,
        text: impl Into<String>,
    ) -> Self {
        self.fix(Fix {
            message: message.into(),
            safety,
            edits: vec![Edit {
                loc,
                text: text.into(),
            }],
        })
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }

    /// The same diagnostic with every location converted by `f`.
    pub fn map_locs<M>(self, mut f: impl FnMut(L) -> M) -> Diagnostic<M> {
        let mut label = |l: Label<L>| Label {
            loc: f(l.loc),
            label: l.label,
        };
        let primary = label(self.primary);
        let secondary = self.secondary.into_iter().map(&mut label).collect();
        let fixes = self
            .fixes
            .into_iter()
            .map(|fx| Fix {
                message: fx.message,
                safety: fx.safety,
                edits: fx
                    .edits
                    .into_iter()
                    .map(|e| Edit {
                        loc: f(e.loc),
                        text: e.text,
                    })
                    .collect(),
            })
            .collect();
        Diagnostic {
            code: self.code,
            severity: self.severity,
            message: self.message,
            primary,
            secondary,
            notes: self.notes,
            fixes,
        }
    }
}

/// A span in a named file: what rendered diagnostics carry. `file` is the
/// path shown to the user, relative to the package root and with `/`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Location {
    pub file: String,
    pub span: Span,
}

/// Maps byte offsets of one text to 1-based lines and columns, where a
/// column counts Unicode scalar values (spec 16.3).
#[derive(Clone, Debug)]
pub struct LineIndex {
    /// Byte offset of the start of each line.
    starts: Vec<u32>,
}

/// A 1-based line and column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LineCol {
    pub line: u32,
    pub column: u32,
}

impl LineIndex {
    pub fn new(text: &str) -> LineIndex {
        let mut starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i as u32 + 1);
            }
        }
        LineIndex { starts }
    }

    /// The line and column of `offset` in `text`, which must be the text
    /// this index was built from. Offsets past the end clamp to the end.
    pub fn line_col(&self, text: &str, offset: u32) -> LineCol {
        let offset = offset.min(text.len() as u32);
        let line = match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let start = self.starts[line] as usize;
        let mut end = offset as usize;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let column = text[start..end].chars().count() as u32 + 1;
        LineCol {
            line: line as u32 + 1,
            column,
        }
    }

    /// The text of 1-based line `line`, without its line ending.
    pub fn line_text<'t>(&self, text: &'t str, line: u32) -> &'t str {
        let i = (line as usize).saturating_sub(1).min(self.starts.len() - 1);
        let start = self.starts[i] as usize;
        let end = self
            .starts
            .get(i + 1)
            .map(|&e| e as usize)
            .unwrap_or(text.len());
        text[start..end].trim_end_matches(['\n', '\r'])
    }

    pub fn line_start(&self, line: u32) -> u32 {
        let i = (line as usize).saturating_sub(1).min(self.starts.len() - 1);
        self.starts[i]
    }

    pub fn line_count(&self) -> u32 {
        self.starts.len() as u32
    }
}

/// Close matches for `name` among `candidates`, best first, for "did you
/// mean" suggestions. A candidate matches when its edit distance is at most
/// a third of the longer name's length (at least 1), or when one name is a
/// case-insensitive prefix of the other.
pub fn close_matches<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut scored: Vec<(usize, String)> = Vec::new();
    for c in candidates {
        if c == name || c.is_empty() {
            continue;
        }
        let d = edit_distance(&name.to_ascii_lowercase(), &c.to_ascii_lowercase());
        let limit = (name.len().max(c.len()) / 3).max(1);
        if d <= limit {
            scored.push((d, c.to_string()));
        }
    }
    scored.sort();
    scored.dedup_by(|a, b| a.1 == b.1);
    scored.into_iter().map(|(_, c)| c).take(3).collect()
}

/// Levenshtein distance, counting a swap of two adjacent characters as one
/// edit.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev2 = vec![0usize; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                cur[j] = cur[j].min(prev2[j - 2] + 1);
            }
        }
        prev2 = prev;
        prev = cur;
    }
    prev[b.len()]
}

/// "`a`", "`a` or `b`", "`a`, `b` or `c`".
pub fn quoted_list(items: &[String]) -> String {
    let q: Vec<String> = items.iter().map(|s| format!("`{s}`")).collect();
    match q.len() {
        0 => String::new(),
        1 => q[0].clone(),
        n => format!("{} or {}", q[..n - 1].join(", "), q[n - 1]),
    }
}

/// Builder methods on a diagnostic held by mutable reference, for code that
/// pushes a diagnostic to a list and then fills it in.
pub trait DiagnosticMut<L> {
    fn label(&mut self, label: impl Into<String>) -> &mut Self;
    fn secondary(&mut self, loc: L, label: impl Into<String>) -> &mut Self;
    fn note(&mut self, note: impl Into<String>) -> &mut Self;
    fn fix_edit(
        &mut self,
        safety: Safety,
        message: impl Into<String>,
        loc: L,
        text: impl Into<String>,
    ) -> &mut Self;
}

impl<L> DiagnosticMut<L> for Diagnostic<L> {
    fn label(&mut self, label: impl Into<String>) -> &mut Self {
        self.primary.label = label.into();
        self
    }

    fn secondary(&mut self, loc: L, label: impl Into<String>) -> &mut Self {
        self.secondary.push(Label {
            loc,
            label: label.into(),
        });
        self
    }

    fn note(&mut self, note: impl Into<String>) -> &mut Self {
        self.notes.push(note.into());
        self
    }

    fn fix_edit(
        &mut self,
        safety: Safety,
        message: impl Into<String>,
        loc: L,
        text: impl Into<String>,
    ) -> &mut Self {
        self.fixes.push(Fix {
            message: message.into(),
            safety,
            edits: vec![Edit {
                loc,
                text: text.into(),
            }],
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_counts_scalar_values() {
        let text = "ab\nxé z\n";
        let idx = LineIndex::new(text);
        assert_eq!(idx.line_col(text, 0), LineCol { line: 1, column: 1 });
        assert_eq!(idx.line_col(text, 3), LineCol { line: 2, column: 1 });
        // `z` is at byte 7 but column 4: `é` is two bytes, one scalar.
        assert_eq!(idx.line_col(text, 7), LineCol { line: 2, column: 4 });
        assert_eq!(idx.line_text(text, 2), "xé z");
    }

    #[test]
    fn close_matches_finds_typos() {
        let m = close_matches("totl", ["total", "print", "other"]);
        assert_eq!(m, vec!["total".to_string()]);
        assert!(close_matches("x", ["print"]).is_empty());
        assert_eq!(edit_distance("ab", "ba"), 1);
    }
}

//! Diagnostics: structured first, rendered to human text or JSON lines.

use crate::source::{SourceMap, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Edit {
    pub span: Span,
    pub replacement: String,
}

#[derive(Clone, Debug)]
pub struct Fix {
    pub message: String,
    pub edits: Vec<Edit>,
    /// Safe for `vow fix` to apply without review. Suggestions (adding effects,
    /// silencing errors, inventing match arms) are not.
    pub applicable: bool,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub labels: Vec<(Span, String)>,
    pub notes: Vec<String>,
    pub help: Option<String>,
    pub fixes: Vec<Fix>,
}

impl Diagnostic {
    pub fn error(code: &'static str, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            severity: Severity::Error,
            message: message.into(),
            span,
            labels: vec![],
            notes: vec![],
            help: None,
            fixes: vec![],
        }
    }
    pub fn warning(code: &'static str, span: Span, message: impl Into<String>) -> Diagnostic {
        let mut d = Diagnostic::error(code, span, message);
        d.severity = Severity::Warning;
        d
    }
    pub fn label(mut self, span: Span, text: impl Into<String>) -> Self {
        self.labels.push((span, text.into()));
        self
    }
    pub fn note(mut self, text: impl Into<String>) -> Self {
        self.notes.push(text.into());
        self
    }
    pub fn help(mut self, text: impl Into<String>) -> Self {
        self.help = Some(text.into());
        self
    }
    pub fn fix(mut self, message: impl Into<String>, span: Span, replacement: impl Into<String>) -> Self {
        self.fixes.push(Fix {
            message: message.into(),
            edits: vec![Edit { span, replacement: replacement.into() }],
            applicable: true,
        });
        self
    }
}

#[derive(Default)]
pub struct Diagnostics {
    pub list: Vec<Diagnostic>,
}

impl Diagnostics {
    pub fn push(&mut self, d: Diagnostic) {
        self.list.push(d);
    }
    pub fn has_errors(&self) -> bool {
        self.list.iter().any(|d| d.severity == Severity::Error)
    }
    pub fn error_count(&self) -> usize {
        self.list.iter().filter(|d| d.severity == Severity::Error).count()
    }
    pub fn sort(&mut self) {
        self.list.sort_by_key(|d| (d.span.file, d.span.lo));
        // Drop exact duplicates (same code and span), which can arise from
        // checking a generic body and an instantiation.
        self.list.dedup_by(|a, b| a.code == b.code && a.span == b.span && a.message == b.message);
    }
}

pub fn render_text(sm: &SourceMap, d: &Diagnostic, color: bool) -> String {
    let (red, yellow, blue, bold, reset) = if color {
        ("\x1b[31m", "\x1b[33m", "\x1b[34m", "\x1b[1m", "\x1b[0m")
    } else {
        ("", "", "", "", "")
    };
    let mut out = String::new();
    let (kind, kc) = match d.severity {
        Severity::Error => ("error", red),
        Severity::Warning => ("warning", yellow),
    };
    out.push_str(&format!("{bold}{kc}{kind}[{}]{reset}{bold}: {}{reset}\n", d.code, d.message));
    let f = sm.file(d.span.file);
    let (line, col) = f.line_col(d.span.lo);
    out.push_str(&format!("  {blue}-->{reset} {}:{}:{}\n", f.display, line, col));
    let mut spans: Vec<(Span, String, bool)> = vec![(d.span, String::new(), true)];
    for (s, t) in &d.labels {
        spans.push((*s, t.clone(), false));
    }
    // Primary label text: put first label at same span onto primary if present.
    let mut lines: Vec<(u32, usize)> = spans
        .iter()
        .filter(|(s, _, _)| s.file == d.span.file)
        .map(|(s, _, _)| (s.file, f.line_col(s.lo).0))
        .collect();
    lines.sort();
    lines.dedup();
    let width = lines.iter().map(|(_, l)| l.to_string().len()).max().unwrap_or(1);
    out.push_str(&format!("{} {blue}|{reset}\n", " ".repeat(width)));
    for (_, ln) in &lines {
        let text = f.line_text(*ln);
        out.push_str(&format!("{blue}{:>width$} |{reset} {}\n", ln, text, width = width));
        for (s, t, primary) in &spans {
            if s.file != d.span.file {
                continue;
            }
            let (sl, sc) = f.line_col(s.lo);
            if sl != *ln {
                continue;
            }
            let (el, ec) = f.line_col(s.hi);
            let len = if el == sl { ec.saturating_sub(sc).max(1) } else { text.chars().count().saturating_sub(sc - 1).max(1) };
            let mark = if *primary { "^" } else { "-" };
            let c = if *primary { kc } else { blue };
            out.push_str(&format!(
                "{} {blue}|{reset} {}{c}{}{}{reset}\n",
                " ".repeat(width),
                " ".repeat(sc - 1),
                mark.repeat(len),
                if t.is_empty() { String::new() } else { format!(" {t}") }
            ));
        }
    }
    for (s, t) in &d.labels {
        if s.file != d.span.file {
            let of = sm.file(s.file);
            let (l, c) = of.line_col(s.lo);
            out.push_str(&format!("  {blue}note{reset}: {} ({}:{}:{})\n", t, of.display, l, c));
        }
    }
    for n in &d.notes {
        out.push_str(&format!("{} {blue}={reset} note: {}\n", " ".repeat(width), n));
    }
    if let Some(h) = &d.help {
        out.push_str(&format!("{} {blue}={reset} help: {}\n", " ".repeat(width), h));
    }
    for fx in &d.fixes {
        let shown: Vec<String> = fx
            .edits
            .iter()
            .map(|e| {
                let (l, c) = sm.file(e.span.file).line_col(e.span.lo);
                format!("{}:{} -> `{}`", l, c, e.replacement.replace('\n', "\\n"))
            })
            .collect();
        out.push_str(&format!(
            "{} {blue}={reset} fix: {} [{}] (apply with `vow fix`)\n",
            " ".repeat(width),
            fx.message,
            shown.join(", ")
        ));
    }
    out
}

pub fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn span_json(sm: &SourceMap, s: Span) -> String {
    let f = sm.file(s.file);
    let (l1, c1) = f.line_col(s.lo);
    let (l2, c2) = f.line_col(s.hi);
    format!(
        "{{\"file\":{},\"line\":{},\"column\":{},\"end_line\":{},\"end_column\":{},\"byte_start\":{},\"byte_end\":{}}}",
        json_escape(&f.display),
        l1,
        c1,
        l2,
        c2,
        s.lo,
        s.hi
    )
}

pub fn render_json(sm: &SourceMap, d: &Diagnostic) -> String {
    let labels: Vec<String> = d
        .labels
        .iter()
        .map(|(s, t)| format!("{{\"span\":{},\"message\":{}}}", span_json(sm, *s), json_escape(t)))
        .collect();
    let notes: Vec<String> = d.notes.iter().map(|n| json_escape(n)).collect();
    let fixes: Vec<String> = d
        .fixes
        .iter()
        .map(|fx| {
            let edits: Vec<String> = fx
                .edits
                .iter()
                .map(|e| format!("{{\"span\":{},\"replacement\":{}}}", span_json(sm, e.span), json_escape(&e.replacement)))
                .collect();
            format!("{{\"message\":{},\"applicable\":{},\"edits\":[{}]}}", json_escape(&fx.message), fx.applicable, edits.join(","))
        })
        .collect();
    format!(
        "{{\"code\":{},\"severity\":{},\"message\":{},\"span\":{},\"labels\":[{}],\"notes\":[{}],\"help\":{},\"fixes\":[{}]}}",
        json_escape(d.code),
        json_escape(match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }),
        json_escape(&d.message),
        span_json(sm, d.span),
        labels.join(","),
        notes.join(","),
        d.help.as_deref().map(json_escape).unwrap_or_else(|| "null".into()),
        fixes.join(",")
    )
}

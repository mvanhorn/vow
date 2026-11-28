//! The parser: tokens to a lossless syntax tree, with error recovery.
//!
//! The parser never stops at the first error. It records the error, wraps
//! what it could not use in an `ERROR` node, and resynchronizes at the next
//! statement or item boundary, so one mistake produces one diagnostic and the
//! rest of the file is still parsed and checked.
//!
//! Newlines end statements (spec 1.2). Before parsing, every newline token is
//! classified once as significant (a statement end) or insignificant
//! (ordinary whitespace); insignificant ones are trivia to the parser.

mod expr;
mod items;
mod pattern;
mod types;

pub use expr::conversion_method;

use vow_diag::{Diagnostic, Safety, Span};

pub(crate) use vow_diag::DiagnosticMut as DiagExt;

use crate::lexer::{lex, Token};
use crate::tree::{Checkpoint, GreenNode, TreeBuilder};
use crate::SyntaxKind::{self, *};

/// What a parse produced: the tree and the syntax errors, lexical errors
/// included, in source order.
#[derive(Clone)]
pub struct Parse {
    pub green: GreenNode,
    pub errors: Vec<Diagnostic<Span>>,
}

/// Which source the parser reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    /// A program's own module.
    #[default]
    User,
    /// The compiler's declarations of the standard library: functions may
    /// omit bodies and `type Name[T]` may omit its definition.
    Std,
}

pub fn parse(text: &str, mode: Mode) -> Parse {
    let lexed = lex(text);
    let mut starts = Vec::with_capacity(lexed.tokens.len() + 1);
    let mut at = 0u32;
    for t in &lexed.tokens {
        starts.push(at);
        at += t.len;
    }
    starts.push(at);
    let significant = classify_newlines(&lexed.tokens);
    let visible: Vec<u32> = (0..lexed.tokens.len())
        .filter(|&i| {
            let k = lexed.tokens[i].kind;
            !k.is_trivia() || (k == NEWLINE && significant[i])
        })
        .map(|i| i as u32)
        .collect();
    let mut p = Parser {
        text,
        tokens: lexed.tokens,
        starts,
        significant,
        visible,
        cursor: 0,
        pos: 0,
        builder: TreeBuilder::default(),
        errors: lexed.errors,
        mode,
        no_struct: false,
        map_key: false,
        in_guard: false,
        stmt_start: 0,
        discarded: Diagnostic::error("E0110", Span::at(0), ""),
        eof_reported: false,
        fuel: 0,
        depth: 0,
        deep_reported: false,
    };
    items::source_file(&mut p);
    let mut errors = p.errors;
    errors.sort_by_key(|d| (d.primary.loc.start, d.primary.loc.end));
    Parse {
        green: p.builder.build(),
        errors,
    }
}

/// Marks each newline token significant or not (spec 1.2).
fn classify_newlines(tokens: &[Token]) -> Vec<bool> {
    // Delimiters: true for `(`, `[` and interpolations, false for `{`.
    let mut stack: Vec<bool> = Vec::new();
    let mut sig = vec![false; tokens.len()];
    let mut prev: Option<SyntaxKind> = None;
    for (i, t) in tokens.iter().enumerate() {
        match t.kind {
            L_PAREN | L_BRACK | INTERP_START => stack.push(true),
            L_BRACE => stack.push(false),
            R_PAREN | R_BRACK | R_BRACE | INTERP_END => {
                stack.pop();
            }
            NEWLINE => {
                let in_paren = stack.last().copied().unwrap_or(false);
                let continues = prev.is_some_and(continues_line);
                let next = tokens[i + 1..]
                    .iter()
                    .map(|t| t.kind)
                    .find(|k| !k.is_trivia());
                let leads = next.is_some_and(leads_line);
                sig[i] = prev.is_some() && !in_paren && !continues && !leads;
            }
            _ => {}
        }
        if !t.kind.is_trivia() {
            prev = Some(t.kind);
        }
    }
    sig
}

/// Rule 2 of spec 1.2: a line ending in one of these continues.
fn continues_line(k: SyntaxKind) -> bool {
    k.is_binary_op()
        || k.is_assign_op()
        || matches!(
            k,
            COMMA
                | DOT
                | L_PAREN
                | L_BRACK
                | L_BRACE
                | FAT_ARROW
                | THIN_ARROW
                | COLON
                | USES_KW
                | REQUIRES_KW
                | ENSURES_KW
                | WHERE_KW
                | ELSE_KW
                | INTERP_START
        )
}

/// Rule 3 of spec 1.2: a line starting with one of these continues the
/// previous one.
fn leads_line(k: SyntaxKind) -> bool {
    matches!(
        k,
        DOT | AMP2
            | PIPE2
            | FAT_ARROW
            | ELSE_KW
            | R_BRACE
            | R_PAREN
            | R_BRACK
            | REQUIRES_KW
            | ENSURES_KW
            | USES_KW
            | WHERE_KW
    )
}

pub(crate) struct Parser<'t> {
    text: &'t str,
    tokens: Vec<Token>,
    starts: Vec<u32>,
    significant: Vec<bool>,
    /// Indices of the tokens the grammar sees, and the first of them at or
    /// after `pos`.
    visible: Vec<u32>,
    cursor: usize,
    pos: usize,
    builder: TreeBuilder,
    errors: Vec<Diagnostic<Span>>,
    mode: Mode,
    /// In `if` and `while` conditions, `match` scrutinees and `for`
    /// iterables, `Name {` starts a struct literal only when followed by
    /// `name:` or `..` (spec 4.2.1).
    no_struct: bool,
    map_key: bool,
    /// In a match guard, `name =>` ends the guard rather than starting a
    /// closure.
    in_guard: bool,
    /// Where the current statement or item starts. A generic syntax error
    /// is reported once per statement: once the parser is lost inside it,
    /// what follows is noise until the next statement.
    stmt_start: u32,
    /// Where suppressed diagnostics go.
    discarded: Diagnostic<Span>,
    /// The end of the file inside an open block is reported once.
    eof_reported: bool,
    /// Guards against a parsing loop that makes no progress.
    fuel: u32,
    /// How deeply the syntax being parsed nests, to keep the tree shallow
    /// enough for every later pass (MAX_NESTING).
    depth: u32,
    deep_reported: bool,
}

/// How deeply expressions, types, patterns and operator chains may nest.
/// Deeper input is reported once and skipped, so a generated or corrupted
/// file cannot exhaust the stack of the passes that walk the tree.
pub(crate) const MAX_NESTING: u32 = 1000;

impl<'t> Parser<'t> {
    fn is_trivia_at(&self, i: usize) -> bool {
        let k = self.tokens[i].kind;
        k.is_trivia() && !(k == NEWLINE && self.significant[i])
    }

    /// Index of the `n`th upcoming token the grammar sees.
    fn nth_index(&self, n: usize) -> Option<usize> {
        self.visible.get(self.cursor + n).map(|&i| i as usize)
    }

    pub(crate) fn nth(&self, n: usize) -> SyntaxKind {
        self.nth_index(n)
            .map(|i| self.tokens[i].kind)
            .unwrap_or(EOF)
    }

    pub(crate) fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    pub(crate) fn at(&self, k: SyntaxKind) -> bool {
        self.current() == k
    }

    pub(crate) fn nth_at(&self, n: usize, k: SyntaxKind) -> bool {
        self.nth(n) == k
    }

    pub(crate) fn nth_text(&self, n: usize) -> &'t str {
        match self.nth_index(n) {
            Some(i) => &self.text[self.starts[i] as usize..self.starts[i + 1] as usize],
            None => "",
        }
    }

    pub(crate) fn current_text(&self) -> &'t str {
        self.nth_text(0)
    }

    /// Whether the current token is the identifier `word`.
    pub(crate) fn at_word(&self, word: &str) -> bool {
        self.at(IDENT) && self.current_text() == word
    }

    pub(crate) fn nth_span(&self, n: usize) -> Span {
        match self.nth_index(n) {
            Some(i) => Span::new(self.starts[i], self.starts[i + 1]),
            None => Span::at(self.text.len() as u32),
        }
    }

    pub(crate) fn current_span(&self) -> Span {
        self.nth_span(0)
    }

    /// The span from `start` to the end of the last token consumed, empty
    /// when nothing was consumed since `start` (malformed input).
    pub(crate) fn since(&self, start: u32) -> Span {
        Span::new(start, self.prev_end().max(start))
    }

    /// The end of the last token consumed, trivia excluded.
    pub(crate) fn prev_end(&self) -> u32 {
        let mut i = self.pos;
        while i > 0 {
            i -= 1;
            if !self.tokens[i].kind.is_trivia() {
                return self.starts[i + 1];
            }
        }
        0
    }

    /// Whether a newline (significant or not) comes before the current token.
    pub(crate) fn newline_before(&self) -> bool {
        let Some(target) = self.nth_index(0) else {
            return true;
        };
        self.tokens[self.pos..target]
            .iter()
            .any(|t| t.kind == NEWLINE)
    }

    fn flush_trivia(&mut self) {
        while self.pos < self.tokens.len() && self.is_trivia_at(self.pos) {
            self.push_raw();
        }
    }

    fn push_raw(&mut self) {
        let i = self.pos;
        let kind = self.tokens[i].kind;
        let text = &self.text[self.starts[i] as usize..self.starts[i + 1] as usize];
        self.builder.token(kind, text);
        self.advance();
    }

    fn advance(&mut self) {
        self.pos += 1;
        while self.cursor < self.visible.len() && (self.visible[self.cursor] as usize) < self.pos {
            self.cursor += 1;
        }
    }

    /// Consumes the current token and the trivia before it.
    pub(crate) fn bump(&mut self) {
        self.flush_trivia();
        if self.pos < self.tokens.len() {
            self.push_raw();
        }
        self.fuel = 0;
    }

    /// Consumes the current token as `kind`, for contextual keywords.
    pub(crate) fn bump_as(&mut self, kind: SyntaxKind) {
        self.flush_trivia();
        if self.pos < self.tokens.len() {
            let i = self.pos;
            let text = &self.text[self.starts[i] as usize..self.starts[i + 1] as usize];
            self.builder.token(kind, text);
            self.advance();
        }
        self.fuel = 0;
    }

    pub(crate) fn eat(&mut self, k: SyntaxKind) -> bool {
        if self.at(k) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub(crate) fn start(&mut self, kind: SyntaxKind) {
        self.flush_trivia();
        self.builder.start(kind);
    }

    /// Starts the root node, before any leading trivia.
    pub(crate) fn start_root(&mut self) {
        self.builder.start(SOURCE_FILE);
    }

    pub(crate) fn finish(&mut self) {
        self.builder.finish();
    }

    pub(crate) fn checkpoint(&mut self) -> Checkpoint {
        self.flush_trivia();
        self.builder.checkpoint()
    }

    pub(crate) fn start_at(&mut self, cp: Checkpoint, kind: SyntaxKind) {
        self.builder.start_at(cp, kind);
    }

    pub(crate) fn error(
        &mut self,
        code: &'static str,
        span: Span,
        msg: impl Into<String>,
    ) -> &mut Diagnostic<Span> {
        let lost = code == "E0110"
            && self
                .errors
                .iter()
                .any(|e| e.primary.loc.end > self.stmt_start && e.primary.loc.start <= span.start);
        let d = Diagnostic::error(code, span, msg);
        if lost {
            // Built and dropped, so callers can keep chaining.
            self.discarded = d;
            return &mut self.discarded;
        }
        self.errors.push(d);
        self.errors.last_mut().unwrap()
    }

    /// Marks the start of a statement or item; returns the previous mark.
    pub(crate) fn begin_statement(&mut self) -> u32 {
        let at = self.current_span().start;
        std::mem::replace(&mut self.stmt_start, at)
    }

    /// Whether any error was reported inside `span`.
    pub(crate) fn has_error_in(&self, from: u32) -> bool {
        self.errors.iter().any(|e| e.primary.loc.start >= from)
    }

    pub(crate) fn describe_current(&self) -> String {
        describe(self.current(), self.current_text())
    }

    /// Reports "expected X, found Y" at the current token.
    pub(crate) fn expected(&mut self, what: &str) {
        let found = self.describe_current();
        let span = self.current_span();
        self.error("E0110", span, format!("expected {what}, found {found}"))
            .label(format!("expected {what}"));
    }

    /// Consumes `k` or reports that it is missing.
    pub(crate) fn expect(&mut self, k: SyntaxKind, what: &str) -> bool {
        if self.eat(k) {
            return true;
        }
        if self.at(EOF) && self.eof_reported {
            return false;
        }
        self.expected(what);
        false
    }

    /// Wraps the current token in an `ERROR` node.
    pub(crate) fn bump_error(&mut self) {
        self.start(ERROR);
        self.bump();
        self.finish();
    }

    /// Skips tokens until one in `stop` at nesting depth zero, or a
    /// significant newline at depth zero when `stop_at_newline`. Skipped
    /// tokens go into one `ERROR` node.
    pub(crate) fn skip_until(&mut self, stop: &[SyntaxKind], stop_at_newline: bool) {
        if self.at(EOF) || stop.contains(&self.current()) || (stop_at_newline && self.at(NEWLINE)) {
            return;
        }
        self.start(ERROR);
        let mut depth = 0i32;
        loop {
            let k = self.current();
            if k == EOF {
                break;
            }
            if depth == 0 && (stop.contains(&k) || (stop_at_newline && k == NEWLINE)) {
                break;
            }
            match k {
                L_PAREN | L_BRACK | L_BRACE => depth += 1,
                R_PAREN | R_BRACK | R_BRACE => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ => {}
            }
            self.bump();
        }
        self.finish();
    }

    /// Enters one level of nesting. At the limit, reports it once, skips
    /// the construct here (a bracketed group, or one token) and returns
    /// `false`; the caller then parses nothing.
    pub(crate) fn enter(&mut self) -> bool {
        if self.depth < MAX_NESTING {
            self.depth += 1;
            return true;
        }
        self.too_deep();
        if matches!(self.current(), L_PAREN | L_BRACK | L_BRACE) {
            self.start(ERROR);
            let mut depth = 0u32;
            loop {
                match self.current() {
                    EOF => break,
                    L_PAREN | L_BRACK | L_BRACE => depth += 1,
                    R_PAREN | R_BRACK | R_BRACE => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            self.bump();
                            break;
                        }
                    }
                    _ => {}
                }
                self.bump();
            }
            self.finish();
        } else if !matches!(self.current(), EOF | R_PAREN | R_BRACK | R_BRACE | NEWLINE) {
            self.start(ERROR);
            self.bump();
            self.finish();
        }
        false
    }

    pub(crate) fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// Reports, once per file, that the input nests too deeply.
    pub(crate) fn too_deep(&mut self) {
        if self.deep_reported {
            return;
        }
        self.deep_reported = true;
        let span = self.current_span();
        self.error(
            "E0110",
            span,
            format!("this nests more than {MAX_NESTING} levels deep"),
        )
        .label("too deeply nested")
        .note("expressions, types, patterns and chains of operators may nest at most this deep; split the expression with `let` bindings or helper functions");
    }

    /// Consumes significant newlines and `;`.
    pub(crate) fn eat_separators(&mut self) {
        while self.at(NEWLINE) || self.at(SEMI) {
            self.bump();
        }
    }

    pub(crate) fn eat_newlines(&mut self) {
        while self.at(NEWLINE) {
            self.bump();
        }
    }

    /// Fails loudly in debug builds if the parser loops without consuming.
    pub(crate) fn tick(&mut self) -> bool {
        self.fuel += 1;
        if self.fuel > 64 {
            // Defensive: consume a token so a grammar bug cannot hang.
            if !self.at(EOF) {
                self.bump_error();
            }
            self.fuel = 0;
            return false;
        }
        true
    }

    pub(crate) fn is_std(&self) -> bool {
        self.mode == Mode::Std
    }

    pub(crate) fn text_of(&self, span: Span) -> &'t str {
        &self.text[span.start as usize..span.end as usize]
    }

    /// Reports the end of the file inside an open `{` (E0119), once.
    pub(crate) fn unclosed(&mut self, open: Span, what: &str) {
        if self.eof_reported {
            return;
        }
        self.eof_reported = true;
        self.error("E0119", open, format!("this {what} has no closing `}}`"))
            .label("opened here")
            .note("the file ends before the matching `}`");
    }

    pub(crate) fn safe_fix(&mut self, message: &str, span: Span, text: &str) {
        if let Some(d) = self.errors.last_mut() {
            d.fixes.push(vow_diag::Fix {
                message: message.to_string(),
                safety: Safety::Safe,
                edits: vec![vow_diag::Edit {
                    loc: span,
                    text: text.to_string(),
                }],
            });
        }
    }
}

/// A token as messages name it: "`)`", "the name `foo`", "a newline".
pub(crate) fn describe(kind: SyntaxKind, text: &str) -> String {
    match kind {
        EOF => "the end of the file".to_string(),
        NEWLINE => "a newline".to_string(),
        IDENT => format!("`{text}`"),
        INT | FLOAT => format!("the number `{text}`"),
        STRING_START | RAW_STRING | QUOTE_STRING => "a string".to_string(),
        k if k.is_keyword() => format!("the keyword `{text}`"),
        _ => format!("`{text}`"),
    }
}

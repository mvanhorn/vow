//! Lexer with Go-style automatic statement terminators.
//!
//! A newline becomes a `Newline` token when the previous token can end a
//! statement, unless we are inside `(` or `[`, or the next line starts with
//! `.`, `else`, `&&`, `||`, or a closing delimiter is not involved.

use crate::diag::{Diagnostic, Diagnostics};
use crate::source::Span;

#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    Lit(String),
    /// Source text of an interpolated expression and its absolute byte offset.
    Expr(String, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(Vec<StrPart>),
    // keywords
    Fn,
    Let,
    Var,
    Const,
    If,
    Else,
    While,
    For,
    In,
    Loop,
    Break,
    Continue,
    Return,
    Match,
    Struct,
    Enum,
    Interface,
    Impl,
    Import,
    Pub,
    True,
    False,
    Test,
    Uses,
    Requires,
    Ensures,
    Inout,
    SelfLower,
    Extern,
    Type,
    // punctuation
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Dot,
    DotDot,
    DotDotEq,
    Colon,
    ColonColon,
    Semi,
    Arrow,
    FatArrow,
    Question,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Bang,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    Pipe,
    Amp,
    Caret,
    Shl,
    Shr,
    Underscore,
    At,
    Newline,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(s) => format!("identifier `{s}`"),
            Tok::Int(i) => format!("integer `{i}`"),
            Tok::Float(f) => format!("float `{f}`"),
            Tok::Str(_) => "string literal".into(),
            Tok::Newline => "end of line".into(),
            Tok::Eof => "end of file".into(),
            other => format!("`{}`", other.text()),
        }
    }
    pub fn text(&self) -> &'static str {
        match self {
            Tok::Fn => "fn",
            Tok::Let => "let",
            Tok::Var => "var",
            Tok::Const => "const",
            Tok::If => "if",
            Tok::Else => "else",
            Tok::While => "while",
            Tok::For => "for",
            Tok::In => "in",
            Tok::Loop => "loop",
            Tok::Break => "break",
            Tok::Continue => "continue",
            Tok::Return => "return",
            Tok::Match => "match",
            Tok::Struct => "struct",
            Tok::Enum => "enum",
            Tok::Interface => "interface",
            Tok::Impl => "impl",
            Tok::Import => "import",
            Tok::Pub => "pub",
            Tok::True => "true",
            Tok::False => "false",
            Tok::Test => "test",
            Tok::Uses => "uses",
            Tok::Requires => "requires",
            Tok::Ensures => "ensures",
            Tok::Inout => "inout",
            Tok::SelfLower => "self",
            Tok::Extern => "extern",
            Tok::Type => "type",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::Comma => ",",
            Tok::Dot => ".",
            Tok::DotDot => "..",
            Tok::DotDotEq => "..=",
            Tok::Colon => ":",
            Tok::ColonColon => "::",
            Tok::Semi => ";",
            Tok::Arrow => "->",
            Tok::FatArrow => "=>",
            Tok::Question => "?",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::Eq => "=",
            Tok::EqEq => "==",
            Tok::Ne => "!=",
            Tok::Lt => "<",
            Tok::Le => "<=",
            Tok::Gt => ">",
            Tok::Ge => ">=",
            Tok::AndAnd => "&&",
            Tok::OrOr => "||",
            Tok::Bang => "!",
            Tok::PlusEq => "+=",
            Tok::MinusEq => "-=",
            Tok::StarEq => "*=",
            Tok::SlashEq => "/=",
            Tok::PercentEq => "%=",
            Tok::Pipe => "|",
            Tok::Amp => "&",
            Tok::Caret => "^",
            Tok::Shl => "<<",
            Tok::Shr => ">>",
            Tok::Underscore => "_",
            Tok::At => "@",
            Tok::Newline => "newline",
            Tok::Eof => "eof",
            Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) => "",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Comment {
    pub span: Span,
    pub text: String,
    /// True when the comment is the first thing on its line.
    pub own_line: bool,
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    pub comments: Vec<Comment>,
}

fn keyword(s: &str) -> Option<Tok> {
    Some(match s {
        "fn" => Tok::Fn,
        "let" => Tok::Let,
        "var" => Tok::Var,
        "const" => Tok::Const,
        "if" => Tok::If,
        "else" => Tok::Else,
        "while" => Tok::While,
        "for" => Tok::For,
        "in" => Tok::In,
        "loop" => Tok::Loop,
        "break" => Tok::Break,
        "continue" => Tok::Continue,
        "return" => Tok::Return,
        "match" => Tok::Match,
        "struct" => Tok::Struct,
        "enum" => Tok::Enum,
        "interface" => Tok::Interface,
        "impl" => Tok::Impl,
        "import" => Tok::Import,
        "pub" => Tok::Pub,
        "true" => Tok::True,
        "false" => Tok::False,
        "test" => Tok::Test,
        "uses" => Tok::Uses,
        "requires" => Tok::Requires,
        "ensures" => Tok::Ensures,
        "inout" => Tok::Inout,
        "self" => Tok::SelfLower,
        "extern" => Tok::Extern,
        "type" => Tok::Type,
        "_" => Tok::Underscore,
        _ => return None,
    })
}

fn ends_statement(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Ident(_)
            | Tok::Int(_)
            | Tok::Float(_)
            | Tok::Str(_)
            | Tok::True
            | Tok::False
            | Tok::SelfLower
            | Tok::Return
            | Tok::Break
            | Tok::Continue
            | Tok::RParen
            | Tok::RBracket
            | Tok::RBrace
            | Tok::Question
            | Tok::Underscore
    )
}

pub fn lex(file: u32, src: &str, diags: &mut Diagnostics) -> Lexed {
    lex_at(file, src, 0, diags)
}

/// Lex `src`, whose first byte sits at absolute offset `base` in the file.
pub fn lex_at(file: u32, src: &str, base: u32, diags: &mut Diagnostics) -> Lexed {
    let b = src.as_bytes();
    let mut i = 0usize;
    let mut tokens: Vec<Token> = Vec::new();
    let mut comments = Vec::new();
    let mut depth: Vec<u8> = Vec::new(); // b'(' b'[' b'{'
    let sp = |lo: usize, hi: usize| Span::new(file, base + lo as u32, base + hi as u32);
    let mut line_has_token = false;

    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            let in_group = matches!(depth.last(), Some(b'(') | Some(b'['));
            if !in_group {
                if let Some(last) = tokens.last() {
                    if ends_statement(&last.tok) && !next_line_continues(b, i + 1) {
                        tokens.push(Token { tok: Tok::Newline, span: sp(i, i + 1) });
                    }
                }
            }
            line_has_token = false;
            i += 1;
            continue;
        }
        if c == b' ' || c == b'\t' || c == b'\r' {
            i += 1;
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            comments.push(Comment {
                span: sp(start, i),
                text: src[start..i].trim_end().to_string(),
                own_line: !line_has_token,
            });
            continue;
        }
        line_has_token = true;
        let start = i;
        if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &src[start..i];
            let tok = keyword(word).unwrap_or_else(|| Tok::Ident(word.to_string()));
            tokens.push(Token { tok, span: sp(start, i) });
            continue;
        }
        if c.is_ascii_digit() {
            let mut is_float = false;
            if c == b'0' && i + 1 < b.len() && (b[i + 1] == b'x' || b[i + 1] == b'b') {
                let radix = if b[i + 1] == b'x' { 16 } else { 2 };
                i += 2;
                let ds = i;
                while i < b.len() && (b[i].is_ascii_hexdigit() || b[i] == b'_') {
                    i += 1;
                }
                let digits: String = src[ds..i].chars().filter(|c| *c != '_').collect();
                match i64::from_str_radix(&digits, radix) {
                    Ok(v) => tokens.push(Token { tok: Tok::Int(v), span: sp(start, i) }),
                    Err(_) => {
                        diags.push(Diagnostic::error("E0102", sp(start, i), "integer literal is out of range for Int (64-bit signed)"));
                        tokens.push(Token { tok: Tok::Int(0), span: sp(start, i) });
                    }
                }
                continue;
            }
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
                i += 1;
            }
            if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
                    i += 1;
                }
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let save = i;
                i += 1;
                if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
                    i += 1;
                }
                if i < b.len() && b[i].is_ascii_digit() {
                    is_float = true;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                } else {
                    i = save;
                }
            }
            let text: String = src[start..i].chars().filter(|c| *c != '_').collect();
            if is_float {
                tokens.push(Token { tok: Tok::Float(text.parse().unwrap_or(0.0)), span: sp(start, i) });
            } else {
                match text.parse::<i64>() {
                    Ok(v) => tokens.push(Token { tok: Tok::Int(v), span: sp(start, i) }),
                    Err(_) => {
                        diags.push(
                            Diagnostic::error("E0102", sp(start, i), "integer literal is out of range for Int (64-bit signed)")
                                .help("Int is a 64-bit signed integer; the maximum is 9223372036854775807"),
                        );
                        tokens.push(Token { tok: Tok::Int(0), span: sp(start, i) });
                    }
                }
            }
            continue;
        }
        if c == b'"' {
            let (parts, end) = lex_string(file, src, base, i, diags);
            i = end;
            tokens.push(Token { tok: Tok::Str(parts), span: sp(start, i) });
            continue;
        }
        if c == b'\'' {
            diags.push(
                Diagnostic::error("E0103", sp(i, i + 1), "single quotes are not used in Vow")
                    .help("string literals use double quotes: \"text\"; there is no separate char type"),
            );
            i += 1;
            while i < b.len() && b[i] != b'\'' && b[i] != b'\n' {
                i += 1;
            }
            if i < b.len() && b[i] == b'\'' {
                i += 1;
            }
            tokens.push(Token { tok: Tok::Str(vec![StrPart::Lit(src[start + 1..i.saturating_sub(1).max(start + 1)].to_string())]), span: sp(start, i) });
            continue;
        }
        let two = if i + 1 < b.len() { &src[i..i + 2] } else { "" };
        let three = if i + 2 < b.len() { &src[i..i + 3] } else { "" };
        let (tok, len) = if three == "..=" {
            (Tok::DotDotEq, 3)
        } else {
            match two {
                "->" => (Tok::Arrow, 2),
                "=>" => (Tok::FatArrow, 2),
                "==" => (Tok::EqEq, 2),
                "!=" => (Tok::Ne, 2),
                "<=" => (Tok::Le, 2),
                ">=" => (Tok::Ge, 2),
                "&&" => (Tok::AndAnd, 2),
                "||" => (Tok::OrOr, 2),
                "+=" => (Tok::PlusEq, 2),
                "-=" => (Tok::MinusEq, 2),
                "*=" => (Tok::StarEq, 2),
                "/=" => (Tok::SlashEq, 2),
                "%=" => (Tok::PercentEq, 2),
                ".." => (Tok::DotDot, 2),
                "::" => (Tok::ColonColon, 2),
                "<<" => (Tok::Shl, 2),
                ">>" => (Tok::Shr, 2),
                _ => {
                    let t = match c {
                        b'(' => Tok::LParen,
                        b')' => Tok::RParen,
                        b'[' => Tok::LBracket,
                        b']' => Tok::RBracket,
                        b'{' => Tok::LBrace,
                        b'}' => Tok::RBrace,
                        b',' => Tok::Comma,
                        b'.' => Tok::Dot,
                        b':' => Tok::Colon,
                        b';' => Tok::Semi,
                        b'?' => Tok::Question,
                        b'+' => Tok::Plus,
                        b'-' => Tok::Minus,
                        b'*' => Tok::Star,
                        b'/' => Tok::Slash,
                        b'%' => Tok::Percent,
                        b'=' => Tok::Eq,
                        b'<' => Tok::Lt,
                        b'>' => Tok::Gt,
                        b'!' => Tok::Bang,
                        b'|' => Tok::Pipe,
                        b'&' => Tok::Amp,
                        b'^' => Tok::Caret,
                        b'@' => Tok::At,
                        _ => {
                            let ch = src[i..].chars().next().unwrap();
                            diags.push(Diagnostic::error("E0101", sp(i, i + ch.len_utf8()), format!("unexpected character `{ch}`")));
                            i += ch.len_utf8();
                            continue;
                        }
                    };
                    (t, 1)
                }
            }
        };
        match tok {
            Tok::LParen => depth.push(b'('),
            Tok::LBracket => depth.push(b'['),
            Tok::LBrace => depth.push(b'{'),
            Tok::RParen | Tok::RBracket | Tok::RBrace => {
                depth.pop();
            }
            _ => {}
        }
        // A `}` closes a statement on the same line: `if x { a }` then `}`.
        if tok == Tok::RBrace {
            if let Some(last) = tokens.last() {
                if last.tok != Tok::Newline && last.tok != Tok::LBrace && ends_statement(&last.tok) {
                    tokens.push(Token { tok: Tok::Newline, span: sp(i, i) });
                }
            }
        }
        tokens.push(Token { tok, span: sp(i, i + len) });
        i += len;
    }
    if let Some(last) = tokens.last() {
        if ends_statement(&last.tok) {
            tokens.push(Token { tok: Tok::Newline, span: sp(b.len(), b.len()) });
        }
    }
    tokens.push(Token { tok: Tok::Eof, span: sp(b.len(), b.len()) });
    Lexed { tokens, comments }
}

fn next_line_continues(b: &[u8], mut i: usize) -> bool {
    loop {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t' || b[i] == b'\r' || b[i] == b'\n') {
            i += 1;
        }
        // skip comment lines
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        break;
    }
    if i >= b.len() {
        return false;
    }
    let rest = &b[i..];
    if rest.starts_with(b"..") {
        return false;
    }
    if matches!(rest[0], b'.' | b'{' | b')' | b']') {
        return true;
    }
    if rest.starts_with(b"&&") || rest.starts_with(b"||") || rest.starts_with(b"=>") {
        return true;
    }
    for kw in [&b"else"[..], b"requires", b"ensures", b"uses"] {
        if rest.starts_with(kw) && (rest.len() == kw.len() || !(rest[kw.len()].is_ascii_alphanumeric() || rest[kw.len()] == b'_')) {
            return true;
        }
    }
    false
}

fn lex_string(file: u32, src: &str, base: u32, start: usize, diags: &mut Diagnostics) -> (Vec<StrPart>, usize) {
    let b = src.as_bytes();
    let mut i = start + 1;
    let mut parts = Vec::new();
    let mut cur = String::new();
    let sp = |lo: usize, hi: usize| Span::new(file, base + lo as u32, base + hi as u32);
    loop {
        if i >= b.len() {
            diags.push(Diagnostic::error("E0104", sp(start, start + 1), "unterminated string literal").help("add a closing `\"`"));
            break;
        }
        let c = b[i];
        if c == b'"' {
            i += 1;
            break;
        }
        if c == b'\n' {
            // Multi-line strings are allowed; keep the newline.
            cur.push('\n');
            i += 1;
            continue;
        }
        if c == b'\\' {
            if i + 1 >= b.len() {
                i += 1;
                continue;
            }
            let e = b[i + 1];
            match e {
                b'n' => cur.push('\n'),
                b't' => cur.push('\t'),
                b'r' => cur.push('\r'),
                b'0' => cur.push('\0'),
                b'\\' => cur.push('\\'),
                b'"' => cur.push('"'),
                b'{' => cur.push('{'),
                b'}' => cur.push('}'),
                b'u' => {
                    // \u{1F600}
                    if i + 2 < b.len() && b[i + 2] == b'{' {
                        let mut j = i + 3;
                        while j < b.len() && b[j] != b'}' {
                            j += 1;
                        }
                        let hex = &src[i + 3..j.min(b.len())];
                        match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                            Some(ch) => cur.push(ch),
                            None => diags.push(Diagnostic::error("E0105", sp(i, j + 1), "invalid unicode escape")),
                        }
                        i = j + 1;
                        continue;
                    }
                    diags.push(Diagnostic::error("E0105", sp(i, i + 2), "invalid unicode escape").help("write \\u{XXXX}"));
                }
                _ => {
                    diags.push(
                        Diagnostic::error("E0105", sp(i, i + 2), format!("unknown escape `\\{}`", e as char))
                            .help("valid escapes: \\n \\t \\r \\0 \\\\ \\\" \\{ \\} \\u{XXXX}"),
                    );
                }
            }
            i += 2;
            continue;
        }
        if c == b'{' {
            // interpolation; find matching brace, respecting nested strings
            let expr_start = i + 1;
            let mut j = expr_start;
            let mut d = 1;
            let mut in_str = false;
            while j < b.len() {
                let cj = b[j];
                if in_str {
                    if cj == b'\\' {
                        j += 2;
                        continue;
                    }
                    if cj == b'"' {
                        in_str = false;
                    }
                } else if cj == b'"' {
                    in_str = true;
                } else if cj == b'{' {
                    d += 1;
                } else if cj == b'}' {
                    d -= 1;
                    if d == 0 {
                        break;
                    }
                } else if cj == b'\n' {
                    break;
                }
                j += 1;
            }
            if j >= b.len() || b[j] != b'}' {
                diags.push(
                    Diagnostic::error("E0106", sp(i, i + 1), "unclosed `{` in string interpolation")
                        .help("close the interpolation with `}`, or write `\\{` for a literal brace"),
                );
                cur.push('{');
                i += 1;
                continue;
            }
            if !cur.is_empty() {
                parts.push(StrPart::Lit(std::mem::take(&mut cur)));
            }
            let text = &src[expr_start..j];
            if text.trim().is_empty() {
                diags.push(Diagnostic::error("E0106", sp(i, j + 1), "empty interpolation `{}`").help("write `\\{\\}` for literal braces"));
            } else {
                parts.push(StrPart::Expr(text.to_string(), base + expr_start as u32));
            }
            i = j + 1;
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        cur.push(ch);
        i += ch.len_utf8();
    }
    if !cur.is_empty() || parts.is_empty() {
        parts.push(StrPart::Lit(cur));
    }
    (parts, i)
}

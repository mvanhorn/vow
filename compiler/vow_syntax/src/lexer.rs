//! The lexer: source text to tokens, every byte accounted for.
//!
//! Strings are lexed into pieces (start, text, interpolation start, the
//! interpolated expression's tokens, interpolation end, end), so the parser
//! builds interpolations as ordinary tree nodes and nothing re-parses string
//! contents later.

use vow_diag::{Diagnostic, DiagnosticMut, Safety, Span};

use crate::SyntaxKind::{self, *};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: SyntaxKind,
    pub len: u32,
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    pub errors: Vec<Diagnostic<Span>>,
}

pub fn lex(text: &str) -> Lexed {
    let mut l = Lexer {
        src: text.as_bytes(),
        text,
        pos: 0,
        tokens: Vec::new(),
        errors: Vec::new(),
    };
    if text.starts_with('\u{feff}') {
        l.pos = 3;
        l.push(BOM, 0);
    }
    l.code(false);
    Lexed {
        tokens: l.tokens,
        errors: l.errors,
    }
}

struct Lexer<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    tokens: Vec<Token>,
    errors: Vec<Diagnostic<Span>>,
}

/// How a run of code tokens ended.
#[derive(PartialEq)]
enum CodeEnd {
    /// End of input.
    Eof,
    /// The `}` that closes an interpolation (already pushed).
    InterpClose,
    /// A newline inside a one-line string's interpolation (not consumed).
    LineEnd,
}

impl<'a> Lexer<'a> {
    fn peek(&self, ahead: usize) -> u8 {
        self.src.get(self.pos + ahead).copied().unwrap_or(0)
    }

    fn at_end(&self) -> bool {
        self.pos >= self.src.len()
    }

    /// Pushes a token covering `start..self.pos`.
    fn push(&mut self, kind: SyntaxKind, start: usize) {
        let len = (self.pos - start) as u32;
        if len == 0 && kind != EOF {
            return;
        }
        // Merge adjacent string text so one run of literal text is one token.
        if kind == STRING_TEXT {
            if let Some(last) = self.tokens.last_mut() {
                if last.kind == STRING_TEXT {
                    last.len += len;
                    return;
                }
            }
        }
        self.tokens.push(Token { kind, len });
    }

    fn error(
        &mut self,
        code: &'static str,
        span: Span,
        msg: impl Into<String>,
    ) -> &mut Diagnostic<Span> {
        self.errors.push(Diagnostic::error(code, span, msg));
        self.errors.last_mut().unwrap()
    }

    fn span(&self, start: usize) -> Span {
        Span::new(start as u32, self.pos as u32)
    }

    fn last_significant(&self) -> Option<SyntaxKind> {
        self.tokens
            .iter()
            .rev()
            .map(|t| t.kind)
            .find(|k| !k.is_trivia())
    }

    /// Lexes code until the end of input or, inside an interpolation, the
    /// `}` that closes it.
    fn code(&mut self, interp: bool) -> CodeEnd {
        self.code_in(interp, false)
    }

    fn code_in(&mut self, interp: bool, one_line: bool) -> CodeEnd {
        let mut depth = 0u32;
        loop {
            if self.at_end() {
                return CodeEnd::Eof;
            }
            let start = self.pos;
            let c = self.peek(0);
            match c {
                b' ' | b'\t' => {
                    while matches!(self.peek(0), b' ' | b'\t') {
                        self.pos += 1;
                    }
                    self.push(WHITESPACE, start);
                }
                b'\n' => {
                    if interp && one_line {
                        return CodeEnd::LineEnd;
                    }
                    self.pos += 1;
                    self.push(NEWLINE, start);
                }
                b'\r' => {
                    if self.peek(1) == b'\n' {
                        if interp && one_line {
                            return CodeEnd::LineEnd;
                        }
                        self.pos += 2;
                        self.push(NEWLINE, start);
                    } else {
                        self.pos += 1;
                        self.push(WHITESPACE, start);
                        self.error(
                            "E0101",
                            self.span(start),
                            "a carriage return must be followed by a newline",
                        )
                        .label("lone `\\r`")
                        .note("Vow source uses `\\n` or `\\r\\n` line endings");
                    }
                }
                b'/' if self.peek(1) == b'/' => {
                    let doc = self.peek(2) == b'/' && self.peek(3) != b'/';
                    while !self.at_end()
                        && self.peek(0) != b'\n'
                        && !(self.peek(0) == b'\r' && self.peek(1) == b'\n')
                    {
                        self.pos += 1;
                    }
                    self.push(if doc { DOC_COMMENT } else { COMMENT }, start);
                }
                b'/' if self.peek(1) == b'*' => self.block_comment(),
                b'"' => {
                    if self.peek(1) == b'"' && self.peek(2) == b'"' && self.is_multiline_open() {
                        self.multiline_string();
                    } else {
                        self.string();
                    }
                }
                b'\'' => self.quote_string(),
                b'r' if self.peek(1) == b'"'
                    || (self.peek(1) == b'#' && self.raw_open_len().is_some()) =>
                {
                    self.raw_string()
                }
                b'0'..=b'9' => self.number(),
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.ident(),
                b'{' => {
                    self.pos += 1;
                    depth += 1;
                    self.push(L_BRACE, start);
                }
                b'}' => {
                    self.pos += 1;
                    if interp && depth == 0 {
                        self.push(INTERP_END, start);
                        return CodeEnd::InterpClose;
                    }
                    depth = depth.saturating_sub(1);
                    self.push(R_BRACE, start);
                }
                _ if c >= 0x80 => {
                    let ch = self.text[self.pos..].chars().next().unwrap();
                    self.pos += ch.len_utf8();
                    // Keep a run of letters together, so `naïve` is one error.
                    while let Some(n) = self.text[self.pos..].chars().next() {
                        if n.is_alphanumeric() || n == '_' {
                            self.pos += n.len_utf8();
                        } else {
                            break;
                        }
                    }
                    self.push(ERROR_TOKEN, start);
                    let what = if ch.is_alphabetic() {
                        "identifiers may use only ASCII letters, digits and `_`".to_string()
                    } else {
                        format!("unexpected character `{ch}` (U+{:04X})", ch as u32)
                    };
                    self.error("E0101", self.span(start), what)
                        .label("not allowed here")
                        .note("non-ASCII text is allowed in strings and comments");
                }
                _ => self.punct(start),
            }
        }
    }

    fn block_comment(&mut self) {
        let start = self.pos;
        self.pos += 2;
        let mut closed = false;
        while !self.at_end() {
            if self.peek(0) == b'*' && self.peek(1) == b'/' {
                self.pos += 2;
                closed = true;
                break;
            }
            self.pos += 1;
        }
        self.push(COMMENT, start);
        let span = self.span(start);
        let body = &self.text[start + 2..if closed { self.pos - 2 } else { self.pos }];
        let indent = line_indent(self.text, start);
        let mut converted = String::new();
        for (i, line) in body.trim_matches(['\n', '\r']).lines().enumerate() {
            if i > 0 {
                converted.push('\n');
                converted.push_str(indent);
            }
            let line = line.trim_end();
            let line = line.trim_start().trim_start_matches('*').trim_start();
            if line.is_empty() {
                converted.push_str("//");
            } else {
                converted.push_str("// ");
                converted.push_str(line);
            }
        }
        if converted.is_empty() {
            converted.push_str("//");
        }
        // Code after the comment on its last line would end up inside a
        // `//` comment, so only a comment that ends its line is converted.
        let rest = &self.text[self.pos..];
        let rest = &rest[..rest.find('\n').unwrap_or(rest.len())];
        let d = self
            .error("E0110", span, "block comments do not exist in Vow")
            .label("block comment")
            .note("comments start with `//` and run to the end of the line");
        if rest.trim().is_empty() {
            d.fix_edit(Safety::Safe, "convert to line comments", span, converted);
        } else {
            d.note("code follows the comment on this line; move the comment to its own line as `//` comments");
        }
    }

    fn is_multiline_open(&self) -> bool {
        // `"""` followed by optional blanks and a newline.
        let mut i = self.pos + 3;
        while matches!(self.src.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        matches!(self.src.get(i), Some(b'\n') | Some(b'\r'))
    }

    /// A one-line string.
    fn string(&mut self) {
        let open = self.pos;
        self.pos += 1;
        self.push(STRING_START, open);
        loop {
            let start = self.pos;
            if self.at_end()
                || self.peek(0) == b'\n'
                || (self.peek(0) == b'\r' && self.peek(1) == b'\n')
            {
                self.error("E0104", Span::new(open as u32, self.pos as u32), "this string has no closing `\"`")
                    .label("string starts here")
                    .note("a string must close on the line it opens; use `\"\"\"` for a multi-line string");
                return;
            }
            match self.peek(0) {
                b'"' => {
                    self.pos += 1;
                    self.push(STRING_END, start);
                    return;
                }
                b'\\' => {
                    self.escape();
                    self.push(STRING_TEXT, start);
                }
                b'{' => {
                    if !self.interpolation(open, true) {
                        return;
                    }
                }
                _ => {
                    let ch = self.text[self.pos..].chars().next().unwrap();
                    self.pos += ch.len_utf8();
                    self.push(STRING_TEXT, start);
                }
            }
        }
    }

    /// An interpolation `{ expr }` at the current `{`. Returns false when the
    /// string itself ended inside it (the error is already reported).
    fn interpolation(&mut self, open: usize, one_line: bool) -> bool {
        let start = self.pos;
        self.pos += 1;
        self.push(INTERP_START, start);
        let first_token = self.tokens.len();
        // Empty interpolation.
        let mut j = self.pos;
        while matches!(self.src.get(j), Some(b' ' | b'\t')) {
            j += 1;
        }
        if self.src.get(j) == Some(&b'}') {
            self.pos = j;
            self.push(WHITESPACE, start + 1);
            let close = self.pos;
            self.pos += 1;
            self.push(INTERP_END, close);
            let span = Span::new(start as u32, self.pos as u32);
            self.error("E0106", span, "empty interpolation `{}` in a string")
                .label("nothing to interpolate")
                .note("`{` starts an interpolation; write `\\{` for a literal brace")
                .fix_edit(Safety::Suggestion, "escape the braces", span, "\\{\\}");
            return true;
        }
        let end = self.code_in(true, one_line);
        match end {
            CodeEnd::InterpClose => {
                self.check_format_spec(first_token, start);
                true
            }
            CodeEnd::Eof | CodeEnd::LineEnd => {
                let _ = open;
                self.error(
                    "E0106",
                    Span::new(start as u32, start as u32 + 1),
                    "this interpolation has no closing `}`",
                )
                .label("interpolation starts here")
                .note("`{` in a string starts an interpolation; write `\\{` for a literal brace");
                false
            }
        }
    }

    /// A `:` at the top level of an interpolation is a format specifier,
    /// which Vow does not have (spec 1.8.2).
    fn check_format_spec(&mut self, first: usize, interp_start: usize) {
        let mut depth = 0i32;
        let mut offset = interp_start + 1;
        let mut colon: Option<usize> = None;
        let toks: Vec<Token> = self.tokens[first..].to_vec();
        for t in &toks {
            match t.kind {
                L_PAREN | L_BRACK | L_BRACE | INTERP_START | STRING_START => depth += 1,
                R_PAREN | R_BRACK | R_BRACE | STRING_END | INTERP_END => depth -= 1,
                COLON if depth == 0 && colon.is_none() => colon = Some(offset),
                _ => {}
            }
            offset += t.len as usize;
        }
        let Some(colon) = colon else { return };
        let close = offset; // just past `}`
        let expr = self.text[interp_start + 1..colon].trim();
        let spec = self.text[colon + 1..close - 1].trim();
        let (method, example) = if spec.contains('.') {
            let digits: String = spec
                .chars()
                .skip_while(|c| *c != '.')
                .skip(1)
                .take_while(|c| c.is_ascii_digit())
                .collect();
            let d = if digits.is_empty() {
                "2".to_string()
            } else {
                digits
            };
            ("fixed", format!("{{{expr}.fixed({d})}}"))
        } else if spec.contains('<') {
            let w: String = spec.chars().filter(|c| c.is_ascii_digit()).collect();
            let w = if w.is_empty() { "8".to_string() } else { w };
            (
                "pad_right",
                format!("{{{expr}.to_str().pad_right({w}, \" \")}}"),
            )
        } else {
            let w: String = spec.chars().filter(|c| c.is_ascii_digit()).collect();
            let w = if w.is_empty() { "8".to_string() } else { w };
            let fill = if spec.starts_with('0') { "0" } else { " " };
            (
                "pad_left",
                format!("{{{expr}.to_str().pad_left({w}, \"{fill}\")}}"),
            )
        };
        let span = Span::new(interp_start as u32, close as u32);
        self.error(
            "E0106",
            span,
            format!("format specifier `:{spec}` in an interpolation"),
        )
        .label("Vow strings have no format specifiers")
        .note(format!("call a method instead: `{method}` (spec 15.5)"))
        .fix_edit(Safety::Suggestion, format!("use `{method}`"), span, example);
    }

    fn escape(&mut self) {
        let start = self.pos;
        self.pos += 1; // backslash
        let c = self.peek(0);
        match c {
            b'n' | b'r' | b't' | b'0' | b'\\' | b'"' | b'{' | b'}' => self.pos += 1,
            b'u' if self.peek(1) == b'{' => {
                self.pos += 2;
                let digits_start = self.pos;
                while self.peek(0).is_ascii_hexdigit() {
                    self.pos += 1;
                }
                let digits = &self.text[digits_start..self.pos];
                let closed = self.peek(0) == b'}';
                if closed {
                    self.pos += 1;
                }
                let value = u32::from_str_radix(digits, 16).ok();
                let ok = closed
                    && (1..=6).contains(&digits.len())
                    && value.is_some_and(|v| char::from_u32(v).is_some());
                if !ok {
                    let msg = match value {
                        Some(v) if closed && (0xD800..=0xDFFF).contains(&v) => {
                            format!("`\\u{{{digits}}}` is a surrogate, not a Unicode scalar value")
                        }
                        Some(v) if closed && v > 0x10FFFF => {
                            format!("`\\u{{{digits}}}` is above U+10FFFF")
                        }
                        _ => "a Unicode escape is `\\u{` followed by 1 to 6 hex digits and `}`"
                            .to_string(),
                    };
                    self.error("E0105", self.span(start), msg)
                        .label("invalid escape");
                }
            }
            _ => {
                let ch = self.text[self.pos..].chars().next();
                if let Some(ch) = ch {
                    if ch != '\n' && ch != '\r' {
                        self.pos += ch.len_utf8();
                    }
                }
                let shown = ch.map(|c| c.to_string()).unwrap_or_default();
                let span = self.span(start);
                let d = self
                    .error(
                        "E0105",
                        span,
                        format!("unknown escape `\\{shown}` in a string"),
                    )
                    .label("invalid escape")
                    .note("the escapes are \\n \\r \\t \\0 \\\\ \\\" \\{ \\} and \\u{...}");
                if !shown.is_empty() {
                    d.fix_edit(
                        Safety::Suggestion,
                        "escape the backslash",
                        span,
                        format!("\\\\{shown}"),
                    );
                }
            }
        }
    }

    fn multiline_string(&mut self) {
        let open = self.pos;
        self.pos += 3;
        self.push(STRING_START, open);
        // Byte offsets of the starts of content lines.
        let mut line_starts: Vec<usize> = Vec::new();
        let mut at_line_start = false;
        loop {
            let start = self.pos;
            if self.at_end() {
                self.error(
                    "E0104",
                    Span::new(open as u32, open as u32 + 3),
                    "this multi-line string has no closing `\"\"\"`",
                )
                .label("string starts here")
                .note("close it with a line holding only `\"\"\"`");
                return;
            }
            if at_line_start {
                at_line_start = false;
                let mut j = self.pos;
                while matches!(self.src.get(j), Some(b' ' | b'\t')) {
                    j += 1;
                }
                if self.src[j..].starts_with(b"\"\"\"") {
                    // The closing line.
                    let indent = j - self.pos;
                    self.pos = j;
                    self.push(STRING_TEXT, start);
                    let close = self.pos;
                    self.pos += 3;
                    self.push(STRING_END, close);
                    for &ls in &line_starts {
                        let line_end = self.src[ls..]
                            .iter()
                            .position(|&b| b == b'\n')
                            .map(|p| ls + p)
                            .unwrap_or(self.src.len());
                        let line = &self.text[ls..line_end];
                        if line.trim().is_empty() {
                            continue;
                        }
                        let ind = line.len() - line.trim_start_matches([' ', '\t']).len();
                        if ind < indent {
                            self.error("E0104", Span::new(ls as u32, (ls + ind) as u32), "this line is indented less than the closing `\"\"\"`")
                                .label("indentation")
                                .note("the closing line's indentation is removed from every line, so each line must have at least that much");
                        }
                    }
                    return;
                }
                if self.pos < j {
                    // Leading indentation is text.
                    self.pos = j;
                    self.push(STRING_TEXT, start);
                    continue;
                }
            }
            match self.peek(0) {
                b'\n' => {
                    self.pos += 1;
                    self.push(STRING_TEXT, start);
                    at_line_start = true;
                    line_starts.push(self.pos);
                }
                b'\r' if self.peek(1) == b'\n' => {
                    self.pos += 2;
                    self.push(STRING_TEXT, start);
                    at_line_start = true;
                    line_starts.push(self.pos);
                }
                b'\\' => {
                    self.escape();
                    self.push(STRING_TEXT, start);
                }
                b'{' => {
                    // `{` then blanks then `"` is a literal brace (JSON).
                    let mut j = self.pos + 1;
                    while matches!(self.src.get(j), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                        j += 1;
                    }
                    if self.src.get(j) == Some(&b'"') {
                        self.pos += 1;
                        self.push(STRING_TEXT, start);
                    } else if !self.interpolation(open, false) {
                        return;
                    }
                }
                _ => {
                    let ch = self.text[self.pos..].chars().next().unwrap();
                    self.pos += ch.len_utf8();
                    self.push(STRING_TEXT, start);
                }
            }
        }
    }

    /// `#` count of a raw string opening at `r`, when it is one.
    fn raw_open_len(&self) -> Option<usize> {
        let mut i = self.pos + 1;
        while self.src.get(i) == Some(&b'#') {
            i += 1;
        }
        (self.src.get(i) == Some(&b'"')).then_some(i - self.pos - 1)
    }

    fn raw_string(&mut self) {
        let start = self.pos;
        let hashes = self.raw_open_len().unwrap_or(0);
        self.pos += 2 + hashes;
        let close: Vec<u8> = std::iter::once(b'"')
            .chain(std::iter::repeat_n(b'#', hashes))
            .collect();
        loop {
            if self.at_end() {
                self.push(RAW_STRING, start);
                let want = String::from_utf8(close.clone()).unwrap();
                self.error(
                    "E0104",
                    Span::new(start as u32, (start + 2 + hashes) as u32),
                    format!("this raw string has no closing `{want}`"),
                )
                .label("raw string starts here");
                return;
            }
            if self.src[self.pos..].starts_with(&close) {
                self.pos += close.len();
                self.push(RAW_STRING, start);
                return;
            }
            let ch = self.text[self.pos..].chars().next().unwrap();
            self.pos += ch.len_utf8();
        }
    }

    /// `'...'`: Vow strings use double quotes (E0103).
    fn quote_string(&mut self) {
        let start = self.pos;
        self.pos += 1;
        let mut body = String::new();
        let mut closed = false;
        while !self.at_end() && self.peek(0) != b'\n' && self.peek(0) != b'\r' {
            let c = self.peek(0);
            if c == b'\\' && self.pos + 1 < self.src.len() {
                body.push_str(&self.text[self.pos..self.pos + 2]);
                self.pos += 2;
                continue;
            }
            if c == b'\'' {
                self.pos += 1;
                closed = true;
                break;
            }
            let ch = self.text[self.pos..].chars().next().unwrap();
            body.push(ch);
            self.pos += ch.len_utf8();
        }
        if !closed {
            self.pos = start + 1;
            self.push(ERROR_TOKEN, start);
            self.error(
                "E0103",
                self.span(start),
                "single quotes do not delimit strings or characters",
            )
            .label("stray `'`")
            .note("strings use double quotes; there is no character type");
            return;
        }
        self.push(QUOTE_STRING, start);
        let span = self.span(start);
        let fixed = format!("\"{}\"", body.replace("\\'", "'").replace('"', "\\\""));
        self.error(
            "E0103",
            span,
            "single quotes do not delimit strings or characters",
        )
        .label("use double quotes")
        .note("Vow has no character type: a one-character string is a `Str`")
        .fix_edit(Safety::Safe, format!("write {fixed}"), span, fixed);
    }

    fn number(&mut self) {
        let start = self.pos;
        let after_dot = self.last_significant() == Some(DOT);
        if self.peek(0) == b'0' && matches!(self.peek(1), b'x' | b'o' | b'b') {
            let radix = self.peek(1);
            self.pos += 2;
            let digits_start = self.pos;
            while self.peek(0).is_ascii_alphanumeric() || self.peek(0) == b'_' {
                self.pos += 1;
            }
            self.push(INT, start);
            let digits = &self.text[digits_start..self.pos];
            let valid = |c: char| match radix {
                b'x' => c.is_ascii_hexdigit(),
                b'o' => ('0'..='7').contains(&c),
                _ => c == '0' || c == '1',
            };
            if digits.is_empty()
                || digits.starts_with('_')
                || !digits.chars().all(|c| c == '_' || valid(c))
            {
                self.error(
                    "E0102",
                    self.span(start),
                    format!(
                        "malformed integer literal `{}`",
                        &self.text[start..self.pos]
                    ),
                )
                .label("invalid digits");
            }
            return;
        }
        self.digits();
        let mut is_float = false;
        if !after_dot && self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            is_float = true;
            self.pos += 1;
            self.digits();
        } else if !after_dot
            && self.peek(0) == b'.'
            && !matches!(self.peek(1), b'.' | b'_' | b'a'..=b'z' | b'A'..=b'Z')
        {
            // `1.` with nothing after the point.
            self.pos += 1;
            self.push(FLOAT, start);
            let span = self.span(start);
            let text = &self.text[start..self.pos];
            self.error(
                "E0110",
                span,
                format!("float literal `{text}` needs a digit after the point"),
            )
            .label("write a digit after `.`")
            .fix_edit(
                Safety::Safe,
                format!("write `{text}0`"),
                span,
                format!("{text}0"),
            );
            return;
        }
        if !after_dot && matches!(self.peek(0), b'e' | b'E') {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.peek(0), b'+' | b'-') {
                self.pos += 1;
            }
            if self.peek(0).is_ascii_digit() {
                is_float = true;
                self.digits();
            } else {
                self.pos = save;
            }
        }
        self.push(if is_float { FLOAT } else { INT }, start);
        let text = &self.text[start..self.pos];
        if !is_float
            && text.len() > 1
            && text.starts_with('0')
            && text[1..].starts_with(|c: char| c.is_ascii_digit())
        {
            let span = self.span(start);
            let trimmed = text.trim_start_matches(['0', '_']);
            let decimal = if trimmed.is_empty() { "0" } else { trimmed };
            self.error(
                "E0102",
                span,
                format!("integer literal `{text}` has a leading zero"),
            )
            .label("leading zero")
            .note("Vow has no implicit octal literals; write `0o` for octal")
            .fix_edit(
                Safety::Safe,
                format!("write the decimal `{decimal}`"),
                span,
                decimal.to_string(),
            )
            .fix_edit(
                Safety::Suggestion,
                format!("write the octal `0o{decimal}`"),
                span,
                format!("0o{decimal}"),
            );
        }
    }

    fn digits(&mut self) {
        while self.peek(0).is_ascii_digit() || self.peek(0) == b'_' {
            self.pos += 1;
        }
    }

    fn ident(&mut self) {
        let start = self.pos;
        while self.peek(0).is_ascii_alphanumeric() || self.peek(0) == b'_' {
            self.pos += 1;
        }
        // An identifier running into non-ASCII letters is one error token.
        if self.peek(0) >= 0x80 {
            if let Some(ch) = self.text[self.pos..].chars().next() {
                if ch.is_alphabetic() {
                    while let Some(n) = self.text[self.pos..].chars().next() {
                        if n.is_alphanumeric() || n == '_' {
                            self.pos += n.len_utf8();
                        } else {
                            break;
                        }
                    }
                    self.push(ERROR_TOKEN, start);
                    let name = &self.text[start..self.pos];
                    self.error(
                        "E0101",
                        self.span(start),
                        format!("identifier `{name}` uses non-ASCII letters"),
                    )
                    .label("identifiers may use only ASCII letters, digits and `_`");
                    return;
                }
            }
        }
        let text = &self.text[start..self.pos];
        let kind = SyntaxKind::keyword(text).unwrap_or(IDENT);
        self.push(kind, start);
    }

    fn punct(&mut self, start: usize) {
        let three = [self.peek(0), self.peek(1), self.peek(2)];
        let (kind, n) = match three {
            [b'<', b'<', b'='] => (SHLEQ, 3),
            [b'>', b'>', b'='] => (SHREQ, 3),
            [b'.', b'.', b'='] => (DOT2EQ, 3),
            [b'<', b'<', _] => (SHL, 2),
            [b'>', b'>', _] => (SHR, 2),
            [b'=', b'=', _] => (EQ2, 2),
            [b'!', b'=', _] => (NEQ, 2),
            [b'<', b'=', _] => (LTEQ, 2),
            [b'>', b'=', _] => (GTEQ, 2),
            [b'&', b'&', _] => (AMP2, 2),
            [b'|', b'|', _] => (PIPE2, 2),
            [b'+', b'=', _] => (PLUSEQ, 2),
            [b'-', b'=', _] => (MINUSEQ, 2),
            [b'*', b'=', _] => (STAREQ, 2),
            [b'/', b'=', _] => (SLASHEQ, 2),
            [b'%', b'=', _] => (PERCENTEQ, 2),
            [b'&', b'=', _] => (AMPEQ, 2),
            [b'|', b'=', _] => (PIPEEQ, 2),
            [b'^', b'=', _] => (CARETEQ, 2),
            [b'.', b'.', _] => (DOT2, 2),
            [b'=', b'>', _] => (FAT_ARROW, 2),
            [b'-', b'>', _] => (THIN_ARROW, 2),
            [b'+', b'+', _] => (PLUS2, 2),
            [b'-', b'-', _] => (MINUS2, 2),
            [b'+', ..] => (PLUS, 1),
            [b'-', ..] => (MINUS, 1),
            [b'*', ..] => (STAR, 1),
            [b'/', ..] => (SLASH, 1),
            [b'%', ..] => (PERCENT, 1),
            [b'&', ..] => (AMP, 1),
            [b'|', ..] => (PIPE, 1),
            [b'^', ..] => (CARET, 1),
            [b'!', ..] => (BANG, 1),
            [b'<', ..] => (LT, 1),
            [b'>', ..] => (GT, 1),
            [b'=', ..] => (EQ, 1),
            [b'.', ..] => (DOT, 1),
            [b',', ..] => (COMMA, 1),
            [b':', ..] => (COLON, 1),
            [b';', ..] => (SEMI, 1),
            [b'?', ..] => (QUESTION, 1),
            [b'@', ..] => (AT, 1),
            [b'(', ..] => (L_PAREN, 1),
            [b')', ..] => (R_PAREN, 1),
            [b'[', ..] => (L_BRACK, 1),
            [b']', ..] => (R_BRACK, 1),
            _ => {
                self.pos += 1;
                self.push(ERROR_TOKEN, start);
                let ch = self.text[start..self.pos].to_string();
                let d = self
                    .error(
                        "E0101",
                        self.span(start),
                        format!("unexpected character `{ch}`"),
                    )
                    .label("not part of Vow's syntax");
                if ch == "#" {
                    d.notes.push("comments start with `//`".into());
                } else if ch == "`" {
                    d.notes.push("strings use double quotes".into());
                }
                return;
            }
        };
        self.pos += n;
        self.push(kind, start);
    }
}

/// The blanks at the start of the line holding `offset`.
fn line_indent(text: &str, offset: usize) -> &str {
    let line_start = text[..offset].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line = &text[line_start..offset];
    let n = line.len() - line.trim_start_matches([' ', '\t']).len();
    &line[..n]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<SyntaxKind> {
        lex(text)
            .tokens
            .into_iter()
            .map(|t| t.kind)
            .filter(|k| *k != WHITESPACE)
            .collect()
    }

    #[test]
    fn tokens_cover_every_byte() {
        let text = "fn main() { print(\"a {x + 1} b\") } // c\r\n";
        let l = lex(text);
        let total: u32 = l.tokens.iter().map(|t| t.len).sum();
        assert_eq!(total as usize, text.len());
        assert!(l.errors.is_empty());
    }

    #[test]
    fn interpolation_pieces() {
        assert_eq!(
            kinds("\"a{b}c\""),
            vec![
                STRING_START,
                STRING_TEXT,
                INTERP_START,
                IDENT,
                INTERP_END,
                STRING_TEXT,
                STRING_END
            ]
        );
        // Nested braces and strings inside an interpolation.
        assert_eq!(
            kinds("\"{ {\"k\": 1} }\""),
            vec![
                STRING_START,
                INTERP_START,
                L_BRACE,
                STRING_START,
                STRING_TEXT,
                STRING_END,
                COLON,
                INT,
                R_BRACE,
                INTERP_END,
                STRING_END
            ]
        );
        // Escaped braces are text.
        assert_eq!(
            kinds("\"\\{x\\}\""),
            vec![STRING_START, STRING_TEXT, STRING_END]
        );
    }

    #[test]
    fn numbers() {
        assert_eq!(
            kinds("1.5 1e9 1..2 1.abs() t.0.1"),
            vec![
                FLOAT, FLOAT, INT, DOT2, INT, INT, DOT, IDENT, L_PAREN, R_PAREN, IDENT, DOT, INT,
                DOT, INT
            ]
        );
        assert_eq!(lex("007").errors[0].code, "E0102");
        assert_eq!(lex("0x1F 0b101 1_000").errors.len(), 0);
    }

    #[test]
    fn string_errors_do_not_cascade() {
        let l = lex("let a = \"open\nlet b = 1\n");
        assert_eq!(l.errors.len(), 1);
        assert_eq!(l.errors[0].code, "E0104");
        assert_eq!(lex("\"bad \\q\"").errors[0].code, "E0105");
        assert_eq!(lex("\"{x:>5}\"").errors[0].code, "E0106");
        assert_eq!(lex("\"{}\"").errors[0].code, "E0106");
        assert_eq!(lex("'a'").errors[0].code, "E0103");
    }
}

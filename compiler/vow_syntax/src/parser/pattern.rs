//! Patterns (spec chapter 5).

use super::expr::{literal_token, string};
use super::Parser;
use crate::SyntaxKind::*;

pub(crate) fn pattern(p: &mut Parser) {
    let cp = p.checkpoint();
    alternative(p);
    if p.at(PIPE) {
        p.start_at(cp, OR_PAT);
        while p.eat(PIPE) {
            alternative(p);
        }
        p.finish();
    }
}

/// Whether the current token can start a pattern.
pub(crate) fn at_pattern_start(p: &Parser) -> bool {
    matches!(
        p.current(),
        IDENT
            | INT
            | FLOAT
            | STRING_START
            | RAW_STRING
            | QUOTE_STRING
            | TRUE_KW
            | FALSE_KW
            | MINUS
            | L_PAREN
            | L_BRACK
            | VAR_KW
            | DOT2
            | SELF_TYPE_KW
    )
}

/// A pattern without `|` alternatives.
pub(crate) fn single_pattern(p: &mut Parser) {
    alternative(p);
}

fn alternative(p: &mut Parser) {
    if !p.enter() {
        return;
    }
    alternative_inner(p);
    p.leave();
}

fn alternative_inner(p: &mut Parser) {
    match p.current() {
        IDENT if p.current_text() == "_" => {
            p.start(WILDCARD_PAT);
            p.bump();
            p.finish();
        }
        VAR_KW => {
            p.start(BIND_PAT);
            p.bump();
            if !p.eat(IDENT) {
                p.expected("a name after `var`");
            }
            p.finish();
        }
        IDENT | SELF_TYPE_KW => path_pattern(p),
        INT | FLOAT | STRING_START | RAW_STRING | QUOTE_STRING | TRUE_KW | FALSE_KW | MINUS => {
            let cp = p.checkpoint();
            p.start(LITERAL_PAT);
            if p.at(MINUS) {
                p.bump();
            }
            pattern_literal(p);
            p.finish();
            if p.at(DOT2EQ) || p.at(DOT2) {
                p.start_at(cp, RANGE_PAT);
                p.bump();
                p.start(LITERAL_PAT);
                if p.at(MINUS) {
                    p.bump();
                }
                pattern_literal(p);
                p.finish();
                p.finish();
            }
        }
        L_PAREN => {
            let cp = p.checkpoint();
            p.bump();
            if p.at(R_PAREN) {
                p.bump();
                p.start_at(cp, UNIT_PAT);
                p.finish();
                return;
            }
            p.start_at(cp, TUPLE_PAT);
            loop {
                pattern(p);
                if !p.eat(COMMA) || p.at(R_PAREN) {
                    break;
                }
            }
            p.expect(R_PAREN, "`)` to close the tuple pattern");
            p.finish();
        }
        L_BRACK => {
            p.start(LIST_PAT);
            p.bump();
            while !p.at(R_BRACK) && !p.at(EOF) {
                if !p.tick() {
                    break;
                }
                if p.at(DOT2) {
                    p.start(REST_PAT);
                    p.bump();
                    if p.at(IDENT) && !p.nth_at(1, L_PAREN) {
                        p.bump();
                    }
                    p.finish();
                } else {
                    pattern(p);
                }
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.expect(R_BRACK, "`]` to close the list pattern");
            p.finish();
        }
        DOT2 => {
            p.start(REST_PAT);
            p.bump();
            p.finish();
        }
        _ => {
            p.expected("a pattern");
            if !matches!(
                p.current(),
                NEWLINE | EOF | R_PAREN | R_BRACK | R_BRACE | COMMA | EQ | FAT_ARROW | L_BRACE
            ) {
                p.bump_error();
            }
        }
    }
}

fn pattern_literal(p: &mut Parser) {
    match p.current() {
        INT | FLOAT | TRUE_KW | FALSE_KW => literal_token(p),
        STRING_START | RAW_STRING | QUOTE_STRING => string(p),
        _ => p.expected("a literal"),
    }
}

/// A binding, a binding with `@`, or a path: unit variant, constant,
/// variant with fields, or struct pattern.
fn path_pattern(p: &mut Parser) {
    let single = p.at(IDENT) && !p.nth_at(1, DOT);
    let lowercase = p
        .current_text()
        .starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    if single && lowercase && !p.nth_at(1, L_PAREN) && !p.nth_at(1, L_BRACE) {
        if p.nth_at(1, AT) {
            p.start(AT_PAT);
            p.bump();
            p.bump();
            alternative(p);
            p.finish();
        } else {
            p.start(BIND_PAT);
            p.bump();
            p.finish();
        }
        return;
    }
    let cp = p.checkpoint();
    p.start(PATH);
    loop {
        p.start(PATH_SEGMENT);
        p.bump();
        p.finish();
        if p.at(DOT) && p.nth_at(1, IDENT) {
            p.bump();
        } else {
            break;
        }
    }
    p.finish();
    if p.at(L_PAREN) {
        p.start_at(cp, VARIANT_PAT);
        p.bump();
        while !p.at(R_PAREN) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            pattern(p);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_PAREN, "`)` to close the variant's fields");
        p.finish();
    } else if p.at(L_BRACE) && !p.no_struct_pattern() {
        p.start_at(cp, STRUCT_PAT);
        p.bump();
        loop {
            p.eat_newlines();
            if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
                break;
            }
            if p.at(DOT2) {
                p.start(REST_PAT);
                p.bump();
                p.finish();
            } else {
                p.start(STRUCT_PAT_FIELD);
                if p.at(VAR_KW) {
                    p.bump();
                }
                if p.at(IDENT) {
                    p.bump();
                } else {
                    p.expected("a field name");
                }
                if p.eat(COLON) {
                    pattern(p);
                }
                p.finish();
            }
            if !p.eat(COMMA) {
                break;
            }
        }
        p.eat_newlines();
        p.expect(R_BRACE, "`}` to close the struct pattern");
        p.finish();
    } else {
        p.start_at(cp, PATH_PAT);
        p.finish();
    }
}

impl Parser<'_> {
    /// In a `for` pattern or `if let` before the block, `Name {` is not a
    /// struct pattern unless a field follows.
    fn no_struct_pattern(&self) -> bool {
        self.no_struct
            && !(self.nth_at(1, IDENT) && matches!(self.nth(2), COLON | COMMA | R_BRACE))
            && !self.nth_at(1, DOT2)
    }
}

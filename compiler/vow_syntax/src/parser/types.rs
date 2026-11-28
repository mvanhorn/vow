//! Types (spec chapter 2), generic parameters and bounds (spec 7.1, 7.2).

use vow_diag::{Safety, Span};

use super::{DiagExt, Parser};
use crate::SyntaxKind::*;

/// Tokens that can start a type.
pub(crate) fn at_type_start(p: &Parser) -> bool {
    matches!(
        p.current(),
        IDENT | SELF_TYPE_KW | L_BRACK | L_PAREN | FN_KW | ANY_KW | L_BRACE | AMP | STAR
    )
}

pub(crate) fn ty(p: &mut Parser) {
    if !p.enter() {
        return;
    }
    ty_inner(p);
    p.leave();
}

fn ty_inner(p: &mut Parser) {
    let cp = p.checkpoint();
    base_type(p);
    while p.at(QUESTION) {
        p.start_at(cp, OPTION_TYPE);
        p.bump();
        p.finish();
    }
}

fn base_type(p: &mut Parser) {
    match p.current() {
        IDENT | SELF_TYPE_KW => path_type(p),
        L_BRACK => {
            p.start(LIST_TYPE);
            p.bump();
            ty(p);
            p.expect(R_BRACK, "`]` to close the list type");
            p.finish();
        }
        L_PAREN => {
            let cp = p.checkpoint();
            p.bump();
            if p.at(R_PAREN) {
                p.bump();
                p.start_at(cp, UNIT_TYPE);
                p.finish();
                return;
            }
            p.start_at(cp, TUPLE_TYPE);
            loop {
                ty(p);
                if !p.eat(COMMA) || p.at(R_PAREN) {
                    break;
                }
            }
            p.expect(R_PAREN, "`)` to close the tuple type");
            p.finish();
        }
        FN_KW => fn_type(p),
        ANY_KW => {
            p.start(ANY_TYPE);
            p.bump();
            if p.at(IDENT) {
                path_type(p);
            } else {
                p.expected("an interface name after `any`");
            }
            p.finish();
        }
        L_BRACE => {
            // `{K: V}` as a type (E0116).
            let start = p.current_span();
            p.start(MAP_TYPE);
            p.bump();
            let k0 = p.current_span().start;
            ty(p);
            let k = p.text_of(p.since(k0)).to_string();
            let mut v = String::new();
            if p.eat(COLON) {
                let v0 = p.current_span().start;
                ty(p);
                v = p.text_of(p.since(v0)).to_string();
            }
            let closed = p.eat(R_BRACE);
            p.finish();
            let span = start.cover(Span::at(p.prev_end()));
            let d = p
                .error("E0116", span, "map types are written `Map[K, V]`")
                .label("not a type")
                .note("`{...}` is a map value; its type is `Map[K, V]`");
            if closed && !v.is_empty() {
                let fixed = format!("Map[{k}, {v}]");
                d.fix_edit(Safety::Safe, format!("write `{fixed}`"), span, fixed);
            }
        }
        AMP | STAR => {
            // `&T`, `*T`, `&mut T` (E0118).
            let start = p.current_span();
            p.start(PATH_TYPE);
            p.bump();
            if p.at_word("mut") {
                p.bump();
            }
            let inner = p.current_span().start;
            ty(p);
            p.finish();
            let span = start.cover(Span::at(p.prev_end()));
            let inner_text = p.text_of(p.since(inner)).to_string();
            p.error("E0118", span, "references and pointers do not exist in Vow")
                .label("not a type")
                .note("every type is a value; to let a function change a caller's variable, declare the parameter `inout` (spec 3.4)")
                .fix_edit(Safety::Suggestion, format!("write `{inner_text}`"), span, inner_text);
        }
        _ => {
            p.expected("a type");
            if !matches!(
                p.current(),
                NEWLINE | EOF | R_PAREN | R_BRACK | R_BRACE | COMMA | EQ | L_BRACE
            ) {
                p.bump_error();
            }
        }
    }
}

/// `Name`, `module.Name`, `T.Item`, with optional `[Args]`.
fn path_type(p: &mut Parser) {
    p.start(PATH_TYPE);
    let start = p.current_span();
    p.start(PATH);
    loop {
        p.start(PATH_SEGMENT);
        p.bump(); // IDENT or Self
        p.finish();
        if p.at(DOT) && p.nth_at(1, IDENT) {
            p.bump();
        } else {
            break;
        }
    }
    p.finish();
    if p.at(L_BRACK) {
        type_args(p);
    } else if p.at(LT) && !p.newline_before() {
        angle_type_args(p, start);
    }
    p.finish();
}

pub(crate) fn type_args(p: &mut Parser) {
    p.start(TYPE_ARGS);
    p.bump(); // [
    while !p.at(R_BRACK) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        if p.at(IDENT) && p.nth_at(1, EQ) {
            p.start(ASSOC_BINDING);
            p.bump();
            p.bump();
            ty(p);
            p.finish();
        } else {
            ty(p);
        }
        if !p.eat(COMMA) {
            break;
        }
    }
    p.expect(R_BRACK, "`]` to close the type arguments");
    p.finish();
}

/// `List<Int>` (E0117), or `Map<K, V>` (E0116).
fn angle_type_args(p: &mut Parser, start: Span) {
    let name = p.text_of(p.since(start.start)).to_string();
    p.start(TYPE_ARGS);
    let lt = p.current_span();
    p.bump();
    let mut args: Vec<String> = Vec::new();
    while !p.at(GT) && !p.at(EOF) && !p.at(NEWLINE) {
        if !p.tick() {
            break;
        }
        let a0 = p.current_span().start;
        ty(p);
        args.push(p.text_of(p.since(a0)).to_string());
        if !p.eat(COMMA) {
            break;
        }
    }
    let gt = p.current_span();
    let closed = p.eat(GT);
    p.finish();
    let span = start.cover(Span::at(p.prev_end()));
    let base = match name.as_str() {
        "Vec" | "Array" | "ArrayList" => "List".to_string(),
        "HashMap" | "Dict" | "Dictionary" => "Map".to_string(),
        "HashSet" => "Set".to_string(),
        _ => name.clone(),
    };
    let fixed = if base == "List" && args.len() == 1 {
        format!("[{}]", args[0])
    } else {
        format!("{base}[{}]", args.join(", "))
    };
    let code = if base == "Map" { "E0116" } else { "E0117" };
    let d = p
        .error(
            code,
            span,
            format!("type arguments use square brackets: `{fixed}`"),
        )
        .label("angle brackets")
        .note("Vow writes generics with `[` and `]`: `Map[Str, Int]`, `[Int]`");
    if closed {
        d.fix_edit(Safety::Safe, format!("write `{fixed}`"), span, fixed);
    }
    let _ = (lt, gt);
}

fn fn_type(p: &mut Parser) {
    p.start(FN_TYPE);
    p.bump(); // fn
    if p.expect(L_PAREN, "`(` and the parameter types") {
        while !p.at(R_PAREN) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            p.start(FN_TYPE_PARAM);
            p.eat(INOUT_KW);
            // An optional label: `fn(x: Int)`.
            if p.at(IDENT) && p.nth_at(1, COLON) {
                p.bump();
                p.bump();
            }
            ty(p);
            p.finish();
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_PAREN, "`)` to close the parameter types");
    }
    if p.at(THIN_ARROW) {
        p.start(RET_TYPE);
        p.bump();
        ty(p);
        p.finish();
    }
    if p.at(USES_KW) {
        super::items::effects(p);
    }
    p.finish();
}

/// `[T, U: Eq + Hash]`, or `<T>` (E0117).
pub(crate) fn generic_params(p: &mut Parser) {
    p.start(GENERIC_PARAMS);
    let angle = p.at(LT);
    let open = p.current_span();
    p.bump();
    let close = if angle { GT } else { R_BRACK };
    let mut names: Vec<String> = Vec::new();
    while !p.at(close) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        p.start(GENERIC_PARAM);
        let n0 = p.current_span().start;
        if p.at(IDENT) {
            p.bump();
        } else {
            p.expected("a type parameter name");
        }
        if p.at(COLON) {
            p.start(BOUNDS);
            p.bump();
            bounds_list(p);
            p.finish();
        }
        names.push(p.text_of(p.since(n0)).to_string());
        p.finish();
        if !p.eat(COMMA) {
            break;
        }
    }
    let closed = p.eat(close);
    if !closed {
        p.expected(if angle {
            "`>`"
        } else {
            "`]` to close the type parameters"
        });
    }
    p.finish();
    if angle {
        let span = open.cover(Span::at(p.prev_end()));
        let fixed = format!("[{}]", names.join(", "));
        let d = p
            .error(
                "E0117",
                span,
                format!("type parameters use square brackets: `{fixed}`"),
            )
            .label("angle brackets")
            .note("Vow writes generics with `[` and `]`: `fn first[T](xs: [T]) -> T?`");
        if closed {
            d.fix_edit(Safety::Safe, format!("write `{fixed}`"), span, fixed);
        }
    }
}

/// `Eq + Hash` after a `:`, the `:` already consumed.
fn bounds_list(p: &mut Parser) {
    loop {
        ty(p);
        if !p.eat(PLUS) {
            break;
        }
    }
}

/// A `BOUNDS` node's contents, used by `interface Name: A + B`.
pub(crate) fn bounds(p: &mut Parser) {
    p.start(BOUNDS);
    bounds_list(p);
    p.finish();
}

/// `where T: Show, I.Item == Int`.
pub(crate) fn where_clause(p: &mut Parser) {
    p.start(WHERE_CLAUSE);
    p.bump(); // where
    loop {
        p.start(WHERE_PRED);
        ty(p);
        if p.at(COLON) {
            p.start(BOUNDS);
            p.bump();
            bounds_list(p);
            p.finish();
        } else if p.eat(EQ2) {
            ty(p);
        } else {
            p.expected("`:` or `==` in the where clause");
        }
        p.finish();
        if !p.eat(COMMA) {
            break;
        }
    }
    p.finish();
    if p.at(NEWLINE) && p.nth(1) == L_BRACE {
        p.eat_newlines();
    }
}

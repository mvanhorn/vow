//! Items: the top level of a module (spec 6.1).

use vow_diag::Safety;

use super::expr::{block, expr};
use super::pattern::pattern;
use super::types::{bounds, generic_params, ty, where_clause};
use super::{DiagExt, Parser};
use crate::SyntaxKind::{self, *};

/// Words from other languages that start a function or type (E0123).
const FN_HABITS: &[&str] = &["def", "func", "function", "fun"];

pub(crate) fn source_file(p: &mut Parser) {
    p.start_root();
    let mut after_item = false;
    loop {
        p.eat_separators();
        if p.at(EOF) {
            break;
        }
        p.begin_statement();
        // Imports come first (11.3).
        if p.at(IMPORT_KW) {
            if after_item {
                let span = p.current_span();
                p.error("E0110", span, "imports come before other items")
                    .label("import after an item")
                    .note("a file starts with its imports, then its other items (11.3); move this import to the top");
            }
        } else if item_start(p) {
            after_item = true;
        }
        if !item(p) {
            // Not an item: report once and skip to the next line that could
            // start one.
            recover_top_level(p);
        }
    }
    // Trailing trivia.
    p.bump();
    p.finish();
}

fn item_start(p: &Parser) -> bool {
    match p.current() {
        FN_KW | STRUCT_KW | ENUM_KW | INTERFACE_KW | IMPL_KW | TYPE_KW | CONST_KW | IMPORT_KW
        | EXTERN_KW | TEST_KW | PUB_KW | AT | LET_KW | VAR_KW => true,
        IDENT => FN_HABITS.contains(&p.current_text()) || p.current_text() == "class",
        _ => false,
    }
}

fn recover_top_level(p: &mut Parser) {
    let found = p.describe_current();
    let span = p.current_span();
    p.error("E0110", span, format!("expected an item, found {found}"))
        .label("expected `fn`, `struct`, `enum`, `interface`, `impl`, `type`, `const`, `import` or `test`")
        .note("statements belong inside functions; a program starts at `fn main()`");
    p.start(ERROR);
    loop {
        p.bump();
        // Skip whole bracketed groups.
        if p.at(EOF) {
            break;
        }
        if p.newline_before() && item_start(p) {
            break;
        }
        if !p.tick() {
            break;
        }
    }
    p.finish();
}

/// One item. Returns false when the current token cannot start one.
pub(crate) fn item(p: &mut Parser) -> bool {
    if !item_start(p) {
        return false;
    }
    let cp = p.checkpoint();
    // Attributes and visibility are parsed into the item node.
    let mut attrs = false;
    while p.at(AT) {
        attribute(p);
        p.eat_newlines();
        attrs = true;
    }
    let _ = attrs;
    if p.at(PUB_KW) {
        visibility(p);
    }
    match p.current() {
        FN_KW => fn_item(p, cp, FnContext::Item),
        STRUCT_KW => struct_item(p, cp),
        ENUM_KW => enum_item(p, cp),
        INTERFACE_KW => interface_item(p, cp),
        IMPL_KW => impl_item(p, cp),
        TYPE_KW => type_alias(p, cp),
        CONST_KW => const_item(p, cp),
        IMPORT_KW => import_item(p, cp),
        EXTERN_KW => extern_item(p, cp),
        TEST_KW => test_item(p, cp),
        LET_KW | VAR_KW => top_level_var(p, cp),
        IDENT if FN_HABITS.contains(&p.current_text()) => {
            let span = p.current_span();
            let word = p.current_text();
            p.error(
                "E0123",
                span,
                format!("`{word}` is not a Vow keyword; functions are declared with `fn`"),
            )
            .label("write `fn`");
            p.safe_fix("replace with `fn`", span, "fn");
            fn_item(p, cp, FnContext::Item)
        }
        IDENT if p.current_text() == "class" => {
            let span = p.current_span();
            p.error(
                "E0123",
                span,
                "classes do not exist in Vow; declare a `struct` and put its methods in an `impl` block",
            )
            .label("write `struct`");
            p.safe_fix("replace with `struct`", span, "struct");
            struct_item(p, cp)
        }
        _ => {
            // Attributes or `pub` with nothing after them.
            p.start_at(cp, ERROR);
            p.expected("an item after the attribute or `pub`");
            p.finish();
        }
    }
    true
}

pub(crate) fn attribute(p: &mut Parser) {
    p.start(ATTRIBUTE);
    p.bump(); // @
    if p.at(IDENT) || p.current().is_keyword() {
        p.bump_as(IDENT);
    } else {
        p.expected("an attribute name after `@`");
    }
    if p.at(L_PAREN) {
        super::expr::arg_list(p);
    }
    p.finish();
}

fn visibility(p: &mut Parser) {
    p.start(VISIBILITY);
    p.bump(); // pub
    if p.at(L_PAREN) && p.nth_text(1) == "pkg" && p.nth_at(2, R_PAREN) {
        p.bump();
        p.bump();
        p.bump();
    }
    p.finish();
}

/// Where a function declaration appears, which decides whether it needs a
/// body.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FnContext {
    Item,
    Interface,
    Impl,
    Extern,
    /// Inside a block, where items are not allowed.
    Nested,
}

pub(crate) fn fn_item(p: &mut Parser, cp: crate::tree::Checkpoint, ctx: FnContext) {
    p.start_at(cp, FN);
    p.bump(); // fn (or a habit word)
    if p.at(IDENT) {
        p.bump();
    } else if p.is_std() && p.current().is_keyword() && p.nth_at(1, L_PAREN) {
        // The standard library names functions `any` and `var`.
        p.bump_as(IDENT);
    } else if p.current().is_keyword() && p.nth_at(1, L_PAREN) {
        let span = p.current_span();
        let word = p.current_text();
        p.error(
            "E0110",
            span,
            format!("`{word}` is a keyword and cannot name a function"),
        )
        .label("keyword")
        .note(format!("pick another name, such as `{word}_`"));
        p.bump_as(IDENT);
    } else {
        p.expected("a function name");
    }
    if p.at(L_BRACK) || p.at(LT) {
        generic_params(p);
    }
    if p.at(L_PAREN) {
        param_list(p);
    } else {
        p.expected("`(` to start the parameter list");
    }
    fn_tail(p, ctx);
    p.finish();
}

/// Return type, effects, contracts, where clause and body.
fn fn_tail(p: &mut Parser, ctx: FnContext) {
    if p.at(THIN_ARROW) {
        p.start(RET_TYPE);
        p.bump();
        ty(p);
        p.finish();
    } else if p.at(COLON) {
        // `fn f(): Int`, TypeScript style (E0114).
        let colon = p.current_span();
        p.error(
            "E0114",
            colon,
            "a return type is written after `->`, not `:`",
        )
        .label("write `->`");
        p.safe_fix("replace `:` with `->`", colon, "->");
        p.start(RET_TYPE);
        p.bump_as(THIN_ARROW);
        ty(p);
        p.finish();
    } else if (p.at(IDENT)
        && p.current_text()
            .starts_with(|c: char| c.is_ascii_uppercase()))
        || p.at(L_BRACK)
    {
        // `fn f() Int`.
        let span = p.current_span();
        p.error("E0114", span, "a return type needs `->` before it")
            .label("write `-> ` before the type");
        p.safe_fix("insert `->`", vow_diag::Span::at(span.start), "-> ");
        p.start(RET_TYPE);
        ty(p);
        p.finish();
    }
    if p.at(USES_KW) {
        effects(p);
    }
    while p.at(REQUIRES_KW) || p.at(ENSURES_KW) {
        p.start(CONTRACT);
        p.bump();
        let saved = p.no_struct;
        p.no_struct = true;
        expr(p);
        p.no_struct = saved;
        p.finish();
        p.eat_newlines_before_contract();
    }
    if p.at(WHERE_KW) {
        where_clause(p);
    }
    let body_optional = matches!(ctx, FnContext::Interface | FnContext::Extern) || p.is_std();
    // The body may start on the next line after contracts.
    if p.at(NEWLINE) && p.nth(1) == L_BRACE {
        p.eat_newlines();
    }
    if p.at(L_BRACE) {
        block(p);
    } else if !body_optional {
        if ctx == FnContext::Item && p.at(FAT_ARROW) {
            let span = p.current_span();
            p.error(
                "E0110",
                span,
                "a function body is a block in braces; `=>` is only for closures",
            )
            .label("write `{ ... }`");
            p.bump();
            expr(p);
        } else {
            p.expected("`{` to start the function body");
        }
    }
}

impl Parser<'_> {
    /// Newlines between contract clauses and before `where` or the body.
    fn eat_newlines_before_contract(&mut self) {
        if self.at(NEWLINE) && matches!(self.nth(1), REQUIRES_KW | ENSURES_KW | WHERE_KW) {
            self.eat_newlines();
        }
    }
}

pub(crate) fn effects(p: &mut Parser) {
    p.start(EFFECTS);
    p.bump(); // uses
    loop {
        if p.at(STAR) || p.at(IDENT) {
            p.bump();
        } else {
            p.expected("an effect name after `uses`");
            break;
        }
        if !(p.at(COMMA) && matches!(p.nth(1), STAR | IDENT)) {
            break;
        }
        // In a callback type the comma may introduce the next named parameter.
        if p.nth_at(1, IDENT) && matches!(p.nth(2), COLON | AT) {
            break;
        }
        p.bump();
    }
    p.finish();
}

pub(crate) fn param_list(p: &mut Parser) {
    p.start(PARAM_LIST);
    let open = p.current_span();
    p.bump(); // (
    let mut index = 0;
    let first = p.current_span().start;
    let mut comma: Option<u32> = None;
    while !p.at(R_PAREN) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        param(p, index, first, comma);
        index += 1;
        comma = Some(p.current_span().start);
        if !p.eat(COMMA) {
            break;
        }
    }
    if !p.eat(R_PAREN) {
        let found = p.describe_current();
        let span = p.current_span();
        p.error(
            "E0110",
            span,
            format!("expected `)` to close the parameter list, found {found}"),
        )
        .label("expected `)`")
        .secondary(open, "parameter list opened here");
        p.skip_until(&[R_PAREN, L_BRACE], true);
        p.eat(R_PAREN);
    }
    p.finish();
}

/// `first` is where the first parameter starts and `comma` where the comma
/// before this one is, for moving a misplaced `self` to the front.
fn param(p: &mut Parser, index: usize, first: u32, comma: Option<u32>) {
    // Attributes on parameters.
    while p.at(AT) {
        attribute(p);
    }
    let start = p.current_span();
    let is_inout = p.at(INOUT_KW);
    if p.at(SELF_KW) || (is_inout && p.nth_at(1, SELF_KW)) {
        p.start(SELF_PARAM);
        if is_inout {
            p.bump();
        }
        p.bump();
        if p.at(COLON) {
            p.bump();
            ty(p);
        }
        p.finish();
        if index > 0 {
            let span = start.cover(vow_diag::Span::at(p.prev_end()));
            let text = p.text_of(span).to_string();
            let d = p
                .error("E0112", span, "`self` must be the first parameter")
                .label("move `self` to the front")
                .note("a method's receiver comes first, so calls read `value.method(args)` (6.5)");
            if let Some(c) = comma {
                d.fixes.push(vow_diag::Fix {
                    message: format!("move `{text}` to the front"),
                    safety: vow_diag::Safety::Safe,
                    edits: vec![
                        vow_diag::Edit {
                            loc: vow_diag::Span::at(first),
                            text: format!("{text}, "),
                        },
                        vow_diag::Edit {
                            loc: vow_diag::Span::new(c, span.end),
                            text: String::new(),
                        },
                    ],
                });
            }
        }
        return;
    }
    p.start(PARAM);
    if is_inout {
        p.bump();
    }
    if p.at(IDENT) && p.nth_at(1, COLON) {
        p.bump();
    } else {
        // A pattern parameter, or a name with no type.
        pattern(p);
    }
    if p.at(COLON) {
        p.bump();
        ty(p);
    } else if matches!(p.current(), COMMA | R_PAREN) {
        let span = start.cover(vow_diag::Span::at(p.prev_end()));
        let name = p.text_of(span).to_string();
        p.error("E0113", span, format!("parameter `{name}` has no type"))
            .label("add `: Type`")
            .note("every parameter of a function declaration has a written type (spec 2.15)");
    } else {
        p.expected("`:` and the parameter's type");
    }
    p.finish();
}

fn struct_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, STRUCT);
    p.bump(); // struct
    if p.at(IDENT) {
        p.bump();
    } else {
        p.expected("a struct name");
    }
    if p.at(L_BRACK) || p.at(LT) {
        generic_params(p);
    }
    if p.at(L_BRACE) {
        field_list(p);
    } else if p.at(L_PAREN) {
        let span = p.current_span();
        p.error(
            "E0110",
            span,
            "structs have named fields in braces: `struct Point { x: Int, y: Int }`",
        )
        .label("expected `{`");
        p.skip_until(&[], true);
    } else {
        p.expected("`{` and the struct's fields");
    }
    p.finish();
}

fn field_list(p: &mut Parser) {
    p.start(FIELD_LIST);
    let open = p.current_span();
    p.bump(); // {
    loop {
        p.eat_newlines();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        p.start(FIELD);
        while p.at(AT) {
            attribute(p);
            p.eat_newlines();
        }
        if p.at(PUB_KW) {
            visibility(p);
        }
        if p.at(IDENT) {
            let name_span = p.current_span();
            p.bump();
            if p.eat(COLON) {
                ty(p);
            } else {
                let name = p.text_of(name_span).to_string();
                p.error("E0113", name_span, format!("field `{name}` has no type"))
                    .label("add `: Type`");
            }
        } else {
            p.expected("a field name");
            p.skip_until(&[COMMA, R_BRACE], true);
        }
        p.finish();
        if !p.eat(COMMA) {
            p.eat_newlines();
            if !p.at(R_BRACE) && !p.at(EOF) && !p.at(IDENT) && !p.at(PUB_KW) {
                p.expected("`,` or `}` after the field");
                p.skip_until(&[COMMA, R_BRACE], false);
                p.eat(COMMA);
            }
        }
    }
    close_brace(p, open, "field list");
    p.finish();
}

pub(crate) fn close_brace(p: &mut Parser, open: vow_diag::Span, what: &str) {
    if !p.eat(R_BRACE) {
        if p.at(EOF) {
            p.unclosed(open, what);
        } else {
            p.expected("`}`");
            p.skip_until(&[R_BRACE], false);
            p.eat(R_BRACE);
        }
    }
}

fn enum_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, ENUM);
    p.bump(); // enum
    if p.at(IDENT) {
        p.bump();
    } else {
        p.expected("an enum name");
    }
    if p.at(L_BRACK) || p.at(LT) {
        generic_params(p);
    }
    if !p.at(L_BRACE) {
        p.expected("`{` and the enum's variants");
        p.finish();
        return;
    }
    p.start(VARIANT_LIST);
    let open = p.current_span();
    p.bump();
    loop {
        p.eat_newlines();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        variant(p);
        if !p.eat(COMMA) {
            p.eat_newlines();
            if !p.at(R_BRACE) && !p.at(EOF) && !p.at(IDENT) {
                p.expected("`,` or `}` after the variant");
                p.skip_until(&[COMMA, R_BRACE], false);
                p.eat(COMMA);
            }
        }
    }
    close_brace(p, open, "enum");
    p.finish();
    p.finish();
}

fn variant(p: &mut Parser) {
    p.start(VARIANT);
    while p.at(AT) {
        attribute(p);
        p.eat_newlines();
    }
    if p.at(IDENT) {
        p.bump();
    } else {
        p.expected("a variant name");
        p.skip_until(&[COMMA, R_BRACE], true);
        p.finish();
        return;
    }
    if p.at(L_PAREN) {
        // Positional fields: a tuple type list.
        p.start(TUPLE_TYPE);
        p.bump();
        while !p.at(R_PAREN) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            ty(p);
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_PAREN, "`)` to close the variant's fields");
        p.finish();
    } else if p.at(L_BRACE) {
        // Named fields are not part of Vow (E0115).
        let open = p.current_span();
        let name_end = p.prev_end();
        let body_start = p.current_span().start;
        p.start(FIELD_LIST);
        p.bump();
        let mut types: Vec<String> = Vec::new();
        loop {
            p.eat_newlines();
            if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
                break;
            }
            p.start(FIELD);
            if p.at(IDENT) {
                p.bump();
            }
            if p.eat(COLON) {
                let t0 = p.current_span().start;
                ty(p);
                types.push(p.text_of(p.since(t0)).to_string());
            }
            p.finish();
            if !p.eat(COMMA) {
                break;
            }
        }
        p.eat_newlines();
        let closed = p.eat(R_BRACE);
        p.finish();
        let span = p.since(body_start);
        let d = p
            .error(
                "E0115",
                span,
                "enum variants have positional fields in parentheses, not named fields",
            )
            .label("named fields")
            .note(
                "use a struct for named fields, and carry it in the variant: `Circle(CircleData)`",
            );
        if closed {
            let fixed = format!("({})", types.join(", "));
            // `Circle { r: Float }` becomes `Circle(Float)`.
            let at = vow_diag::Span::new(name_end.min(span.start), span.end);
            d.fix_edit(Safety::Safe, format!("write `{fixed}`"), at, fixed);
        }
        let _ = open;
    }
    p.finish();
}

fn interface_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, INTERFACE);
    p.bump(); // interface
    if p.at(IDENT) {
        p.bump();
    } else {
        p.expected("an interface name");
    }
    if p.at(L_BRACK) || p.at(LT) {
        generic_params(p);
    }
    if p.at(COLON) {
        p.start(SUPER_INTERFACES);
        p.bump();
        bounds(p);
        p.finish();
    }
    if p.at(WHERE_KW) {
        where_clause(p);
    }
    if p.at(L_BRACE) {
        member_list(p, FnContext::Interface);
    } else {
        p.expected("`{` and the interface's methods");
    }
    p.finish();
}

fn impl_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, IMPL);
    p.bump(); // impl
    if p.at(L_BRACK) {
        generic_params(p);
    }
    ty(p);
    if p.at(FOR_KW) {
        p.bump();
        ty(p);
    }
    if p.at(WHERE_KW) {
        where_clause(p);
    }
    p.eat_newlines();
    if p.at(L_BRACE) {
        member_list(p, FnContext::Impl);
    } else {
        p.expected("`{` and the implementation's methods");
    }
    p.finish();
}

/// The `{ ... }` of an interface or impl: functions and associated types.
fn member_list(p: &mut Parser, ctx: FnContext) {
    p.start(ITEM_LIST);
    let open = p.current_span();
    p.bump();
    loop {
        p.eat_separators();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        let cp = p.checkpoint();
        while p.at(AT) {
            attribute(p);
            p.eat_newlines();
        }
        if p.at(PUB_KW) {
            visibility(p);
        }
        match p.current() {
            FN_KW => fn_item(p, cp, ctx),
            CONST_KW => const_item(p, cp),
            TYPE_KW => {
                p.start_at(cp, ASSOC_TYPE);
                p.bump();
                if p.at(IDENT) {
                    p.bump();
                } else {
                    p.expected("an associated type name");
                }
                if p.at(COLON) {
                    p.start(BOUNDS);
                    p.bump();
                    bounds_inner(p);
                    p.finish();
                }
                if p.at(WHERE_KW) {
                    where_clause(p);
                }
                if p.eat(EQ) {
                    ty(p);
                }
                p.finish();
            }
            IDENT if FN_HABITS.contains(&p.current_text()) => {
                let span = p.current_span();
                let word = p.current_text();
                p.error(
                    "E0123",
                    span,
                    format!("`{word}` is not a Vow keyword; methods are declared with `fn`"),
                )
                .label("write `fn`");
                p.safe_fix("replace with `fn`", span, "fn");
                fn_item(p, cp, ctx);
            }
            _ => {
                p.start_at(cp, ERROR);
                let what = if ctx == FnContext::Interface {
                    "`fn` or `type` in the interface"
                } else {
                    "`fn` or `type` in the impl block"
                };
                p.expected(what);
                p.skip_until(&[R_BRACE, FN_KW], true);
                p.finish();
            }
        }
    }
    close_brace(p, open, "block");
    p.finish();
}

fn bounds_inner(p: &mut Parser) {
    loop {
        ty(p);
        if !p.eat(PLUS) {
            break;
        }
    }
}

fn type_alias(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, TYPE_ALIAS);
    p.bump(); // type
    if p.at(IDENT) {
        p.bump();
    } else {
        p.expected("a type name");
    }
    if p.at(L_BRACK) || p.at(LT) {
        generic_params(p);
    }
    if p.eat(EQ) {
        ty(p);
    } else if !p.is_std() {
        p.expected("`=` and the aliased type");
    }
    p.finish();
}

fn const_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, CONST);
    p.bump(); // const
    let name_span = p.current_span();
    if p.at(IDENT) {
        p.bump();
    } else {
        p.expected("a constant name");
    }
    if p.eat(COLON) {
        ty(p);
    } else if p.at(EQ) {
        let name = p.text_of(name_span).to_string();
        p.error("E0113", name_span, format!("constant `{name}` has no type"))
            .label("add `: Type`")
            .note("constants have a written type: `const MAX: Int = 5`");
    }
    if p.eat(EQ) {
        expr(p);
    } else if !p.is_std() {
        p.expected("`=` and the constant's value");
    }
    p.finish();
}

fn import_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, IMPORT);
    p.bump(); // import
    p.start(PATH);
    loop {
        if p.at(IDENT) {
            p.start(PATH_SEGMENT);
            p.bump();
            p.finish();
        } else {
            p.expected("a module name");
            break;
        }
        if p.at(DOT) && p.nth_at(1, IDENT) {
            p.bump();
        } else {
            break;
        }
    }
    p.finish();
    if p.at(DOT) && p.nth_at(1, L_BRACE) {
        p.bump();
        p.start(IMPORT_LIST);
        let open = p.current_span();
        p.bump();
        loop {
            p.eat_newlines();
            if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
                break;
            }
            p.start(IMPORT_ITEM);
            if p.at(IDENT) {
                p.bump();
            } else {
                p.expected("a name to import");
            }
            if p.eat(AS_KW) && !p.eat(IDENT) {
                p.expected("a name after `as`");
            }
            p.finish();
            if !p.eat(COMMA) {
                break;
            }
        }
        p.eat_newlines();
        close_brace(p, open, "import list");
        p.finish();
    } else if p.eat(AS_KW) && !p.eat(IDENT) {
        p.expected("a name after `as`");
    }
    p.finish();
}

fn test_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, TEST);
    p.bump(); // test
    if p.at(STRING_START) || p.at(RAW_STRING) {
        super::expr::string(p);
    } else {
        p.expected("the test's name as a string");
    }
    if p.at(FOR_KW) {
        p.bump();
        if p.at(L_PAREN) {
            param_list(p);
        } else {
            p.expected("`(` and the property test's parameters");
        }
    }
    if p.at(THIN_ARROW) {
        p.start(RET_TYPE);
        p.bump();
        ty(p);
        p.finish();
    }
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.expected("`{` to start the test body");
    }
    p.finish();
}

fn extern_item(p: &mut Parser, cp: crate::tree::Checkpoint) {
    match p.nth(1) {
        L_BRACE => {
            p.start_at(cp, EXTERN_BLOCK);
            p.bump(); // extern
            member_list_extern(p);
            p.finish();
        }
        STRUCT_KW => {
            p.start_at(cp, EXTERN_STRUCT);
            p.bump(); // extern
            p.bump(); // struct
            if p.at(IDENT) {
                p.bump();
            } else {
                p.expected("a struct name");
            }
            if p.at(L_BRACE) {
                field_list(p);
            } else {
                p.expected("`{` and the struct's fields");
            }
            p.finish();
        }
        ENUM_KW => {
            p.start_at(cp, EXTERN_ENUM);
            p.bump();
            p.bump();
            if p.at(IDENT) {
                p.bump();
            } else {
                p.expected("an enum name");
            }
            if p.eat(COLON) {
                ty(p);
            }
            if p.at(L_BRACE) {
                let open = p.current_span();
                p.start(VARIANT_LIST);
                p.bump();
                loop {
                    p.eat_newlines();
                    if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
                        break;
                    }
                    p.start(EXTERN_ENUM_MEMBER);
                    if p.at(IDENT) {
                        p.bump();
                    } else {
                        p.expected("a member name");
                    }
                    if p.eat(EQ) {
                        expr(p);
                    }
                    p.finish();
                    if !p.eat(COMMA) {
                        break;
                    }
                }
                p.eat_newlines();
                close_brace(p, open, "enum");
                p.finish();
            }
            p.finish();
        }
        IDENT if p.nth_text(1) == "handle" => {
            p.start_at(cp, EXTERN_HANDLE);
            p.bump(); // extern
            p.bump(); // handle
            if p.at(IDENT) {
                p.bump();
            } else {
                p.expected("a handle name");
            }
            if p.eat(EQ) {
                ty(p);
            } else {
                p.expected("`=` and the wrapped pointer type");
            }
            if p.at_word("release") {
                p.bump();
                if !p.eat(IDENT) {
                    p.expected("the release function's name");
                }
            } else {
                p.expected("`release` and the release function's name");
            }
            p.finish();
        }
        _ => {
            p.start_at(cp, ERROR);
            p.bump();
            p.expected("`{`, `struct`, `enum` or `handle` after `extern`");
            p.skip_until(&[], true);
            p.finish();
        }
    }
}

fn member_list_extern(p: &mut Parser) {
    p.start(ITEM_LIST);
    let open = p.current_span();
    p.bump();
    loop {
        p.eat_separators();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        let cp = p.checkpoint();
        while p.at(AT) {
            attribute(p);
            p.eat_newlines();
        }
        if p.at(PUB_KW) {
            visibility(p);
        }
        if p.at(FN_KW) {
            fn_item(p, cp, FnContext::Extern);
        } else {
            p.start_at(cp, ERROR);
            p.expected("`fn` in the extern block");
            p.skip_until(&[R_BRACE], true);
            p.finish();
        }
    }
    close_brace(p, open, "extern block");
    p.finish();
}

/// `let` or `var` at the top level (E0111). Parsed as a statement so the
/// rest of the file is unaffected.
fn top_level_var(p: &mut Parser, cp: crate::tree::Checkpoint) {
    p.start_at(cp, TOP_LEVEL_VAR);
    let kw = p.current_span();
    let kw_text = p.current_text();
    super::expr::let_stmt(p);
    let end = p.prev_end();
    let span = vow_diag::Span::new(kw.start, end);
    let text = p.text_of(span).to_string();
    let d = p
        .error(
            "E0111",
            kw.cover(vow_diag::Span::at(end.min(kw.end + 1))),
            format!("a top-level `{kw_text}` would be a global variable, which Vow does not have"),
        )
        .label("not allowed at the top level")
        .note("use a constant, or pass the value as a parameter");
    if let Some(fixed) = const_from_var(&text) {
        d.fix_edit(Safety::Suggestion, "make it a constant", span, fixed);
    }
    p.finish();
}

/// `var counter = 0` as `const COUNTER: Int = 0`, when the type is clear.
fn const_from_var(text: &str) -> Option<String> {
    let rest = text
        .strip_prefix("var ")
        .or_else(|| text.strip_prefix("let "))?;
    let (lhs, value) = rest.split_once('=')?;
    let value = value.trim();
    let (name, ty) = match lhs.split_once(':') {
        Some((n, t)) => (n.trim(), t.trim().to_string()),
        None => {
            let ty = if value.parse::<i64>().is_ok() {
                "Int"
            } else if value.parse::<f64>().is_ok() {
                "Float"
            } else if value == "true" || value == "false" {
                "Bool"
            } else if value.starts_with('"') {
                "Str"
            } else {
                return None;
            };
            (lhs.trim(), ty.to_string())
        }
    };
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(format!(
        "const {}: {ty} = {value}",
        name.to_ascii_uppercase()
    ))
}

/// Whether a token can start an item, for recovery in blocks.
pub(crate) fn is_item_keyword(k: SyntaxKind) -> bool {
    matches!(
        k,
        STRUCT_KW | ENUM_KW | INTERFACE_KW | IMPL_KW | IMPORT_KW | CONST_KW | TEST_KW | EXTERN_KW
    )
}

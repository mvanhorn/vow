//! Blocks, statements and expressions (spec chapter 4).

use vow_diag::{Safety, Span};

use super::items::{close_brace, effects, is_item_keyword, FnContext};
use super::pattern::{at_pattern_start, pattern, single_pattern};
use super::types::{at_type_start, ty, type_args};
use super::{DiagExt, Parser};
use crate::SyntaxKind::{self, *};

const FN_HABITS: &[&str] = &["def", "func", "function", "fun"];
const NULL_HABITS: &[&str] = &["null", "nil", "undefined", "NULL"];

pub(crate) fn block(p: &mut Parser) {
    if !p.enter() {
        return;
    }
    let saved_guard = std::mem::replace(&mut p.in_guard, false);
    block_inner(p);
    p.in_guard = saved_guard;
    p.leave();
}

fn block_inner(p: &mut Parser) {
    p.start(BLOCK);
    let open = p.current_span();
    p.bump(); // {
    loop {
        p.eat_separators();
        if p.at(R_BRACE) || p.at(EOF) {
            break;
        }
        if !p.tick() {
            break;
        }
        let saved = p.begin_statement();
        statement(p);
        // A statement ends at a newline, `;` or the block's `}`.
        match p.current() {
            NEWLINE | SEMI | R_BRACE | EOF => {}
            _ => {
                let found = p.describe_current();
                let span = p.current_span();
                p.error(
                    "E0110",
                    span,
                    format!("expected a newline or `;` after the statement, found {found}"),
                )
                .label("unexpected here")
                .note("one statement per line, or separate them with `;`");
                p.skip_until(&[R_BRACE], true);
            }
        }
        p.stmt_start = saved;
    }
    if !p.eat(R_BRACE) {
        p.unclosed(open, "block");
    }
    p.finish();
}

fn statement(p: &mut Parser) {
    match p.current() {
        LET_KW | VAR_KW => let_stmt(p),
        FN_KW if p.nth_at(1, IDENT) => nested_item(p),
        k if is_item_keyword(k) => nested_item(p),
        IDENT if FN_HABITS.contains(&p.current_text()) && p.nth_at(1, IDENT) => nested_item(p),
        PLUS2 | MINUS2 => {
            // `++x` (E0120).
            let op = p.current_span();
            let op_kind = p.current();
            p.start(ASSIGN_STMT);
            p.bump();
            let t0 = p.current_span().start;
            expr(p);
            let target = p.text_of(p.since(t0)).to_string();
            p.finish();
            increment_error(p, op_kind, op.cover(Span::at(p.prev_end())), &target);
        }
        _ => {
            let cp = p.checkpoint();
            let start = p.current_span().start;
            expr(p);
            if p.current().is_assign_op() {
                p.start_at(cp, ASSIGN_STMT);
                p.bump();
                expr(p);
                p.finish();
            } else if (p.at(PLUS2) || p.at(MINUS2)) && !p.newline_before() {
                let op_kind = p.current();
                let target = p.text_of(p.since(start)).to_string();
                p.start_at(cp, ASSIGN_STMT);
                p.bump();
                p.finish();
                increment_error(p, op_kind, p.since(start), &target);
            } else {
                p.start_at(cp, EXPR_STMT);
                p.finish();
            }
        }
    }
}

fn increment_error(p: &mut Parser, op: SyntaxKind, span: Span, target: &str) {
    let (bad, good) = if op == PLUS2 {
        ("++", "+=")
    } else {
        ("--", "-=")
    };
    let fixed = format!("{target} {good} 1");
    p.error(
        "E0120",
        span,
        format!("the `{bad}` operator does not exist in Vow"),
    )
    .label(format!("write `{fixed}`"))
    .fix_edit(Safety::Safe, format!("write `{fixed}`"), span, fixed);
}

/// An item written inside a block. Functions and types live at the top
/// level of a module (spec 4.1).
fn nested_item(p: &mut Parser) {
    let cp = p.checkpoint();
    let span = p.current_span();
    let habit = p.at(IDENT);
    if habit {
        let word = p.current_text();
        p.error(
            "E0123",
            span,
            format!("`{word}` is not a Vow keyword; functions are declared with `fn`"),
        )
        .label("write `fn`")
        .note("functions are declared at the top level of a module (4.1); inside a body, use a closure: `let helper = fn() { ... }`")
        // Not safe here: `fn` inside a body is still an error.
        .fix_edit(Safety::Suggestion, "replace with `fn`", span, "fn");
        super::items::fn_item(p, cp, FnContext::Nested);
        // Reported once: the keyword is the problem, and fixing it leaves a
        // nested function, which the checker reports separately.
        return;
    }
    p.start_at(cp, NESTED_ITEM);
    let errors_before = p.has_error_in(span.start);
    if !super::items::item(p) {
        p.bump_error();
    }
    if !errors_before {
        p.error("E0110", span, "items are declared at the top level of a module, not inside a block")
            .label("move this to the top level")
            .note("a function can call any function of its module; closures (`fn(x) => ...`) are values inside blocks");
    }
    p.finish();
}

pub(crate) fn let_stmt(p: &mut Parser) {
    p.start(LET_STMT);
    let kw = p.current_span();
    p.bump(); // let or var
    if p.at_word("mut") && p.nth_at(1, IDENT) {
        let span = kw.cover(p.current_span());
        p.bump_as(ERROR_TOKEN);
        p.error("E0123", span, "`let mut` is written `var` in Vow")
            .label("write `var`")
            .fix_edit(Safety::Safe, "replace with `var`", span, "var");
    }
    if p.at(IDENT) && NULL_HABITS.contains(&p.current_text()) {
        let span = p.current_span();
        let word = p.current_text();
        p.error(
            "E0123",
            span,
            format!("`{word}` is reserved and cannot be a variable name"),
        )
        .label("reserved word");
    }
    pattern(p);
    if p.eat(COLON) {
        ty(p);
    }
    if p.eat(EQ) {
        expr(p);
    } else if p.at(FAT_ARROW) || p.at(COLON) {
        p.expected("`=`");
    }
    if p.at(ELSE_KW) {
        p.start(LET_ELSE);
        p.bump();
        if p.at(L_BRACE) {
            block(p);
        } else {
            p.expected("`{` after `else`");
        }
        p.finish();
    }
    p.finish();
}

pub(crate) fn expr(p: &mut Parser) {
    let key = std::mem::take(&mut p.map_key);
    expr_bp(p, 0);
    p.map_key = key;
}

/// Binding power of a binary operator, higher binding tighter (spec 4.3).
fn binary_bp(k: SyntaxKind) -> Option<u8> {
    Some(match k {
        DOT2 | DOT2EQ => 1,
        PIPE2 => 2,
        AMP2 => 3,
        EQ2 | NEQ | LT | LTEQ | GT | GTEQ => 4,
        PIPE => 5,
        CARET => 6,
        AMP => 7,
        SHL | SHR => 8,
        PLUS | MINUS => 9,
        STAR | SLASH | PERCENT => 10,
        _ => return None,
    })
}

fn is_comparison(k: SyntaxKind) -> bool {
    matches!(k, EQ2 | NEQ | LT | LTEQ | GT | GTEQ)
}

pub(crate) fn expr_bp(p: &mut Parser, min: u8) {
    if !p.enter() {
        return;
    }
    let depth = p.depth;
    expr_bp_inner(p, min);
    // Operator chains deepen the tree without recursing; undo them too.
    p.depth = depth;
    p.leave();
}

fn expr_bp_inner(p: &mut Parser, min: u8) {
    let cp = p.checkpoint();
    let start = p.current_span().start;
    if !unary(p) {
        return;
    }
    // The middle operand of the last comparison, for chained comparisons.
    let mut last_cmp: Option<(Span, Span)> = None;
    loop {
        let mut op = p.current();
        // `and` / `or` from other languages (E0122).
        if op == IDENT && !p.newline_before() && matches!(p.current_text(), "and" | "or") {
            let word = p.current_text();
            let (real, sym) = if word == "and" {
                (AMP2, "&&")
            } else {
                (PIPE2, "||")
            };
            let bp = binary_bp(real).unwrap();
            if bp < min {
                break;
            }
            if !deeper(p) {
                break;
            }
            let span = p.current_span();
            p.error("E0122", span, format!("`{word}` is written `{sym}` in Vow"))
                .label(format!("write `{sym}`"))
                .fix_edit(Safety::Safe, format!("replace with `{sym}`"), span, sym);
            p.start_at(cp, BIN_EXPR);
            p.bump_as(real);
            expr_bp(p, bp + 1);
            p.finish();
            continue;
        }
        if op == AS_KW {
            if !deeper(p) {
                break;
            }
            as_habit(p, cp, start);
            continue;
        }
        let Some(bp) = binary_bp(op) else { break };
        if bp < min {
            break;
        }
        // Each operator of a chain wraps the tree one level deeper.
        if !deeper(p) {
            break;
        }
        if op == PIPE && matches!(p.nth(1), PIPE) {
            op = PIPE;
        }
        if is_comparison(op) {
            if let Some((left_span, mid_span)) = last_cmp {
                // `a < b < c` (E0121).
                let mid = p.text_of(mid_span).to_string();
                let op_span = p.current_span();
                let insert = Span::at(op_span.start);
                p.error(
                    "E0121",
                    left_span.cover(op_span),
                    "comparisons do not chain",
                )
                .label(format!("compare `{mid}` again with `&&`"))
                .note("write each comparison separately and join them with `&&`")
                .fix_edit(
                    Safety::Safe,
                    format!("write `&& {mid}` before the second comparison"),
                    insert,
                    format!("&& {mid} "),
                );
            }
        }
        let lhs_span = p.since(start);
        p.start_at(
            cp,
            if matches!(op, DOT2 | DOT2EQ) {
                RANGE_EXPR
            } else {
                BIN_EXPR
            },
        );
        p.bump();
        let rhs_start = p.current_span().start;
        // Ranges and comparisons do not associate; left associativity for
        // the rest.
        expr_bp(p, bp + 1);
        p.finish();
        if is_comparison(op) {
            last_cmp = Some((lhs_span, p.since(rhs_start)));
        } else {
            last_cmp = None;
        }
        if matches!(op, DOT2 | DOT2EQ) {
            break;
        }
    }
}

/// `x as Float` (E0123): Vow converts with methods.
/// Counts one more level for a node that wraps the tree built so far, as each
/// operator of a chain and each postfix call, index or field does. When the
/// limit is reached, reports E0110, skips the rest of the chain and returns
/// false. The caller restores the depth when the chain ends.
fn deeper(p: &mut Parser) -> bool {
    if p.depth >= super::MAX_NESTING {
        p.too_deep();
        p.skip_until(&[COMMA, SEMI, R_PAREN, R_BRACK, R_BRACE], true);
        return false;
    }
    p.depth += 1;
    true
}

fn as_habit(p: &mut Parser, cp: crate::tree::Checkpoint, start: u32) {
    let as_span = p.current_span();
    p.start_at(cp, BIN_EXPR);
    p.bump();
    let t0 = p.current_span().start;
    if at_type_start(p) {
        ty(p);
    } else {
        p.expected("a type after `as`");
    }
    p.finish();
    let ty_text = p.text_of(p.since(t0)).to_string();
    let method = conversion_method(&ty_text);
    let span = as_span.cover(Span::at(p.prev_end()));
    // Replace ` as T`, with the spaces before `as`, by `.to_t()`.
    let before = p.text_of(Span::new(start, as_span.start));
    let trailing = (before.len() - before.trim_end().len()) as u32;
    let fix_span = Span::new(as_span.start - trailing, span.end);
    p.error("E0123", span, format!("`as` casts do not exist in Vow; convert with `.{method}()`"))
        .label(format!("write `.{method}()`"))
        .note("conversions are explicit methods: `to_float()`, `to_int()`, `to_int32()` and so on (spec 2.2)")
        .fix_edit(Safety::Safe, format!("write `.{method}()`"), fix_span, format!(".{method}()"));
}

/// The conversion method that replaces `as T`.
pub fn conversion_method(ty: &str) -> String {
    match ty.trim() {
        "Float" | "Float64" | "f64" | "double" => "to_float".to_string(),
        "Float32" | "f32" | "float" => "to_float32".to_string(),
        "Str" | "String" | "str" => "to_str".to_string(),
        "Int" | "Int64" | "i64" | "int" | "usize" | "isize" => "to_int".to_string(),
        "Byte" | "UInt8" | "u8" => "to_uint8".to_string(),
        "i32" => "to_int32".to_string(),
        "u32" => "to_uint32".to_string(),
        "u64" => "to_uint64".to_string(),
        other => format!("to_{}", other.to_ascii_lowercase()),
    }
}

/// Prefix operators, then a postfix chain. Returns false when no expression
/// could start here (the error is reported).
fn unary(p: &mut Parser) -> bool {
    match p.current() {
        MINUS | BANG => {
            p.start(PREFIX_EXPR);
            p.bump();
            expr_bp(p, 11);
            p.finish();
            true
        }
        AMP | STAR | AMP2 => {
            // `&x`, `*p`, `&mut x` (E0118).
            let start = p.current_span();
            p.start(PREFIX_EXPR);
            p.bump_as(ERROR_TOKEN);
            if p.at_word("mut") {
                p.bump_as(ERROR_TOKEN);
            }
            let inner = p.current_span().start;
            expr_bp(p, 11);
            p.finish();
            let span = Span::new(start.start, inner);
            p.error("E0118", start.cover(Span::at(p.prev_end())), "references and pointers do not exist in Vow")
                .label("values are passed by value")
                .note("to let a function change a caller's variable, declare the parameter `inout` and pass `inout x` (spec 3.4)")
                .fix_edit(Safety::Suggestion, "remove the operator", span, "");
            true
        }
        IDENT if p.current_text() == "not" && starts_expr(p.nth(1)) && !p.nth_at(1, L_PAREN) => {
            let span = p.current_span();
            let fix = Span::new(span.start, p.nth_span(1).start);
            p.error("E0122", span, "`not` is written `!` in Vow")
                .label("write `!`")
                .fix_edit(Safety::Safe, "replace with `!`", fix, "!");
            p.start(PREFIX_EXPR);
            p.bump_as(BANG);
            expr_bp(p, 11);
            p.finish();
            true
        }
        PLUS2 | MINUS2 => {
            let op = p.current();
            let start = p.current_span();
            p.start(PREFIX_EXPR);
            p.bump_as(ERROR_TOKEN);
            let t0 = p.current_span().start;
            expr_bp(p, 11);
            p.finish();
            let target = p.text_of(p.since(t0)).to_string();
            increment_error(p, op, start.cover(Span::at(p.prev_end())), &target);
            true
        }
        _ => postfix(p),
    }
}

/// Whether a token can start an expression.
fn starts_expr(k: SyntaxKind) -> bool {
    matches!(
        k,
        IDENT
            | INT
            | FLOAT
            | STRING_START
            | RAW_STRING
            | QUOTE_STRING
            | TRUE_KW
            | FALSE_KW
            | SELF_KW
            | SELF_TYPE_KW
            | L_PAREN
            | L_BRACK
            | L_BRACE
            | MINUS
            | BANG
            | FN_KW
            | IF_KW
            | MATCH_KW
            | WHILE_KW
            | FOR_KW
            | LOOP_KW
            | RETURN_KW
            | BREAK_KW
            | CONTINUE_KW
            | SELECT_KW
            | PIPE
            | PIPE2
    )
}

fn postfix(p: &mut Parser) -> bool {
    let cp = p.checkpoint();
    let start = p.current_span().start;
    let Some(kind) = primary(p) else { return false };
    let mut path_like = kind == PATH_EXPR || kind == SELF_EXPR;
    let depth = p.depth;
    loop {
        let wraps = match p.current() {
            L_PAREN => !p.newline_before() || p.in_parens(),
            L_BRACK => !p.newline_before(),
            DOT | QUESTION => true,
            L_BRACE => path_like && p.struct_literal_allowed() && !p.newline_before(),
            _ => false,
        };
        if wraps && !deeper(p) {
            break;
        }
        match p.current() {
            L_PAREN if !p.newline_before() || p.in_parens() => {
                p.start_at(cp, CALL_EXPR);
                arg_list(p);
                p.finish();
                path_like = false;
            }
            L_BRACK if !p.newline_before() => {
                p.start_at(cp, INDEX_EXPR);
                if path_like && p.brackets_hold_types() {
                    type_args(p);
                } else {
                    let open = p.current_span();
                    p.bump();
                    loop {
                        if p.at(R_BRACK) || !p.tick() {
                            break;
                        }
                        expr(p);
                        if !p.eat(COMMA) {
                            break;
                        }
                    }
                    if !p.eat(R_BRACK) {
                        let found = p.describe_current();
                        let span = p.current_span();
                        p.error(
                            "E0110",
                            span,
                            format!("expected `]` to close the index, found {found}"),
                        )
                        .label("expected `]`")
                        .secondary(open, "opened here");
                    }
                }
                p.finish();
                path_like = false;
            }
            DOT => {
                match p.nth(1) {
                    IDENT => {
                        let is_call = p.nth_at(2, L_PAREN);
                        let generic_call = p.nth_at(2, L_BRACK);
                        if is_call {
                            p.start_at(cp, METHOD_CALL_EXPR);
                            p.bump(); // .
                            p.bump(); // name
                            arg_list(p);
                            p.finish();
                            path_like = false;
                        } else if generic_call {
                            // `x.parse[Int]()` or `module.Type[Args]`.
                            p.start_at(cp, FIELD_EXPR);
                            p.bump();
                            p.bump();
                            p.finish();
                        } else {
                            p.start_at(cp, FIELD_EXPR);
                            p.bump();
                            p.bump();
                            p.finish();
                        }
                    }
                    INT | FLOAT => {
                        // Tuple field `.0`. The lexer never makes `0.1` a float
                        // after a dot.
                        p.start_at(cp, FIELD_EXPR);
                        p.bump();
                        p.bump();
                        p.finish();
                        path_like = false;
                    }
                    k if k.is_keyword() => {
                        // After `.`, a keyword is an ordinary name:
                        // `env.var("HOME")`, `xs.any(f)`.
                        let call = p.nth_at(2, L_PAREN);
                        p.start_at(cp, if call { METHOD_CALL_EXPR } else { FIELD_EXPR });
                        p.bump();
                        p.bump_as(IDENT);
                        if call {
                            arg_list(p);
                        }
                        p.finish();
                        path_like = false;
                    }
                    _ => {
                        p.bump_error();
                        p.expected("a field or method name after `.`");
                        break;
                    }
                }
            }
            QUESTION => {
                p.start_at(cp, TRY_EXPR);
                p.bump();
                p.finish();
                path_like = false;
            }
            L_BRACE if path_like && p.struct_literal_allowed() && !p.newline_before() => {
                p.start_at(cp, STRUCT_LIT);
                struct_lit_body(p);
                p.finish();
                path_like = false;
            }
            _ => break,
        }
    }
    p.depth = depth;
    let _ = start;
    true
}

impl Parser<'_> {
    /// Whether `{` after a path starts a struct literal here (spec 4.2.1).
    fn struct_literal_allowed(&self) -> bool {
        if !self.no_struct {
            return true;
        }
        (self.nth_at(1, IDENT) && self.nth_at(2, COLON)) || self.nth_at(1, DOT2)
    }

    /// Whether the brackets after a path hold type arguments, as in
    /// `parse[Int]("4")` or `Set[Int].new()`, rather than an index.
    fn brackets_hold_types(&self) -> bool {
        // Find the matching `]` and look at what follows it.
        let mut depth = 0;
        let mut n = 0;
        let mut elements_typey = true;
        let mut at_element_start = true;
        loop {
            let k = self.nth(n);
            // Each element, at any depth, must start like a type.
            if depth >= 1 && at_element_start && !matches!(k, COMMA | R_PAREN | R_BRACK) {
                let ok = match k {
                    IDENT => {
                        let t = self.nth_text(n);
                        let upper = t.starts_with(|c: char| c.is_ascii_uppercase());
                        let has_lower = t.chars().any(|c| c.is_ascii_lowercase());
                        upper && (has_lower || t.len() == 1)
                    }
                    FN_KW | ANY_KW | SELF_TYPE_KW => true,
                    L_BRACK | L_PAREN => true,
                    _ => false,
                };
                elements_typey &= ok;
                at_element_start = false;
            }
            match k {
                L_BRACK | L_PAREN => {
                    depth += 1;
                    at_element_start = true;
                }
                R_BRACK | R_PAREN => {
                    depth -= 1;
                    // What follows a closed group continues the element:
                    // the `-> R` of `fn() -> R`.
                    at_element_start = false;
                    if depth == 0 {
                        break;
                    }
                }
                EOF | NEWLINE | L_BRACE => return false,
                COMMA => at_element_start = true,
                _ => {}
            }
            n += 1;
            if n > 64 {
                return false;
            }
        }
        if !elements_typey {
            return false;
        }
        matches!(self.nth(n + 1), L_PAREN | DOT)
    }

    fn in_parens(&self) -> bool {
        false
    }
}

fn struct_lit_body(p: &mut Parser) {
    let open = p.current_span();
    p.bump(); // {
    loop {
        p.eat_newlines();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        if p.at(DOT2) {
            p.start(STRUCT_BASE);
            p.bump();
            expr(p);
            p.finish();
        } else if p.at(IDENT) {
            p.start(STRUCT_LIT_FIELD);
            p.bump();
            if p.eat(COLON) {
                expr(p);
            } else if p.at(EQ) {
                let span = p.current_span();
                p.error("E0110", span, "struct literal fields use `:`, not `=`")
                    .label("write `:`")
                    .fix_edit(Safety::Safe, "replace with `:`", span, ":");
                p.bump();
                expr(p);
            }
            p.finish();
        } else {
            p.expected("a field name");
            p.skip_until(&[COMMA, R_BRACE], false);
        }
        if !p.eat(COMMA) {
            p.eat_newlines();
            break;
        }
    }
    p.eat_newlines();
    if !p.eat(R_BRACE) {
        if p.at(EOF) {
            p.unclosed(open, "struct literal");
        } else {
            p.expected("`,` or `}` in the struct literal");
            p.skip_until(&[R_BRACE], false);
            p.eat(R_BRACE);
        }
    }
}

pub(crate) fn arg_list(p: &mut Parser) {
    p.start(ARG_LIST);
    let open = p.current_span();
    p.bump(); // (
    let saved = p.no_struct;
    p.no_struct = false;
    while !p.at(R_PAREN) && !p.at(EOF) {
        if !p.tick() {
            break;
        }
        p.start(ARG);
        if p.at(IDENT) && p.nth_at(1, COLON) {
            p.bump();
            p.bump();
        }
        p.eat(INOUT_KW);
        expr(p);
        p.finish();
        if !p.eat(COMMA) {
            break;
        }
    }
    p.no_struct = saved;
    if !p.eat(R_PAREN) {
        let found = p.describe_current();
        let span = p.current_span();
        p.error(
            "E0110",
            span,
            format!("expected `)` to close the argument list, found {found}"),
        )
        .label("expected `,` or `)`")
        .secondary(open, "argument list opened here");
        p.skip_until(&[R_PAREN, R_BRACE], true);
        p.eat(R_PAREN);
    }
    p.finish();
}

pub(crate) fn literal_token(p: &mut Parser) {
    p.start(LITERAL);
    p.bump();
    p.finish();
}

/// A string literal, its interpolations parsed as expressions.
pub(crate) fn string(p: &mut Parser) {
    p.start(STRING);
    match p.current() {
        RAW_STRING | QUOTE_STRING => {
            p.bump();
            p.finish();
            return;
        }
        _ => p.bump(), // STRING_START
    }
    loop {
        match p.raw_kind() {
            Some(STRING_TEXT) => p.bump_raw_token(),
            Some(INTERP_START) => interpolation(p),
            Some(STRING_END) => {
                p.bump_raw_token();
                break;
            }
            _ => break, // unterminated: reported by the lexer
        }
    }
    p.finish();
}

impl Parser<'_> {
    /// The kind of the next token, trivia included.
    fn raw_kind(&self) -> Option<SyntaxKind> {
        self.tokens.get(self.pos).map(|t| t.kind)
    }

    fn bump_raw_token(&mut self) {
        self.push_raw();
    }
}

fn interpolation(p: &mut Parser) {
    p.start(INTERPOLATION);
    p.bump_raw_token(); // {
    let saved = p.no_struct;
    p.no_struct = false;
    if !p.at(INTERP_END) {
        let errs = p.errors.len();
        expr(p);
        if !p.at(INTERP_END) {
            // Format specifiers and other leftovers; the lexer has reported
            // format specifiers already.
            let reported_by_lexer = p.errors[..errs].iter().any(|e| e.code == "E0106");
            if !reported_by_lexer {
                p.expected("`}` to close the interpolation");
            }
            p.start(ERROR);
            while !p.at(INTERP_END) && !p.at(EOF) && !p.at(STRING_END) {
                if p.raw_kind() == Some(STRING_END) || p.raw_kind() == Some(STRING_TEXT) {
                    break;
                }
                p.bump();
            }
            p.finish();
        }
    }
    p.no_struct = saved;
    if p.at(INTERP_END) {
        p.bump();
    }
    p.finish();
}

/// A primary expression. Returns its node kind, or None after reporting
/// that no expression starts here.
fn primary(p: &mut Parser) -> Option<SyntaxKind> {
    let k = p.current();
    let kind = match k {
        INT | FLOAT | TRUE_KW | FALSE_KW => {
            literal_token(p);
            LITERAL
        }
        STRING_START | RAW_STRING | QUOTE_STRING => {
            string(p);
            STRING
        }
        IDENT
            if !p.map_key
                && p.nth_at(1, COLON)
                && matches!(p.nth(2), FOR_KW | WHILE_KW | LOOP_KW) =>
        {
            loop_expr(p, true)
        }
        IDENT => return ident_expr(p),
        SELF_KW => {
            p.start(SELF_EXPR);
            p.bump();
            p.finish();
            SELF_EXPR
        }
        SELF_TYPE_KW => {
            p.start(PATH_EXPR);
            p.bump();
            p.finish();
            PATH_EXPR
        }
        L_PAREN => paren(p),
        L_BRACK => {
            p.start(LIST_EXPR);
            let open = p.current_span();
            p.bump();
            let saved = p.no_struct;
            p.no_struct = false;
            while !p.at(R_BRACK) && !p.at(EOF) {
                if !p.tick() {
                    break;
                }
                expr(p);
                if !p.eat(COMMA) {
                    break;
                }
            }
            p.no_struct = saved;
            if !p.eat(R_BRACK) {
                let found = p.describe_current();
                let span = p.current_span();
                p.error(
                    "E0110",
                    span,
                    format!("expected `,` or `]` in the list, found {found}"),
                )
                .label("expected `]`")
                .secondary(open, "list opened here");
                p.skip_until(&[R_BRACK], true);
                p.eat(R_BRACK);
            }
            p.finish();
            LIST_EXPR
        }
        L_BRACE => {
            map_literal(p);
            MAP_EXPR
        }
        FN_KW => {
            closure(p);
            CLOSURE_EXPR
        }
        PIPE | PIPE2 => {
            pipe_closure(p);
            CLOSURE_EXPR
        }
        IF_KW => {
            if_expr(p);
            IF_EXPR
        }
        MATCH_KW => {
            match_expr(p);
            MATCH_EXPR
        }
        WHILE_KW | FOR_KW | LOOP_KW => loop_expr(p, false),
        RETURN_KW => {
            p.start(RETURN_EXPR);
            p.bump();
            if !at_expr_end(p) {
                expr(p);
            }
            p.finish();
            RETURN_EXPR
        }
        BREAK_KW | CONTINUE_KW => {
            let node = if k == BREAK_KW {
                BREAK_EXPR
            } else {
                CONTINUE_EXPR
            };
            p.start(node);
            p.bump();
            if p.at(IDENT)
                && is_end(p.nth(1))
                && p.current_text()
                    .starts_with(|c: char| c.is_ascii_lowercase())
            {
                p.start(LABEL);
                p.bump();
                p.finish();
            } else if k == BREAK_KW && !at_expr_end(p) {
                expr(p);
            }
            p.finish();
            node
        }
        SELECT_KW => {
            select_expr(p);
            SELECT_EXPR
        }
        LET_KW if p.allow_let_cond() => {
            p.start(LET_COND);
            p.bump();
            pattern(p);
            p.expect(EQ, "`=` in `if let`");
            expr_bp(p, 4);
            p.finish();
            LET_COND
        }
        DOT if matches!(p.nth(1), INT) => {
            // `.5` (E0110).
            let span = p.current_span().cover(p.nth_span(1));
            let digits = p.nth_text(1).to_string();
            p.error(
                "E0110",
                span,
                format!("float literal `.{digits}` needs a digit before the point"),
            )
            .label(format!("write `0.{digits}`"))
            .fix_edit(
                Safety::Safe,
                format!("write `0.{digits}`"),
                span,
                format!("0.{digits}"),
            );
            p.start(LITERAL);
            p.bump_as(ERROR_TOKEN);
            p.bump_as(FLOAT);
            p.finish();
            LITERAL
        }
        _ => {
            if p.at(EOF) && p.eof_reported {
                return None;
            }
            let found = p.describe_current();
            let span = p.current_span();
            p.error(
                "E0110",
                span,
                format!("expected an expression, found {found}"),
            )
            .label("expected an expression");
            if !matches!(
                p.current(),
                NEWLINE | EOF | R_PAREN | R_BRACK | R_BRACE | COMMA | SEMI
            ) {
                p.bump_error();
            }
            return None;
        }
    };
    Some(kind)
}

impl Parser<'_> {
    fn allow_let_cond(&self) -> bool {
        self.no_struct
    }
}

fn is_end(k: SyntaxKind) -> bool {
    matches!(
        k,
        NEWLINE | SEMI | R_BRACE | R_PAREN | R_BRACK | COMMA | EOF
    )
}

fn at_expr_end(p: &Parser) -> bool {
    is_end(p.current())
}

/// A name in expression position, with the habits from other languages it
/// may be.
fn ident_expr(p: &mut Parser) -> Option<SyntaxKind> {
    let text = p.current_text();
    let span = p.current_span();
    if p.nth_at(1, FAT_ARROW) && !p.in_guard && text.starts_with(|c: char| c.is_ascii_lowercase()) {
        // `x => x + 1` (E0126).
        p.start(CLOSURE_EXPR);
        p.start(PARAM_LIST);
        p.start(CLOSURE_PARAM);
        p.start(BIND_PAT);
        p.bump();
        p.finish();
        p.finish();
        p.finish();
        let arrow = p.current_span();
        p.bump();
        expr(p);
        p.finish();
        p.error(
            "E0126",
            span.cover(arrow),
            "closures are written `fn(x) => ...`",
        )
        .label(format!("write `fn({text}) =>`"))
        .fix_edit(
            Safety::Safe,
            format!("write `fn({text}) =>`"),
            span.cover(arrow),
            format!("fn({text}) =>"),
        );
        return Some(CLOSURE_EXPR);
    }
    if text == "lambda" && p.nth_at(1, IDENT) {
        // `lambda x: body` (E0126).
        p.start(CLOSURE_EXPR);
        p.bump_as(ERROR_TOKEN);
        p.start(PARAM_LIST);
        let mut names = Vec::new();
        while p.at(IDENT) {
            names.push(p.current_text().to_string());
            p.start(CLOSURE_PARAM);
            p.start(BIND_PAT);
            p.bump();
            p.finish();
            p.finish();
            if !p.eat(COMMA) {
                break;
            }
        }
        p.finish();
        let colon = p.current_span();
        p.expect(COLON, "`:`");
        expr(p);
        p.finish();
        let head = span.cover(colon);
        let fixed = format!("fn({}) =>", names.join(", "));
        p.error("E0126", head, "closures are written `fn(x) => ...`")
            .label(format!("write `{fixed}`"))
            .fix_edit(Safety::Safe, format!("write `{fixed}`"), head, fixed);
        return Some(CLOSURE_EXPR);
    }
    if NULL_HABITS.contains(&text) {
        p.error(
            "E0123",
            span,
            format!(
                "`{text}` does not exist in Vow; an absent value is `None` of an option type `T?`"
            ),
        )
        .label("write `None`")
        .fix_edit(Safety::Safe, "replace with `None`", span, "None");
    } else if text == "new" && p.nth_at(1, IDENT) {
        let ty_name = p.nth_text(1).to_string();
        p.error("E0123", span.cover(p.nth_span(1)), format!("the `new` operator does not exist in Vow; build a value with `{ty_name} {{ ... }}` or call a constructor like `{ty_name}.new()`"))
            .label("no `new`");
        p.start(PATH_EXPR);
        p.bump_as(ERROR_TOKEN);
        p.bump();
        p.finish();
        return Some(PATH_EXPR);
    }
    p.start(PATH_EXPR);
    p.bump();
    p.finish();
    Some(PATH_EXPR)
}

fn paren(p: &mut Parser) -> SyntaxKind {
    let cp = p.checkpoint();
    let open = p.current_span();
    p.bump(); // (
    if p.at(R_PAREN) {
        p.bump();
        p.start_at(cp, UNIT_EXPR);
        p.finish();
        return UNIT_EXPR;
    }
    let saved = p.no_struct;
    p.no_struct = false;
    expr(p);
    let mut kind = PAREN_EXPR;
    if p.at(COMMA) && !p.nth_at(1, R_PAREN) {
        kind = TUPLE_EXPR;
        while p.eat(COMMA) {
            if p.at(R_PAREN) {
                break;
            }
            expr(p);
        }
    } else {
        p.eat(COMMA);
    }
    p.no_struct = saved;
    if !p.eat(R_PAREN) {
        let found = p.describe_current();
        let span = p.current_span();
        p.error("E0110", span, format!("expected `)`, found {found}"))
            .label("expected `)`")
            .secondary(open, "opened here");
        p.skip_until(&[R_PAREN], true);
        p.eat(R_PAREN);
    }
    p.start_at(cp, kind);
    p.finish();
    kind
}

fn map_literal(p: &mut Parser) {
    p.start(MAP_EXPR);
    let open = p.current_span();
    p.bump(); // {
    let saved = p.no_struct;
    p.no_struct = false;
    loop {
        p.eat_newlines();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        p.start(MAP_ENTRY);
        // At this level the colon after a name separates the key and value.
        // Nested expressions (for example a parenthesized key) can use labels.
        let outer_key = std::mem::replace(&mut p.map_key, true);
        expr_bp(p, 0);
        p.map_key = outer_key;
        match p.current() {
            COLON => p.bump(),
            FAT_ARROW | EQ => {
                let span = p.current_span();
                let bad = p.current_text();
                p.error(
                    "E0124",
                    span,
                    format!("map entries use `:` between key and value, not `{bad}`"),
                )
                .label("write `:`");
                // `"a" => 1` becomes `"a": 1`, without the space before.
                let from = Span::new(p.prev_end().min(span.start), span.end);
                p.safe_fix("replace with `:`", from, ":");
                p.bump_as(COLON);
            }
            _ => {
                p.expected("`:` between the key and the value");
                p.finish();
                p.skip_until(&[COMMA, R_BRACE], false);
                if !p.eat(COMMA) {
                    break;
                }
                continue;
            }
        }
        expr(p);
        p.finish();
        if !p.eat(COMMA) {
            break;
        }
    }
    p.no_struct = saved;
    p.eat_newlines();
    if !p.eat(R_BRACE) {
        if p.at(EOF) {
            p.unclosed(open, "map literal");
        } else {
            p.expected("`,` or `}` in the map literal");
            p.skip_until(&[R_BRACE], false);
            p.eat(R_BRACE);
        }
    }
    p.finish();
}

fn closure(p: &mut Parser) {
    p.start(CLOSURE_EXPR);
    p.bump(); // fn
    if p.at(L_PAREN) {
        p.start(PARAM_LIST);
        p.bump();
        while !p.at(R_PAREN) && !p.at(EOF) {
            if !p.tick() {
                break;
            }
            p.start(CLOSURE_PARAM);
            p.eat(INOUT_KW);
            if at_pattern_start(p) {
                pattern(p);
            } else {
                p.expected("a parameter name");
            }
            if p.eat(COLON) {
                ty(p);
            }
            p.finish();
            if !p.eat(COMMA) {
                break;
            }
        }
        p.expect(R_PAREN, "`)` to close the closure's parameters");
        p.finish();
    } else {
        p.expected("`(` and the closure's parameters");
    }
    if p.at(THIN_ARROW) {
        p.start(RET_TYPE);
        p.bump();
        ty(p);
        p.finish();
    }
    if p.at(USES_KW) {
        effects(p);
    }
    let saved = p.no_struct;
    p.no_struct = false;
    if p.eat(FAT_ARROW) {
        expr(p);
    } else if p.at(L_BRACE) {
        block(p);
    } else {
        p.expected("`=>` or `{` for the closure's body");
    }
    p.no_struct = saved;
    p.finish();
}

/// `|x| x + 1` (E0126).
fn pipe_closure(p: &mut Parser) {
    let start = p.current_span();
    p.start(CLOSURE_EXPR);
    let mut names: Vec<String> = Vec::new();
    p.start(PARAM_LIST);
    if p.at(PIPE2) {
        p.bump_as(ERROR_TOKEN);
    } else {
        p.bump_as(ERROR_TOKEN);
        while !p.at(PIPE) && !p.at(EOF) && !p.at(NEWLINE) {
            if !p.tick() {
                break;
            }
            p.start(CLOSURE_PARAM);
            let n0 = p.current_span().start;
            single_pattern(p);
            if p.eat(COLON) {
                ty(p);
            }
            names.push(p.text_of(p.since(n0)).to_string());
            p.finish();
            if !p.eat(COMMA) {
                break;
            }
        }
        if p.at(PIPE) {
            p.bump_as(ERROR_TOKEN);
        }
    }
    p.finish();
    let head = p.since(start.start);
    let saved = p.no_struct;
    p.no_struct = false;
    if p.at(L_BRACE) {
        block(p);
    } else {
        expr(p);
    }
    p.no_struct = saved;
    p.finish();
    let fixed = format!("fn({}) =>", names.join(", "));
    let d = p
        .error("E0126", head, "closures are written `fn(x) => ...`")
        .label(format!("write `{fixed}`"))
        .note("a closure with a block body is `fn(x) { ... }`");
    d.fix_edit(Safety::Safe, format!("write `{fixed}`"), head, fixed);
}

/// A condition: an expression, or `let` conditions joined by `&&`.
fn condition(p: &mut Parser) {
    let saved = p.no_struct;
    p.no_struct = true;
    expr(p);
    if p.at(EQ) {
        let span = p.current_span();
        p.error(
            "E0110",
            span,
            "assignment is a statement, not a condition; compare with `==`",
        )
        .label("write `==` to compare")
        .fix_edit(Safety::Suggestion, "compare with `==`", span, "==");
        p.start(ERROR);
        p.bump();
        expr(p);
        p.finish();
    }
    p.no_struct = saved;
}

fn if_expr(p: &mut Parser) {
    p.start(IF_EXPR);
    p.bump(); // if
    condition(p);
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.expected("`{` after the condition");
    }
    if p.at(ELSE_KW) {
        p.bump();
        if p.at(IF_KW) {
            // Each `else if` nests the next `if` inside this one.
            if p.enter() {
                if_expr(p);
                p.leave();
            } else {
                p.skip_until(&[R_BRACE], false);
            }
        } else if p.at(L_BRACE) {
            block(p);
        } else {
            p.expected("`{` or `if` after `else`");
        }
    } else if p.at_word("elif") || (p.at_word("elsif")) {
        let span = p.current_span();
        p.error(
            "E0123",
            span,
            "`elif` and `elsif` are written `else if` in Vow",
        )
        .label("write `else if`")
        .fix_edit(Safety::Safe, "replace with `else if`", span, "else if");
        p.bump_as(ELSE_KW);
        if_expr_tail(p);
    }
    p.finish();
}

fn if_expr_tail(p: &mut Parser) {
    p.start(IF_EXPR);
    condition(p);
    if p.at(L_BRACE) {
        block(p);
    }
    p.finish();
}

fn match_expr(p: &mut Parser) {
    p.start(MATCH_EXPR);
    p.bump(); // match
    let saved = p.no_struct;
    p.no_struct = true;
    expr(p);
    p.no_struct = saved;
    if !p.at(L_BRACE) {
        p.expected("`{` and the match arms");
        p.finish();
        return;
    }
    p.start(MATCH_ARM_LIST);
    let open = p.current_span();
    p.bump();
    loop {
        p.eat_newlines();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        let block_body = match_arm(p);
        if p.eat(COMMA) {
            continue;
        }
        p.eat_newlines();
        if p.at(R_BRACE) || p.at(EOF) {
            break;
        }
        if !block_body {
            let at = p.prev_end();
            let span = p.current_span();
            p.error("E0110", span, "match arms are separated by commas")
                .label("expected `,` before this arm")
                .fix_edit(Safety::Safe, "insert `,`", Span::at(at), ",");
        }
    }
    close_brace(p, open, "match");
    p.finish();
    p.finish();
}

/// One arm. Returns whether its body is a block.
fn match_arm(p: &mut Parser) -> bool {
    p.start(MATCH_ARM);
    pattern(p);
    if p.at(IF_KW) {
        p.start(MATCH_GUARD);
        p.bump();
        let saved = p.in_guard;
        p.in_guard = true;
        expr(p);
        p.in_guard = saved;
        p.finish();
    }
    match p.current() {
        FAT_ARROW => p.bump(),
        THIN_ARROW | COLON => {
            let span = p.current_span();
            let bad = p.current_text();
            p.error("E0125", span, format!("a match arm uses `=>`, not `{bad}`"))
                .label("write `=>`")
                .fix_edit(Safety::Safe, "replace with `=>`", span, "=>");
            p.bump_as(FAT_ARROW);
        }
        _ => {
            p.expected("`=>` after the pattern");
            p.skip_until(&[COMMA, R_BRACE], true);
            p.finish();
            return false;
        }
    }
    let is_block = p.at(L_BRACE);
    if is_block {
        block(p);
        // A block arm body may be followed by more postfix? No: it ends the arm.
    } else {
        expr(p);
    }
    p.finish();
    is_block
}

/// `while`, `for` and `loop`, with an optional label.
fn loop_expr(p: &mut Parser, labeled: bool) -> SyntaxKind {
    let kind = match p.nth(if labeled { 2 } else { 0 }) {
        WHILE_KW => WHILE_EXPR,
        FOR_KW => FOR_EXPR,
        _ => LOOP_EXPR,
    };
    p.start(kind);
    if labeled {
        p.start(LABEL);
        p.bump(); // name
        p.bump(); // :
        p.finish();
    }
    p.bump();
    match kind {
        WHILE_EXPR => condition(p),
        FOR_EXPR => {
            let saved = p.no_struct;
            p.no_struct = true;
            pattern(p);
            p.no_struct = saved;
            if !p.eat(IN_KW) {
                p.expected("`in` after the loop pattern");
            }
            let saved = p.no_struct;
            p.no_struct = true;
            expr(p);
            p.no_struct = saved;
        }
        _ => {}
    }
    if p.at(L_BRACE) {
        block(p);
    } else {
        p.expected("`{` and the loop body");
    }
    p.finish();
    kind
}

fn select_expr(p: &mut Parser) {
    p.start(SELECT_EXPR);
    p.bump(); // select
    if !p.at(L_BRACE) {
        p.expected("`{` and the select arms");
        p.finish();
        return;
    }
    let open = p.current_span();
    p.bump();
    loop {
        p.eat_newlines();
        if p.at(R_BRACE) || p.at(EOF) || !p.tick() {
            break;
        }
        p.start(SELECT_ARM);
        if p.at(IDENT) {
            p.bump();
        } else {
            p.expected("`recv`, `send`, `after` or `default`");
        }
        if p.at(L_PAREN) {
            arg_list(p);
        }
        if p.eat(THIN_ARROW) {
            pattern(p);
        }
        p.expect(FAT_ARROW, "`=>`");
        let is_block = p.at(L_BRACE);
        if is_block {
            block(p);
        } else {
            expr(p);
        }
        p.finish();
        if !p.eat(COMMA) {
            p.eat_newlines();
            if !p.at(R_BRACE) && !is_block {
                p.expected("`,` between select arms");
            }
        }
    }
    close_brace(p, open, "select");
    p.finish();
}

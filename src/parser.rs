//! Recursive-descent parser with Pratt expressions and statement-level recovery.

use crate::ast::*;
use crate::diag::{Diagnostic, Diagnostics};
use crate::lexer::{self, StrPart, Tok, Token};
use crate::source::Span;

pub struct Parser<'a> {
    toks: Vec<Token>,
    pos: usize,
    file: u32,
    pub diags: &'a mut Diagnostics,
    next_id: &'a mut u32,
    /// Struct literals are not allowed in `if`/`while`/`for`/`match` heads.
    no_struct: bool,
    errors_here: usize,
}

type PResult<T> = Result<T, ()>;

pub fn parse_module(file: u32, src: &str, diags: &mut Diagnostics, next_id: &mut u32) -> (Module, Vec<lexer::Comment>) {
    let lexed = lexer::lex(file, src, diags);
    let mut p = Parser { toks: lexed.tokens, pos: 0, file, diags, next_id, no_struct: false, errors_here: 0 };
    let items = p.parse_items();
    (Module { file, items }, lexed.comments)
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn peek_at(&self, n: usize) -> &Tok {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].tok
    }
    fn span(&self) -> Span {
        self.toks[self.pos].span
    }
    fn prev_span(&self) -> Span {
        if self.pos == 0 {
            self.toks[0].span
        } else {
            self.toks[self.pos - 1].span
        }
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn at(&self, t: &Tok) -> bool {
        self.peek() == t
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.at(t) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Tok::Newline | Tok::Semi) {
            self.bump();
        }
    }
    fn new_id(&mut self) -> ExprId {
        let id = *self.next_id;
        *self.next_id += 1;
        id
    }
    fn mk(&mut self, kind: ExprKind, span: Span) -> Expr {
        Expr { id: self.new_id(), kind, span }
    }

    fn error_expected(&mut self, what: &str) {
        let t = self.peek().clone();
        let sp = self.span();
        let mut d = Diagnostic::error("E0110", sp, format!("expected {what}, found {}", t.describe()));
        if t == Tok::Newline {
            d = d.help("Vow ends statements at line breaks; keep an expression on one line, or break after an operator, `(`, `[`, or `,`");
        }
        self.diags.push(d);
        self.errors_here += 1;
    }

    fn expect(&mut self, t: Tok) -> PResult<Span> {
        if self.at(&t) {
            Ok(self.bump().span)
        } else {
            let found = self.peek().clone();
            let sp = self.span();
            let mut d = Diagnostic::error("E0110", sp, format!("expected `{}`, found {}", t.text(), found.describe()));
            // Common agent mistakes.
            if t == Tok::LBrace && found == Tok::Colon {
                d = d.help("Vow does not use `:` after conditions; write `if cond {`");
            }
            if t == Tok::RParen || t == Tok::RBracket || t == Tok::RBrace {
                d = d.help(format!("insert `{}`", t.text()));
            }
            self.diags.push(d);
            self.errors_here += 1;
            Err(())
        }
    }

    fn ident(&mut self) -> PResult<Ident> {
        match self.peek().clone() {
            Tok::Ident(name) => {
                let sp = self.bump().span;
                Ok(Ident { name, span: sp })
            }
            _ => {
                self.error_expected("an identifier");
                Err(())
            }
        }
    }

    /// Skip to a plausible item start at depth 0.
    fn recover_item(&mut self) {
        let mut depth = 0i32;
        loop {
            match self.peek() {
                Tok::Eof => return,
                Tok::LBrace | Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RBrace | Tok::RParen | Tok::RBracket => {
                    depth -= 1;
                    if depth <= 0 && *self.peek() == Tok::RBrace {
                        self.bump();
                        if depth <= 0 {
                            return;
                        }
                        continue;
                    }
                }
                Tok::Fn | Tok::Struct | Tok::Enum | Tok::Impl | Tok::Interface | Tok::Import | Tok::Test | Tok::Const | Tok::Pub
                    if depth <= 0 =>
                {
                    return
                }
                _ => {}
            }
            self.bump();
        }
    }

    /// Skip to the end of the current statement (newline at depth 0 or a closing brace).
    fn recover_stmt(&mut self) {
        let mut depth = 0i32;
        loop {
            match self.peek() {
                Tok::Eof => return,
                Tok::Newline | Tok::Semi if depth == 0 => {
                    self.bump();
                    return;
                }
                Tok::RBrace if depth == 0 => return,
                Tok::LBrace | Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RBrace | Tok::RParen | Tok::RBracket => depth -= 1,
                _ => {}
            }
            self.bump();
        }
    }

    // ---------------------------------------------------------------- items

    fn parse_items(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::Eof) {
                break;
            }
            let before = self.pos;
            match self.parse_item() {
                Ok(it) => items.push(it),
                Err(()) => {
                    self.recover_item();
                }
            }
            if self.pos == before {
                self.bump();
            }
        }
        items
    }

    fn parse_item(&mut self) -> PResult<Item> {
        let start = self.span();
        let is_pub = self.eat(&Tok::Pub);
        match self.peek().clone() {
            Tok::Fn | Tok::Extern => Ok(Item::Fn(self.parse_fn(is_pub, true)?)),
            Tok::Struct => self.parse_struct(is_pub, start),
            Tok::Enum => self.parse_enum(is_pub, start),
            Tok::Interface => self.parse_interface(is_pub, start),
            Tok::Impl => self.parse_impl(start),
            Tok::Import => {
                self.bump();
                let mut path = vec![self.ident()?];
                while self.eat(&Tok::Dot) {
                    path.push(self.ident()?);
                }
                let span = start.to(self.prev_span());
                self.end_item()?;
                Ok(Item::Import(ImportDecl { path, span }))
            }
            Tok::Const => {
                self.bump();
                let name = self.ident()?;
                let ty = if self.eat(&Tok::Colon) { Some(self.parse_type()?) } else { None };
                self.expect(Tok::Eq)?;
                let value = self.parse_expr()?;
                let span = start.to(self.prev_span());
                self.end_item()?;
                Ok(Item::Const(ConstDecl { name, is_pub, ty, value, span }))
            }
            Tok::Type => {
                self.bump();
                let name = self.ident()?;
                self.expect(Tok::Eq)?;
                let ty = self.parse_type()?;
                let span = start.to(self.prev_span());
                self.end_item()?;
                Ok(Item::TypeAlias(TypeAliasDecl { name, is_pub, ty, span }))
            }
            Tok::Test => {
                self.bump();
                let name = match self.peek().clone() {
                    Tok::Str(parts) => {
                        self.bump();
                        parts
                            .iter()
                            .map(|p| match p {
                                StrPart::Lit(s) => s.clone(),
                                StrPart::Expr(s, _) => format!("{{{s}}}"),
                            })
                            .collect()
                    }
                    _ => {
                        self.error_expected("a test name string, as in `test \"adds numbers\" { ... }`");
                        return Err(());
                    }
                };
                let body = self.parse_block()?;
                let span = start.to(self.prev_span());
                Ok(Item::Test(TestDecl { name, body, span }))
            }
            Tok::Let | Tok::Var => {
                let sp = self.span();
                self.diags.push(
                    Diagnostic::error("E0111", sp, "variables cannot be declared at the top level")
                        .help("use `const NAME: Type = value` for a module-level constant"),
                );
                Err(())
            }
            Tok::Ident(ref s) if s == "class" || s == "trait" || s == "def" || s == "func" || s == "function" => {
                let sp = self.span();
                let suggestion = match s.as_str() {
                    "class" => "struct",
                    "trait" => "interface",
                    _ => "fn",
                };
                self.diags.push(
                    Diagnostic::error("E0111", sp, format!("`{s}` is not a Vow keyword"))
                        .fix(format!("use `{suggestion}`"), sp, suggestion),
                );
                Err(())
            }
            _ => {
                self.error_expected("an item (`fn`, `struct`, `enum`, `interface`, `impl`, `import`, `const`, `test`)");
                Err(())
            }
        }
    }

    fn end_item(&mut self) -> PResult<()> {
        if matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Eof | Tok::RBrace) {
            self.skip_newlines();
            Ok(())
        } else {
            self.error_expected("end of line");
            Err(())
        }
    }

    fn parse_generics(&mut self) -> PResult<Vec<GenericParam>> {
        let mut gs = Vec::new();
        if !self.eat(&Tok::LBracket) {
            return Ok(gs);
        }
        loop {
            if self.at(&Tok::RBracket) {
                break;
            }
            let name = self.ident()?;
            let mut bounds = Vec::new();
            if self.eat(&Tok::Colon) {
                bounds.push(self.parse_type()?);
                while self.eat(&Tok::Plus) {
                    bounds.push(self.parse_type()?);
                }
            }
            gs.push(GenericParam { name, bounds });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RBracket)?;
        Ok(gs)
    }

    fn parse_effects(&mut self) -> PResult<Option<EffectSpec>> {
        if !self.at(&Tok::Uses) {
            return Ok(None);
        }
        let start = self.bump().span;
        let mut names = Vec::new();
        let mut star = false;
        loop {
            if self.eat(&Tok::Star) {
                star = true;
            } else {
                names.push(self.ident()?);
            }
            // Only continue on a comma if the next token is an effect name or `*`
            // (a comma could also end the parameter in a function-type param list).
            if self.at(&Tok::Comma) {
                match self.peek_at(1) {
                    Tok::Ident(n) if crate::effects::is_effect_name(n) && !matches!(self.peek_at(2), Tok::Colon) => {
                        self.bump();
                        continue;
                    }
                    Tok::Star => {
                        self.bump();
                        continue;
                    }
                    _ => {}
                }
            }
            break;
        }
        Ok(Some(EffectSpec { names, star, span: start.to(self.prev_span()) }))
    }

    fn parse_fn(&mut self, is_pub: bool, allow_body: bool) -> PResult<FnDecl> {
        let start = self.span();
        let mut extern_name = None;
        if self.eat(&Tok::Extern) {
            match self.peek().clone() {
                Tok::Str(parts) => {
                    self.bump();
                    if let Some(StrPart::Lit(s)) = parts.first() {
                        extern_name = Some(s.clone());
                    }
                }
                _ => {
                    self.error_expected("the external symbol name as a string, as in `extern \"c_name\" fn ...`");
                    return Err(());
                }
            }
        }
        self.expect(Tok::Fn)?;
        let name = self.ident()?;
        let generics = self.parse_generics()?;
        self.expect(Tok::LParen)?;
        let mut params = Vec::new();
        let mut self_param = None;
        loop {
            if self.at(&Tok::RParen) {
                break;
            }
            let pstart = self.span();
            let inout = self.eat(&Tok::Inout);
            if self.at(&Tok::SelfLower) {
                let sp = self.bump().span;
                if !params.is_empty() || self_param.is_some() {
                    self.diags.push(Diagnostic::error("E0112", sp, "`self` must be the first parameter"));
                }
                self_param = Some((if inout { SelfKind::Inout } else { SelfKind::Value }, pstart.to(sp)));
            } else {
                let pname = self.ident()?;
                if !self.at(&Tok::Colon) {
                    let sp = pname.span.end();
                    self.diags.push(
                        Diagnostic::error("E0113", pname.span, format!("parameter `{}` needs a type", pname.name))
                            .help("every function parameter is annotated, as in `name: Int`")
                            .fix("add a type annotation", sp, ": Int"),
                    );
                    return Err(());
                }
                self.bump();
                let ty = self.parse_type()?;
                params.push(Param { name: pname, ty, inout, span: pstart.to(self.prev_span()) });
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        let ret = if self.eat(&Tok::Arrow) {
            Some(self.parse_type()?)
        } else if self.at(&Tok::Colon) {
            let sp = self.span();
            self.diags.push(
                Diagnostic::error("E0114", sp, "return types are written with `->`")
                    .fix("replace `:` with `->`", sp, "->"),
            );
            self.bump();
            Some(self.parse_type()?)
        } else {
            None
        };
        let effects = self.parse_effects()?;
        let mut requires = Vec::new();
        let mut ensures = Vec::new();
        loop {
            if self.eat(&Tok::Requires) {
                let save = self.no_struct;
                self.no_struct = true;
                requires.push(self.parse_expr()?);
                self.no_struct = save;
            } else if self.eat(&Tok::Ensures) {
                let save = self.no_struct;
                self.no_struct = true;
                ensures.push(self.parse_expr()?);
                self.no_struct = save;
            } else {
                break;
            }
            // allow line breaks between clauses
            if matches!(self.peek(), Tok::Newline) && matches!(self.peek_at(1), Tok::Requires | Tok::Ensures | Tok::LBrace) {
                self.bump();
            }
        }
        let sig_span = start.to(self.prev_span());
        let body = if self.at(&Tok::LBrace) && allow_body {
            Some(self.parse_block()?)
        } else {
            if extern_name.is_none() && allow_body {
                self.expect(Tok::LBrace)?;
            }
            self.end_item()?;
            None
        };
        Ok(FnDecl {
            name,
            is_pub,
            generics,
            self_param,
            params,
            ret,
            effects,
            requires,
            ensures,
            body,
            extern_name,
            span: start.to(self.prev_span()),
            sig_span,
        })
    }

    fn parse_struct(&mut self, is_pub: bool, start: Span) -> PResult<Item> {
        self.bump();
        let name = self.ident()?;
        let generics = self.parse_generics()?;
        self.expect(Tok::LBrace)?;
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                break;
            }
            let fpub = self.eat(&Tok::Pub);
            let fname = self.ident()?;
            self.expect(Tok::Colon)?;
            let ty = self.parse_type()?;
            fields.push(FieldDecl { name: fname, ty, is_pub: fpub });
            if !self.eat(&Tok::Comma) && !matches!(self.peek(), Tok::Newline | Tok::RBrace) {
                self.error_expected("`,` or a new line between fields");
                return Err(());
            }
        }
        self.expect(Tok::RBrace)?;
        Ok(Item::Struct(StructDecl { name, is_pub, generics, fields, span: start.to(self.prev_span()) }))
    }

    fn parse_enum(&mut self, is_pub: bool, start: Span) -> PResult<Item> {
        self.bump();
        let name = self.ident()?;
        let generics = self.parse_generics()?;
        self.expect(Tok::LBrace)?;
        let mut variants = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                break;
            }
            let vname = self.ident()?;
            let mut fields = Vec::new();
            if self.eat(&Tok::LParen) {
                loop {
                    if self.at(&Tok::RParen) {
                        break;
                    }
                    let fname = if matches!(self.peek(), Tok::Ident(_)) && *self.peek_at(1) == Tok::Colon {
                        let n = self.ident()?;
                        self.bump();
                        Some(n)
                    } else {
                        None
                    };
                    let ty = self.parse_type()?;
                    fields.push((fname, ty));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
            } else if self.at(&Tok::LBrace) {
                let sp = self.span();
                self.diags.push(
                    Diagnostic::error("E0115", sp, "enum variant fields use parentheses")
                        .help("write `Circle(center: Point, radius: Float)`"),
                );
                return Err(());
            }
            variants.push(VariantDecl { span: vname.span.to(self.prev_span()), name: vname, fields });
            if !self.eat(&Tok::Comma) && !matches!(self.peek(), Tok::Newline | Tok::RBrace) {
                self.error_expected("`,` or a new line between variants");
                return Err(());
            }
        }
        self.expect(Tok::RBrace)?;
        Ok(Item::Enum(EnumDecl { name, is_pub, generics, variants, span: start.to(self.prev_span()) }))
    }

    fn parse_interface(&mut self, is_pub: bool, start: Span) -> PResult<Item> {
        self.bump();
        let name = self.ident()?;
        self.expect(Tok::LBrace)?;
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                break;
            }
            match self.parse_fn(true, false) {
                Ok(f) => methods.push(f),
                Err(()) => self.recover_stmt(),
            }
        }
        self.expect(Tok::RBrace)?;
        Ok(Item::Interface(InterfaceDecl { name, is_pub, methods, span: start.to(self.prev_span()) }))
    }

    fn parse_impl(&mut self, start: Span) -> PResult<Item> {
        self.bump();
        let generics = self.parse_generics()?;
        let first = self.parse_type()?;
        let (interface, target) = if self.eat(&Tok::For) { (Some(first), self.parse_type()?) } else { (None, first) };
        self.expect(Tok::LBrace)?;
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                break;
            }
            let is_pub = self.eat(&Tok::Pub);
            match self.parse_fn(is_pub, true) {
                Ok(f) => methods.push(f),
                Err(()) => self.recover_item_in_impl(),
            }
        }
        self.expect(Tok::RBrace)?;
        Ok(Item::Impl(ImplDecl { generics, interface, target, methods, span: start.to(self.prev_span()) }))
    }

    fn recover_item_in_impl(&mut self) {
        let mut depth = 0i32;
        loop {
            match self.peek() {
                Tok::Eof => return,
                Tok::LBrace => depth += 1,
                Tok::RBrace => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                    if depth == 0 {
                        self.bump();
                        return;
                    }
                }
                Tok::Fn | Tok::Pub | Tok::Extern if depth == 0 => return,
                _ => {}
            }
            self.bump();
        }
    }

    // ---------------------------------------------------------------- types

    pub fn parse_type(&mut self) -> PResult<TypeExpr> {
        let start = self.span();
        let mut ty = match self.peek().clone() {
            Tok::LBracket => {
                self.bump();
                let inner = self.parse_type()?;
                if self.at(&Tok::Colon) {
                    let sp = self.span();
                    self.diags.push(
                        Diagnostic::error("E0116", sp, "map types are written `Map[K, V]`")
                            .help("for example `Map[Str, Int]`"),
                    );
                    return Err(());
                }
                self.expect(Tok::RBracket)?;
                TypeExpr { kind: TypeExprKind::List(Box::new(inner)), span: start.to(self.prev_span()) }
            }
            Tok::LParen => {
                self.bump();
                if self.eat(&Tok::RParen) {
                    TypeExpr { kind: TypeExprKind::Unit, span: start.to(self.prev_span()) }
                } else {
                    let mut elems = vec![self.parse_type()?];
                    while self.eat(&Tok::Comma) {
                        if self.at(&Tok::RParen) {
                            break;
                        }
                        elems.push(self.parse_type()?);
                    }
                    self.expect(Tok::RParen)?;
                    if elems.len() == 1 {
                        elems.pop().unwrap()
                    } else {
                        TypeExpr { kind: TypeExprKind::Tuple(elems), span: start.to(self.prev_span()) }
                    }
                }
            }
            Tok::Fn => {
                self.bump();
                self.expect(Tok::LParen)?;
                let mut params = Vec::new();
                loop {
                    if self.at(&Tok::RParen) {
                        break;
                    }
                    params.push(self.parse_type()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
                let ret = if self.eat(&Tok::Arrow) { Some(Box::new(self.parse_type()?)) } else { None };
                let effects = self.parse_effects()?;
                TypeExpr { kind: TypeExprKind::Fn { params, ret, effects }, span: start.to(self.prev_span()) }
            }
            Tok::Ident(ref s) if s == "Self" => {
                self.bump();
                TypeExpr { kind: TypeExprKind::SelfType, span: start }
            }
            Tok::Ident(_) => {
                let mut path = vec![self.ident()?];
                while self.at(&Tok::Dot) && matches!(self.peek_at(1), Tok::Ident(_)) {
                    self.bump();
                    path.push(self.ident()?);
                }
                let mut args = Vec::new();
                if self.at(&Tok::Lt) {
                    let sp = self.span();
                    self.diags.push(
                        Diagnostic::error("E0117", sp, "generic arguments use square brackets in Vow")
                            .help(format!("write `{}[...]` instead of `{}<...>`", path[0].name, path[0].name)),
                    );
                    return Err(());
                }
                if self.eat(&Tok::LBracket) {
                    loop {
                        if self.at(&Tok::RBracket) {
                            break;
                        }
                        args.push(self.parse_type()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::RBracket)?;
                }
                TypeExpr { kind: TypeExprKind::Named { path, args }, span: start.to(self.prev_span()) }
            }
            Tok::Amp => {
                let sp = self.span();
                self.diags.push(
                    Diagnostic::error("E0118", sp, "Vow has no references or pointers")
                        .help("values are passed by value (copies are cheap thanks to copy-on-write); use `inout` on a parameter to mutate the caller's variable")
                        .fix("remove `&`", sp, ""),
                );
                self.bump();
                if self.at(&Tok::Ident("mut".into())) {
                    self.bump();
                }
                return self.parse_type();
            }
            _ => {
                self.error_expected("a type");
                return Err(());
            }
        };
        while self.at(&Tok::Question) {
            self.bump();
            ty = TypeExpr { kind: TypeExprKind::Option(Box::new(ty)), span: start.to(self.prev_span()) };
        }
        Ok(ty)
    }

    // ---------------------------------------------------------------- blocks & statements

    pub fn parse_block(&mut self) -> PResult<Block> {
        let start = self.expect(Tok::LBrace)?;
        let save = self.no_struct;
        self.no_struct = false;
        let mut stmts = Vec::new();
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                break;
            }
            let before = self.pos;
            let errs = self.errors_here;
            match self.parse_stmt() {
                Ok(s) => stmts.push(s),
                Err(()) => {
                    self.recover_stmt();
                }
            }
            let _ = errs;
            if self.pos == before {
                self.bump();
            }
        }
        self.no_struct = save;
        let end = self.span();
        if self.at(&Tok::Eof) {
            self.diags.push(
                Diagnostic::error("E0119", end, "this block is never closed")
                    .label(start, "block opened here")
                    .help("add a closing `}`"),
            );
            return Ok(Block { stmts, span: start.to(end) });
        }
        self.bump();
        Ok(Block { stmts, span: start.to(end) })
    }

    fn end_stmt(&mut self) -> PResult<()> {
        match self.peek() {
            Tok::Newline | Tok::Semi => {
                self.bump();
                Ok(())
            }
            Tok::RBrace | Tok::Eof => Ok(()),
            _ => {
                self.error_expected("end of statement");
                Err(())
            }
        }
    }

    fn parse_stmt(&mut self) -> PResult<Stmt> {
        let start = self.span();
        match self.peek().clone() {
            Tok::Let | Tok::Var => {
                let mutable = self.bump().tok == Tok::Var;
                let pat = self.parse_pattern_binding(mutable)?;
                let ty = if self.eat(&Tok::Colon) { Some(self.parse_type()?) } else { None };
                let value = if self.eat(&Tok::Eq) {
                    Some(self.parse_expr()?)
                } else {
                    if self.at(&Tok::ColonColon) || self.at(&Tok::Colon) {
                        self.error_expected("`=`");
                        return Err(());
                    }
                    None
                };
                let span = start.to(self.prev_span());
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::Let { pat, ty, value, mutable }, span })
            }
            Tok::Return => {
                self.bump();
                let value = if matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::RBrace | Tok::Eof) {
                    None
                } else {
                    Some(self.parse_expr()?)
                };
                let span = start.to(self.prev_span());
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::Return(value), span })
            }
            Tok::Break => {
                self.bump();
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::Break, span: start })
            }
            Tok::Continue => {
                self.bump();
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::Continue, span: start })
            }
            Tok::While => {
                self.bump();
                let save = self.no_struct;
                self.no_struct = true;
                let cond = self.parse_expr();
                self.no_struct = save;
                let cond = cond?;
                let body = self.parse_block()?;
                let span = start.to(self.prev_span());
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::While { cond, body }, span })
            }
            Tok::Loop => {
                self.bump();
                let body = self.parse_block()?;
                let span = start.to(self.prev_span());
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::Loop(body), span })
            }
            Tok::For => {
                self.bump();
                let pat = self.parse_pattern_binding(false)?;
                if !self.at(&Tok::In) {
                    self.error_expected("`in`");
                    return Err(());
                }
                self.bump();
                let save = self.no_struct;
                self.no_struct = true;
                let iter = self.parse_expr();
                self.no_struct = save;
                let iter = iter?;
                let body = self.parse_block()?;
                let span = start.to(self.prev_span());
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::For { pat, iter, body }, span })
            }
            _ => {
                let e = self.parse_expr()?;
                let op = match self.peek() {
                    Tok::Eq => Some(AssignOp::Set),
                    Tok::PlusEq => Some(AssignOp::Add),
                    Tok::MinusEq => Some(AssignOp::Sub),
                    Tok::StarEq => Some(AssignOp::Mul),
                    Tok::SlashEq => Some(AssignOp::Div),
                    Tok::PercentEq => Some(AssignOp::Rem),
                    _ => None,
                };
                if let Some(op) = op {
                    self.bump();
                    let value = self.parse_expr()?;
                    let span = start.to(self.prev_span());
                    self.end_stmt()?;
                    return Ok(Stmt { kind: StmtKind::Assign { target: e, op, value }, span });
                }
                if matches!(self.peek(), Tok::Plus | Tok::Minus) && matches!(self.peek_at(1), Tok::Plus | Tok::Minus) {
                    let sp = self.span().to(self.toks[self.pos + 1].span);
                    let op = if *self.peek() == Tok::Plus { "+" } else { "-" };
                    self.diags.push(
                        Diagnostic::error("E0120", sp, format!("Vow has no `{op}{op}` operator"))
                            .fix(format!("write `{op}= 1`"), sp, format!(" {op}= 1")),
                    );
                    return Err(());
                }
                let span = start.to(self.prev_span());
                self.end_stmt()?;
                Ok(Stmt { kind: StmtKind::Expr(e), span })
            }
        }
    }

    // ---------------------------------------------------------------- patterns

    fn parse_pattern_binding(&mut self, mutable: bool) -> PResult<Pattern> {
        // `let` patterns: identifiers bind, tuples destructure.
        let p = self.parse_pattern()?;
        Ok(set_mut(p, mutable))
    }

    pub fn parse_pattern(&mut self) -> PResult<Pattern> {
        let first = self.parse_pattern_single()?;
        if self.at(&Tok::Pipe) {
            let mut alts = vec![first];
            while self.eat(&Tok::Pipe) {
                alts.push(self.parse_pattern_single()?);
            }
            let span = alts[0].span.to(alts.last().unwrap().span);
            return Ok(Pattern { kind: PatternKind::Or(alts), span });
        }
        Ok(first)
    }

    fn parse_pattern_single(&mut self) -> PResult<Pattern> {
        let start = self.span();
        match self.peek().clone() {
            Tok::Underscore => {
                self.bump();
                Ok(Pattern { kind: PatternKind::Wildcard, span: start })
            }
            Tok::Int(v) => {
                self.bump();
                self.maybe_range_pat(v, start)
            }
            Tok::Minus => {
                self.bump();
                match self.peek().clone() {
                    Tok::Int(v) => {
                        self.bump();
                        self.maybe_range_pat(-v, start)
                    }
                    _ => {
                        self.error_expected("an integer");
                        Err(())
                    }
                }
            }
            Tok::True | Tok::False => {
                let b = self.bump().tok == Tok::True;
                Ok(Pattern { kind: PatternKind::Bool(b), span: start })
            }
            Tok::Str(parts) => {
                self.bump();
                let s = parts
                    .iter()
                    .map(|p| match p {
                        StrPart::Lit(s) => s.clone(),
                        StrPart::Expr(e, _) => format!("{{{e}}}"),
                    })
                    .collect();
                Ok(Pattern { kind: PatternKind::Str(s), span: start })
            }
            Tok::LParen => {
                self.bump();
                let mut elems = Vec::new();
                loop {
                    if self.at(&Tok::RParen) {
                        break;
                    }
                    elems.push(self.parse_pattern()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
                if elems.len() == 1 {
                    return Ok(elems.pop().unwrap());
                }
                Ok(Pattern { kind: PatternKind::Tuple(elems), span: start.to(self.prev_span()) })
            }
            Tok::Var => {
                self.bump();
                let id = self.ident()?;
                Ok(Pattern { kind: PatternKind::Bind { name: id.name, mutable: true }, span: id.span })
            }
            Tok::Ident(_) => {
                let mut path = vec![self.ident()?];
                while self.at(&Tok::Dot) {
                    self.bump();
                    path.push(self.ident()?);
                }
                let is_upper = path.last().unwrap().name.chars().next().is_some_and(|c| c.is_uppercase());
                if self.at(&Tok::LParen) {
                    self.bump();
                    let mut fields = Vec::new();
                    loop {
                        if self.at(&Tok::RParen) {
                            break;
                        }
                        fields.push(self.parse_pattern()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::RParen)?;
                    return Ok(Pattern {
                        kind: PatternKind::Variant { path, fields, has_parens: true },
                        span: start.to(self.prev_span()),
                    });
                }
                if self.at(&Tok::LBrace) && is_upper && !self.no_struct_pattern() {
                    self.bump();
                    let mut fields = Vec::new();
                    let mut rest = false;
                    loop {
                        self.skip_newlines();
                        if self.at(&Tok::RBrace) {
                            break;
                        }
                        if self.eat(&Tok::DotDot) {
                            rest = true;
                            self.skip_newlines();
                            break;
                        }
                        let fname = self.ident()?;
                        let pat = if self.eat(&Tok::Colon) {
                            self.parse_pattern()?
                        } else {
                            Pattern { kind: PatternKind::Bind { name: fname.name.clone(), mutable: false }, span: fname.span }
                        };
                        fields.push((fname, pat));
                        self.skip_newlines();
                        if !self.eat(&Tok::Comma) {
                            self.skip_newlines();
                            break;
                        }
                    }
                    self.expect(Tok::RBrace)?;
                    return Ok(Pattern { kind: PatternKind::Struct { path, fields, rest }, span: start.to(self.prev_span()) });
                }
                if path.len() == 1 && !is_upper {
                    let id = path.pop().unwrap();
                    return Ok(Pattern { kind: PatternKind::Bind { name: id.name, mutable: false }, span: id.span });
                }
                Ok(Pattern { kind: PatternKind::Variant { path, fields: vec![], has_parens: false }, span: start.to(self.prev_span()) })
            }
            _ => {
                self.error_expected("a pattern");
                Err(())
            }
        }
    }

    fn no_struct_pattern(&self) -> bool {
        self.no_struct
    }

    fn maybe_range_pat(&mut self, lo: i64, start: Span) -> PResult<Pattern> {
        let inclusive = match self.peek() {
            Tok::DotDot => false,
            Tok::DotDotEq => true,
            _ => return Ok(Pattern { kind: PatternKind::Int(lo), span: start }),
        };
        self.bump();
        let neg = self.eat(&Tok::Minus);
        match self.peek().clone() {
            Tok::Int(v) => {
                self.bump();
                let hi = if neg { -v } else { v };
                Ok(Pattern { kind: PatternKind::Range { lo, hi, inclusive }, span: start.to(self.prev_span()) })
            }
            _ => {
                self.error_expected("an integer range end");
                Err(())
            }
        }
    }

    // ---------------------------------------------------------------- expressions

    pub fn parse_expr(&mut self) -> PResult<Expr> {
        let lhs = self.parse_binary(1)?;
        let inclusive = match self.peek() {
            Tok::DotDot => false,
            Tok::DotDotEq => true,
            _ => return Ok(lhs),
        };
        self.bump();
        let rhs = self.parse_binary(1)?;
        let span = lhs.span.to(rhs.span);
        Ok(self.mk(ExprKind::Range { lo: Box::new(lhs), hi: Box::new(rhs), inclusive }, span))
    }

    fn binop_info(&self) -> Option<(BinOp, u8)> {
        Some(match self.peek() {
            Tok::OrOr => (BinOp::Or, 1),
            Tok::AndAnd => (BinOp::And, 2),
            Tok::EqEq => (BinOp::Eq, 3),
            Tok::Ne => (BinOp::Ne, 3),
            Tok::Lt => (BinOp::Lt, 3),
            Tok::Le => (BinOp::Le, 3),
            Tok::Gt => (BinOp::Gt, 3),
            Tok::Ge => (BinOp::Ge, 3),
            Tok::Pipe => (BinOp::BitOr, 4),
            Tok::Caret => (BinOp::BitXor, 5),
            Tok::Amp => (BinOp::BitAnd, 6),
            Tok::Shl => (BinOp::Shl, 7),
            Tok::Shr => (BinOp::Shr, 7),
            Tok::Plus => (BinOp::Add, 8),
            Tok::Minus => (BinOp::Sub, 8),
            Tok::Star => (BinOp::Mul, 9),
            Tok::Slash => (BinOp::Div, 9),
            Tok::Percent => (BinOp::Rem, 9),
            _ => return None,
        })
    }

    fn parse_binary(&mut self, min_prec: u8) -> PResult<Expr> {
        let mut lhs = self.parse_unary()?;
        while let Some((op, prec)) = self.binop_info() {
            if prec < min_prec {
                break;
            }
            let op_span = self.bump().span;
            // Allow a line break after a binary operator.
            while self.at(&Tok::Newline) {
                self.bump();
            }
            let rhs = self.parse_binary(prec + 1)?;
            if prec == 3 {
                if let Some((_, 3)) = self.binop_info() {
                    let sp = self.span();
                    self.diags.push(
                        Diagnostic::error("E0121", sp, "comparison operators cannot be chained")
                            .label(op_span, "first comparison")
                            .help("split it: `a < b && b < c`"),
                    );
                    return Err(());
                }
            }
            let span = lhs.span.to(rhs.span);
            lhs = self.mk(ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span);
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> PResult<Expr> {
        let start = self.span();
        match self.peek() {
            Tok::Minus => {
                self.bump();
                let e = self.parse_unary()?;
                // Fold negative literals so `-9223372036854775808` style edge cases stay sane.
                if let ExprKind::Int(v) = e.kind {
                    let span = start.to(e.span);
                    return Ok(self.mk(ExprKind::Int(v.wrapping_neg()), span));
                }
                if let ExprKind::Float(v) = e.kind {
                    let span = start.to(e.span);
                    return Ok(self.mk(ExprKind::Float(-v), span));
                }
                let span = start.to(e.span);
                Ok(self.mk(ExprKind::Unary { op: UnOp::Neg, expr: Box::new(e) }, span))
            }
            Tok::Bang => {
                self.bump();
                let e = self.parse_unary()?;
                let span = start.to(e.span);
                Ok(self.mk(ExprKind::Unary { op: UnOp::Not, expr: Box::new(e) }, span))
            }
            Tok::Ident(s) if s == "not" => {
                let sp = self.span();
                self.diags.push(Diagnostic::error("E0122", sp, "use `!` for logical not").fix("replace with `!`", sp, "!"));
                self.bump();
                let e = self.parse_unary()?;
                let span = start.to(e.span);
                Ok(self.mk(ExprKind::Unary { op: UnOp::Not, expr: Box::new(e) }, span))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_args(&mut self) -> PResult<Vec<Arg>> {
        // assumes `(` consumed
        let mut args = Vec::new();
        loop {
            if self.at(&Tok::RParen) {
                break;
            }
            let inout = self.eat(&Tok::Inout);
            let name = if matches!(self.peek(), Tok::Ident(_)) && *self.peek_at(1) == Tok::Colon {
                let n = self.ident()?;
                self.bump();
                Some(n)
            } else {
                None
            };
            let save = self.no_struct;
            self.no_struct = false;
            let expr = self.parse_expr();
            self.no_struct = save;
            args.push(Arg { inout, name, expr: expr? });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        Ok(args)
    }

    fn parse_postfix(&mut self) -> PResult<Expr> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek().clone() {
                Tok::LParen => {
                    self.bump();
                    let args = self.parse_args()?;
                    let span = e.span.to(self.prev_span());
                    e = self.mk(ExprKind::Call { callee: Box::new(e), args }, span);
                }
                Tok::Dot => {
                    self.bump();
                    // allow line break after `.`
                    while self.at(&Tok::Newline) {
                        self.bump();
                    }
                    let name = match self.peek().clone() {
                        Tok::Int(i) => {
                            let sp = self.bump().span;
                            Ident { name: i.to_string(), span: sp }
                        }
                        Tok::Float(f) => {
                            // `t.0.1` lexes as `t` `.` `0.1`
                            let sp = self.span();
                            let text = format!("{f}");
                            self.bump();
                            let mut parts = text.split('.');
                            let a = parts.next().unwrap_or("0").to_string();
                            let b = parts.next().unwrap_or("0").to_string();
                            let mid = Span::new(sp.file, sp.lo, sp.lo + a.len() as u32);
                            let span = e.span.to(mid);
                            e = self.mk(ExprKind::Field { obj: Box::new(e), name: Ident { name: a, span: mid } }, span);
                            Ident { name: b, span: Span::new(sp.file, sp.hi - 1, sp.hi) }
                        }
                        _ => self.ident()?,
                    };
                    let span = e.span.to(name.span);
                    e = self.mk(ExprKind::Field { obj: Box::new(e), name }, span);
                }
                Tok::LBracket => {
                    self.bump();
                    let mut indices = Vec::new();
                    loop {
                        if self.at(&Tok::RBracket) {
                            break;
                        }
                        let save = self.no_struct;
                        self.no_struct = false;
                        let ix = self.parse_index_or_type_arg();
                        self.no_struct = save;
                        indices.push(ix?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.expect(Tok::RBracket)?;
                    let span = e.span.to(self.prev_span());
                    e = self.mk(ExprKind::Index { obj: Box::new(e), indices }, span);
                }
                Tok::Question => {
                    let sp = self.bump().span;
                    let span = e.span.to(sp);
                    e = self.mk(ExprKind::Try(Box::new(e)), span);
                }
                Tok::Ident(ref kw) if kw == "as" && matches!(self.peek_at(1), Tok::Ident(_)) => {
                    // `x as Float`: Vow converts with methods.
                    let as_sp = self.bump().span;
                    let ty_tok = self.bump();
                    let tname = match &ty_tok.tok {
                        Tok::Ident(n) => n.clone(),
                        _ => String::new(),
                    };
                    let whole = as_sp.to(ty_tok.span);
                    let method = match tname.as_str() {
                        "Float" | "f64" | "f32" | "float" | "double" => Some("to_float"),
                        "Int" | "i64" | "i32" | "usize" | "u64" | "int" => Some("to_int"),
                        "Str" | "String" | "str" => Some("to_str"),
                        _ => None,
                    };
                    let mut d = Diagnostic::error("E0123", whole, "Vow has no `as` casts");
                    if let Some(m) = method {
                        let fix_sp = Span::new(e.span.file, e.span.hi, ty_tok.span.hi);
                        d = d.fix(format!("convert with `.{m}()`"), fix_sp, format!(".{m}()"));
                    } else {
                        d = d.help("convert with a method: `.to_float()`, `.to_int()`, `.to_str()`");
                    }
                    self.diags.push(d);
                }
                Tok::LBrace if is_type_path(&e) && (!self.no_struct || (matches!(self.peek_at(1), Tok::Ident(_)) && *self.peek_at(2) == Tok::Colon)) => {
                    e = self.parse_struct_lit(e)?;
                }
                _ => break,
            }
        }
        Ok(e)
    }

    /// Inside `[...]` after an expression we may see an index expression or a
    /// type argument like `[Int]` or `Map[Str, Int]`; both parse as expressions,
    /// except `fn(...)` types and `T?` which are converted here.
    fn parse_index_or_type_arg(&mut self) -> PResult<Expr> {
        self.parse_expr()
    }

    fn parse_struct_lit(&mut self, path_expr: Expr) -> PResult<Expr> {
        let (path, type_args) = match expr_to_path(&path_expr) {
            Some(x) => x,
            None => {
                self.error_expected("a struct name");
                return Err(());
            }
        };
        self.expect(Tok::LBrace)?;
        let mut fields = Vec::new();
        let mut spread = None;
        loop {
            self.skip_newlines();
            if self.at(&Tok::RBrace) {
                break;
            }
            if self.eat(&Tok::DotDot) {
                spread = Some(Box::new(self.parse_expr()?));
                self.skip_newlines();
                break;
            }
            let name = self.ident()?;
            let value = if self.eat(&Tok::Colon) {
                self.parse_expr()?
            } else {
                // shorthand `Point { x, y }`
                let n = name.name.clone();
                self.mk(ExprKind::Ident(n), name.span)
            };
            fields.push((name, value));
            self.skip_newlines();
            if !self.eat(&Tok::Comma) {
                self.skip_newlines();
                break;
            }
        }
        self.expect(Tok::RBrace)?;
        let span = path_expr.span.to(self.prev_span());
        Ok(self.mk(ExprKind::StructLit { path, type_args, fields, spread }, span))
    }

    fn parse_primary(&mut self) -> PResult<Expr> {
        let start = self.span();
        match self.peek().clone() {
            Tok::Int(v) => {
                self.bump();
                Ok(self.mk(ExprKind::Int(v), start))
            }
            Tok::Float(v) => {
                self.bump();
                Ok(self.mk(ExprKind::Float(v), start))
            }
            Tok::True => {
                self.bump();
                Ok(self.mk(ExprKind::Bool(true), start))
            }
            Tok::False => {
                self.bump();
                Ok(self.mk(ExprKind::Bool(false), start))
            }
            Tok::Str(parts) => {
                self.bump();
                let mut pieces = Vec::new();
                for p in parts {
                    match p {
                        StrPart::Lit(s) => pieces.push(StrPiece::Lit(s)),
                        StrPart::Expr(text, off) => {
                            let e = self.parse_sub_expr(&text, off)?;
                            pieces.push(StrPiece::Expr(e));
                        }
                    }
                }
                Ok(self.mk(ExprKind::Str(pieces), start))
            }
            Tok::Ident(name) => {
                self.bump();
                if name == "nil" || name == "null" {
                    self.diags.push(
                        Diagnostic::error("E0123", start, format!("Vow has no `{name}`"))
                            .help("use `None` for an absent `Option` value")
                            .fix("replace with `None`", start, "None"),
                    );
                    return Ok(self.mk(ExprKind::Error, start));
                }
                Ok(self.mk(ExprKind::Ident(name), start))
            }
            Tok::SelfLower => {
                self.bump();
                Ok(self.mk(ExprKind::SelfValue, start))
            }
            Tok::LParen => {
                self.bump();
                if self.eat(&Tok::RParen) {
                    return Ok(self.mk(ExprKind::Unit, start.to(self.prev_span())));
                }
                let save = self.no_struct;
                self.no_struct = false;
                let first = self.parse_expr();
                let first = match first {
                    Ok(f) => f,
                    Err(()) => {
                        self.no_struct = save;
                        return Err(());
                    }
                };
                if self.eat(&Tok::Comma) {
                    let mut elems = vec![first];
                    loop {
                        if self.at(&Tok::RParen) {
                            break;
                        }
                        elems.push(self.parse_expr()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                    self.no_struct = save;
                    self.expect(Tok::RParen)?;
                    return Ok(self.mk(ExprKind::Tuple(elems), start.to(self.prev_span())));
                }
                self.no_struct = save;
                self.expect(Tok::RParen)?;
                Ok(first)
            }
            Tok::LBracket => {
                self.bump();
                let mut elems = Vec::new();
                let save = self.no_struct;
                self.no_struct = false;
                loop {
                    if self.at(&Tok::RBracket) {
                        break;
                    }
                    elems.push(self.parse_expr()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.no_struct = save;
                self.expect(Tok::RBracket)?;
                Ok(self.mk(ExprKind::List(elems), start.to(self.prev_span())))
            }
            Tok::LBrace => {
                // map literal `{k: v, ...}` or `{}`
                self.bump();
                let save = self.no_struct;
                self.no_struct = false;
                let mut entries = Vec::new();
                loop {
                    self.skip_newlines();
                    if self.at(&Tok::RBrace) {
                        break;
                    }
                    let k = self.parse_expr()?;
                    if !self.at(&Tok::Colon) {
                        self.no_struct = save;
                        let sp = self.span();
                        self.diags.push(
                            Diagnostic::error("E0124", sp, "expected `:` in map literal")
                                .help("`{` in expression position starts a map literal `{key: value}`; a block expression needs `if`, `match`, or a closure"),
                        );
                        return Err(());
                    }
                    self.bump();
                    let v = self.parse_expr()?;
                    entries.push((k, v));
                    self.skip_newlines();
                    if !self.eat(&Tok::Comma) {
                        self.skip_newlines();
                        break;
                    }
                }
                self.no_struct = save;
                self.expect(Tok::RBrace)?;
                Ok(self.mk(ExprKind::Map(entries), start.to(self.prev_span())))
            }
            Tok::If => self.parse_if(),
            Tok::Match => {
                self.bump();
                let save = self.no_struct;
                self.no_struct = true;
                let scrut = self.parse_expr();
                self.no_struct = save;
                let scrut = scrut?;
                self.expect(Tok::LBrace)?;
                let mut arms = Vec::new();
                loop {
                    self.skip_newlines();
                    if self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                        break;
                    }
                    let astart = self.span();
                    let pat = match self.parse_pattern() {
                        Ok(p) => p,
                        Err(()) => {
                            self.recover_stmt();
                            continue;
                        }
                    };
                    let guard = if self.eat(&Tok::If) { Some(self.parse_expr()?) } else { None };
                    if !self.at(&Tok::FatArrow) {
                        let sp = self.span();
                        let mut d = Diagnostic::error("E0125", sp, format!("expected `=>` after match pattern, found {}", self.peek().describe()));
                        if self.at(&Tok::Arrow) || self.at(&Tok::Colon) {
                            d = d.fix("use `=>`", sp, "=>");
                        }
                        self.diags.push(d);
                        if self.at(&Tok::Arrow) || self.at(&Tok::Colon) {
                            self.bump();
                        } else {
                            self.recover_stmt();
                            continue;
                        }
                    } else {
                        self.bump();
                    }
                    let body = if self.at(&Tok::LBrace) {
                        let b = self.parse_block()?;
                        let sp = b.span;
                        self.mk(ExprKind::Block(b), sp)
                    } else {
                        match self.parse_arm_body() {
                            Ok(b) => b,
                            Err(()) => {
                                self.recover_stmt();
                                continue;
                            }
                        }
                    };
                    arms.push(MatchArm { span: astart.to(self.prev_span()), pat, guard, body });
                    if !self.eat(&Tok::Comma) && !matches!(self.peek(), Tok::Newline | Tok::RBrace | Tok::Semi) {
                        self.error_expected("`,` or a new line after a match arm");
                        self.recover_stmt();
                    }
                }
                self.expect(Tok::RBrace)?;
                Ok(self.mk(ExprKind::Match { scrut: Box::new(scrut), arms }, start.to(self.prev_span())))
            }
            Tok::Fn => {
                // closure
                self.bump();
                self.expect(Tok::LParen)?;
                let mut params = Vec::new();
                loop {
                    if self.at(&Tok::RParen) {
                        break;
                    }
                    let name = self.ident()?;
                    let ty = if self.eat(&Tok::Colon) { Some(self.parse_type()?) } else { None };
                    params.push(ClosureParam { name, ty });
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RParen)?;
                let ret = if self.eat(&Tok::Arrow) { Some(self.parse_type()?) } else { None };
                let body = if self.eat(&Tok::FatArrow) {
                    self.parse_expr()?
                } else if self.at(&Tok::LBrace) {
                    let b = self.parse_block()?;
                    let sp = b.span;
                    self.mk(ExprKind::Block(b), sp)
                } else {
                    self.error_expected("`=>` or `{` after closure parameters");
                    return Err(());
                };
                let span = start.to(body.span);
                Ok(self.mk(ExprKind::Closure { params, ret, body: Box::new(body) }, span))
            }
            Tok::Pipe => {
                let sp = self.span();
                self.diags.push(
                    Diagnostic::error("E0126", sp, "closures are written `fn(x) => expr`")
                        .help("for example `xs.map(fn(x) => x * 2)`"),
                );
                Err(())
            }
            _ => {
                self.error_expected("an expression");
                Err(())
            }
        }
    }

    fn parse_arm_body(&mut self) -> PResult<Expr> {
        // `return`, `break`, `continue` are allowed as arm bodies: wrap in a block.
        match self.peek() {
            Tok::Return | Tok::Break | Tok::Continue => {
                let start = self.span();
                let stmt = match self.peek() {
                    Tok::Return => {
                        self.bump();
                        let value = if matches!(self.peek(), Tok::Newline | Tok::Comma | Tok::RBrace) { None } else { Some(self.parse_expr()?) };
                        Stmt { kind: StmtKind::Return(value), span: start.to(self.prev_span()) }
                    }
                    Tok::Break => {
                        self.bump();
                        Stmt { kind: StmtKind::Break, span: start }
                    }
                    _ => {
                        self.bump();
                        Stmt { kind: StmtKind::Continue, span: start }
                    }
                };
                let span = stmt.span;
                Ok(self.mk(ExprKind::Block(Block { stmts: vec![stmt], span }), span))
            }
            _ => self.parse_expr(),
        }
    }

    fn parse_if(&mut self) -> PResult<Expr> {
        let start = self.bump().span; // if
        if self.eat(&Tok::Let) {
            let pat = self.parse_pattern()?;
            self.expect(Tok::Eq)?;
            let save = self.no_struct;
            self.no_struct = true;
            let value = self.parse_expr();
            self.no_struct = save;
            let value = value?;
            let then = self.parse_block()?;
            let els = self.parse_else()?;
            let span = start.to(self.prev_span());
            return Ok(self.mk(ExprKind::IfLet { pat, value: Box::new(value), then, els }, span));
        }
        let save = self.no_struct;
        self.no_struct = true;
        let cond = self.parse_expr();
        self.no_struct = save;
        let cond = cond?;
        let then = self.parse_block()?;
        let els = self.parse_else()?;
        let span = start.to(self.prev_span());
        Ok(self.mk(ExprKind::If { cond: Box::new(cond), then, els }, span))
    }

    fn parse_else(&mut self) -> PResult<Option<Box<Expr>>> {
        if !self.eat(&Tok::Else) {
            return Ok(None);
        }
        if self.at(&Tok::If) {
            return Ok(Some(Box::new(self.parse_if()?)));
        }
        let b = self.parse_block()?;
        let sp = b.span;
        Ok(Some(Box::new(self.mk(ExprKind::Block(b), sp))))
    }

    fn parse_sub_expr(&mut self, text: &str, offset: u32) -> PResult<Expr> {
        let lexed = lexer::lex_at(self.file, text, offset, self.diags);
        let mut toks: Vec<Token> = lexed.tokens.into_iter().filter(|t| t.tok != Tok::Newline).collect();
        let eof_span = toks.last().map(|t| t.span).unwrap_or_default();
        if toks.is_empty() {
            toks.push(Token { tok: Tok::Eof, span: eof_span });
        }
        let mut sub = Parser { toks, pos: 0, file: self.file, diags: self.diags, next_id: self.next_id, no_struct: false, errors_here: 0 };
        // Errors inside one interpolation stay local to it, so the rest of the file still parses.
        let Ok(e) = sub.parse_expr() else {
            return Ok(sub.mk(ExprKind::Error, eof_span));
        };
        if !sub.at(&Tok::Eof) {
            let sp = sub.span();
            let mut d = Diagnostic::error("E0106", sp, "unexpected tokens in string interpolation");
            d = if sub.at(&Tok::Colon) {
                d.help("Vow has no format specifiers: use `{x.fixed(2)}` for decimals, `{x.to_str().pad_left(5, \" \")}` for width")
            } else {
                d.help("interpolate one expression: \"{a + b}\"")
            };
            sub.diags.push(d);
            return Ok(sub.mk(ExprKind::Error, sp));
        }
        Ok(e)
    }
}

fn set_mut(mut p: Pattern, mutable: bool) -> Pattern {
    p.kind = match p.kind {
        PatternKind::Bind { name, .. } => PatternKind::Bind { name, mutable },
        PatternKind::Tuple(ps) => PatternKind::Tuple(ps.into_iter().map(|q| set_mut(q, mutable)).collect()),
        other => other,
    };
    p
}

fn is_type_path(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Ident(n) => n.chars().next().is_some_and(|c| c.is_uppercase()),
        ExprKind::Field { obj, name } => {
            name.name.chars().next().is_some_and(|c| c.is_uppercase()) && matches!(obj.kind, ExprKind::Ident(_))
        }
        ExprKind::Index { obj, .. } => is_type_path(obj),
        _ => false,
    }
}

/// Convert `a.B[T]` style expressions into a path and type arguments.
pub fn expr_to_path(e: &Expr) -> Option<(Vec<Ident>, Vec<TypeExpr>)> {
    match &e.kind {
        ExprKind::Ident(n) => Some((vec![Ident { name: n.clone(), span: e.span }], vec![])),
        ExprKind::Field { obj, name } => {
            let (mut p, args) = expr_to_path(obj)?;
            if !args.is_empty() {
                return None;
            }
            p.push(name.clone());
            Some((p, vec![]))
        }
        ExprKind::Index { obj, indices } => {
            let (p, args) = expr_to_path(obj)?;
            if !args.is_empty() {
                return None;
            }
            let mut targs = Vec::new();
            for ix in indices {
                targs.push(expr_to_type(ix)?);
            }
            Some((p, targs))
        }
        _ => None,
    }
}

/// Interpret an expression as a type (used for explicit generic arguments).
pub fn expr_to_type(e: &Expr) -> Option<TypeExpr> {
    let kind = match &e.kind {
        ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::Index { .. } => {
            let (path, args) = expr_to_path(e)?;
            TypeExprKind::Named { path, args }
        }
        ExprKind::List(elems) if elems.len() == 1 => TypeExprKind::List(Box::new(expr_to_type(&elems[0])?)),
        ExprKind::Tuple(elems) => TypeExprKind::Tuple(elems.iter().map(expr_to_type).collect::<Option<Vec<_>>>()?),
        ExprKind::Unit => TypeExprKind::Unit,
        ExprKind::Try(inner) => TypeExprKind::Option(Box::new(expr_to_type(inner)?)),
        _ => return None,
    };
    Some(TypeExpr { kind, span: e.span })
}

//! Expressions.

use std::sync::Arc;

use vow_diag::{close_matches, Diagnostic, Safety, Span};
use vow_hir::items::{item_info, ItemKind, Vis};
use vow_hir::modules::{module_of, Def};
use vow_hir::ItemId;
use vow_syntax::{SyntaxKind::*, SyntaxNode};

use crate::infer::{exprs, ident, BodyKind, Contract, Infer, VarKind};
use crate::lower::{adt_def, info, module_member};
use crate::ty::{Effects, FnTy, ParamTy, Ty};

/// What a name in value position refers to.
#[derive(Clone, Debug)]
pub enum Res {
    Local((usize, usize)),
    Item(ItemId, ItemKind),
    Module(u32),
    /// A type used as a value's qualifier: `Point.new`, `Color.Red`.
    Type(Ty),
    Variant(ItemId, u32),
    Error,
}

impl Infer<'_> {
    pub fn int_ty(&self) -> Ty {
        self.b
            .int
            .map(|i| Ty::named(i, vec![]))
            .unwrap_or(Ty::Error)
    }
    pub fn float_ty(&self) -> Ty {
        self.b
            .float
            .map(|i| Ty::named(i, vec![]))
            .unwrap_or(Ty::Error)
    }
    pub fn bool_ty(&self) -> Ty {
        self.b
            .bool_
            .map(|i| Ty::named(i, vec![]))
            .unwrap_or(Ty::Error)
    }
    pub fn str_ty(&self) -> Ty {
        self.b
            .str_
            .map(|i| Ty::named(i, vec![]))
            .unwrap_or(Ty::Error)
    }
    pub fn never_ty(&self) -> Ty {
        self.b
            .never
            .map(|i| Ty::named(i, vec![]))
            .unwrap_or(Ty::Error)
    }
    pub fn list_of(&self, t: Ty) -> Ty {
        self.b
            .list
            .map(|i| Ty::named(i, vec![t]))
            .unwrap_or(Ty::Error)
    }
    pub fn option_of(&self, t: Ty) -> Ty {
        self.b
            .option
            .map(|i| Ty::named(i, vec![t]))
            .unwrap_or(Ty::Error)
    }
    pub fn head_is(&self, t: &Ty, h: Option<ItemId>) -> bool {
        matches!(self.shallow(t), Ty::Named(x, _) if Some(x) == h)
    }
    pub fn args_of(&self, t: &Ty) -> Vec<Ty> {
        match self.shallow(t) {
            Ty::Named(_, a) => a.to_vec(),
            _ => Vec::new(),
        }
    }

    /// Checks an expression, using `want` to guide inference. The result
    /// is not yet checked against `want`; see [`Infer::check`].
    pub fn expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let prior_diverged = std::mem::take(&mut self.diverged);
        let prior_unreachable = self.flow_unreachable;
        self.flow_unreachable |= prior_diverged;
        if !matches!(
            n.kind(),
            IF_EXPR | MATCH_EXPR | SELECT_EXPR | LOOP_EXPR | BLOCK | PAREN_EXPR
        ) {
            self.discard_tail = false;
        }
        let t = self.expr_inner(n, want);
        // An eager aggregate cannot produce a value if one of its operands exits.
        let t = if self.diverged && matches!(n.kind(), TUPLE_EXPR | STRUCT_LIT | LIST_EXPR) {
            self.never_ty()
        } else {
            t
        };
        let sp = n.span();
        if let Some(lp) = self.discarded_break_leaves.remove(&(sp.start, sp.end)) {
            self.discarded_at(n, &t, Some(&lp));
        }
        if matches!(n.kind(), CALL_EXPR | METHOD_CALL_EXPR | INDEX_EXPR)
            && self.data_result_type(&t, false, &mut Vec::new())
        {
            self.plain_call_results.insert((sp.start, sp.end));
        }
        if self.diverged || self.is_never(&t) {
            self.diverging_values.insert((sp.start, sp.end));
        }
        if n.kind() == PATH_EXPR {
            if let Some(at) = self.find_local(n.text().trim()) {
                if self.local(at).captures_scope {
                    self.scope_values.insert((sp.start, sp.end));
                }
                if let Some(name) = self.local(at).captured_star.clone() {
                    self.value_star.insert((sp.start, sp.end), name);
                } else if self.star_ok && self.local(at).star {
                    self.value_star
                        .insert((sp.start, sp.end), n.text().trim().to_owned());
                }
                self.local_captures
                    .insert((sp.start, sp.end), self.local(at).unsendable.clone());
            }
        }
        self.flow_unreachable = prior_unreachable;
        self.diverged |= prior_diverged;
        self.rec_expr(n, &t);
        if self.is_never(&t) {
            self.diverged = true;
        }
        t
    }

    /// Checks an expression against an expected type.
    pub fn check(&mut self, n: &SyntaxNode, want: &Ty) -> Ty {
        let t = self.expr(n, Some(want));
        self.coerce(&t, want, n.trimmed_span());
        t
    }

    fn expr_inner(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        match n.kind() {
            LITERAL => self.literal(n, want, false),
            STRING => {
                for i in n.children_of(INTERPOLATION) {
                    for e in exprs(&i).collect::<Vec<_>>() {
                        let t = self.expr(&e, None);
                        self.require_show(&t, e.trimmed_span());
                    }
                }
                self.str_ty()
            }
            PATH_EXPR => self.path_expr(n, want),
            SELF_EXPR => match self.find_local("self") {
                Some(at) => self.use_local(at, n.trimmed_span()),
                None => {
                    let name = self.fn_name.clone();
                    let d = Diagnostic::error("E0224", self.loc(n.trimmed_span()), format!("`self` is not available in `{name}`, which has no `self` parameter"))
                        .label("no receiver here")
                        .note(format!("only a method, a function in an `impl` whose first parameter is `self`, has a receiver (7.3); make `{name}` a method with `fn {name}(self, ...)`, or pass the value as a parameter"));
                    self.err(d);
                    Ty::Error
                }
            },
            PAREN_EXPR => match exprs(n).next() {
                Some(e) => self.expr(&e, want),
                None => Ty::unit(),
            },
            UNIT_EXPR => Ty::unit(),
            TUPLE_EXPR => {
                let wants: Vec<Ty> = match want.map(|w| self.shallow(w)) {
                    Some(Ty::Tuple(ts)) => ts.to_vec(),
                    _ => Vec::new(),
                };
                let es: Vec<SyntaxNode> = exprs(n).collect();
                let ts: Vec<Ty> = es
                    .iter()
                    .enumerate()
                    .map(|(i, e)| match wants.get(i).cloned() {
                        Some(w) if wants.len() == es.len() => self.check(e, &w),
                        _ => self.expr(e, None),
                    })
                    .collect();
                Ty::Tuple(ts.into())
            }
            LIST_EXPR => self.list_expr(n, want),
            MAP_EXPR => self.map_expr(n, want),
            STRUCT_LIT => self.struct_lit(n, want),
            CALL_EXPR => self.call_expr(n, want),
            METHOD_CALL_EXPR => self.method_call(n, want),
            FIELD_EXPR => self.field_expr(n),
            INDEX_EXPR => self.index_expr(n),
            TRY_EXPR => self.try_expr(n),
            PREFIX_EXPR => self.prefix(n, want),
            BIN_EXPR => self.binary(n, want),
            RANGE_EXPR => {
                let es: Vec<SyntaxNode> = exprs(n).collect();
                let elem = match want.map(|w| self.shallow(w)) {
                    Some(Ty::Named(h, a)) if Some(h) == self.b.range && a.len() == 1 => {
                        a[0].clone()
                    }
                    _ => self.fresh(),
                };
                for e in &es {
                    self.check(e, &elem);
                }
                let r = self.resolve(&elem);
                if let Ty::Named(h, _) = &r {
                    if self.b.int_kind(*h).is_none()
                        && !crate::interfaces::is_ffi_int(self.db, &self.b, *h)
                    {
                        let s = self.show(&r);
                        let d = Diagnostic::error(
                            "E0301",
                            self.loc(n.trimmed_span()),
                            format!("a range needs integer bounds, found `{s}`"),
                        )
                        .label("not an integer");
                        self.err(d);
                    }
                }
                if self.diverged {
                    return self.never_ty();
                }
                self.b
                    .range
                    .map(|r| Ty::named(r, vec![elem]))
                    .unwrap_or(Ty::Error)
            }
            IF_EXPR => self.if_expr(n, want),
            MATCH_EXPR => self.match_expr(n, want),
            WHILE_EXPR | FOR_EXPR | LOOP_EXPR => self.loop_expr(n, want),
            BREAK_EXPR => self.break_expr(n),
            CONTINUE_EXPR => {
                self.find_loop(n, "continue");
                self.never_ty()
            }
            RETURN_EXPR => {
                if !self.closures.is_empty() {
                    let ret = self
                        .closures
                        .last()
                        .map(|c| c.ret.clone())
                        .unwrap_or(Ty::Error);
                    match exprs(n).next() {
                        Some(e) => {
                            self.check(&e, &ret);
                        }
                        None => self.bare_return(&ret, n, "closure"),
                    }
                } else {
                    let ret = self.ret.clone();
                    match exprs(n).next() {
                        Some(e) => {
                            self.check(&e, &ret);
                            self.star_escape(&e);
                        }
                        None => self.bare_return(&ret, n, "function"),
                    }
                }
                self.never_ty()
            }
            CLOSURE_EXPR => {
                let want_fn = match want.map(|w| self.shallow(w)) {
                    Some(Ty::Fn(f)) => Some((*f).clone()),
                    _ => None,
                };
                self.closure(n, want_fn).0
            }
            SELECT_EXPR => self.select_expr(n, want),
            BLOCK => self.block(n, want),
            LET_COND => {
                // `let` outside an `if` or `while` condition was reported by
                // the parser.
                self.condition(n);
                self.bool_ty()
            }
            _ => Ty::Error,
        }
    }

    /// `return` with no value returns `()`, so the function or closure
    /// must return `()` (4.14, E0305).
    fn bare_return(&mut self, ret: &Ty, n: &SyntaxNode, what: &str) {
        // `return` alone gives `()`, which is not `Never` (4.14).
        let never = self.is_never(ret);
        if !never && self.unify(ret, &Ty::unit()) {
            return;
        }
        let rs = self.show(ret);
        let d = Diagnostic::error("E0305", self.loc(n.trimmed_span()), format!("this `return` has no value, but the {what} returns `{rs}`"))
            .label(format!("needs a `{rs}`"))
            .note("`return` without a value is only for functions and closures that return `()` (4.14); write `return value`");
        self.err(d);
    }

    pub fn require_show(&mut self, t: &Ty, span: Span) {
        let Some(show) = self.b.show else { return };
        self.require(t, show, span, None);
    }

    /// Reports E0307 when `t` does not implement `iface`.
    pub fn require(&mut self, t: &Ty, iface: ItemId, span: Span, why: Option<String>) -> bool {
        let r = self.resolve(t);
        if r.has_unknowns() {
            if r.has_error() {
                return true;
            }
            self.pending_bounds.push((span, t.clone(), iface, why));
            return true;
        }
        self.require_now(&r, iface, span, why)
    }

    pub fn require_now(&mut self, r: &Ty, iface: ItemId, span: Span, why: Option<String>) -> bool {
        let missing = self.env().missing(r, iface, 0);
        let Some(part) = missing else { return true };
        let ts = self.show(r);
        let iname = self.b.display_name(self.db, iface);
        let mut d = Diagnostic::error(
            "E0307",
            self.loc(span),
            format!("`{ts}` does not implement `{iname}`"),
        )
        .label(format!("needs `{iname}`"));
        if let Some(w) = why {
            d = d.note(w);
        }
        if !part.is_empty() {
            d = d.note(format!("the part `{ts}{part}` does not implement `{iname}`, so the structural implementation does not apply (7.8)"));
        }
        if let Ty::Param(o, i, name) = r {
            if *i != u32::MAX {
                d = d.note(format!(
                    "add the bound to the type parameter: `{name}: {iname}`"
                ));
                if let Some(fix) = self.bound_fix(*o, name, &iname) {
                    d = d.fix(fix);
                }
            }
        } else if let Ty::Named(h, _) = r {
            if !vow_hir::items::is_std_path(h.file(self.db).path(self.db)) {
                d = d.note(format!("implement it: `impl {iname} for {ts} {{ ... }}`"));
            }
        }
        self.err(d);
        false
    }

    fn bound_fix(
        &self,
        owner: ItemId,
        name: &str,
        iname: &str,
    ) -> Option<vow_diag::Fix<vow_hir::Loc>> {
        if owner != self.item {
            return None;
        }
        let n = crate::lower::syntax(self.db, owner)?;
        let gp = n.child(GENERIC_PARAMS)?;
        let p = gp
            .children_of(GENERIC_PARAM)
            .find(|p| p.first_token().is_some_and(|t| t.text() == name))?;
        let (at, text) = match p.child(BOUNDS) {
            Some(bs) => (Span::at(bs.trimmed_span().end), format!(" + {iname}")),
            None => (Span::at(p.trimmed_span().end), format!(": {iname}")),
        };
        Some(vow_diag::Fix {
            message: format!("add the bound `{name}: {iname}`"),
            safety: Safety::Suggestion,
            edits: vec![vow_diag::Edit {
                loc: self.loc(at),
                text,
            }],
        })
    }

    pub fn literal(&mut self, n: &SyntaxNode, want: Option<&Ty>, negative: bool) -> Ty {
        let Some(t) = n.first_token() else {
            return Ty::Error;
        };
        match t.kind() {
            INT => {
                let v = self.fresh_kind(VarKind::Int);
                if let Some(w) = want {
                    let w = self.shallow(w);
                    // An integer literal where a float is expected is that
                    // float (1.6): `let f: Float = 2`.
                    if matches!(&w, Ty::Named(h, _) if self.b.is_float(*h)) {
                        return w;
                    }
                    if let Ty::Named(h, _) = &w {
                        if self.b.int_kind(*h).is_some()
                            || crate::interfaces::is_ffi_int(self.db, &self.b, *h)
                        {
                            self.unify(&v, &w);
                        }
                    }
                }
                self.int_literals.push((
                    n.trimmed_span(),
                    t.text().to_string(),
                    negative,
                    v.clone(),
                ));
                v
            }
            FLOAT => {
                let v = self.fresh_kind(VarKind::Float);
                if let Some(w) = want {
                    let w = self.shallow(w);
                    if let Ty::Named(h, _) = &w {
                        if self.b.is_float(*h) {
                            self.unify(&v, &w);
                        }
                    }
                }
                v
            }
            TRUE_KW | FALSE_KW => self.bool_ty(),
            _ => self.str_ty(),
        }
    }

    // ----- Names -----

    /// What a single name refers to in value position.
    pub fn resolve_name(&mut self, name: &str, span: Span, want: Option<&Ty>) -> Option<Res> {
        if let Some(at) = self.find_local(name) {
            return Some(Res::Local(at));
        }
        if name == "Self" {
            return self.lower.self_ty.clone().map(Res::Type);
        }
        if let Some(p) = self.generics.iter().rev().find(|p| &*p.name == name) {
            return Some(Res::Type(p.ty.clone()));
        }
        if let Some(def) = self.names.lookup(name) {
            return Some(match def {
                Def::Item(id) => {
                    let k = info(self.db, id).map(|i| i.kind).unwrap_or(ItemKind::Fn);
                    if matches!(
                        k,
                        ItemKind::Struct
                            | ItemKind::Enum
                            | ItemKind::Alias
                            | ItemKind::Handle
                            | ItemKind::ExternStruct
                            | ItemKind::ExternEnum
                    ) {
                        let n = crate::lower::generic_count(self.db, id);
                        let args: Vec<Ty> = (0..n).map(|_| self.fresh()).collect();
                        let ty = if k == ItemKind::Alias {
                            self.alias_value_ty(id, args)
                        } else {
                            Ty::named(id, args)
                        };
                        Res::Type(ty)
                    } else {
                        Res::Item(id, k)
                    }
                }
                Def::Variant(e, i) => Res::Variant(e, i),
                Def::Module(m) => Res::Module(m),
            });
        }
        if name == "ffi" {
            if let Some(m) = self.b.ffi_module {
                return Some(Res::Module(m));
            }
        }
        // A bare variant name: from the expected type, or the one enum in
        // scope that has it (3.6).
        if let Some(w) = want {
            if let Ty::Named(e, _) = self.shallow(w) {
                if let Some(i) = variant_index(self.db, e, name) {
                    return Some(Res::Variant(e, i));
                }
            }
        }
        let cands = self.variant_candidates(name);
        match cands.len() {
            0 => None,
            1 => Some(Res::Variant(cands[0].0, cands[0].1)),
            _ => {
                let names: Vec<String> = cands
                    .iter()
                    .map(|(e, _)| self.b.display_name(self.db, *e))
                    .collect();
                let mut d = Diagnostic::error(
                    "E0222",
                    self.loc(span),
                    format!(
                        "`{name}` is a variant of more than one enum: {}",
                        names
                            .iter()
                            .map(|n| format!("`{n}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                )
                .label("ambiguous")
                .note("qualify the variant with its enum's name");
                d = d.fix_edit(
                    Safety::Suggestion,
                    format!("write `{}.{name}`", names[0]),
                    self.loc(span),
                    format!("{}.{name}", names[0]),
                );
                self.err(d);
                Some(Res::Error)
            }
        }
    }

    fn alias_value_ty(&mut self, id: ItemId, args: Vec<Ty>) -> Ty {
        let mut l = crate::lower::Lower::new(self.db, id);
        l.report = false;
        let Some(node) = crate::lower::syntax(self.db, id) else {
            return Ty::Error;
        };
        let names = crate::lower::generic_names(&node);
        for (i, n) in names.iter().enumerate() {
            l.params.push(crate::lower::GenericParam {
                name: Arc::from(n.as_str()),
                ty: args.get(i).cloned().unwrap_or(Ty::Error),
                bounds: Vec::new(),
            });
        }
        let target = node
            .children()
            .find(|c| crate::lower::is_type_node(c.kind()));
        match target {
            Some(t) => l.ty(&t),
            None => Ty::named(id, args),
        }
    }

    /// Enums visible here with a variant called `name`.
    pub fn variant_candidates(&self, name: &str) -> Vec<(ItemId, u32)> {
        let mut out = Vec::new();
        let mut scopes = vec![self.names.scope.clone()];
        if let Some(p) = &self.names.prelude {
            scopes.push(p.clone());
        }
        for s in scopes {
            for (_, id, kind, _) in s.items.iter() {
                if *kind == ItemKind::Enum {
                    if let Some(i) = variant_index(self.db, *id, name) {
                        if !out.iter().any(|(e, _)| e == id) {
                            out.push((*id, i));
                        }
                    }
                }
            }
        }
        out
    }

    pub fn unknown_name(&mut self, name: &str, span: Span) {
        let mut cands = self.all_local_names();
        cands.extend(self.names.all_names());
        let close = close_matches(name, cands.iter().map(String::as_str));
        let mut d = Diagnostic::error("E0227", self.loc(span), format!("unknown name `{name}`"))
            .label("not found in this scope");
        if let Some(c) = close.first() {
            d = d.label(format!("did you mean `{c}`?"));
            d = d.fix_edit(
                Safety::Suggestion,
                format!("write `{c}`"),
                self.loc(span),
                c.clone(),
            );
        }
        self.err(d);
    }

    fn path_expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let Some(t) = n.first_token() else {
            return Ty::Error;
        };
        let name = t.text().to_string();
        let span = t.span();
        if name == "result"
            && self.find_local("result").is_none()
            && self.contract != Contract::Ensures
            && self.names.lookup("result").is_none()
        {
            let d = Diagnostic::error("E0701", self.loc(span), "`result` is only available in an `ensures` clause")
                .label("not in `ensures`")
                .note("`result` names the function's return value, which exists only after the body runs (9.2)");
            self.err(d);
            return Ty::Error;
        }
        match self.resolve_name(&name, span, want) {
            None => {
                self.unknown_name(&name, span);
                Ty::Error
            }
            Some(r) => self.res_value(r, span, &name, want),
        }
    }

    /// The value a resolved name denotes.
    pub fn res_value(&mut self, r: Res, span: Span, name: &str, want: Option<&Ty>) -> Ty {
        match r {
            Res::Local(at) => self.use_local(at, span),
            Res::Item(id, kind) => self.item_value(id, kind, span),
            Res::Variant(e, i) => self.variant_value(e, i, span, want),
            Res::Module(_) => {
                let d = Diagnostic::error(
                    "E0226",
                    self.loc(span),
                    format!("`{name}` is a module, not a value"),
                )
                .label("module")
                .note(format!("use one of its items: `{name}.item`"));
                self.err(d);
                Ty::Error
            }
            Res::Type(t) => {
                let s = self.show(&t);
                let d = Diagnostic::error("E0225", self.loc(span), format!("`{s}` is a type, not a value"))
                    .label("type")
                    .note(format!("to build a value, call a constructor such as `{s}.new(...)` or write a struct literal `{s} {{ ... }}`"));
                self.err(d);
                Ty::Error
            }
            Res::Error => Ty::Error,
        }
    }

    pub fn use_local(&mut self, at: (usize, usize), span: Span) -> Ty {
        self.local_mut(at).used = true;
        let l = self.local(at).clone();
        self.rec_use(span, l.span);
        if !l.init {
            if !self.reported.contains(&l.span) {
                self.reported.push(l.span);
                let d = Diagnostic::error("E0311", self.loc(span), format!("`{}` is read before it is definitely assigned", l.name))
                    .label("may be unassigned here")
                    .secondary(self.loc(l.span), "declared without a value")
                    .note("every path to this read must assign the variable first (3.4); assign it in every branch or give it a value where it is declared");
                self.err(d);
            }
            self.local_mut(at).init = true;
        }
        if l.depth < self.depth() {
            // A later assignment can fix the type used by dispatch inside this closure.
            // Replay that constraint before computing the closure's effects.
            if self.resolve(&l.ty).has_unknowns() {
                if let Some(known) = self.capture_types.get(&l.span.start).cloned() {
                    if !self.unify_index_types(&l.ty, &known) {
                        self.mismatch(&l.ty, &known, span);
                    }
                } else {
                    self.pending_capture_types
                        .push((l.span.start, l.ty.clone()));
                }
            }
            if let Some(c) = self.closures.last_mut() {
                if !c.captures.iter().any(|(n, _)| n == &l.name) {
                    c.captures.push((l.name.clone(), l.ty.clone()));
                }
            }
        }
        if l.star && !self.star_ok {
            let d = Diagnostic::error("E0407", self.loc(span), format!("`{}` accepts any effects, so it can only be called or passed to another `uses *` parameter", l.name))
                .label("escapes")
                .note("a `uses *` parameter takes the effects of the caller's argument (8.4); storing or returning it would let those effects happen where they are not declared. Give the parameter a type with explicit effects instead");
            self.err(d);
        }
        l.ty
    }

    /// W0006: a use of an item marked `@deprecated` (6.8).
    pub fn deprecated_use(&mut self, id: ItemId, span: Span) {
        let attrs = crate::lower::item_attributes(self.db, id);
        let Some((_, msg)) = attrs.iter().find(|a| a.0 == "deprecated") else {
            return;
        };
        let msg = msg.clone();
        let name = info(self.db, id).map(|i| i.name).unwrap_or_default();
        // A deprecated item may use itself and its deprecated neighbours.
        if crate::lower::has_attribute(self.db, self.item, "deprecated") {
            return;
        }
        let mut d = Diagnostic::error(
            "W0006",
            self.loc(span),
            format!(
                "`{name}` is deprecated{}",
                msg.as_ref().map(|m| format!(": {m}")).unwrap_or_default()
            ),
        )
        .label("deprecated");
        d = d.note("the item still works, but its author marked it for removal (6.8); migrate to the replacement");
        self.err(d);
    }

    fn item_value(&mut self, id: ItemId, kind: ItemKind, span: Span) -> Ty {
        self.deprecated_use(id, span);
        match kind {
            ItemKind::Fn | ItemKind::ExternFn | ItemKind::Method => {
                let c = self.callee_of(id, None, None);
                self.rec_value(
                    span,
                    crate::record::ValueRec::Fn {
                        item: id,
                        generic_args: c.generic_args.clone(),
                        inst: c.inst.clone(),
                    },
                );
                Ty::Fn(Arc::new(FnTy {
                    params: c
                        .params
                        .iter()
                        .map(|p| ParamTy {
                            ty: p.1.clone(),
                            inout: p.2,
                            label: None,
                        })
                        .collect(),
                    ret: c.ret.clone(),
                    effects: c.effects,
                    star: false,
                }))
            }
            ItemKind::Const | ItemKind::AssocConst => {
                if self.kind == BodyKind::Const {
                    self.const_refs.push((id, span));
                }
                self.rec_value(span, crate::record::ValueRec::Const(id, None));
                crate::lower::const_ty(self.db, id).clone()
            }
            _ => {
                let name = info(self.db, id).map(|i| i.name).unwrap_or_default();
                let d =
                    Diagnostic::error("E0225", self.loc(span), format!("`{name}` is not a value"))
                        .label("not a value");
                self.err(d);
                Ty::Error
            }
        }
    }

    /// A variant used as a value: a unit variant, or a constructor function.
    pub fn variant_value(&mut self, e: ItemId, i: u32, span: Span, want: Option<&Ty>) -> Ty {
        self.rec_value(span, crate::record::ValueRec::Variant(e, i));
        let (ety, fields) = self.instantiate_variant(e, i, want);
        if fields.is_empty() {
            ety
        } else {
            Ty::Fn(Arc::new(FnTy {
                params: fields
                    .into_iter()
                    .map(|t| ParamTy {
                        ty: t,
                        inout: false,
                        label: None,
                    })
                    .collect(),
                ret: ety,
                effects: Effects::NONE,
                star: false,
            }))
        }
    }

    /// The enum type with fresh arguments (or those of `want`) and the
    /// variant's field types.
    pub fn instantiate_variant(&mut self, e: ItemId, i: u32, want: Option<&Ty>) -> (Ty, Vec<Ty>) {
        let def = adt_def(self.db, e);
        let n = def.generics.params.len();
        let args: Vec<Ty> = match want.map(|w| self.shallow(w)) {
            Some(Ty::Named(h, a)) if h == e && a.len() == n => a.to_vec(),
            _ => (0..n).map(|_| self.fresh()).collect(),
        };
        let sub = |t: &Ty| {
            t.subst(&|o, k| {
                if o == e {
                    args.get(k as usize).cloned()
                } else {
                    None
                }
            })
        };
        let fields = def
            .variants
            .get(i as usize)
            .map(|v| v.fields.iter().map(sub).collect())
            .unwrap_or_default();
        (Ty::named(e, args.clone()), fields)
    }

    // ----- Collections -----

    fn list_expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let elem = match want.map(|w| self.shallow(w)) {
            Some(Ty::Named(h, a)) if Some(h) == self.b.list && a.len() == 1 => a[0].clone(),
            _ => self.fresh(),
        };
        let elements = exprs(n).collect::<Vec<_>>();
        if elements.is_empty() && !want.is_some_and(Ty::has_error) {
            self.pending_empty_literals
                .push((n.trimmed_span(), elem.clone()));
        }
        let mut only_never = !elements.is_empty();
        for e in elements {
            let t = self.expr(&e, Some(&elem));
            only_never &= self.is_never(&t);
            let w = self.shallow(&elem);
            if matches!(w, Ty::Any(..) | Ty::Fn(_)) {
                self.coerce(&t, &w, e.trimmed_span());
            } else if !self.unify_widening(&t, &elem) {
                let es = self.show(&elem);
                let ts = self.show(&t);
                let d = Diagnostic::error(
                    "E0301",
                    self.loc(e.trimmed_span()),
                    format!("list elements must have one type: expected `{es}`, found `{ts}`"),
                )
                .label(format!("this is `{ts}`"));
                self.err(d);
            }
        }
        if only_never && matches!(self.resolve(&elem), Ty::Var(_)) {
            return self.list_of(self.never_ty());
        }
        self.list_of(elem)
    }

    fn map_expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let entries: Vec<SyntaxNode> = n.children_of(MAP_ENTRY).collect();
        // `{}` is an empty map, or an empty set where a set is expected.
        if let Some(w) = want {
            if let Ty::Named(h, a) = self.shallow(w) {
                if Some(h) == self.b.set && entries.is_empty() {
                    return Ty::Named(h, a);
                }
            }
        }
        let (k, v) = match want.map(|w| self.shallow(w)) {
            Some(Ty::Named(h, a)) if Some(h) == self.b.map && a.len() == 2 => {
                (a[0].clone(), a[1].clone())
            }
            _ => (self.fresh(), self.fresh()),
        };
        if entries.is_empty() && !want.is_some_and(Ty::has_error) {
            self.pending_empty_literals.push((
                n.trimmed_span(),
                Ty::Tuple(vec![k.clone(), v.clone()].into()),
            ));
        }
        let mut first_entry_diverges = false;
        for (i, en) in entries.into_iter().enumerate() {
            let es: Vec<SyntaxNode> = exprs(&en).collect();
            if let Some(ke) = es.first() {
                let ty = self.check(ke, &k);
                first_entry_diverges |= i == 0 && self.is_never(&ty);
            }
            if let Some(ve) = es.get(1) {
                let ty = self.check(ve, &v);
                first_entry_diverges |= i == 0 && self.is_never(&ty);
            }
        }
        if first_entry_diverges {
            return self.never_ty();
        }
        if let Some(h) = &self.b.hash {
            let h = *h;
            self.require(
                &k,
                h,
                n.trimmed_span(),
                Some("map keys must implement `Hash` (2.10)".into()),
            );
        }
        self.b
            .map
            .map(|m| Ty::named(m, vec![k, v]))
            .unwrap_or(Ty::Error)
    }

    fn struct_lit(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let Some(path) = n.children().next() else {
            return Ty::Error;
        };
        let ty = match self.type_of_path(&path, want) {
            Some(t) => t,
            None => {
                for f in n.children_of(STRUCT_LIT_FIELD) {
                    for e in exprs(&f).collect::<Vec<_>>() {
                        self.expr(&e, None);
                    }
                }
                return Ty::Error;
            }
        };
        let Ty::Named(sid, args) = self.shallow(&ty) else {
            return Ty::Error;
        };
        let def = adt_def(self.db, sid);
        let sname = self.b.display_name(self.db, sid);
        if info(self.db, sid).map(|i| i.kind) == Some(ItemKind::Enum) {
            let variants: Vec<String> = def.variants.iter().map(|v| v.name.to_string()).collect();
            let mut d = Diagnostic::error("E0319", self.loc(n.trimmed_span()), format!("`{sname}` is an enum, so it is built from a variant, not with fields"))
                .label("enum used as a struct")
                .note(format!("variants carry positional fields: `{sname}.Variant(...)` (2.10); the variants of `{sname}` are {}", variants.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ")));
            if variants.is_empty() {
                d = d.note("this enum has no variants");
            }
            self.err(d);
            for f in n.children_of(STRUCT_LIT_FIELD) {
                for e in exprs(&f).collect::<Vec<_>>() {
                    self.expr(&e, None);
                }
            }
            return ty;
        }
        let sub = |t: &Ty| {
            t.subst(&|o, k| {
                if o == sid {
                    args.get(k as usize).cloned()
                } else {
                    None
                }
            })
        };
        let other_module = module_of(self.db, sid.file(self.db)) != self.names.module;
        let mut seen: Vec<String> = Vec::new();
        for f in n.children_of(STRUCT_LIT_FIELD) {
            let Some(name) = ident(&f) else { continue };
            let fname = name.text().to_string();
            let value = exprs(&f).next();
            match def.fields.iter().find(|x| x.name == fname) {
                Some(field) => {
                    if seen.contains(&fname) {
                        let d = Diagnostic::error("E0210", self.loc(f.trimmed_span()), format!("field `{fname}` is given twice"))
                            .label("given again here")
                            .note("a struct literal gives every field exactly once (4.2); remove one of them");
                        self.err(d);
                    }
                    seen.push(fname.clone());
                    let ft = sub(&field.ty);
                    match &value {
                        Some(v) => {
                            self.check(v, &ft);
                        }
                        None => {
                            // `{ x }` is `{ x: x }`.
                            if let Some(at) = self.find_local(&fname) {
                                let span = f.span();
                                if self.local(at).captures_scope {
                                    self.scope_values.insert((span.start, span.end));
                                }
                                if let Some(name) = self.local(at).captured_star.clone() {
                                    self.value_star.insert((span.start, span.end), name);
                                }
                            }
                            let t = match self.resolve_name(&fname, name.span(), Some(&ft)) {
                                Some(r) => self.res_value(r, name.span(), &fname, Some(&ft)),
                                None => {
                                    self.unknown_name(&fname, name.span());
                                    Ty::Error
                                }
                            };
                            self.coerce(&t, &ft, name.span());
                        }
                    }
                    if other_module && field.vis == Vis::Private {
                        let d = Diagnostic::error("E0203", self.loc(name.span()), format!("field `{fname}` of `{sname}` is private"))
                            .label("private field")
                            .note(format!("only code in the module that declares `{sname}` can set its private fields; use a constructor function it provides, or mark the field `pub` there (2.12)"));
                        self.err(d);
                    }
                }
                None => {
                    if let Some(v) = &value {
                        self.expr(v, None);
                    }
                    self.unknown_field(def, &sname, &fname, name.span());
                }
            }
        }
        let base = n.child(STRUCT_BASE).and_then(|b| exprs(&b).next());
        if let Some(b) = &base {
            self.check(b, &Ty::Named(sid, args.clone()));
            // `..base` sets the remaining fields; private ones may only be
            // set in the struct's module (2.12).
            if other_module {
                if let Some(f) = def
                    .fields
                    .iter()
                    .find(|f| !seen.contains(&f.name) && f.vis == Vis::Private)
                {
                    let d = Diagnostic::error("E0203", self.loc(b.trimmed_span()), format!("`..` sets field `{}` of `{sname}`, which is private", f.name))
                        .label("sets a private field")
                        .note(format!("only code in the module that declares `{sname}` can set its private fields; use a function that module provides to make the changed copy (2.12)"));
                    self.err(d);
                }
            }
        } else {
            let missing: Vec<&str> = def
                .fields
                .iter()
                .filter(|f| !seen.contains(&f.name))
                .map(|f| f.name.as_str())
                .collect();
            if !missing.is_empty() {
                let list = missing
                    .iter()
                    .map(|m| format!("`{m}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut d = Diagnostic::error("E0320", self.loc(n.trimmed_span()), format!("`{sname}` is missing field{} {list}", if missing.len() == 1 { "" } else { "s" }))
                    .label("missing fields")
                    .note("a struct literal sets every field, or copies the rest from another value with `..base` (3.5)");
                if let Some(rb) = n.token(R_BRACE) {
                    let before = n.children_of(STRUCT_LIT_FIELD).last();
                    let prefix = if before.is_some() { ", " } else { " " };
                    let text = format!(
                        "{prefix}{}",
                        missing
                            .iter()
                            .map(|m| format!("{m}: todo()"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    let at = before
                        .map(|b| b.trimmed_span().end)
                        .unwrap_or(rb.span().start);
                    d = d.fix_edit(
                        Safety::Suggestion,
                        "add the missing fields",
                        self.loc(Span::at(at)),
                        text,
                    );
                }
                self.err(d);
            }
        }
        Ty::Named(sid, args)
    }

    pub fn unknown_field(
        &mut self,
        def: &crate::lower::AdtDef,
        sname: &str,
        fname: &str,
        span: Span,
    ) {
        let names: Vec<&str> = def.fields.iter().map(|f| f.name.as_str()).collect();
        let close = close_matches(fname, names.iter().copied());
        let mut d = Diagnostic::error(
            "E0314",
            self.loc(span),
            format!("`{sname}` has no field `{fname}`"),
        )
        .label("unknown field");
        if !names.is_empty() {
            d = d.note(format!(
                "its fields are {}",
                names
                    .iter()
                    .map(|n| format!("`{n}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if let Some(c) = close.first() {
            d = d.label(format!("did you mean `{c}`?"));
            d = d.fix_edit(
                Safety::Suggestion,
                format!("write `{c}`"),
                self.loc(span),
                c.clone(),
            );
        }
        self.err(d);
    }

    /// The type named by the path of a struct literal or a qualifier:
    /// `Point`, `geo.Point`, `Self`.
    pub fn type_of_path(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Option<Ty> {
        match self.qualifier(n, want)? {
            Res::Type(t) => Some(t),
            Res::Error => None,
            _ => {
                let text = n.text().trim().to_string();
                let d = Diagnostic::error(
                    "E0208",
                    self.loc(n.trimmed_span()),
                    format!("`{text}` is not a struct"),
                )
                .label("not a struct type");
                self.err(d);
                None
            }
        }
    }

    /// Resolves an expression used as a qualifier (`m` in `m.f`) without
    /// treating it as a value. `None` when it is an ordinary value.
    pub fn qualifier(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Option<Res> {
        match n.kind() {
            PATH_EXPR => {
                let t = n.first_token()?;
                let name = t.text().to_string();
                match self.resolve_name(&name, t.span(), want) {
                    Some(Res::Local(_)) => None,
                    Some(r) => Some(r),
                    None => {
                        self.unknown_name(&name, t.span());
                        Some(Res::Error)
                    }
                }
            }
            FIELD_EXPR => {
                let base = n.children().next()?;
                let name = n.child_tokens().filter(|t| t.kind() == IDENT).last()?;
                match self.qualifier(&base, None)? {
                    Res::Module(m) => Some(self.module_item(m, name.text(), name.span())),
                    Res::Error => Some(Res::Error),
                    Res::Type(t) => {
                        if let Ty::Named(e, _) = self.shallow(&t) {
                            if let Some(i) = variant_index(self.db, e, name.text()) {
                                return Some(Res::Variant(e, i));
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            // `Set[Int]` before `.new()`: a type with arguments.
            INDEX_EXPR if n.child(TYPE_ARGS).is_some() => {
                let base = n.children().next()?;
                let ta = n.child(TYPE_ARGS)?;
                match self.qualifier(&base, None)? {
                    Res::Type(t) => {
                        let args: Vec<Ty> = ta.children().map(|c| self.lower.ty(&c)).collect();
                        self.flush_lower();
                        if let Ty::Named(h, fresh) = self.shallow(&t) {
                            if fresh.len() != args.len() {
                                let name = self.b.display_name(self.db, h);
                                let d = Diagnostic::error(
                                    "E0228",
                                    self.loc(ta.trimmed_span()),
                                    format!(
                                        "`{name}` takes {} type argument{}, but {} {} given",
                                        fresh.len(),
                                        if fresh.len() == 1 { "" } else { "s" },
                                        args.len(),
                                        if args.len() == 1 { "was" } else { "were" }
                                    ),
                                )
                                .label("wrong number of type arguments");
                                self.err(d);
                                return Some(Res::Error);
                            }
                            for (f, a) in fresh.iter().zip(args.iter()) {
                                self.unify(f, a);
                            }
                        }
                        Some(Res::Type(t))
                    }
                    other => Some(other),
                }
            }
            _ => None,
        }
    }

    /// `m.name` for a module `m`.
    pub fn module_item(&mut self, m: u32, name: &str, span: Span) -> Res {
        match module_member(self.db, m, name) {
            Some((id, kind, vis)) => {
                if !self.is_visible(vis, m) {
                    let mname = self.module_name(m);
                    let mut d = vow_hir::modules::private_item(
                        self.db,
                        self.item.file(self.db),
                        span,
                        name,
                        id,
                        &mname,
                    );
                    d.primary.loc = self.loc(span);
                    self.err(d);
                }
                if matches!(
                    kind,
                    ItemKind::Struct
                        | ItemKind::Enum
                        | ItemKind::Alias
                        | ItemKind::Handle
                        | ItemKind::ExternStruct
                        | ItemKind::ExternEnum
                ) {
                    let n = crate::lower::generic_count(self.db, id);
                    let args: Vec<Ty> = (0..n).map(|_| self.fresh()).collect();
                    let ty = if kind == ItemKind::Alias {
                        self.alias_value_ty(id, args)
                    } else {
                        Ty::named(id, args)
                    };
                    Res::Type(ty)
                } else {
                    Res::Item(id, kind)
                }
            }
            None => {
                let mname = self.module_name(m);
                let names: Vec<String> = vow_hir::modules::module_scope(
                    self.db,
                    vow_hir::modules::module(self.db, m).file,
                )
                .items
                .iter()
                .filter(|i| i.3 != Vis::Private)
                .map(|i| i.0.clone())
                .collect();
                let close = close_matches(name, names.iter().map(String::as_str));
                let mut d = Diagnostic::error(
                    "E0229",
                    self.loc(span),
                    format!("module `{mname}` has no item `{name}`"),
                )
                .label("not found");
                if let Some(c) = close.first() {
                    d = d.label(format!("did you mean `{c}`?"));
                    d = d.fix_edit(
                        Safety::Suggestion,
                        format!("write `{c}`"),
                        self.loc(span),
                        c.clone(),
                    );
                }
                self.err(d);
                Res::Error
            }
        }
    }
}

/// The index of variant `name` of enum `e`.
pub fn variant_index(db: &dyn vow_db::Db, e: ItemId, name: &str) -> Option<u32> {
    if item_info(db, e).clone().map(|i| i.kind) != Some(ItemKind::Enum) {
        return None;
    }
    adt_def(db, e)
        .variants
        .iter()
        .position(|v| v.name == name)
        .map(|i| i as u32)
}

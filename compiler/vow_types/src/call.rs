//! Calls, methods, fields, operators and closures.

use std::collections::HashMap;
use std::sync::Arc;

use vow_db::Workspace;
use vow_diag::{close_matches, Diagnostic, Safety, Span};
use vow_hir::items::ItemKind;
use vow_hir::ItemId;
use vow_syntax::{SyntaxKind, SyntaxKind::*, SyntaxNode};

use crate::expr::Res;
use crate::infer::{exprs, ident, ClosureCx, IndexEffectSource, Infer};
use crate::interfaces::{impl_index, inst, MethodRef};
use crate::lower::{adt_def, fn_sig, impl_def, info, interface_def, with_supers, Bound};
use crate::ty::{Effects, FnTy, ParamTy, Ty};

#[derive(Clone, Debug)]
pub struct InterfaceRequirement {
    subject: Ty,
    iface: ItemId,
    inputs: Vec<Ty>,
    equalities: Vec<(Ty, Ty)>,
    parameter: String,
}

/// A function ready to be called: its parameters with types instantiated
/// for this call.
#[derive(Clone, Debug)]
pub struct Callee {
    pub name: String,
    pub item: Option<ItemId>,
    /// (name, type, inout)
    pub params: Vec<(String, Ty, bool)>,
    pub ret: Ty,
    pub effects: Effects,
    /// Parameters whose argument's effects the call performs.
    pub star: Vec<usize>,
    /// Of `star`, those typed by a function-bounded type parameter: their
    /// effects come from `forwarded` instead.
    pub bound_star: Vec<usize>,
    /// Function-bounded type parameters the callee can run (8.5): the call
    /// performs the effects of the functions passed where they appear.
    pub forwarded: Vec<usize>,
    /// The callee and its declared parameter types, to find those functions
    /// in the arguments.
    pub decl: Option<(ItemId, Vec<Ty>)>,
    /// Bounds to check once the arguments are known: (type, interface,
    /// parameter name).
    pub bounds: Vec<InterfaceRequirement>,
    /// Equalities from `where` clauses.
    pub eqs: Vec<(Ty, Ty)>,
    fn_bounds: Vec<(Ty, Ty)>,
    pub discardable: bool,
    /// For a method: whether `self` is `inout`.
    pub self_inout: Option<bool>,
    /// The function's own type parameters, instantiated.
    pub generic_args: Vec<Ty>,
    /// Calls through a `uses *` value perform unknown effects.
    pub star_value: bool,
    /// The owner's type arguments and `Self`, for code generation.
    pub inst: crate::record::Inst,
}

impl Callee {
    fn add_receiver_argument(&mut self, ty: Ty, inout: bool) {
        self.params.insert(0, ("self".into(), ty.clone(), inout));
        for index in self.star.iter_mut().chain(&mut self.bound_star) {
            *index += 1;
        }
        if let Some((_, declared)) = &mut self.decl {
            declared.insert(0, ty);
        }
    }
}

/// How a capture of a `uses *` parameter is described (8.4).
const STAR_PARAM: &str = "a `uses *` parameter";
/// Why a function value whose closure the checker cannot see is not
/// sendable (3.8).
pub const UNKNOWN_FN: &str = "a function value whose captures are not known here";

/// A concrete body can establish consumption even when its signature
/// admits higher-order arguments. Count only direct calls outside closures.
#[salsa::tracked]
fn only_invokes_parameter(db: &dyn vow_db::Db, id: ItemId, index: usize) -> bool {
    let sig = &fn_sig(db, id).sig;
    let param = &sig.params[index];
    if !sig.has_body
        || param.pattern
        || param.inout
        || sig
            .owner
            .is_some_and(|owner| info(db, owner).is_none_or(|i| i.kind != ItemKind::Impl))
    {
        return false;
    }
    fn used_only_in_calls(node: &SyntaxNode, name: &str, called: &mut bool) -> bool {
        let mentions = |t: vow_syntax::SyntaxToken| t.kind() == IDENT && t.text() == name;
        if node.kind() == CLOSURE_EXPR {
            return !node.tokens().any(mentions);
        }
        if node.child_tokens().any(mentions) {
            return false;
        }
        let mut children = node.children();
        if node.kind() == CALL_EXPR {
            if let Some(target) = children.next() {
                let target = unparenthesized(target);
                if target.kind() == PATH_EXPR
                    && target.first_token().is_some_and(|t| t.text() == name)
                {
                    *called = true;
                } else if !used_only_in_calls(&target, name, called) {
                    return false;
                }
            }
        }
        children.all(|c| used_only_in_calls(&c, name, called))
    }
    crate::lower::syntax(db, id)
        .and_then(|n| n.child(BLOCK))
        .is_some_and(|body| {
            let mut called = false;
            used_only_in_calls(&body, &param.name, &mut called) && called
        })
}

pub(crate) fn unparenthesized(mut expr: SyntaxNode) -> SyntaxNode {
    while expr.kind() == PAREN_EXPR {
        let Some(inner) = exprs(&expr).next() else {
            break;
        };
        expr = inner;
    }
    expr
}

/// Values a callback can return, excluding returns owned by nested closures.
fn callback_results(arg: &SyntaxNode) -> Vec<SyntaxNode> {
    fn returns(n: &SyntaxNode, out: &mut Vec<SyntaxNode>) {
        if n.kind() == CLOSURE_EXPR {
            return;
        }
        if n.kind() == RETURN_EXPR {
            out.extend(exprs(n));
        }
        for child in n.children() {
            returns(&child, out);
        }
    }
    let mut values = Vec::new();
    if let Some(body) = exprs(arg).last() {
        returns(&body, &mut values);
        values.push(body);
    }
    values
}

impl Infer<'_> {
    /// Follow a concrete interface override when summarizing which callbacks it runs.
    fn callback_override(&self, item: ItemId, c: &Callee) -> Option<(ItemId, ItemId, Vec<Ty>)> {
        let iface = fn_sig(self.db, item).sig.owner?;
        if info(self.db, iface)?.kind != ItemKind::Interface {
            return None;
        }
        let receiver = self.normalize(&self.resolve(c.inst.self_ty.as_ref()?));
        let args: Vec<_> = c
            .inst
            .owner_args
            .iter()
            .map(|ty| self.normalize(&self.resolve(ty)))
            .collect();
        // A remaining inference variable can match more than one implementation.
        if receiver.has_unknowns() || args.iter().any(Ty::has_unknowns) {
            return None;
        }
        let (imp, bindings) = self.env().impl_with_args(&receiver, iface, &args, 0)?;
        let name = info(self.db, item)?.name;
        let method = impl_def(self.db, imp)
            .methods
            .iter()
            .find(|(n, _)| n == &name)?
            .1;
        Some((
            method,
            imp,
            bindings
                .into_iter()
                .map(|ty| ty.unwrap_or(Ty::Error))
                .collect(),
        ))
    }

    fn record_forwarded_callbacks(&mut self, item: ItemId, owner: ItemId, args: &[Ty]) {
        for (index, ty) in args.iter().enumerate() {
            if let Ty::Param(source, k, _) = self.normalize(&self.resolve(ty)) {
                let edge = ((source, k), item, (owner, index as u32));
                if !self.callback_calls.forwarded.contains(&edge) {
                    self.callback_calls.forwarded.push(edge);
                }
            }
        }
    }

    fn reached_fn_params(&self, item: ItemId, owner: ItemId) -> Arc<Vec<u32>> {
        // A callback summary needs the local call target types. While collecting
        // them, avoid recursively requesting summaries for the callees.
        crate::lower::reached_fn_params(self.db, item, owner, !self.collecting_callback_calls)
            .clone()
    }

    /// Instantiates the signature of `id`. `m` gives the owner's arguments
    /// and `Self` for a method; `explicit` gives the function's own type
    /// arguments when written.
    pub fn callee_of(
        &mut self,
        id: ItemId,
        m: Option<&MethodRef>,
        explicit: Option<Vec<Ty>>,
    ) -> Callee {
        let sig = fn_sig(self.db, id).sig.clone();
        let name = info(self.db, id).map(|i| i.name).unwrap_or_default();
        let own: Vec<Ty> = match explicit {
            Some(e) if e.len() == sig.generics.params.len() => e,
            _ => sig.generics.params.iter().map(|_| self.fresh()).collect(),
        };
        let owner = m.map(|m| m.owner).or(sig.owner);
        let mut owner_args: Vec<Ty> = m.map(|m| m.owner_args.clone()).unwrap_or_default();
        let self_ty = m.map(|m| m.self_ty.clone());
        // Owner parameters not fixed by the receiver get fresh variables.
        if let Some(o) = owner {
            let n = match info(self.db, o).map(|i| i.kind) {
                Some(ItemKind::Impl) => impl_def(self.db, o).generics.params.len(),
                Some(ItemKind::Interface) => interface_def(self.db, o).generics.params.len(),
                _ => 0,
            };
            while owner_args.len() < n {
                let v = self.fresh();
                owner_args.push(v);
            }
            for a in owner_args.iter_mut() {
                if a.is_error() {
                    *a = Ty::Error;
                }
            }
        }
        let st = self_ty.clone();
        let inst = crate::record::Inst {
            owner_args: owner_args.clone(),
            self_ty: self_ty.clone(),
            ..Default::default()
        };
        let subst = move |t: &Ty| -> Ty {
            t.subst(&|o, i| {
                if o == id {
                    own.get(i as usize).cloned()
                } else if Some(o) == owner && i == u32::MAX {
                    st.clone()
                } else if Some(o) == owner {
                    owner_args.get(i as usize).cloned()
                } else if i == u32::MAX {
                    st.clone()
                } else {
                    None
                }
            })
        };
        let mut params: Vec<(String, Ty, bool)> = sig
            .params
            .iter()
            .map(|p| (p.name.clone(), subst(&p.ty), p.inout))
            .collect();
        let ret = subst(&sig.ret);
        let ret = self.normalize(&ret);
        for p in params.iter_mut() {
            p.1 = self.normalize(&p.1);
        }
        let callee = self.finish_callee(id, name, &sig, params, ret, &subst, self_ty.is_some());
        let mut c = callee;
        c.generic_args = sig.generics.params.iter().map(|g| subst(&g.ty)).collect();
        c.inst = inst;
        c
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_callee(
        &mut self,
        id: ItemId,
        name: String,
        sig: &crate::lower::FnSig,
        params: Vec<(String, Ty, bool)>,
        ret: Ty,
        subst: &dyn Fn(&Ty) -> Ty,
        method: bool,
    ) -> Callee {
        let mut bounds = Vec::new();
        let generics = &sig.generics;
        for (ty, bound, parameter) in generics
            .params
            .iter()
            .flat_map(|p| p.bounds.iter().map(move |b| (&p.ty, b, p.name.as_ref())))
            .chain(generics.preds.iter().map(|(ty, bound)| (ty, bound, "")))
        {
            if let Bound::Iface { iface, args, assoc } = bound {
                let subject = subst(ty);
                let inputs: Vec<_> = args.iter().map(subst).collect();
                let equalities = assoc
                    .iter()
                    .filter_map(|(name, value)| {
                        let projection = self
                            .env()
                            .bound_projection(&subject, *iface, &inputs, name)?;
                        Some((projection, subst(value)))
                    })
                    .collect();
                bounds.push(InterfaceRequirement {
                    subject,
                    iface: *iface,
                    inputs,
                    equalities,
                    parameter: parameter.to_owned(),
                });
            }
        }
        let eqs: Vec<(Ty, Ty)> = sig
            .generics
            .eqs
            .iter()
            .map(|(a, b)| (subst(a), subst(b)))
            .collect();
        // `F: fn(Int) -> Int` fixes the shape of `F`; its effects are
        // forwarded through the argument.
        let mut fn_bounds = Vec::new();
        for g in &sig.generics.params {
            for bd in &g.bounds {
                if let Bound::Fn(f) = bd {
                    fn_bounds.push((subst(&g.ty), subst(&Ty::Fn(f.clone()))));
                }
            }
        }
        let star = sig.star_params();
        let bound_star = star
            .iter()
            .copied()
            .filter(|&i| matches!(sig.params[i].ty, Ty::Param(..)))
            .collect();
        let forwarded = self
            .reached_fn_params(id, id)
            .iter()
            .map(|&k| k as usize)
            .collect();
        Callee {
            name,
            item: Some(id),
            params,
            ret,
            effects: sig.effects,
            star,
            bound_star,
            forwarded,
            decl: Some((id, sig.params.iter().map(|p| p.ty.clone()).collect())),
            bounds,
            eqs,
            fn_bounds,
            discardable: sig.discardable,
            self_inout: if method { sig.self_param } else { None },
            generic_args: Vec::new(),
            star_value: sig.star,
            inst: crate::record::Inst::default(),
        }
    }

    /// Resolves associated types that became known.
    pub fn normalize(&self, t: &Ty) -> Ty {
        self.normalize_at(t, 0)
    }

    fn normalize_at(&self, t: &Ty, depth: usize) -> Ty {
        if depth >= 64 {
            return t.clone();
        }
        let next = |ty: &Ty| self.normalize_at(ty, depth + 1);
        match t {
            Ty::Assoc(base, iface, name, args) => {
                let b = next(&self.resolve(base));
                let args: Arc<[Ty]> = args.iter().map(|a| next(&self.resolve(a))).collect();
                let projection = Ty::Assoc(Arc::new(b.clone()), *iface, name.clone(), args.clone());
                let resolved = self
                    .env()
                    .projected_assoc(&b, *iface, name, &args, depth as u32)
                    .unwrap_or_else(|| self.where_eq(&projection));
                if resolved == projection {
                    projection
                } else {
                    next(&resolved)
                }
            }
            Ty::Named(h, a) => Ty::Named(*h, a.iter().map(next).collect()),
            Ty::Tuple(a) => Ty::Tuple(a.iter().map(next).collect()),
            Ty::Fn(f) => Ty::Fn(Arc::new(FnTy {
                params: f
                    .params
                    .iter()
                    .map(|p| ParamTy {
                        ty: next(&p.ty),
                        inout: p.inout,
                        label: p.label.clone(),
                    })
                    .collect(),
                ret: next(&f.ret),
                effects: f.effects,
                star: f.star,
            })),
            Ty::Any(id, bindings) => Ty::Any(
                *id,
                bindings
                    .iter()
                    .map(|(name, ty)| (name.clone(), next(ty)))
                    .collect(),
            ),
            _ => t.clone(),
        }
    }

    /// A callee for a value of function type.
    /// The function-type bound of a type parameter, if it has one.
    pub fn fn_bound(&self, t: &Ty) -> Option<std::sync::Arc<crate::ty::FnTy>> {
        self.env().fn_bound(t)
    }

    pub fn callee_of_fn(&self, name: String, f: &FnTy, star_value: bool) -> Callee {
        Callee {
            name,
            item: None,
            params: f
                .params
                .iter()
                .map(|p| {
                    (
                        p.label.as_deref().unwrap_or("").to_string(),
                        p.ty.clone(),
                        p.inout,
                    )
                })
                .collect(),
            ret: f.ret.clone(),
            effects: f.effects,
            star: Vec::new(),
            bound_star: Vec::new(),
            forwarded: Vec::new(),
            decl: None,
            bounds: Vec::new(),
            eqs: Vec::new(),
            fn_bounds: Vec::new(),
            discardable: false,
            self_inout: None,
            generic_args: Vec::new(),
            star_value,
            inst: crate::record::Inst::default(),
        }
    }

    pub fn call_expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let Some(callee_node) = n.children().next() else {
            return Ty::Error;
        };
        let args = n.child(ARG_LIST);
        let span = n.trimmed_span();
        // `f[T](x)`: explicit type arguments.
        let (target, explicit) =
            if callee_node.kind() == INDEX_EXPR && callee_node.child(TYPE_ARGS).is_some() {
                let ta = callee_node.child(TYPE_ARGS).unwrap();
                let tys: Vec<Ty> = ta.children().map(|c| self.lower.ty(&c)).collect();
                self.flush_lower();
                (
                    callee_node.children().next().unwrap_or(callee_node.clone()),
                    Some(tys),
                )
            } else {
                (callee_node.clone(), None)
            };
        // `old(x)` in contracts.
        if target.kind() == PATH_EXPR
            && target.first_token().is_some_and(|t| t.text() == "old")
            && self.find_local("old").is_none()
        {
            return self.old_expr(n, args.as_ref());
        }
        let res = match target.kind() {
            PATH_EXPR => {
                let t = target.first_token();
                match t {
                    Some(t) => {
                        let name = t.text().to_string();
                        match self.resolve_name(&name, t.span(), want) {
                            Some(r) => Some((r, name, t.span())),
                            None => {
                                self.unknown_name(&name, t.span());
                                self.skip_args(args.as_ref());
                                return Ty::Error;
                            }
                        }
                    }
                    None => None,
                }
            }
            FIELD_EXPR => {
                let name = target.child_tokens().filter(|t| t.kind() == IDENT).last();
                // Qualified calls with explicit type arguments arrive as a
                // CALL_EXPR around an INDEX_EXPR. Resolve their receiver the
                // same way as the corresponding METHOD_CALL_EXPR.
                if explicit.is_some() {
                    if let (Some(base), Some(nm)) = (target.children().next(), &name) {
                        match self.qualifier(&base, None) {
                            Some(Res::Type(t)) => {
                                return self.assoc_call(
                                    t,
                                    nm.text(),
                                    (base.trimmed_span(), nm.span()),
                                    args.as_ref(),
                                    span,
                                    want,
                                    explicit,
                                )
                            }
                            Some(Res::Item(id, ItemKind::Interface)) => {
                                return self.iface_call(
                                    id,
                                    nm.text(),
                                    nm.span(),
                                    args.as_ref(),
                                    span,
                                    want,
                                    explicit,
                                )
                            }
                            Some(Res::Error) => {
                                self.skip_args(args.as_ref());
                                return Ty::Error;
                            }
                            _ => {}
                        }
                    }
                }
                match (self.qualifier(&target, want), name) {
                    (Some(r), Some(nm)) => Some((r, nm.text().to_string(), nm.span())),
                    _ => None,
                }
            }
            _ => None,
        };
        match res {
            Some((
                Res::Item(id, ItemKind::Fn | ItemKind::ExternFn | ItemKind::Method),
                name,
                _,
            )) => {
                let c = self.callee_of(id, None, explicit);
                let _ = name;
                self.call(c, args.as_ref(), span, None, want)
            }
            Some((Res::Variant(e, i), _, _)) => {
                let (ety, fields) = self.instantiate_variant(e, i, want);
                let vname = adt_def(self.db, e)
                    .variants
                    .get(i as usize)
                    .map(|v| v.name.clone())
                    .unwrap_or_default();
                let mut c = Callee {
                    name: vname,
                    item: None,
                    params: fields
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    ret: ety,
                    effects: Effects::NONE,
                    star: Vec::new(),
                    bound_star: Vec::new(),
                    forwarded: Vec::new(),
                    decl: None,
                    bounds: Vec::new(),
                    eqs: Vec::new(),
                    fn_bounds: Vec::new(),
                    discardable: false,
                    self_inout: None,
                    generic_args: Vec::new(),
                    star_value: false,
                    inst: crate::record::Inst::default(),
                };
                c.inst.variant = Some((e, i));
                self.call(c, args.as_ref(), span, None, want)
            }
            Some((Res::Error, _, _)) => {
                self.skip_args(args.as_ref());
                Ty::Error
            }
            Some((Res::Local(at), name, nspan)) => {
                let star = self.local(at).star;
                self.star_ok = true;
                let t = self.use_local(at, nspan);
                self.star_ok = false;
                self.call_value(t, name, args.as_ref(), span, star, want)
            }
            Some((r, name, nspan)) => {
                let t = self.res_value(r, nspan, &name, want);
                self.call_value(t, name, args.as_ref(), span, false, want)
            }
            None => {
                let t = self.expr(&target, None);
                self.call_value(
                    t,
                    target.text().trim().to_string(),
                    args.as_ref(),
                    span,
                    false,
                    want,
                )
            }
        }
    }

    fn call_value(
        &mut self,
        t: Ty,
        name: String,
        args: Option<&SyntaxNode>,
        span: Span,
        star: bool,
        want: Option<&Ty>,
    ) -> Ty {
        match self.dispatch_type(&t, span) {
            Ty::Fn(f) => {
                let c = self.callee_of_fn(name, &f, star);
                self.call(c, args, span, None, want)
            }
            Ty::Var(v) if self.kinds[v as usize] != crate::infer::VarKind::General => {
                let s = self.show(&t);
                let d = Diagnostic::error(
                    "E0315",
                    self.loc(span),
                    format!("`{name}` is `{s}`, which cannot be called"),
                )
                .label("not a function");
                self.err(d);
                self.skip_args(args);
                Ty::Error
            }
            Ty::Error | Ty::Var(_) => {
                self.skip_args(args);
                Ty::Error
            }
            p @ Ty::Param(owner, index, _) if self.fn_bound(&p).is_some() => {
                // Calling a value whose type has a function bound forwards
                // its effects to the caller's instantiation.
                if self.collecting_callback_calls
                    && !self.callback_calls.direct.contains(&(owner, index))
                {
                    self.callback_calls.direct.push((owner, index));
                }
                let f = self.fn_bound(&p).unwrap();
                let c = self.callee_of_fn(name, &f, true);
                self.call(c, args, span, None, want)
            }
            other => {
                let s = self.show(&other);
                let d = Diagnostic::error(
                    "E0315",
                    self.loc(span),
                    format!("`{name}` is `{s}`, which cannot be called"),
                )
                .label("not a function");
                self.err(d);
                self.skip_args(args);
                Ty::Error
            }
        }
    }

    pub fn skip_args(&mut self, args: Option<&SyntaxNode>) {
        if let Some(a) = args {
            for arg in a.children_of(ARG) {
                for e in exprs(&arg).collect::<Vec<_>>() {
                    self.expr(&e, None);
                }
            }
        }
    }

    pub fn flush_lower(&mut self) {
        let ds = std::mem::take(&mut self.lower.diags);
        for d in ds {
            self.err(d);
        }
    }

    /// Checks the arguments of a call and returns its result type.
    /// `recv` is the receiver of a method call: its type and node.
    pub fn call(
        &mut self,
        mut c: Callee,
        args: Option<&SyntaxNode>,
        span: Span,
        recv: Option<(&SyntaxNode, Ty)>,
        want: Option<&Ty>,
    ) -> Ty {
        let arg_nodes: Vec<SyntaxNode> = args
            .map(|a| a.children_of(ARG).collect())
            .unwrap_or_default();
        self.rec_call(span, &c, recv.is_some());
        if let Some(id) = c.item {
            let callee_span = args
                .map(|a| Span::new(span.start, a.trimmed_span().start))
                .unwrap_or(span);
            self.deprecated_use(id, callee_span);
        }
        // Give closure arguments their expected signature. A callback supplied
        // only by an associated equality gets its concrete effects from that
        // equality after the receiver and arguments have been checked.
        for (a, b) in &c.fn_bounds {
            if c.params.iter().any(|(_, ty, _)| {
                let mut found = false;
                ty.walk(&mut |part| found |= part == a);
                found
            }) {
                self.unify(a, b);
            }
        }
        // The result type guides closures in the arguments.
        if let Some(w) = want {
            let r = self.shallow(&c.ret);
            if matches!(r, Ty::Var(_)) || r.has_unknowns() {
                let _ = self.unify_probe(&c.ret, w) && self.unify(&c.ret, w);
            }
        }
        if let Some((rn, rt)) = &recv {
            if c.self_inout == Some(true) {
                self.mutating_receiver(rn, rt, &c.name);
            }
        }
        if arg_nodes.len() != c.params.len() && !(c.name == "assert" && arg_nodes.len() == 2) {
            let want_n = c.params.len();
            let got = arg_nodes.len();
            let sig: Vec<String> = c
                .params
                .iter()
                .map(|p| {
                    if p.0.is_empty() {
                        self.show(&p.1)
                    } else {
                        format!("{}: {}", p.0, self.show(&p.1))
                    }
                })
                .collect();
            let d = Diagnostic::error(
                "E0302",
                self.loc(span),
                format!(
                    "`{}` takes {want_n} argument{}, but {got} {} given",
                    c.name,
                    if want_n == 1 { "" } else { "s" },
                    if got == 1 { "was" } else { "were" }
                ),
            )
            .label(format!("expected {want_n}"))
            .note(format!("the signature is `{}({})`", c.name, sig.join(", ")));
            self.err(d);
        }
        let mut need = c.effects;
        let mut callback_arguments = Vec::new();
        // Places passed `inout`, and places each argument reads (3.5).
        // `inout` places and other arguments' reads, by the binding they
        // start from, so only places with the same root are compared.
        type ByRoot = HashMap<String, Vec<(usize, Place, Span)>>;
        let mut inout_places: ByRoot = HashMap::new();
        let mut reads: ByRoot = HashMap::new();
        let mut found: Vec<(Place, Span)> = Vec::new();
        // The receiver is an argument too: an `inout self` receiver is an
        // `inout` place, and any other receiver reads its places (3.5).
        if let Some((rn, _)) = &recv {
            let ri = usize::MAX;
            if c.self_inout == Some(true) {
                if let Some(p) = place_of(rn).map(|p| self.key_place(p)) {
                    inout_places
                        .entry(p.key.clone())
                        .or_default()
                        .push((ri, p, rn.trimmed_span()));
                }
                index_reads(rn, &mut |p, sp| found.push((p, sp)));
            } else {
                place_reads(rn, &mut |p, sp| found.push((p, sp)));
            }
            for (p, sp) in std::mem::take(&mut found) {
                let p = self.key_place(p);
                reads.entry(p.key.clone()).or_default().push((ri, p, sp));
            }
        }
        for (i, a) in arg_nodes.iter().enumerate() {
            let e = exprs(a).next();
            let Some(e) = e else { continue };
            let label = if a.token(COLON).is_some() {
                ident(a)
            } else {
                None
            };
            let has_inout = a.token(INOUT_KW).is_some();
            let Some((pname, pty, pinout)) = c.params.get(i).cloned() else {
                self.expr(&e, None);
                continue;
            };
            let pty = self.defer_result_projections(self.resolve(&pty), e.trimmed_span());
            if let Some(l) = &label {
                if !pname.is_empty() && l.text() != pname {
                    let d = Diagnostic::error(
                        "E0317",
                        self.loc(l.span()),
                        format!(
                            "argument {} of `{}` is `{pname}`, not `{}`",
                            i + 1,
                            c.name,
                            l.text()
                        ),
                    )
                    .label(format!("expected `{pname}`"))
                    .note("argument labels must match the parameter names, in order (6.2)")
                    .fix_edit(
                        Safety::Safe,
                        format!("write `{pname}`"),
                        self.loc(l.span()),
                        pname.clone(),
                    );
                    self.err(d);
                }
            }
            let is_star = c.star.contains(&i);
            // A function-bounded argument's effects are charged below, once
            // the type parameters are known, and only if the callee runs it.
            let charge_arg = is_star && !c.bound_star.contains(&i);
            let pty_r = self.shallow(&pty);
            // A closure passed to a C function pointer must not capture.
            let ffi_fnptr = match &pty_r {
                Ty::Named(h, a)
                    if self.b.is_ffi(*h)
                        && info(self.db, *h).is_some_and(|x| x.name == "FnPtr") =>
                {
                    a.first().cloned()
                }
                _ => None,
            };
            if let Some(inner) = ffi_fnptr {
                let wf = match self.shallow(&inner) {
                    Ty::Fn(f) => Some((*f).clone()),
                    _ => None,
                };
                if e.kind() == CLOSURE_EXPR {
                    // A C function pointer is a bare code address (18.7).
                    let (_, caps) = self.closure(&e, wf);
                    let why = if caps.is_empty() {
                        String::new()
                    } else {
                        format!(
                            ", and this one captures {}",
                            caps.iter()
                                .map(|c| format!("`{c}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    };
                    let d = Diagnostic::error("E1002", self.loc(e.trimmed_span()), format!("a C callback must be a named function, not a closure{why}"))
                        .label("closure")
                        .note("a C function pointer carries no environment (18.7); declare a top-level function with the callback's signature and pass it by name, and pass any state through the library's user-data pointer");
                    self.err(d);
                    continue;
                }
                // A named function with the callback's signature.
                let t = self.expr(&e, Some(&inner));
                let r = self.shallow(&t);
                if matches!(r, Ty::Fn(_)) {
                    self.coerce(&t, &inner, e.trimmed_span());
                } else if !matches!(r, Ty::Error | Ty::Var(_)) {
                    self.coerce(&t, &pty, e.trimmed_span());
                }
                continue;
            }
            if is_star || matches!(pty_r, Ty::Fn(_)) {
                self.star_ok = is_star;
            }
            let at = if e.kind() == CLOSURE_EXPR {
                let wf = match self.shallow(&pty) {
                    Ty::Fn(f) => Some((*f).clone()),
                    _ => None,
                };
                let (t, _) = self.closure(&e, wf.clone());
                if let (Ty::Fn(cf), Some(wf)) = (&t, &wf) {
                    if c.bound_star.contains(&i) {
                        // A function-bounded parameter: the closure's effects
                        // are charged where the body can run it (8.5).
                    } else if charge_arg || (wf.star && !is_star) {
                        need = need.union(cf.effects);
                    } else {
                        let extra = cf.effects.minus(wf.effects);
                        if !extra.is_empty() {
                            let d = Diagnostic::error("E0404", self.loc(e.trimmed_span()), format!("this closure uses {}, which the parameter `{pname}` of `{}` does not allow", extra.list(), c.name))
                                .label(format!("uses {}", extra.list()))
                                .note("a function parameter's type lists the effects a function passed there may use (8.4)");
                            self.err(d);
                        }
                    }
                }
                // The closure's effects were judged above, against the
                // parameter's.
                let ct = match (&t, &wf) {
                    (Ty::Fn(cf), Some(wf)) if !wf.star => Ty::Fn(Arc::new(FnTy {
                        effects: wf.effects,
                        ..(**cf).clone()
                    })),
                    _ => t.clone(),
                };
                self.coerce(&ct, &pty, e.trimmed_span());
                t
            } else {
                // A `Str` passed for an `ffi.CStr` parameter is copied into a
                // NUL-terminated buffer for the call (18.4).
                let cstr = matches!(&pty_r, Ty::Named(h, _) if self.b.is_ffi(*h) && info(self.db, *h).is_some_and(|x| x.name == "CStr"));
                let t = if cstr {
                    let t = self.expr(&e, Some(&pty));
                    let is_str =
                        matches!(self.shallow(&t), Ty::Named(h, _) if Some(h) == self.b.str_);
                    if !is_str {
                        self.coerce(&t, &pty, e.trimmed_span());
                    }
                    t
                } else {
                    self.check(&e, &pty)
                };
                if charge_arg {
                    if let Ty::Fn(f) = self.shallow(&t) {
                        need = need.union(f.effects);
                    }
                }
                t
            };
            if charge_arg && self.collecting_callback_calls {
                if let Ty::Param(owner, index, _) = self.normalize(&self.resolve(&at)) {
                    if !self.callback_calls.direct.contains(&(owner, index)) {
                        self.callback_calls.direct.push((owner, index));
                    }
                }
            }
            if let (Ty::Fn(callback), Some(id)) = (self.resolve(&at), c.item) {
                let sig = &fn_sig(self.db, id).sig;
                let offset = c.params.len().saturating_sub(sig.params.len());
                if let Some(index) = i.checked_sub(offset).filter(|j| *j < sig.params.len()) {
                    let declared = &sig.params[index].ty;
                    // Opaque results of interface calls can carry the callback.
                    // For those calls expr() records plain data only after the
                    // instantiated result and the where equalities are resolved.
                    if sig.generics.eqs.is_empty()
                        && !sig.returns_fn_param()
                        && self.data_result_type(&sig.ret, true, &mut Vec::new())
                        && ((self.is_std_item(id)
                            && is_star
                            && (matches!(declared, Ty::Fn(_)) || c.bound_star.contains(&i)))
                            || self.parametric_callback(sig, index)
                            || *only_invokes_parameter(self.db, id, index))
                    {
                        let closure = self.callback_literal(&e);
                        let path = unparenthesized(e.clone());
                        let forwarded = path.kind() == PATH_EXPR
                            && self.find_local(path.text().trim()).is_some_and(|at| {
                                let local = self.local(at);
                                local.star && local.captured_star.is_none() && !local.captures_scope
                            });
                        if closure.is_some()
                            || forwarded
                            || self.data_result_type(&callback.ret, false, &mut Vec::new())
                        {
                            let sp = a.span();
                            self.callback_result_args.insert(
                                (sp.start, sp.end),
                                closure.as_ref().map(callback_results).unwrap_or_default(),
                            );
                        }
                    }
                }
            }
            self.star_ok = false;
            if c.decl.is_some() && (!c.generic_args.is_empty() || !c.forwarded.is_empty()) {
                callback_arguments.push((i, at.clone()));
            }
            // `inout` arguments (3.4).
            if pinout {
                if !has_inout {
                    let text = e.text().trim().to_string();
                    let d = Diagnostic::error("E0603", self.loc(e.trimmed_span()), format!("`{pname}` is an `inout` parameter, so the argument must be marked: `inout {text}`"))
                        .label("missing `inout`")
                        .note("marking the argument shows at the call site that the function changes it (3.4)")
                        .fix_edit(Safety::Safe, "add `inout`", self.loc(Span::at(e.trimmed_span().start)), "inout ");
                    self.err(d);
                } else {
                    self.check_mutable_place(&e, true);
                }
                if let Some(p) = place_of(&e).map(|p| self.key_place(p)) {
                    let same_root = inout_places
                        .get(&p.key)
                        .map(|v| v.as_slice())
                        .unwrap_or(&[]);
                    if let Some((_, q, prev)) = same_root.iter().find(|(_, q, _)| q.overlaps(&p)) {
                        let d = Diagnostic::error("E0605", self.loc(e.trimmed_span()), format!("`{}` and `{}` overlap, so they cannot both be passed `inout` in one call", q.text, p.text))
                            .label("second `inout` use")
                            .secondary(self.loc(*prev), "first `inout` use")
                            .note("two `inout` arguments may not refer to overlapping places; indexes overlap unless they are distinct integer literals (3.5)");
                        self.err(d);
                    }
                    inout_places
                        .entry(p.key.clone())
                        .or_default()
                        .push((i, p, e.trimmed_span()));
                }
                index_reads(&e, &mut |p, sp| found.push((p, sp)));
                for (p, sp) in std::mem::take(&mut found) {
                    let p = self.key_place(p);
                    reads.entry(p.key.clone()).or_default().push((i, p, sp));
                }
            } else {
                if has_inout {
                    let d = Diagnostic::error("E0603", self.loc(e.trimmed_span()), format!("`{pname}` is not an `inout` parameter, so the argument cannot be marked `inout`"))
                        .label("unexpected `inout`");
                    self.err(d);
                }
                place_reads(&e, &mut |p, sp| found.push((p, sp)));
                for (p, sp) in std::mem::take(&mut found) {
                    let p = self.key_place(p);
                    reads.entry(p.key.clone()).or_default().push((i, p, sp));
                }
            }
        }
        // A place passed `inout` may not be read through another argument
        // of the same call (3.5).
        for (i, p, pspan) in inout_places.values().flatten() {
            let same_root = reads.get(&p.key).map(|v| v.as_slice()).unwrap_or(&[]);
            if let Some((_, r, rspan)) = same_root.iter().find(|(j, r, _)| j != i && p.overlaps(r))
            {
                let d = Diagnostic::error("E0605", self.loc(*rspan), format!("`{}` is passed `inout`, so another argument of the same call cannot read `{}`", p.text, r.text))
                    .label("overlaps the `inout` argument")
                    .secondary(self.loc(*pspan), "passed `inout` here")
                    .note("during a call, a place passed `inout` may not be accessed through any other argument (3.5); copy the value into a `let` before the call");
                self.err(d);
            }
        }
        // No implementation or effects are needed when argument evaluation exits.
        if self.call_input_diverges(args) {
            // Preserve a known result for enclosing operations such as `?`.
            // The expression separately records that evaluation cannot finish.
            let result = self.normalize(&self.resolve(&c.ret));
            return if result.has_unknowns() {
                self.never_ty()
            } else {
                result
            };
        }
        for (a, b) in &c.eqs {
            let a = self.defer_result_projections(self.resolve(a), span);
            let b = self.defer_result_projections(self.resolve(b), span);
            let (a, b) = (self.normalize(&a), self.normalize(&b));
            if !self.unify(&a, &b) {
                // A `where A.Item == T` clause that the arguments break (7.6).
                let (ra, rb) = (self.resolve(&a), self.resolve(&b));
                let unknown = |t: &Ty| {
                    let mut u = t.has_unknowns();
                    t.walk(&mut |x| u |= matches!(x, Ty::Assoc(..)));
                    u
                };
                if !unknown(&ra) && !unknown(&rb) {
                    let (sa, sb) = (self.show(&ra), self.show(&rb));
                    let d = Diagnostic::error("E0301", self.loc(span), format!("`{}` requires `{sa}` and `{sb}` to be the same type", c.name))
                        .label(format!("`{sa}` is not `{sb}`"))
                        .note(format!("a `where` clause of `{}` requires an associated type to equal a type (7.6)", c.name));
                    self.err(d);
                }
            }
        }
        for requirement in &c.bounds {
            let InterfaceRequirement {
                subject: t,
                iface,
                inputs,
                equalities,
                parameter: pname,
            } = requirement;
            for (projection, expected) in equalities {
                let actual = self.normalize(&self.resolve(projection));
                let expected = self.normalize(&self.resolve(expected));
                self.check_index_equality(actual, expected, span, true);
            }
            let why = if pname.is_empty() {
                Some(format!("`{}` requires it in its `where` clause", c.name))
            } else {
                Some(format!(
                    "`{}` requires its type parameter `{pname}` to implement it",
                    c.name
                ))
            };
            let t = self.normalize(t);
            // `F: fn() + Send`: a function argument is sendable when the
            // closure it is captures only sendable values (3.8).
            if Some(*iface) == self.b.send && matches!(self.resolve(&t), Ty::Fn(_)) {
                // Every argument declared as `F` is checked, not just the first.
                let args: Vec<SyntaxNode> = c
                    .decl
                    .as_ref()
                    .map(|(_, decl)| {
                        decl.iter()
                            .enumerate()
                            .filter(|(_, d)| matches!(d, Ty::Param(_, _, n) if !pname.is_empty() && &**n == pname.as_str()))
                            .filter_map(|(i, _)| arg_nodes.get(i).and_then(|a| exprs(a).next()))
                            .collect()
                    })
                    .unwrap_or_default();
                if !args.is_empty() {
                    for e in &args {
                        if let Some((name, why)) = self.fn_value_unsendable(e) {
                            let d = Diagnostic::error("E0901", self.loc(e.trimmed_span()), format!("`{}` requires its type parameter `{pname}` to be sendable, but this function captures `{name}`, {why}", c.name))
                                .label(format!("captures `{name}`"))
                                .note("a function value is sendable when everything it captures is (3.8); pass a closure or a named function whose captures can be sent");
                            self.err(d);
                        }
                    }
                    continue;
                }
            }
            if inputs.is_empty() {
                self.require(&t, *iface, span, why);
                need = need.union(self.instance_effects(&t, *iface));
            } else {
                let args: Vec<_> = inputs
                    .iter()
                    .map(|a| self.normalize(&self.resolve(a)))
                    .collect();
                let subject = self.normalize(&self.resolve(&t));
                if subject.has_unknowns() || args.iter().any(Ty::has_unknowns) {
                    self.pending_index_args
                        .push((span, subject.clone(), *iface, args.clone()));
                    self.pending_index_effects.push((
                        span,
                        subject,
                        IndexEffectSource::Interface(*iface, args),
                        self.contract,
                    ));
                } else if self.env().implements_with_args(&subject, *iface, &args) {
                    need = need.union(self.instance_effects_at(
                        &subject,
                        *iface,
                        &args,
                        &mut Vec::new(),
                    ));
                } else {
                    self.err(Diagnostic::error(
                        "E0307",
                        self.loc(span),
                        format!(
                            "argument to `{}` does not implement the required interface arguments",
                            c.name
                        ),
                    ));
                }
            }
        }
        for (subject, required) in &c.fn_bounds {
            let actual = self.normalize(&self.resolve(subject));
            let actual = self.fn_bound(&actual).map(Ty::Fn).unwrap_or(actual);
            if !self.unify(&actual, required) {
                self.mismatch(&actual, required, span);
            }
        }
        let selected = c.item.and_then(|item| self.callback_override(item, &c));
        // Method type parameters belong to different scopes. Corresponding
        // formal arguments supply their positions even when names differ.
        let mut positions: Vec<_> = (0..c.generic_args.len()).collect();
        if let (Some(item), Some((method, _, _))) = (c.item, &selected) {
            let declaration = &fn_sig(self.db, item).sig;
            let implementation = &fn_sig(self.db, *method).sig;
            for (decl, imp) in declaration.params.iter().zip(&implementation.params) {
                if let (Ty::Param(d, i, _), Ty::Param(m, j, _)) = (&decl.ty, &imp.ty) {
                    if *d == item && *m == *method {
                        if let Some(pos) = positions.get_mut(*j as usize) {
                            *pos = *i as usize;
                        }
                    }
                }
            }
            c.forwarded = self
                .reached_fn_params(*method, *method)
                .iter()
                .filter_map(|&k| positions.get(k as usize).copied())
                .collect();
        }
        if self.collecting_callback_calls {
            if let Some(item) = c.item {
                let (target, owner, owner_args) = selected
                    .as_ref()
                    .map(|(method, imp, args)| (*method, Some(*imp), args.as_slice()))
                    .unwrap_or((
                        item,
                        fn_sig(self.db, item).sig.owner,
                        c.inst.owner_args.as_slice(),
                    ));
                let method_args: Vec<_> = positions
                    .iter()
                    .map(|&i| c.generic_args[i].clone())
                    .collect();
                self.record_forwarded_callbacks(target, target, &method_args);
                if let Some(owner) = owner {
                    self.record_forwarded_callbacks(target, owner, owner_args);
                }
            }
        }
        // The functions the callee's bounded type parameters stand for (8.5).
        for &k in &c.forwarded {
            if let Some(Ty::Fn(f)) = c.generic_args.get(k).map(|t| self.resolve(t)) {
                need = need.union(f.effects);
            }
        }
        if let Some(item) = c.item {
            if let Some(owner) = fn_sig(self.db, item).sig.owner {
                if !c.inst.owner_args.is_empty()
                    && info(self.db, owner).is_some_and(|i| i.kind == ItemKind::Impl)
                {
                    for &k in self.reached_fn_params(item, owner).iter() {
                        if let Some(witness) = c.inst.owner_args.get(k as usize) {
                            let actual = self.normalize(&self.resolve(witness));
                            if let Ty::Fn(callback) =
                                self.fn_bound(&actual).map(Ty::Fn).unwrap_or(actual)
                            {
                                need = need.union(callback.effects);
                            }
                        }
                    }
                }
            }
        }
        if let Some((owner, decl)) = &c.decl {
            for (i, actual) in callback_arguments {
                if let Some(expected) = decl.get(i) {
                    need = need.union(fn_effects_at(
                        expected,
                        &self.resolve(&actual),
                        *owner,
                        &c.forwarded,
                    ));
                }
            }
        }
        if !c.star_value {
            let shown = c.name.clone();
            self.perform(need, span, &shown);
        }
        if c.self_inout == Some(true) || c.params.iter().any(|p| p.2) {
            self.contract_mutation(
                span,
                &format!("call `{}`, which changes an `inout` argument", c.name),
            );
        }
        self.last_call_discardable =
            c.discardable || c.self_inout == Some(true) || c.params.iter().any(|p| p.2);
        self.last_call_effects = need;
        let ret = self.normalize(&c.ret);
        if c.item.is_some_and(|id| {
            self.is_std_item(id)
                && info(self.db, id).is_some_and(|item| item.name == "spawn")
                && fn_sig(self.db, id).sig.owner.is_some_and(|owner| {
                    matches!(&impl_def(self.db, owner).self_ty, Ty::Named(ty, _) if Some(*ty) == self.b.scope)
                })
        }) {
            self.check_spawn(arg_nodes.get(usize::from(c.inst.self_arg)), &ret);
        }
        // A channel's element type crosses tasks (13.4).
        if c.item.is_some_and(|i| {
            self.is_std_item(i) && info(self.db, i).is_some_and(|x| x.name == "channel")
        }) {
            if let Some(et) = c.generic_args.first() {
                if self.is_unsendable(et) {
                    let ts = self.show(&self.resolve(et));
                    let d = Diagnostic::error("E0901", self.loc(span), format!("a channel of `{ts}` cannot be made: `{ts}` cannot be sent to another task"))
                        .label("element type is not sendable")
                        .note("values sent over a channel cross tasks, so the element type must be sendable (13.4, 13.8)");
                    self.err(d);
                }
            }
        }
        // A scope must not escape `task.scope` (13.2).
        if c.item.is_some_and(|i| {
            self.is_std_item(i) && info(self.db, i).is_some_and(|x| x.name == "scope")
        }) {
            if let Some(sc) = self.b.scope {
                let r = self.resolve(&ret);
                let mut leaks = false;
                r.walk(&mut |x| {
                    if matches!(x, Ty::Named(h, _) if *h == sc) {
                        leaks = true;
                    }
                });
                // A closure the body returns that captures the scope.
                if !leaks {
                    let body = arg_nodes
                        .first()
                        .and_then(|a| exprs(a).next())
                        .and_then(|e| self.callback_literal(&e));
                    if let Some(b) = body {
                        let tail = b
                            .children()
                            .filter(|c| crate::infer::is_expr(c.kind()))
                            .last();
                        leaks =
                            tail.is_some_and(|t| self.captures_scope(&t) || self.returns_scope(&t));
                    }
                }
                if leaks {
                    let d = Diagnostic::error("E0903", self.loc(span), "the task scope escapes `task.scope`")
                        .label("returns the scope")
                        .note("a `Scope` is only valid inside the function given to `task.scope`, which waits for every task it spawned (13.2); return the tasks' results instead");
                    self.err(d);
                }
            }
        }
        self.defer_result_projections(ret, span)
    }

    /// Later uses constrain the result while the receiver of an associated
    /// type is still being inferred. Keep surrounding type structure visible.
    fn defer_result_projections(&mut self, result: Ty, span: Span) -> Ty {
        if matches!(&result, Ty::Assoc(..)) && result.has_unknowns() {
            let inferred = self.fresh();
            self.pending_projections
                .push((span, result, inferred.clone()));
            return inferred;
        }
        if result.has_unknowns() {
            return result.map_children(|child| self.defer_result_projections(child.clone(), span));
        }
        result
    }

    fn check_index_equality(&mut self, lhs: Ty, rhs: Ty, span: Span, unique: bool) {
        // An unresolved equality cannot choose between competing impls.
        let (lhs, rhs) = if unique {
            (
                self.defer_result_projections(lhs, span),
                self.defer_result_projections(rhs, span),
            )
        } else {
            (lhs, rhs)
        };
        if !self.unify_index_types(&lhs, &rhs) {
            self.mismatch(&lhs, &rhs, span);
        }
    }

    /// The effects of the operations a generic function may perform through
    /// a bound `t: iface`, once `t` is known (8.5): the implementation's
    /// declared effects for each method of the interface, or the interface
    /// method's own for a default method and for `any I`. A type parameter
    /// forwards them on to its own instantiation. For `Iterable`, the effects
    /// of the iterator it returns are included.
    pub fn instance_effects(&self, t: &Ty, iface: ItemId) -> Effects {
        self.instance_effects_at(t, iface, &[], &mut Vec::new())
    }

    fn instance_effects_at(
        &self,
        t: &Ty,
        iface: ItemId,
        required: &[Ty],
        path: &mut Vec<(Ty, ItemId, Vec<Ty>)>,
    ) -> Effects {
        let r = self.normalize(&self.resolve(t));
        if path
            .iter()
            .any(|(ty, i, args)| ty == &r && *i == iface && args == required)
        {
            return Effects::NONE;
        }
        if path.len() >= 64 {
            return Effects::ALL;
        }
        if let Ty::Any(..) = &r {
            let mut out = Effects::NONE;
            for i in with_supers(self.db, iface) {
                for (_, iid) in &interface_def(self.db, i).methods {
                    let sig = &fn_sig(self.db, *iid).sig;
                    if !sig.star {
                        out = out.union(sig.effects);
                    }
                }
            }
            return out;
        }
        path.push((r.clone(), iface, required.to_vec()));
        let mut out = Effects::NONE;
        for (parent, args) in crate::interfaces::direct_super_args(self.db, iface, required, &r) {
            out = out.union(self.instance_effects_at(&r, parent, &args, path));
        }
        let selected = match &r {
            Ty::Named(..) | Ty::Tuple(..) | Ty::Fn(_) if !required.is_empty() => {
                self.env().impl_with_args(&r, iface, required, 0)
            }
            Ty::Named(h, args) => self.env().explicit_impl(*h, args, iface, 0),
            Ty::Param(..) | Ty::Assoc(..) => self.env().blanket_with_args(&r, iface, required, 0),
            _ => None,
        };
        if let Some((imp, subst)) = selected {
            let d = impl_def(self.db, imp);
            for (subject, bound) in d
                .generics
                .params
                .iter()
                .flat_map(|p| p.bounds.iter().map(move |b| (&p.ty, b)))
                .chain(d.generics.preds.iter().map(|(t, b)| (t, b)))
            {
                let actual = self.normalize(&inst(subject, imp, &subst));
                match bound {
                    Bound::Iface { iface, args, .. } => {
                        let args: Vec<_> = args
                            .iter()
                            .map(|a| self.normalize(&inst(a, imp, &subst)))
                            .collect();
                        out = out.union(self.instance_effects_at(&actual, *iface, &args, path));
                    }
                    Bound::Fn(_) => {
                        if let Ty::Param(owner, k, _) = subject {
                            if *owner == imp
                                && !interface_def(self.db, iface)
                                    .methods
                                    .iter()
                                    .any(|(name, _)| {
                                        d.methods
                                            .iter()
                                            .find(|(method, _)| method == name)
                                            .is_none_or(|(_, method)| {
                                                self.reached_fn_params(*method, imp).contains(k)
                                            })
                                    })
                            {
                                continue;
                            }
                        }
                        if let Ty::Fn(f) = self.fn_bound(&actual).map(Ty::Fn).unwrap_or(actual) {
                            out = out.union(f.effects);
                        }
                    }
                }
            }
            for (mname, iid) in &interface_def(self.db, iface).methods {
                if let Some((_, m)) = d.methods.iter().find(|(n, _)| n == mname) {
                    out = out.union(fn_sig(self.db, *m).sig.effects);
                } else {
                    let sig = &fn_sig(self.db, *iid).sig;
                    if !sig.star {
                        out = out.union(sig.effects);
                    }
                }
            }
            if Some(iface) == self.b.iterable {
                if let (Some(it), Some(itr)) =
                    (self.env().assoc(&r, iface, "Iter"), self.b.iterator)
                {
                    out = out.union(self.instance_effects_at(&it, itr, &[], path));
                }
            }
        }
        path.pop();
        out
    }

    fn resolve_instance_inputs(&mut self, subject: &Ty, args: &[Ty]) -> (Ty, Vec<Ty>) {
        // Commit literal defaults before selecting the implementation and its effects.
        for ty in std::iter::once(subject).chain(args) {
            let ty = self.normalize(&self.resolve(ty));
            let defaulted = self.literal_defaults(&ty);
            if defaulted != ty {
                self.unify_index_types(&ty, &defaulted);
            }
        }
        (
            self.normalize(&self.resolve(subject)),
            args.iter()
                .map(|ty| self.normalize(&self.resolve(ty)))
                .collect(),
        )
    }

    /// Charge inferred index effects while the owning closure is still active.
    pub fn finish_index_effects(&mut self, start: usize) {
        for (span, subject, source, contract) in self.pending_index_effects.split_off(start) {
            let subject = self.normalize(&self.resolve(&subject));
            let want = match source {
                IndexEffectSource::Qualified {
                    iface,
                    owner,
                    args,
                    name,
                } => {
                    let (st, args) = self.resolve_instance_inputs(&subject, &args);
                    if st.has_unknowns() || args.iter().any(Ty::has_unknowns) {
                        self.err(Diagnostic::error("E0308", self.loc(span), "cannot infer the qualified interface implementation before leaving this body"));
                    } else if !st.has_error() {
                        let saved = std::mem::replace(&mut self.contract, contract);
                        self.check_qualified_instance(&st, iface, owner, &args, &name, span);
                        self.contract = saved;
                    }
                    continue;
                }
                IndexEffectSource::Callback(want) => want,
                IndexEffectSource::Interface(iface, args) => {
                    let (subject, args) = self.resolve_instance_inputs(&subject, &args);
                    if subject.has_unknowns() || args.iter().any(Ty::has_unknowns) {
                        self.err(Diagnostic::error("E0308", self.loc(span), "cannot infer the index implementation's effects before leaving this body"));
                    } else {
                        let need =
                            self.instance_effects_at(&subject, iface, &args, &mut Vec::new());
                        let saved = std::mem::replace(&mut self.contract, contract);
                        self.perform(need, span, "index");
                        self.contract = saved;
                    }
                    continue;
                }
            };
            let found = self.fn_bound(&subject).map(Ty::Fn).unwrap_or(subject);
            let want = self.normalize(&self.resolve(&want));
            let Ty::Fn(callback) = &found else {
                self.mismatch(&found, &want, span);
                continue;
            };
            let saved = std::mem::replace(&mut self.contract, contract);
            self.perform(callback.effects, span, "index");
            self.contract = saved;
            let actual = Self::widened_fn(&found, &want).unwrap_or(found);
            if !self.unify_index_types(&actual, &want) {
                self.mismatch(&actual, &want, span);
            }
        }
    }

    pub fn is_std_item(&self, id: ItemId) -> bool {
        vow_hir::items::is_std_path(id.file(self.db).path(self.db))
    }

    // ----- Methods and fields -----

    pub fn method_call(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let Some(recv) = n.children().next() else {
            return Ty::Error;
        };
        let Some(name_tok) = n.child_tokens().filter(|t| t.kind() == IDENT).last() else {
            return Ty::Error;
        };
        let name = name_tok.text().to_string();
        let nspan = name_tok.span();
        let args = n.child(ARG_LIST);
        let span = n.trimmed_span();
        let explicit: Option<Vec<Ty>> = n
            .child(TYPE_ARGS)
            .map(|ta| ta.children().map(|c| self.lower.ty(&c)).collect());
        self.flush_lower();
        match self.qualifier(&recv, None) {
            Some(Res::Module(m)) => {
                return match self.module_item(m, &name, nspan) {
                    Res::Item(id, ItemKind::Fn | ItemKind::ExternFn) => {
                        let mut c = self.callee_of(id, None, explicit);
                        c.name = format!(
                            "{}.{name}",
                            self.module_name(m).rsplit('.').next().unwrap_or("")
                        );
                        self.call(c, args.as_ref(), span, None, want)
                    }
                    Res::Type(_) | Res::Item(..) => {
                        let d = Diagnostic::error(
                            "E0315",
                            self.loc(nspan),
                            format!("`{name}` is not a function"),
                        )
                        .label("not callable");
                        self.err(d);
                        self.skip_args(args.as_ref());
                        Ty::Error
                    }
                    _ => {
                        self.skip_args(args.as_ref());
                        Ty::Error
                    }
                };
            }
            Some(Res::Type(t)) => {
                return self.assoc_call(
                    t,
                    &name,
                    (recv.trimmed_span(), nspan),
                    args.as_ref(),
                    span,
                    want,
                    explicit,
                )
            }
            Some(Res::Error) => {
                self.skip_args(args.as_ref());
                return Ty::Error;
            }
            Some(Res::Item(iface, ItemKind::Interface)) => {
                return self.iface_call(iface, &name, nspan, args.as_ref(), span, want, explicit);
            }
            _ => {}
        }
        let rt = self.expr(&recv, None);
        let mut r = self.dispatch_type(&rt, span);
        // A method of a bare literal (`2.5.round()`): the literal takes its
        // default type, as it would at the end of the body.
        if let Ty::Var(v) = r {
            let d = match self.kinds[v as usize] {
                crate::infer::VarKind::Int => self.b.int,
                crate::infer::VarKind::Float => self.b.float,
                crate::infer::VarKind::General => None,
            };
            if let Some(d) = d {
                let dt = Ty::named(d, vec![]);
                self.unify(&r, &dt);
                r = dt;
            }
        }
        if matches!(r, Ty::Error | Ty::Var(_)) {
            self.skip_args(args.as_ref());
            return Ty::Error;
        }
        let found = self.env().method(&r, &name);
        let mut ifaces = self.env().method_ifaces(&r, &name);
        ifaces.retain(|i| self.iface_in_scope(*i));
        if ifaces.len() > 1 {
            self.ambiguous_method(&r, &name, &ifaces, n, &recv, args.as_ref());
            self.skip_args(args.as_ref());
            return Ty::Error;
        }
        if found.is_none() {
            if let Some(m) = self.inferred_interface_method(&r, &name, &ifaces) {
                let c = self.callee_of(m.item, Some(&m), explicit);
                let result = self.call(c, args.as_ref(), span, Some((&recv, r)), want);
                if !self.call_input_diverges(args.as_ref()) {
                    self.validate_interface_call(&m, m.owner, &name, span);
                }
                return result;
            }
        }
        match found {
            Some(m) => {
                let sig = fn_sig(self.db, m.item);
                if sig.sig.self_param.is_none() {
                    // A function without `self` called on a value.
                    let tn = self.show(&r);
                    let d = Diagnostic::error("E0231", self.loc(nspan), format!("`{name}` has no `self` parameter, so call it on the type: `{tn}.{name}(...)`"))
                        .label("associated function, not a method")
                        .note("a function in an `impl` without `self` is called through the type (7.3)");
                    // Replacing a variable with its type drops nothing.
                    let d = if recv.kind() == PATH_EXPR && !tn.contains('_') {
                        d.fix_edit(
                            Safety::Safe,
                            format!("call it on `{tn}`"),
                            self.loc(recv.trimmed_span()),
                            tn.clone(),
                        )
                    } else {
                        d
                    };
                    self.err(d);
                    self.skip_args(args.as_ref());
                    return Ty::Error;
                }
                let mut c = self.callee_of(m.item, Some(&m), explicit);
                // A default interface method on a concrete type runs that
                // type's implementations of the interface (8.5).
                if info(self.db, m.owner).map(|i| i.kind) == Some(ItemKind::Interface) {
                    if matches!(&r, Ty::Param(o, _, _) if *o == self.item) {
                        // Through a bound on this function's own type
                        // parameter, the method's effects are charged where
                        // the function is instantiated (8.5). Its arguments'
                        // effects are still performed here.
                        c.effects = Effects::NONE;
                    } else if matches!(r, Ty::Param(..) | Ty::Assoc(..)) {
                        // An impl's or interface's type parameter, or an
                        // associated type: nothing charges an instantiation
                        // later, so the interface's declared effects apply.
                    } else if let Ty::Named(h, a) = &r {
                        // A default method on a concrete type: its declared
                        // effects, plus the implementation's effects for the
                        // `uses *` methods it may call through `self` (8.5, 8.6).
                        if let Some((imp, _)) = self.env().explicit_impl(*h, a, m.owner, 0) {
                            // A `uses *` default is charged here, not forwarded.
                            c.star_value = false;
                            let d = impl_def(self.db, imp);
                            for (mname, iid) in &interface_def(self.db, m.owner).methods {
                                if fn_sig(self.db, *iid).sig.star {
                                    if let Some((_, im)) =
                                        d.methods.iter().find(|(n, _)| n == mname)
                                    {
                                        c.effects =
                                            c.effects.union(fn_sig(self.db, *im).sig.effects);
                                    }
                                }
                            }
                        }
                    }
                    // Through `any I`, a call has the interface method's
                    // declared effects (8.6).
                }
                // Only the standard library's methods have hints (4.8).
                let arg = args
                    .as_ref()
                    .filter(|_| self.is_std_item(m.item))
                    .and_then(|a| a.children().next())
                    .map(|a| a.trimmed_span());
                let saved = self.method_name.replace((name.clone(), nspan, arg));
                let t = self.call(c, args.as_ref(), span, Some((&recv, r.clone())), want);
                self.method_name = saved;
                t
            }
            None => {
                // A field holding a function: `(s.f)(x)` written `s.f(x)`.
                if let Some(ft) = self.field_type(&r, &name) {
                    if let Ty::Fn(f) = self.shallow(&ft) {
                        let c = self.callee_of_fn(name.clone(), &f, false);
                        return self.call(c, args.as_ref(), span, None, want);
                    }
                }
                self.unknown_method(&r, &name, nspan);
                self.skip_args(args.as_ref());
                Ty::Error
            }
        }
    }

    fn inferred_interface_method(
        &mut self,
        receiver: &Ty,
        name: &str,
        providers: &[ItemId],
    ) -> Option<MethodRef> {
        let [owner] = providers else { return None };
        let item = crate::interfaces::iface_method(self.db, *owner, name)?;
        fn_sig(self.db, item).sig.self_param?;
        Some(MethodRef {
            item,
            owner: *owner,
            owner_args: (0..crate::lower::generic_count(self.db, *owner))
                .map(|_| self.fresh())
                .collect(),
            self_ty: receiver.clone(),
        })
    }

    /// Whether interface `i` is in scope here for method lookup (4.8): it is
    /// declared in this module, imported by name or through its module, or
    /// part of the standard library.
    fn iface_in_scope(&self, i: ItemId) -> bool {
        if self.is_std_item(i) {
            return true;
        }
        let home = vow_hir::modules::module_of(self.db, i.file(self.db));
        if home.is_none() || home == self.names.module {
            return true;
        }
        let scope = &self.names.scope;
        scope
            .imports
            .iter()
            .any(|b| b.target == vow_hir::modules::Def::Item(i))
            || scope.imported_modules.iter().any(|(_, m)| Some(*m) == home)
    }

    /// E0222: `v.m()` where two interfaces that `v`'s type implements both
    /// have a method `m` (4.8).
    fn ambiguous_method(
        &mut self,
        r: &Ty,
        name: &str,
        ifaces: &[ItemId],
        n: &SyntaxNode,
        recv: &SyntaxNode,
        args: Option<&SyntaxNode>,
    ) {
        let ts = self.show(r);
        let names: Vec<String> = ifaces
            .iter()
            .map(|i| self.b.display_name(self.db, *i))
            .collect();
        let list = names
            .iter()
            .map(|x| format!("`{x}`"))
            .collect::<Vec<_>>()
            .join(" and ");
        let rtext = recv.text().trim().to_string();
        let rest = args
            .map(|a| {
                let t = a.text().trim().to_string();
                t.strip_prefix('(')
                    .and_then(|x| x.strip_suffix(')'))
                    .unwrap_or("")
                    .trim()
                    .to_string()
            })
            .unwrap_or_default();
        let call_args = if rest.is_empty() {
            rtext.clone()
        } else {
            format!("{rtext}, {rest}")
        };
        let mut d = Diagnostic::error("E0222", self.loc(n.trimmed_span()), format!("`{ts}` has a method `{name}` from both {list}"))
            .label("ambiguous method")
            .note("when two interfaces a type implements both have the method, the call names the interface (4.8)");
        for iname in &names {
            d = d.fix_edit(
                Safety::Suggestion,
                format!("call `{iname}.{name}`"),
                self.loc(n.trimmed_span()),
                format!("{iname}.{name}({call_args})"),
            );
        }
        self.err(d);
    }

    /// `Interface.m(value, ...)`: the method `m` of `Interface` on the type of
    /// the first argument (4.8).
    #[allow(clippy::too_many_arguments)]
    fn iface_call(
        &mut self,
        iface: ItemId,
        name: &str,
        nspan: Span,
        args: Option<&SyntaxNode>,
        span: Span,
        want: Option<&Ty>,
        explicit: Option<Vec<Ty>>,
    ) -> Ty {
        let iname = self.b.display_name(self.db, iface);
        let found = with_supers(self.db, iface)
            .into_iter()
            .find_map(|i| crate::interfaces::iface_method(self.db, i, name).map(|m| (i, m)));
        let Some((owner, item)) = found else {
            let d = Diagnostic::error(
                "E0316",
                self.loc(nspan),
                format!("interface `{iname}` has no method `{name}`"),
            )
            .label("unknown method");
            self.err(d);
            self.skip_args(args);
            return Ty::Error;
        };
        let Some(inout) = fn_sig(self.db, item).sig.self_param else {
            let d = Diagnostic::error("E0231", self.loc(nspan), format!("`{iname}.{name}` has no `self` parameter, so call it on a type that implements `{iname}`"))
                .label("needs a type")
                .note("an interface function without `self` is called through an implementing type, such as `T.{name}(...)` (7.3)");
            self.err(d);
            self.skip_args(args);
            return Ty::Error;
        };
        let self_ty = self.fresh();
        let inputs: Vec<_> = (0..crate::lower::generic_count(self.db, iface))
            .map(|_| self.fresh())
            .collect();
        let owner_args = crate::interfaces::find_bound_args(
            self.db,
            iface,
            &inputs,
            &self_ty,
            owner,
            &mut Vec::new(),
            &|_| true,
        )
        .expect("method owner was found among the qualifier's super-interfaces");
        let m = MethodRef {
            item,
            owner,
            owner_args,
            self_ty: self_ty.clone(),
        };
        let mut c = self.callee_of(item, Some(&m), explicit);
        c.add_receiver_argument(self_ty.clone(), inout);
        c.self_inout = None;
        c.name = format!("{iname}.{name}");
        let t = self.call(c, args, span, None, want);
        if !self.call_input_diverges(args) {
            self.validate_interface_call(&m, iface, name, span);
        }
        t
    }

    fn call_input_diverges(&self, args: Option<&SyntaxNode>) -> bool {
        args.into_iter()
            .flat_map(|list| list.children_of(ARG))
            .filter_map(|arg| exprs(&arg).next())
            .any(|expr| {
                let span = expr.span();
                self.diverging_values.contains(&(span.start, span.end))
            })
    }

    fn validate_interface_call(&mut self, m: &MethodRef, iface: ItemId, name: &str, span: Span) {
        let st = self.normalize(&self.resolve(&m.self_ty));
        let owner_args: Vec<_> = m
            .owner_args
            .iter()
            .map(|ty| self.normalize(&self.resolve(ty)))
            .collect();
        if st.has_unknowns() || owner_args.iter().any(Ty::has_unknowns) {
            self.pending_index_effects.push((
                span,
                st,
                IndexEffectSource::Qualified {
                    iface,
                    owner: m.owner,
                    args: owner_args,
                    name: name.to_owned(),
                },
                self.contract,
            ));
        } else if !st.has_error() {
            self.check_qualified_instance(&st, iface, m.owner, &owner_args, name, span);
        }
    }

    fn check_qualified_instance(
        &mut self,
        st: &Ty,
        iface: ItemId,
        owner: ItemId,
        owner_args: &[Ty],
        name: &str,
        span: Span,
    ) {
        let iname = self.b.display_name(self.db, iface);
        let missing = if (iface != owner
            && !self.env().implements_through(st, iface, owner, owner_args))
            || (iface == owner
                && owner_args.is_empty()
                && self.env().missing(st, iface, 0).is_some())
        {
            Some(iname.clone())
        } else if !owner_args.is_empty()
            && owner_args
                .iter()
                .all(|ty| !ty.has_unknowns() && !ty.has_error())
            && !self.env().implements_with_args(st, owner, owner_args)
        {
            let owner_name = self.b.display_name(self.db, owner);
            let args = owner_args
                .iter()
                .map(|ty| self.show(ty))
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!("{owner_name}[{args}]"))
        } else {
            None
        };
        if let Some(required) = missing {
            let ts = self.show(st);
            let d = Diagnostic::error("E0307", self.loc(span), format!("`{ts}` does not implement `{required}`"))
                    .label(format!("`{iname}.{name}` requires `{required}`"))
                    .note("a call qualified with an interface runs that interface's implementation for the first argument's type (4.8)");
            self.failed_qualified_instances
                .push((st.clone(), owner, owner_args.to_vec()));
            self.err(d);
        } else {
            let need = self.instance_effects_at(st, owner, owner_args, &mut Vec::new());
            self.perform(need, span, &format!("{iname}.{name}"));
        }
    }

    /// `s.spawn(f)`: `f` and everything it captures must be sendable, and
    /// so must the task's result (13.2, 13.3, 13.8).
    fn check_spawn(&mut self, arg: Option<&SyntaxNode>, task: &Ty) {
        let Some(a) = arg else {
            return;
        };
        let Some(e) = exprs(a).next() else { return };
        let bad = self.fn_value_unsendable(&e);
        if let Some((name, ts)) = bad {
            if ts.ends_with(STAR_PARAM) {
                let d = Diagnostic::error("E0407", self.loc(e.trimmed_span()), format!("the spawned function captures `{name}`, {ts}, which cannot be sent to another task"))
                    .label(format!("captures `{name}`"))
                    .note("a `uses *` parameter may only be called or passed on during the call (8.4); another task could run it after the call returns");
                self.err(d);
                return;
            }
            let msg = if ts == UNKNOWN_FN && e.kind() != CLOSURE_EXPR {
                format!(
                    "the spawned function `{name}` is {ts}, so it cannot be sent to another task"
                )
            } else {
                format!("the spawned function captures `{name}`, {ts}, which cannot be sent to another task")
            };
            let d = Diagnostic::error("E0901", self.loc(e.trimmed_span()), msg)
                .label(format!("captures `{name}`"))
                .note("values that hold foreign resources or a task scope stay in the task that made them (13.8); pass the data the task needs instead");
            self.err(d);
            return;
        }
        // The result crosses back through `join` (13.3).
        if let Ty::Named(_, targs) = self.resolve(task) {
            if let Some(rt) = targs.first() {
                if self.is_unsendable(rt) {
                    let ts = self.show(rt);
                    let d = Diagnostic::error("E0901", self.loc(e.trimmed_span()), format!("the spawned function returns a `{ts}`, which cannot be sent back to the joining task"))
                        .label(format!("returns `{ts}`"))
                        .note("a task's result is copied or moved to the task that joins it, so it must be sendable (13.3)");
                    self.err(d);
                }
            }
        }
    }

    /// E0407: a returned closure that captures a `uses *` parameter would
    /// outlive the call (8.4).
    pub(super) fn star_capture(&self, e: &SyntaxNode) -> Option<String> {
        self.escaping_capture(e, STAR_PARAM)
    }

    pub fn star_escape(&mut self, e: &SyntaxNode) {
        // A closure over a `uses *` parameter that is also `Send` is not
        // unsendable, but it still cannot be returned (8.4).
        if let Some(name) = self.star_capture(e) {
            let d = Diagnostic::error("E0407", self.loc(e.trimmed_span()), format!("the returned closure captures `{name}`, {STAR_PARAM}, which cannot outlive the call"))
                .label("escapes the call")
                .note("a `uses *` parameter may only be called or passed on during the call (8.4); give the parameter a function type with explicit effects to return a closure over it");
            self.err(d);
        }
    }

    /// `p` with its root resolved to the binding it names (3.5).
    fn key_place(&self, mut p: Place) -> Place {
        p.key = match self.use_decl.get(&(p.root_span.start, p.root_span.end)) {
            Some((a, b)) => format!("@{a}:{b}"),
            None => p.root.clone(),
        };
        p
    }

    /// For a value that is a closure capturing something that cannot cross
    /// tasks, that capture and why (3.8, 13.8). Follows parentheses, block
    /// tails, `if` and `match` branches and named locals to the closures the
    /// value can be.
    pub fn value_unsendable(&self, e: &SyntaxNode) -> Option<(String, String)> {
        self.value_unsendable_in(e, false)
    }

    /// Like [`Self::value_unsendable`], for a value of function type: a
    /// value the checker cannot trace to a closure or a named function may
    /// capture anything, so it is not sendable (3.8).
    pub fn fn_value_unsendable(&self, e: &SyntaxNode) -> Option<(String, String)> {
        self.value_unsendable_in(e, true)
    }

    fn value_unsendable_in(&self, e: &SyntaxNode, strict: bool) -> Option<(String, String)> {
        let span = e.span();
        if let Some(results) = (e.kind() == ARG)
            .then(|| self.callback_result_args.get(&(span.start, span.end)))
            .flatten()
        {
            return results
                .iter()
                .find_map(|r| self.value_unsendable_in(r, false));
        }
        if self.plain_call_results.contains(&(span.start, span.end))
            || self.diverging_values.contains(&(span.start, span.end))
        {
            return None;
        }
        if e.kind() == PATH_EXPR {
            if let Some(capture) = self.local_captures.get(&(span.start, span.end)) {
                return capture.clone();
            }
        }
        let unknown = || {
            strict.then(|| {
                let text: String = e.text().split_whitespace().collect::<Vec<_>>().join(" ");
                let text = if text.chars().count() > 40 {
                    format!("{}...", text.chars().take(40).collect::<String>())
                } else {
                    text
                };
                (text, UNKNOWN_FN.to_string())
            })
        };
        match e.kind() {
            CLOSURE_EXPR => {
                let sp = e.trimmed_span();
                self.closure_unsendable.get(&(sp.start, sp.end)).cloned()
            }
            PATH_EXPR => match self.find_local(e.text().trim()) {
                Some(at) => self.local(at).unsendable.clone(),
                // A named function captures nothing. Any other name is a
                // local of a scope already left, such as a `match` arm's
                // binding, whose origin is not known here.
                None if self.names.lookup(e.text().trim()).is_some() => None,
                None => unknown(),
            },
            PAREN_EXPR => exprs(e)
                .next()
                .and_then(|x| self.value_unsendable_in(&x, strict)),
            BLOCK => {
                let sp = e.trimmed_span();
                if let Some(bad) = self.block_unsendable.get(&(sp.start, sp.end)) {
                    return Some(bad.clone());
                }
                match crate::stmt::block_tail(e) {
                    Some(x) => self.value_unsendable_in(&x, strict),
                    None => None,
                }
            }
            // The branches, not the condition, which may itself be an `if`.
            IF_EXPR => e
                .children()
                .filter(|c| crate::infer::is_expr(c.kind()))
                .skip(1)
                .filter(|c| matches!(c.kind(), BLOCK | IF_EXPR))
                .find_map(|c| self.value_unsendable_in(&c, strict)),
            LOOP_EXPR => {
                let sp = e.trimmed_span();
                let key = (sp.start, sp.end);
                self.block_unsendable
                    .get(&key)
                    .or_else(|| {
                        if strict {
                            self.unresolved_loop_captures.get(&key)
                        } else {
                            None
                        }
                    })
                    .cloned()
            }
            // `Type.f` or `module.f`: a named function captures nothing; a
            // field of a value holds a function value of unknown origin.
            FIELD_EXPR => {
                let root = e.children().next();
                let is_value = root.as_ref().is_some_and(|r| {
                    r.kind() != PATH_EXPR || self.find_local(r.text().trim()).is_some()
                });
                if is_value {
                    unknown()
                } else {
                    None
                }
            }
            MATCH_EXPR => e
                .children()
                .filter(|c| c.kind() == MATCH_ARM_LIST)
                .flat_map(|l| l.children_of(MATCH_ARM).collect::<Vec<_>>())
                .find_map(|arm| {
                    arm.children()
                        .last()
                        .and_then(|x| self.value_unsendable_in(&x, strict))
                }),
            SELECT_EXPR => e.children_of(SELECT_ARM).find_map(|arm| {
                exprs(&arm)
                    .last()
                    .and_then(|body| self.value_unsendable_in(&body, strict))
            }),
            // An aggregate carries whatever its elements capture: a tuple,
            // list or struct literal, or a call's arguments such as `Some(f)`.
            TUPLE_EXPR | LIST_EXPR | MAP_EXPR | MAP_ENTRY | STRUCT_LIT | STRUCT_BASE
            | STRUCT_LIT_FIELD | ARG_LIST | ARG => e
                .children()
                .find_map(|c| self.value_unsendable_in(&c, false))
                .or_else(unknown),
            CALL_EXPR => e
                .children()
                .filter(|c| c.kind() == ARG_LIST)
                .find_map(|c| self.value_unsendable_in(&c, false))
                .or_else(unknown),
            _ => unknown(),
        }
    }

    /// Whether the value of `e` is a closure that captures a task scope,
    /// directly or through another closure (13.2).
    pub fn captures_scope(&self, e: &SyntaxNode) -> bool {
        let Some(sc) = self.b.scope else {
            return false;
        };
        let scope = format!("a `{}`", self.show(&Ty::named(sc, vec![])));
        self.escaping_capture(e, &scope).is_some()
    }

    /// With unconstrained type parameters, a callee cannot turn its callback
    /// into an arbitrary result type. Check the receiver and every other
    /// input for higher-order operations that could perform that conversion.
    fn parametric_callback(&self, sig: &crate::lower::FnSig, index: usize) -> bool {
        let unconstrained = |g: &crate::lower::Generics| {
            g.preds.is_empty() && g.eqs.is_empty() && g.params.iter().all(|p| p.bounds.is_empty())
        };
        let data = |ty: &Ty| self.data_result_type(ty, true, &mut Vec::new());
        let callback = &sig.params[index].ty;
        let safe_bounds = sig.generics.params.iter().all(|param| {
            param.bounds.iter().all(|bound| match bound {
                Bound::Fn(f) if &param.ty == callback => f.params.iter().all(|p| data(&p.ty)),
                _ => false,
            })
        });
        if !sig.has_body
            || !sig.generics.eqs.is_empty()
            || !sig.generics.preds.is_empty()
            || !safe_bounds
        {
            return false;
        }
        if let Some(owner) = sig.owner {
            if info(self.db, owner).is_none_or(|i| i.kind != ItemKind::Impl) {
                return false;
            }
            let imp = impl_def(self.db, owner);
            if imp.iface.is_some() || !unconstrained(&imp.generics) || !data(&imp.self_ty) {
                return false;
            }
        }
        sig.params.iter().enumerate().all(|(j, p)| {
            if j == index {
                matches!(&p.ty,Ty::Fn(f) if f.params.iter().all(|a|data(&a.ty)))
                    || sig
                        .generics
                        .params
                        .iter()
                        .any(|g| g.ty == p.ty && !g.bounds.is_empty())
            } else {
                data(&p.ty)
            }
        })
    }

    pub(super) fn callback_literal(&self, e: &SyntaxNode) -> Option<SyntaxNode> {
        let e = unparenthesized(e.clone());
        match e.kind() {
            CLOSURE_EXPR => Some(e),
            PATH_EXPR => {
                let span = e.span();
                let key = self.use_decl.get(&(span.start, span.end))?;
                self.callback_aliases.get(key).cloned()
            }
            _ => None,
        }
    }

    pub(super) fn data_result_type(
        &self,
        t: &Ty,
        rigid_params: bool,
        visiting: &mut Vec<(ItemId, Ty)>,
    ) -> bool {
        match self.shallow(t) {
            Ty::Param(..) | Ty::Assoc(..) => rigid_params,
            Ty::Var(v) => matches!(
                self.kinds[v as usize],
                crate::infer::VarKind::Int | crate::infer::VarKind::Float
            ),
            Ty::Tuple(items) => items
                .iter()
                .all(|t| self.data_result_type(t, rigid_params, visiting)),
            Ty::Named(id, args) => {
                if self.b.int_kind(id).is_some()
                    || self.b.is_float(id)
                    || [self.b.bool_, self.b.str_, self.b.never].contains(&Some(id))
                {
                    return true;
                }
                if [
                    self.b.list,
                    self.b.map,
                    self.b.set,
                    self.b.option,
                    self.b.result,
                ]
                .contains(&Some(id))
                {
                    return args
                        .iter()
                        .all(|t| self.data_result_type(t, rigid_params, visiting));
                }
                if self.is_std_item(id) {
                    let module = id
                        .file(self.db)
                        .path(self.db)
                        .rsplit('/')
                        .next()
                        .unwrap_or("");
                    let name = info(self.db, id).map(|i| i.name).unwrap_or_default();
                    if module == "time.vow" && name == "Duration" {
                        return true;
                    }
                    if module == "task.vow"
                        && matches!(name.as_str(), "Task" | "Sender" | "Receiver")
                    {
                        return args
                            .iter()
                            .all(|a| self.data_result_type(a, rigid_params, visiting));
                    }
                }
                if let Some((_, previous)) = visiting.iter().find(|(seen, _)| *seen == id) {
                    return *previous == Ty::Named(id, args);
                }
                if Some(id) == self.b.scope
                    || !info(self.db, id)
                        .is_some_and(|x| matches!(x.kind, ItemKind::Struct | ItemKind::Enum))
                {
                    return false;
                }
                let def = adt_def(self.db, id);
                // Opaque builtins may carry runtime state absent from the declaration.
                if def.fields.is_empty() && def.variants.is_empty() {
                    return crate::lower::syntax(self.db, id)
                        .is_some_and(|n| n.child(FIELD_LIST).is_some());
                }
                visiting.push((id, Ty::Named(id, args.clone())));
                let plain = def
                    .fields
                    .iter()
                    .map(|field| &field.ty)
                    .chain(def.variants.iter().flat_map(|v| &v.fields))
                    .all(|field| {
                        let field = field.subst(&|owner, index| {
                            (owner == id)
                                .then(|| args.get(index as usize).cloned())
                                .flatten()
                        });
                        self.data_result_type(&field, rigid_params, visiting)
                    });
                visiting.pop();
                plain
            }
            _ => false,
        }
    }

    fn escaping_capture(&self, e: &SyntaxNode, reason: &str) -> Option<String> {
        for leaf in crate::stmt::value_leaves(e) {
            let sp = leaf.span();
            let key = (sp.start, sp.end);
            if self.plain_call_results.contains(&key) || self.diverging_values.contains(&key) {
                continue;
            }
            if let Some(results) = (leaf.kind() == ARG)
                .then(|| self.callback_result_args.get(&key))
                .flatten()
            {
                if let Some(name) = results
                    .iter()
                    .find_map(|r| self.escaping_capture(r, reason))
                {
                    return Some(name);
                }
                continue;
            }
            if reason != STAR_PARAM && self.scope_values.contains(&key) {
                return Some(reason.to_owned());
            }
            if reason == STAR_PARAM {
                if let Some(name) = self.value_star.get(&key) {
                    return Some(name.clone());
                }
            }
            let found = match leaf.kind() {
                TUPLE_EXPR | LIST_EXPR | MAP_EXPR | MAP_ENTRY | STRUCT_LIT | STRUCT_BASE
                | STRUCT_LIT_FIELD | ARG_LIST | ARG => leaf
                    .children()
                    .find_map(|c| self.escaping_capture(&c, reason)),
                METHOD_CALL_EXPR | INDEX_EXPR => leaf
                    .children()
                    .find_map(|c| self.escaping_capture(&c, reason)),
                CALL_EXPR => leaf
                    .children_of(ARG_LIST)
                    .find_map(|c| self.escaping_capture(&c, reason)),
                _ => self
                    .value_unsendable(&leaf)
                    .filter(|(_, why)| why.ends_with(reason))
                    .map(|(name, _)| name),
            };
            if found.is_some() {
                return found;
            }
        }
        None
    }

    fn returns_scope(&self, e: &SyntaxNode) -> bool {
        match e.kind() {
            CLOSURE_EXPR => false,
            RETURN_EXPR => exprs(e).any(|v| self.captures_scope(&v) || self.returns_scope(&v)),
            _ => e.children().any(|c| self.returns_scope(&c)),
        }
    }

    /// Whether a value of type `t` cannot cross tasks (3.8).
    pub fn is_unsendable(&self, t: &Ty) -> bool {
        let r = self.resolve(t);
        if r.has_unknowns() && matches!(r, Ty::Var(_) | Ty::Error) {
            return false;
        }
        self.b
            .send
            .is_some_and(|s| self.env().missing(&r, s, 0).is_some())
            || self.not_sendable(&r)
    }

    /// The first capture that is not sendable: its name and a description.
    /// A captured closure that itself captures something not sendable
    /// counts (3.8).
    pub fn unsendable_capture(&self, caps: &[(String, Ty)]) -> Option<(String, String)> {
        for (name, t) in caps {
            // A function-bounded parameter whose type is also bounded by
            // `Send` may cross tasks.
            let send_bound = self.b.send.is_some_and(|s| {
                matches!(self.resolve(t), Ty::Param(..))
                    && self.env().implements(&self.resolve(t), s)
            });
            if !send_bound && self.find_local(name).is_some_and(|at| self.local(at).star) {
                return Some((name.clone(), STAR_PARAM.to_string()));
            }
            // A function value is judged by the closure it holds, which the
            // binding records (3.8).
            let is_fn = matches!(self.resolve(t), Ty::Fn(_));
            if !is_fn && self.is_unsendable(t) {
                let ts = self.show(&self.resolve(t));
                return Some((name.clone(), format!("a `{ts}`")));
            }
            if let Some(at) = self.find_local(name) {
                if let Some((inner, why)) = &self.local(at).unsendable {
                    if why == UNKNOWN_FN && inner == name {
                        return Some((name.clone(), why.clone()));
                    }
                    return Some((
                        name.clone(),
                        format!("a closure that captures `{inner}`, {why}"),
                    ));
                }
            }
        }
        None
    }

    /// Handles, `ffi` types and scopes stay in their task (13.4).
    pub fn not_sendable(&self, t: &Ty) -> bool {
        let mut bad = false;
        t.walk(&mut |x| {
            if let Ty::Named(h, _) = x {
                let k = info(self.db, *h).map(|i| i.kind);
                let handle = k == Some(ItemKind::Handle)
                    && !crate::lower::has_attribute(self.db, *h, "sendable");
                if handle || self.b.is_ffi(*h) || Some(*h) == self.b.scope {
                    bad = true;
                }
            }
        });
        bad
    }

    pub fn unknown_method(&mut self, r: &Ty, name: &str, span: Span) {
        let ts = self.show(r);
        let names = self.method_names(r);
        let close = close_matches(name, names.iter().map(String::as_str));
        let mut d = Diagnostic::error(
            "E0316",
            self.loc(span),
            format!("`{ts}` has no method `{name}`"),
        )
        .label("unknown method");
        // Names other languages use for a method Vow spells differently.
        let alias = METHOD_ALIASES
            .iter()
            .find(|(from, to)| *from == name && names.iter().any(|n| n == to))
            .map(|(_, to)| *to);
        if let Some(to) = alias {
            d = d
                .label(format!("Vow calls this `{to}`"))
                .note(format!(
                    "other languages call this `{name}`; Vow spells it `{to}` (15.1)"
                ))
                .fix_edit(Safety::Safe, format!("write `{to}`"), self.loc(span), to);
            self.err(d);
            return;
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
        if let Ty::Param(_, _, pn) = r {
            d = d.note(format!("a type parameter has only the methods of its bounds; add a bound that provides `{name}`: `{pn}: SomeInterface`"));
        }
        self.err(d);
    }

    /// Every method name available on `t`, for suggestions.
    pub fn method_names(&self, t: &Ty) -> Vec<String> {
        let mut out = Vec::new();
        let idx = impl_index(self.db, Workspace::get(self.db));
        let mut ifaces = Vec::new();
        if let Ty::Named(h, _) = t {
            let mut heads = vec![*h];
            if self.b.int_kind(*h).is_some() {
                heads.extend(self.b.int);
            }
            if self.b.is_float(*h) {
                heads.extend(self.b.float);
            }
            for head in heads {
                for &imp in idx.for_head(head) {
                    let d = impl_def(self.db, imp);
                    if head != *h && d.iface.is_some() {
                        continue;
                    }
                    out.extend(d.methods.iter().map(|m| m.0.clone()));
                    if let Some((i, _)) = &d.iface {
                        ifaces.extend(with_supers(self.db, *i));
                    }
                }
            }
        }
        ifaces.extend(self.env().param_bounds(t));
        if let Ty::Any(i, _) = t {
            ifaces.extend(with_supers(self.db, *i));
        }
        ifaces.extend(self.b.show);
        for i in ifaces {
            out.extend(
                interface_def(self.db, i)
                    .methods
                    .iter()
                    .map(|m| m.0.clone()),
            );
        }
        out.sort();
        out.dedup();
        out
    }

    /// `Type.name(...)`: a variant constructor or an associated function.
    #[allow(clippy::too_many_arguments)]
    fn assoc_call(
        &mut self,
        t: Ty,
        name: &str,
        (tspan, nspan): (Span, Span),
        args: Option<&SyntaxNode>,
        span: Span,
        want: Option<&Ty>,
        explicit: Option<Vec<Ty>>,
    ) -> Ty {
        let r = self.shallow(&t);
        if let Ty::Named(e, _) = &r {
            if let Some(i) = crate::expr::variant_index(self.db, *e, name) {
                let (ety, fields) = self.instantiate_variant(*e, i, want);
                let mut c = Callee {
                    name: name.to_string(),
                    item: None,
                    params: fields
                        .into_iter()
                        .map(|t| (String::new(), t, false))
                        .collect(),
                    ret: ety,
                    effects: Effects::NONE,
                    star: Vec::new(),
                    bound_star: Vec::new(),
                    forwarded: Vec::new(),
                    decl: None,
                    bounds: Vec::new(),
                    eqs: Vec::new(),
                    fn_bounds: Vec::new(),
                    discardable: false,
                    self_inout: None,
                    generic_args: Vec::new(),
                    star_value: false,
                    inst: crate::record::Inst::default(),
                };
                c.inst.variant = Some((*e, i));
                return self.call(c, args, span, None, want);
            }
            if crate::lower::info(self.db, *e).map(|i| i.kind) == Some(ItemKind::Enum)
                && name.starts_with(|c: char| c.is_ascii_uppercase())
            {
                self.unknown_variant(*e, name, nspan);
                self.skip_args(args);
                return Ty::Error;
            }
        }
        let found = self.env().method(&r, name);
        let inferred = found.is_none();
        let method = found.or_else(|| {
            let mut providers = self.env().method_ifaces(&r, name);
            providers.retain(|iface| self.iface_in_scope(*iface));
            self.inferred_interface_method(&r, name, &providers)
        });
        match method {
            Some(m) => {
                let has_explicit_args = explicit.is_some();
                let c = self.callee_of(m.item, Some(&m), explicit);
                let mut c = c;
                if fn_sig(self.db, m.item).sig.self_param.is_some() {
                    let given = args.map(|a| a.children_of(ARG).count()).unwrap_or(0);
                    if given == c.params.len() {
                        // `Counter.get()`: the arguments fit the method
                        // without a receiver.
                        self.no_receiver(&r, name, tspan, span, has_explicit_args);
                        self.skip_args(args);
                        return self.normalize(&c.ret);
                    }
                    // `Type.method(value, ...)`: the receiver is the first
                    // argument.
                    // An `inout self` receiver is an `inout` argument here
                    // (3.4).
                    let inout = fn_sig(self.db, m.item).sig.self_param == Some(true);
                    c.add_receiver_argument(r.clone(), inout);
                    c.inst.self_arg = true;
                }
                c.name = format!("{}.{name}", self.show(&r));
                let result = self.call(c, args, span, None, want);
                if inferred && !self.call_input_diverges(args) {
                    self.validate_interface_call(&m, m.owner, name, span);
                }
                result
            }
            None => {
                self.unknown_method(&r, name, nspan);
                self.skip_args(args);
                Ty::Error
            }
        }
    }

    /// E0230: a method called on its type with no value to work on.
    fn no_receiver(
        &mut self,
        r: &Ty,
        name: &str,
        tspan: Span,
        span: Span,
        has_explicit_args: bool,
    ) {
        let tn = self.show(r);
        let mut d = Diagnostic::error("E0230", self.loc(span), format!("`{name}` is a method of `{tn}`, so it needs a value: `value.{name}(...)`"))
            .label("no receiver")
            .note(format!("a method takes `self`; call it on a `{tn}` value, or pass the value first: `{tn}.{name}(value, ...)` (7.3)"));
        // With exactly one value of the type in scope, call it on that.
        let mut candidates: Vec<String> = Vec::new();
        for scope in self.scopes.clone() {
            for l in scope {
                let lt = self.resolve(&l.ty);
                if !l.name.starts_with('_')
                    && self.unify_probe(&lt, r)
                    && !matches!(lt, Ty::Var(_) | Ty::Error)
                    && !candidates.contains(&l.name)
                {
                    candidates.push(l.name.clone());
                }
            }
        }
        match candidates.as_slice() {
            [one] if has_explicit_args => {
                // Replacing the qualifier would turn this into a value method
                // with explicit type arguments, which cannot be resolved.
                d = d.note(format!(
                    "pass `{one}` as the first argument to the qualified call"
                ));
            }
            [one] => {
                // The fix reads the variable, so it is not unused.
                if let Some(at) = self.find_local(one) {
                    self.local_mut(at).used = true;
                }
                d = d.fix_edit(
                    Safety::Safe,
                    format!("call it on `{one}`"),
                    self.loc(tspan),
                    one.clone(),
                );
            }
            [] => {}
            many => {
                d = d.note(format!(
                    "values of type `{tn}` in scope: {}",
                    many.iter()
                        .map(|m| format!("`{m}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }
        }
        self.err(d);
    }

    pub fn unknown_variant(&mut self, e: ItemId, name: &str, span: Span) {
        let def = adt_def(self.db, e);
        let ename = self.b.display_name(self.db, e);
        let names: Vec<&str> = def.variants.iter().map(|v| v.name.as_str()).collect();
        let close = close_matches(name, names.iter().copied());
        let mut d = Diagnostic::error(
            "E0223",
            self.loc(span),
            format!("`{ename}` has no variant `{name}`"),
        )
        .label("unknown variant")
        .note(format!(
            "its variants are {}",
            names
                .iter()
                .map(|n| format!("`{n}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        if let Some(c) = close.first() {
            d = d.fix_edit(
                Safety::Suggestion,
                format!("write `{c}`"),
                self.loc(span),
                c.clone(),
            );
        }
        self.err(d);
    }

    /// The type of field `name` of `t`, if it has one.
    pub fn field_type(&self, t: &Ty, name: &str) -> Option<Ty> {
        let Ty::Named(h, args) = self.shallow(t) else {
            return None;
        };
        if !matches!(
            info(self.db, h).map(|i| i.kind),
            Some(ItemKind::Struct | ItemKind::ExternStruct)
        ) {
            return None;
        }
        let def = adt_def(self.db, h);
        let f = def.fields.iter().find(|f| f.name == name)?;
        Some(f.ty.subst(&|o, k| {
            if o == h {
                args.get(k as usize).cloned()
            } else {
                None
            }
        }))
    }

    pub fn field_expr(&mut self, n: &SyntaxNode) -> Ty {
        let Some(base) = n.children().next() else {
            return Ty::Error;
        };
        // `t.0`
        if let Some(i) = n.child_tokens().find(|t| t.kind() == INT) {
            let bt = self.expr(&base, None);
            let idx: usize = i.text().parse().unwrap_or(usize::MAX);
            return match self.dispatch_type(&bt, n.trimmed_span()) {
                Ty::Tuple(ts) => match ts.get(idx) {
                    Some(t) => t.clone(),
                    None => {
                        let s = self.show(&bt);
                        let d = Diagnostic::error(
                            "E0314",
                            self.loc(i.span()),
                            format!("`{s}` has no element {idx}"),
                        )
                        .label("out of range");
                        self.err(d);
                        Ty::Error
                    }
                },
                Ty::Error | Ty::Var(_) => Ty::Error,
                other => {
                    let s = self.show(&other);
                    let d = Diagnostic::error(
                        "E0314",
                        self.loc(i.span()),
                        format!("`{s}` is not a tuple"),
                    )
                    .label("not a tuple");
                    self.err(d);
                    Ty::Error
                }
            };
        }
        let Some(name) = n.child_tokens().filter(|t| t.kind() == IDENT).last() else {
            return Ty::Error;
        };
        match self.qualifier(&base, None) {
            Some(Res::Module(m)) => {
                return match self.module_item(m, name.text(), name.span()) {
                    r @ (Res::Item(..) | Res::Variant(..)) => {
                        self.res_value(r, name.span(), name.text(), None)
                    }
                    Res::Type(t) => self.res_value(Res::Type(t), name.span(), name.text(), None),
                    _ => Ty::Error,
                };
            }
            Some(Res::Type(t)) => {
                let r = self.shallow(&t);
                if let Ty::Named(e, _) = &r {
                    if let Some(i) = crate::expr::variant_index(self.db, *e, name.text()) {
                        return self.variant_value(*e, i, name.span(), None);
                    }
                    if info(self.db, *e).map(|i| i.kind) == Some(ItemKind::Enum)
                        && name.text().starts_with(|c: char| c.is_ascii_uppercase())
                    {
                        self.unknown_variant(*e, name.text(), name.span());
                        return Ty::Error;
                    }
                }
                // `Type.CONST` or `Type.function` as a value.
                return match self.env().method(&r, name.text()) {
                    Some(m) => {
                        let k = info(self.db, m.item).map(|i| i.kind);
                        if k == Some(ItemKind::AssocConst) {
                            self.rec_value(
                                name.span(),
                                crate::record::ValueRec::Const(m.item, Some(r.clone())),
                            );
                            let ct = crate::lower::const_ty(self.db, m.item).clone();
                            replace_self(&ct, &r)
                        } else {
                            let c = self.callee_of(m.item, Some(&m), None);
                            self.rec_value(
                                name.span(),
                                crate::record::ValueRec::Fn {
                                    item: m.item,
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
                                ret: c.ret,
                                effects: c.effects,
                                star: false,
                            }))
                        }
                    }
                    None => {
                        self.unknown_method(&r, name.text(), name.span());
                        Ty::Error
                    }
                };
            }
            Some(Res::Error) => return Ty::Error,
            _ => {}
        }
        let bt = self.expr(&base, None);
        let r = self.dispatch_type(&bt, n.trimmed_span());
        if matches!(r, Ty::Error | Ty::Var(_)) {
            return Ty::Error;
        }
        if let Some(t) = self.field_type(&r, name.text()) {
            if let Ty::Named(h, _) = &r {
                let def = adt_def(self.db, *h);
                if let Some(f) = def.fields.iter().find(|f| f.name == name.text()) {
                    let other =
                        vow_hir::modules::module_of(self.db, h.file(self.db)) != self.names.module;
                    if other && f.vis == vow_hir::items::Vis::Private {
                        let sname = self.b.display_name(self.db, *h);
                        let d = Diagnostic::error(
                            "E0203",
                            self.loc(name.span()),
                            format!("field `{}` of `{sname}` is private", name.text()),
                        )
                        .label("private field");
                        self.err(d);
                    }
                }
            }
            return t;
        }
        if let Ty::Named(h, _) = &r {
            if matches!(
                info(self.db, *h).map(|i| i.kind),
                Some(ItemKind::Struct | ItemKind::ExternStruct)
            ) {
                let def = adt_def(self.db, *h);
                let sname = self.b.display_name(self.db, *h);
                self.unknown_field(def, &sname, name.text(), name.span());
                return Ty::Error;
            }
        }
        // A method named without a call.
        if self.env().method(&r, name.text()).is_some() {
            let d = Diagnostic::error(
                "E0314",
                self.loc(name.span()),
                format!(
                    "`{}` is a method; call it: `{}()`",
                    name.text(),
                    name.text()
                ),
            )
            .label("method, not a field")
            .fix_edit(
                Safety::Suggestion,
                "call it",
                self.loc(Span::at(name.span().end)),
                "()",
            );
            self.err(d);
            return Ty::Error;
        }
        let s = self.show(&r);
        let d = Diagnostic::error(
            "E0314",
            self.loc(name.span()),
            format!("`{s}` has no field `{}`", name.text()),
        )
        .label("unknown field");
        self.err(d);
        Ty::Error
    }

    fn index_operand_diverges(&self, operand: &SyntaxNode, ty: &Ty) -> bool {
        let span = operand.span();
        self.diverging_values.contains(&(span.start, span.end)) || self.is_never(ty)
    }

    pub fn index_expr(&mut self, n: &SyntaxNode) -> Ty {
        let es: Vec<SyntaxNode> = exprs(n).collect();
        if n.child(TYPE_ARGS).is_some() {
            // `f[T]` without a call.
            if let Some(f) = es.first() {
                return self.expr(f, None);
            }
            return Ty::Error;
        }
        let (Some(base), Some(idx)) = (es.first(), es.get(1)) else {
            return Ty::Error;
        };
        let bt = self.expr(base, None);
        // An integer literal's variable is an `Int` all the same (4.7).
        let resolved = self.dispatch_type(&bt, n.trimmed_span());
        let r = self.normalize(&resolved);
        let r = if matches!(r, Ty::Var(_)) {
            self.literal_defaults(&r)
        } else {
            r
        };
        if self.index_operand_diverges(base, &r) {
            self.expr(idx, None);
            return self.never_ty();
        }
        match &r {
            Ty::Named(h, a) if Some(*h) == self.b.list => {
                let it = self.int_ty();
                let xt = self.expr(idx, Some(&it));
                if self.index_operand_diverges(idx, &xt) {
                    return self.never_ty();
                }
                if let Ty::Named(rh, _) = self.resolve(&xt) {
                    if Some(rh) == self.b.range {
                        self.check(idx, &Ty::Named(rh, vec![it].into()));
                        return r.clone();
                    }
                }
                self.coerce(&xt, &it, idx.trimmed_span());
                a[0].clone()
            }
            Ty::Named(h, a) if Some(*h) == self.b.map => {
                let key = self.expr(idx, Some(&a[0]));
                if self.index_operand_diverges(idx, &key) {
                    return self.never_ty();
                }
                self.coerce(&key, &a[0], idx.trimmed_span());
                a[1].clone()
            }
            Ty::Error | Ty::Var(_) => {
                self.expr(idx, None);
                Ty::Error
            }
            _ => {
                let s = self.show(&r);
                // A direct callback key can be validated as a use of the local
                // once we know which index implementation receives it.
                let key_expr = unparenthesized(idx.clone());
                let callback_local = (key_expr.kind() == PATH_EXPR)
                    .then(|| self.find_local(key_expr.text().trim()))
                    .flatten()
                    .map(|at| self.local(at))
                    .filter(|local| {
                        local.star
                            && (matches!(local.ty, Ty::Fn(_)) || self.fn_bound(&local.ty).is_some())
                    })
                    .map(|local| local.ty.clone());
                let t = callback_local
                    .clone()
                    .unwrap_or_else(|| self.expr(idx, None));
                let mut actual_key = self.normalize(&self.resolve(&t));
                if self.index_operand_diverges(idx, &actual_key) {
                    return self.never_ty();
                }
                let mut r = r;
                let mut candidates = self.env().index_methods(&r);
                // Several impls can constrain the same literal or empty aggregate
                // differently. First collect independent constraints from the body.
                if candidates.len() > 1 && (r.has_unknowns() || actual_key.has_unknowns()) {
                    let site = n.trimmed_span();
                    if let Some((receiver, key)) = self.index_inputs.get(&site).cloned() {
                        for (operand, known) in [(&bt, receiver), (&t, key)] {
                            if let Some(known) = known {
                                if !self.unify_index_types(operand, &known) {
                                    self.mismatch(operand, &known, n.trimmed_span());
                                }
                            }
                        }
                        r = self.normalize(&self.resolve(&bt));
                        actual_key = self.normalize(&self.resolve(&t));
                        candidates = self.env().index_methods(&r);
                    } else {
                        self.pending_index_inputs.push((site, bt, t));
                        return self.fresh();
                    }
                }
                // A concrete key matching the literal defaults can be checked
                // immediately. A generic candidate may defer a failing bound.
                if candidates.len() > 1 && actual_key.has_unknowns() && !r.has_unknowns() {
                    let default_key = self.literal_defaults(&actual_key);
                    if !default_key.has_unknowns() {
                        candidates.sort_by_key(|(key, _, _)| !key.same_argument(&default_key));
                    }
                }
                if !candidates.is_empty() {
                    // Overloaded keys can contain projections whose owners are fixed by
                    // sibling tuple members or by an implementation's where clauses.
                    let default_key = self.literal_defaults(&actual_key);
                    let selected =
                        if candidates.len() > 1 && !r.has_unknowns() && !default_key.has_unknowns()
                        {
                            self.b.index.and_then(|index| {
                                self.env().impl_with_args(
                                    &r,
                                    index,
                                    std::slice::from_ref(&default_key),
                                    0,
                                )
                            })
                        } else {
                            None
                        };
                    let mut rejected = Vec::new();
                    for (key, output, template) in &candidates {
                        let mut method = template.clone();
                        let def = impl_def(self.db, method.owner);
                        let generics = &def.generics;
                        let saved = (self.vars.clone(), self.kinds.clone());
                        let witnesses = selected.as_ref().filter(|(imp, _)| *imp == method.owner);
                        method.owner_args = (0..generics.params.len())
                            .map(|i| {
                                witnesses
                                    .and_then(|(_, args)| args.get(i))
                                    .and_then(Clone::clone)
                                    .unwrap_or_else(|| self.fresh())
                            })
                            .collect();
                        let subst = |ty: &Ty| {
                            ty.subst(&|o, i| {
                                (o == method.owner)
                                    .then(|| method.owner_args.get(i as usize).cloned())
                                    .flatten()
                            })
                        };
                        if !self.unify_index_types(&r, &subst(&def.self_ty)) {
                            (self.vars, self.kinds) = saved;
                            continue;
                        }
                        let key = self.normalize(&self.resolve(&subst(key)));
                        let projections_start = self.pending_projections.len();
                        let widened = Self::widened_fn(&actual_key, &key);
                        let unique = (candidates.len() == 1).then(|| n.trimmed_span());
                        if self.match_index_key(
                            widened.as_ref().unwrap_or(&actual_key),
                            &key,
                            unique,
                        ) {
                            let diag_start = self.diags.len();
                            let bounds_start = self.pending_bounds.len();
                            let args_start = self.pending_index_args.len();
                            let index_effects_start = self.pending_index_effects.len();
                            let span = n.trimmed_span();
                            for (lhs, rhs) in &generics.eqs {
                                let lhs = self.normalize(&self.resolve(&subst(lhs)));
                                let rhs = self.normalize(&self.resolve(&subst(rhs)));
                                self.check_index_equality(lhs, rhs, span, candidates.len() == 1);
                            }
                            let mut effects = fn_sig(self.db, method.item).sig.effects;
                            for (subject, bound) in generics
                                .params
                                .iter()
                                .flat_map(|p| p.bounds.iter().map(move |b| (&p.ty, b)))
                                .chain(generics.preds.iter().map(|(t, b)| (t, b)))
                            {
                                let subject = self.normalize(&self.resolve(&subst(subject)));
                                match bound {
                                    Bound::Iface { iface, args, assoc } => {
                                        let args: Vec<_> = args
                                            .iter()
                                            .map(|a| self.normalize(&self.resolve(&subst(a))))
                                            .collect();
                                        if args.is_empty() {
                                            self.require(&subject, *iface, span, None);
                                        }
                                        if subject.has_unknowns()
                                            || args.iter().any(Ty::has_unknowns)
                                        {
                                            self.pending_index_effects.push((
                                                span,
                                                subject.clone(),
                                                IndexEffectSource::Interface(*iface, args.clone()),
                                                self.contract,
                                            ));
                                        } else {
                                            effects = effects.union(self.instance_effects_at(
                                                &subject,
                                                *iface,
                                                &args,
                                                &mut Vec::new(),
                                            ));
                                        }
                                        if !args.is_empty() {
                                            if !subject.has_unknowns()
                                                && !args.iter().any(Ty::has_unknowns)
                                            {
                                                if !self
                                                    .env()
                                                    .implements_with_args(&subject, *iface, &args)
                                                {
                                                    self.err(Diagnostic::error("E0307", self.loc(span), "index key does not satisfy the required interface arguments"));
                                                }
                                            } else {
                                                self.pending_index_args.push((
                                                    span,
                                                    subject.clone(),
                                                    *iface,
                                                    args.clone(),
                                                ));
                                            }
                                        }
                                        for (name, ty) in assoc {
                                            let Some(declared) = self
                                                .env()
                                                .bound_projection(&subject, *iface, &args, name)
                                            else {
                                                self.err(Diagnostic::error(
                                                    "E0307",
                                                    self.loc(span),
                                                    "index key has no matching associated type",
                                                ));
                                                continue;
                                            };
                                            let projection = self.normalize(&declared);
                                            let want = self.normalize(&self.resolve(&subst(ty)));
                                            self.check_index_equality(
                                                projection,
                                                want,
                                                span,
                                                candidates.len() == 1,
                                            );
                                        }
                                    }
                                    Bound::Fn(f) => {
                                        let callable = self
                                            .fn_bound(&subject)
                                            .map(Ty::Fn)
                                            .unwrap_or(subject.clone());
                                        if let Ty::Fn(actual) = &callable {
                                            effects = effects.union(actual.effects);
                                        }
                                        let want = self
                                            .normalize(&self.resolve(&subst(&Ty::Fn(f.clone()))));
                                        if matches!(callable, Ty::Var(_)) {
                                            self.pending_index_effects.push((
                                                span,
                                                callable,
                                                IndexEffectSource::Callback(want),
                                                self.contract,
                                            ));
                                            continue;
                                        }
                                        let actual =
                                            Self::widened_fn(&callable, &want).unwrap_or(callable);
                                        if !self.unify_index_types(&actual, &want) {
                                            self.mismatch(&actual, &want, span);
                                        }
                                    }
                                }
                            }
                            let result = self.normalize(&self.resolve(&subst(output)));
                            if self.diags.len() > diag_start {
                                rejected = self.diags.split_off(diag_start);
                                self.pending_bounds.truncate(bounds_start);
                                self.pending_projections.truncate(projections_start);
                                self.pending_index_args.truncate(args_start);
                                self.pending_index_effects.truncate(index_effects_start);
                                (self.vars, self.kinds) = saved;
                                continue;
                            }
                            if callback_local.is_some() {
                                let saved = self.star_ok;
                                self.star_ok = fn_sig(self.db, method.item).sig.params.len() == 1
                                    && *only_invokes_parameter(self.db, method.item, 0)
                                    && self.data_result_type(
                                        &self.normalize(&self.resolve(&subst(output))),
                                        false,
                                        &mut Vec::new(),
                                    );
                                self.expr(idx, None);
                                self.star_ok = saved;
                            }
                            if method
                                .owner_args
                                .iter()
                                .any(|ty| self.resolve(ty).has_unknowns())
                            {
                                self.pending_index_instantiations
                                    .push((span, method.owner_args.clone()));
                            }
                            self.perform(effects, span, "index");
                            if let Some(rec) = &mut self.rec {
                                rec.index_methods
                                    .insert(crate::record::key(n), method.clone());
                            }
                            return self.defer_result_projections(result, span);
                        }
                        self.pending_projections.truncate(projections_start);
                        (self.vars, self.kinds) = saved;
                    }
                    if !rejected.is_empty() {
                        self.diags.extend(rejected);
                        return Ty::Error;
                    }
                    let ts = self.show(&t);
                    let accepted = candidates
                        .iter()
                        .map(|(key, _, _)| format!("`{}`", self.show(key)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let mut d = Diagnostic::error(
                        "E0318",
                        self.loc(n.trimmed_span()),
                        format!("`{s}` cannot be indexed by `{ts}`"),
                    )
                    .label(format!("`{s}` accepts {accepted}"));
                    if matches!(&r, Ty::Named(h, _) if Some(*h) == self.b.str_) {
                        let base_text = base.text().trim().to_string();
                        let idx_text = idx.text().trim().to_string();
                        d = d
                            .note("a string is UTF-8 bytes with no character type (2.6); slice it with a byte range, or ask for a character")
                            .fix_edit(Safety::Suggestion, format!("call `{base_text}.char_at({idx_text})`"), self.loc(n.trimmed_span()), format!("{base_text}.char_at({idx_text})"));
                    }
                    self.err(d);
                    return Ty::Error;
                }
                let d = Diagnostic::error("E0318", self.loc(n.trimmed_span()), format!("`{s}` cannot be indexed"))
                    .label("does not implement `Index`")
                    .note("lists index by `Int` and by ranges, maps by key, and other types only when they implement `Index` (7.7)");
                self.err(d);
                Ty::Error
            }
        }
    }

    pub fn try_expr(&mut self, n: &SyntaxNode) -> Ty {
        let Some(e) = exprs(n).next() else {
            return Ty::Error;
        };
        let t = self.expr(&e, None);
        let r = self.dispatch_type(&t, n.trimmed_span());
        let ret = if self.closures.is_empty() {
            self.resolve(&self.ret.clone())
        } else {
            self.resolve(&self.closures.last().unwrap().ret.clone())
        };
        let qspan = n
            .token(QUESTION)
            .map(|q| q.span())
            .unwrap_or(n.trimmed_span());
        let (is_res, is_opt) = (
            self.head_is(&r, self.b.result),
            self.head_is(&r, self.b.option),
        );
        if (is_res || is_opt) && matches!(ret, Ty::Var(_)) {
            if let Some(cx) = self.closures.last_mut() {
                cx.tries.push((qspan, is_res));
            }
        }
        if !is_res && !is_opt {
            if !matches!(r, Ty::Error | Ty::Var(_)) {
                let s = self.show(&r);
                let d = Diagnostic::error(
                    "E0309",
                    self.loc(qspan),
                    format!("`?` needs a `Result` or an option, found `{s}`"),
                )
                .label("not a `Result` or option");
                self.err(d);
            }
            return Ty::Error;
        }
        let inner = self.args_of(&r).first().cloned().unwrap_or(Ty::Error);
        let fn_ok = if is_res {
            self.head_is(&ret, self.b.result)
        } else {
            self.head_is(&ret, self.b.option)
        };
        if !fn_ok && !matches!(ret, Ty::Error | Ty::Var(_)) {
            let rs = self.show(&ret);
            let what = if is_res { "a `Result`" } else { "an option" };
            let d = Diagnostic::error("E0309", self.loc(qspan), format!("`?` returns early with {what}, but `{}` returns `{rs}`", self.fn_name))
                .label("cannot return the error from here")
                .note(if is_res {
                    "handle the error here with `match`, `.or(default)` or `.unwrap()`, or change the function to return `Result[_, E]` (10.3)"
                } else {
                    "handle the missing value here with `match`, `.or(default)` or `.unwrap()`, or change the function to return an option (10.3)"
                });
            self.err(d);
            return inner;
        }
        if is_res && fn_ok {
            let e1 = self.args_of(&r).get(1).cloned().unwrap_or(Ty::Error);
            let e2 = self.args_of(&ret).get(1).cloned().unwrap_or(Ty::Error);
            if !self.unify_probe(&e1, &e2) {
                // `?` converts the error with `From` (10.3).
                let ok = match (self.b.from, self.resolve(&e2)) {
                    (Some(from), Ty::Named(h, _)) => self.has_from(h, &e1, from),
                    // A type parameter converts only through a `From` bound
                    // in its signature (7.2, 10.3).
                    (Some(from), p @ Ty::Param(..)) => {
                        let e1r = self.resolve(&e1);
                        let mut work: Vec<crate::lower::Bound> = self
                            .generics
                            .iter()
                            .filter(|g| g.ty == p)
                            .flat_map(|g| g.bounds.iter().cloned())
                            .chain(
                                self.preds
                                    .iter()
                                    .filter(|(t, _)| *t == p)
                                    .map(|(_, b)| b.clone()),
                            )
                            .collect();
                        // `From` arguments the bounds give, directly or
                        // through an interface's supertraits (7.2, 7.3).
                        let mut froms: Vec<Ty> = Vec::new();
                        let mut seen: Vec<ItemId> = Vec::new();
                        while let Some(b) = work.pop() {
                            let crate::lower::Bound::Iface { iface, args, .. } = b else {
                                continue;
                            };
                            if iface == from {
                                froms.extend(args.first().cloned());
                            } else if !seen.contains(&iface) {
                                seen.push(iface);
                                let def = crate::lower::interface_def(self.db, iface);
                                for sup in def.supers.iter() {
                                    match sup {
                                        // A supertrait argument that names the
                                        // interface's own parameters is not
                                        // substituted here; accept it.
                                        crate::lower::Bound::Iface {
                                            iface: si,
                                            args: sa,
                                            ..
                                        } if *si == from
                                            && sa.iter().any(|t| {
                                                let mut p = false;
                                                t.walk(&mut |x| p |= matches!(x, Ty::Param(..)));
                                                p
                                            }) =>
                                        {
                                            froms.push(e1r.clone())
                                        }
                                        _ => work.push(sup.clone()),
                                    }
                                }
                            }
                        }
                        e1r.has_unknowns() || froms.iter().any(|a| self.unify_probe(&e1r, a))
                    }
                    _ => true,
                };
                if !ok {
                    let a = self.show(&e1);
                    let b2 = self.show(&e2);
                    let d = Diagnostic::error("E0309", self.loc(qspan), format!("`?` cannot convert the error `{a}` into `{b2}`"))
                        .label(format!("error is `{a}`"))
                        .note(format!("implement `From[{a}]` for `{b2}`, or convert it with `.map_err(...)` (10.3)"));
                    self.err(d);
                }
            } else {
                self.unify(&e1, &e2);
            }
        }
        inner
    }

    fn has_from(&self, target: ItemId, src: &Ty, from: ItemId) -> bool {
        let idx = impl_index(self.db, Workspace::get(self.db));
        let src = self.resolve(src);
        idx.for_head(target).iter().any(|&imp| {
            let d = impl_def(self.db, imp);
            match &d.iface {
                Some((i, args)) if *i == from => args.first().is_none_or(|a| {
                    a == &src
                        || a.has_unknowns()
                        || src.has_unknowns()
                        || matches!(a, Ty::Param(..))
                }),
                _ => false,
            }
        })
    }

    pub fn check_negation(&mut self, n: &SyntaxNode, ty: &Ty) -> bool {
        if let Ty::Named(head, _) = ty {
            let ffi = crate::interfaces::is_ffi_int(self.db, &self.b, *head);
            let kind = self.b.int_kind(*head);
            let unsigned = kind.is_some_and(|k| !k.signed)
                || (ffi
                    && info(self.db, *head)
                        .is_some_and(|i| matches!(i.name.as_str(), "CUInt" | "CULong" | "CSize")));
            if unsigned {
                let name = self.b.display_name(self.db, *head);
                let span = n.first_token().unwrap().span();
                let text = exprs(n).next().unwrap().text();
                let text = text.trim();
                self.err(Diagnostic::error("E0303", self.loc(span), format!("`{name}` is unsigned, so it cannot be negated"))
                    .label(format!("`{text}` is `{name}`"))
                    .note("an unsigned value has no negative counterpart (4.4); convert to a signed type first"));
                return false;
            }
            if kind.is_some() || self.b.is_float(*head) || ffi {
                return true;
            }
        }
        self.b
            .neg
            .is_none_or(|neg| self.require(ty, neg, n.trimmed_span(), None))
    }

    pub fn prefix(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let Some(op) = n.first_token() else {
            return Ty::Error;
        };
        let Some(e) = exprs(n).next() else {
            return Ty::Error;
        };
        match op.kind() {
            MINUS => {
                if e.kind() == LITERAL
                    && e.first_token()
                        .is_some_and(|t| matches!(t.kind(), INT | FLOAT))
                {
                    return self.literal(&e, want, true);
                }
                let t = self.expr(&e, want);
                let r = self.normalize(&self.resolve(&t));
                if r.has_unknowns() {
                    self.pending_negation.push((n.clone(), t.clone()));
                } else if !self.check_negation(n, &r) {
                    return Ty::Error;
                }
                t
            }
            BANG => {
                // `!` negates a `Bool`, and is bitwise not on integers (4.4).
                let bt = self.bool_ty();
                let t = self.expr(&e, want);
                let r = self.shallow(&t);
                let is_int = match &r {
                    Ty::Var(v) => self.kinds[*v as usize] == crate::infer::VarKind::Int,
                    Ty::Named(h, _) => self.b.int_kind(*h).is_some(),
                    _ => false,
                };
                if is_int {
                    return t;
                }
                self.coerce(&t, &bt, e.trimmed_span());
                bt
            }
            _ => {
                self.expr(&e, None);
                Ty::Error
            }
        }
    }

    pub fn binary(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let es: Vec<SyntaxNode> = n.children().collect();
        let Some(op) = n.child_tokens().find(|t| {
            t.kind() != vow_syntax::SyntaxKind::WHITESPACE
                && t.kind() != NEWLINE
                && t.kind() != COMMENT
        }) else {
            return Ty::Error;
        };
        let span = n.trimmed_span();
        if op.kind() == AS_KW {
            if let Some(l) = es.first() {
                self.expr(l, None);
            }
            return Ty::Error;
        }
        let (Some(l), Some(r)) = (es.first(), es.get(1)) else {
            for e in &es {
                self.expr(e, None);
            }
            return Ty::Error;
        };
        match op.kind() {
            AMP2 | PIPE2 => {
                let bt = self.bool_ty();
                if l.kind() == LET_COND || r.kind() == LET_COND {
                    self.condition(n);
                    return bt;
                }
                self.check(l, &bt);
                self.short_circuit(n, l, r, |cx| {
                    cx.check(r, &bt);
                });
                bt
            }
            EQ2 | NEQ | LT | LTEQ | GT | GTEQ => {
                let lt = self.expr(l, None);
                let rt = self.expr(r, Some(&lt));
                if !self.unify(&lt, &rt) {
                    let a = self.show(&lt);
                    let b = self.show(&rt);
                    let d = Diagnostic::error("E0304", self.loc(span), format!("cannot compare `{a}` with `{b}`"))
                        .label("different types")
                        .note("both sides of a comparison must have the same type; numbers never convert implicitly (4.5)");
                    self.err(d);
                    return self.bool_ty();
                }
                let ordering = matches!(op.kind(), LT | LTEQ | GT | GTEQ);
                let iface = if ordering { self.b.ord } else { self.b.eq };
                if let Some(i) = iface {
                    let t = self.resolve(&lt);
                    if t.has_unknowns() {
                        self.pending_compare.push((span, lt.clone(), i, ordering));
                    } else {
                        self.compare_check(span, &t, i, ordering);
                    }
                }
                self.bool_ty()
            }
            PLUS | MINUS | STAR | SLASH | PERCENT | AMP | PIPE | CARET | SHL | SHR => {
                let lt = self.expr(l, want);
                let rt = self.expr(r, Some(&lt));
                if !self.unify(&lt, &rt) {
                    let a = self.show(&lt);
                    let b = self.show(&rt);
                    let mut d = Diagnostic::error(
                        "E0301",
                        self.loc(span),
                        format!(
                            "`{}` needs two values of the same type, found `{a}` and `{b}`",
                            op.text()
                        ),
                    )
                    .label(format!("`{a}` {} `{b}`", op.text()));
                    d = d.note("numbers never convert implicitly; convert one side, for example `Float.from(n)` or `x.to_int()` (2.2)");
                    self.err(d);
                    return Ty::Error;
                }
                let operand_ty = if self.is_never(&lt) { &rt } else { &lt };
                if !self.is_never(operand_ty)
                    && !self.check_operator(span, operand_ty, op.kind(), op.text())
                {
                    return Ty::Error;
                }
                lt
            }
            _ => {
                self.expr(l, None);
                self.expr(r, None);
                Ty::Error
            }
        }
    }

    /// Whether values of type `t` support the arithmetic or bitwise
    /// operator `op` (4.3), reporting E0307 when they do not. Numbers do;
    /// `+` joins strings; other types need the operator's interface, which a
    /// type parameter has only through a bound.
    pub fn check_operator(&mut self, span: Span, t: &Ty, op: SyntaxKind, text: &str) -> bool {
        let t = self.resolve(t);
        if matches!(t, Ty::Var(_)) {
            self.pending_operators.push((span, t, op, text.to_owned()));
            return true;
        }
        if matches!(t, Ty::Error) {
            return true;
        }
        let bits = matches!(op, AMP | PIPE | CARET | SHL | SHR);
        let iface = match op {
            PLUS => self.b.add,
            MINUS => self.b.sub,
            STAR => self.b.mul,
            SLASH => self.b.div,
            PERCENT => self.b.rem,
            _ => None,
        };
        let ok = match &t {
            Ty::Named(h, _) => {
                let int = self.b.int_kind(*h).is_some()
                    || crate::interfaces::is_ffi_int(self.db, &self.b, *h);
                let float = self.b.is_float(*h);
                if bits {
                    int
                } else {
                    int || float
                        || (op == PLUS && Some(*h) == self.b.str_)
                        || iface.is_some_and(|i| self.env().implements(&t, i))
                }
            }
            _ => !bits && iface.is_some_and(|i| self.env().implements(&t, i)),
        };
        if !ok {
            let s = self.show(&t);
            let mut d = Diagnostic::error(
                "E0307",
                self.loc(span),
                format!("`{s}` does not support `{text}`"),
            )
            .label("unsupported operator");
            if let (Ty::Param(_, _, pn), Some(i)) = (&t, iface) {
                let iname = info(self.db, i).map(|x| x.name).unwrap_or_default();
                d = d.note(format!("a type parameter supports `{text}` only with a bound: add `{pn}: {iname}` (4.3, 7.2)"));
            }
            self.err(d);
        }
        ok
    }

    pub fn compare_check(&mut self, span: Span, t: &Ty, iface: ItemId, ordering: bool) {
        if self.env().implements(t, iface) {
            return;
        }
        let s = self.show(t);
        let iname = if ordering { "Ord" } else { "Eq" };
        if let Ty::Param(_, i, pn) = t {
            if *i != u32::MAX {
                self.require_now(
                    t,
                    iface,
                    span,
                    Some(format!(
                        "comparing with `{}` needs `{pn}: {iname}`",
                        if ordering { "<" } else { "==" }
                    )),
                );
                return;
            }
        }
        let note = if matches!(t, Ty::Fn(_)) {
            "functions cannot be compared (7.8)".to_string()
        } else {
            format!("`{s}` does not implement `{iname}`; implement it or compare a field that does (7.8)")
        };
        let d = Diagnostic::error(
            "E0304",
            self.loc(span),
            format!("values of type `{s}` cannot be compared"),
        )
        .label(format!("`{s}` is not `{iname}`"))
        .note(note);
        self.err(d);
    }

    /// `old(x)` in an `ensures` clause.
    fn old_expr(&mut self, n: &SyntaxNode, args: Option<&SyntaxNode>) -> Ty {
        if self.contract != crate::infer::Contract::Ensures {
            let d = Diagnostic::error("E0702", self.loc(n.trimmed_span()), "`old(...)` is only available in an `ensures` clause")
                .label("not in `ensures`")
                .note("`old(e)` is the value `e` had when the function was called, so it only makes sense after the body runs (9.2)");
            self.err(d);
            self.skip_args(args);
            return Ty::Error;
        }
        let Some(e) = args
            .and_then(|a| a.children_of(ARG).next())
            .and_then(|a| exprs(&a).next())
        else {
            return Ty::Error;
        };
        self.expr(&e, None)
    }

    // ----- Closures -----

    /// Checks a closure; returns its type and the names it captures.
    /// Checks a closure; its type is recorded for code generation, also
    /// when it is checked as an argument rather than through `expr`.
    pub fn closure(&mut self, n: &SyntaxNode, want: Option<FnTy>) -> (Ty, Vec<String>) {
        // Checking the closure body cannot assign a new value in its creator.
        let scopes = self.scopes.len();
        let incoming = self.capture_state(scopes);
        let params: Vec<SyntaxNode> = n
            .child(PARAM_LIST)
            .map(|p| p.children_of(CLOSURE_PARAM).collect())
            .unwrap_or_default();
        let ret_ann = n
            .child(RET_TYPE)
            .and_then(|r| r.children().next())
            .map(|t| self.lower.ret_ty(&t));
        let ret = match (&ret_ann, &want) {
            (Some(t), _) => t.clone(),
            (None, Some(w)) => w.ret.clone(),
            _ => self.fresh(),
        };
        // A written `uses` clause is the closure's effect set (6.6).
        // A misplaced `uses *` was reported; the closure is then checked as
        // if it had no clause, so its body is not reported twice.
        let declared = n.child(EFFECTS).and_then(|e| {
            let (set, star, star_span) = self.lower.effects(&e);
            if star {
                if let Some(s) = star_span {
                    self.lower.star_misplaced(s);
                }
                return None;
            }
            Some(set)
        });
        self.closures.push(ClosureCx {
            effects: Effects::NONE,
            declared,
            ret: ret.clone(),
            captures: Vec::new(),
            scope_depth: self.scopes.len(),
            tries: Vec::new(),
        });
        self.push_scope();
        let mut ptys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let ann = p
                .children()
                .find(|c| crate::lower::is_type_node(c.kind()))
                .map(|t| self.lower.ty(&t));
            let wt = want
                .as_ref()
                .and_then(|w| w.params.get(i))
                .map(|p| p.ty.clone());
            let t = match (ann, wt) {
                (Some(a), Some(w)) => {
                    self.unify(&a, &w);
                    a
                }
                (Some(a), None) => a,
                (None, Some(w)) => w,
                (None, None) => {
                    // Nothing supplies the type, and a later use does not
                    // count (6.6).
                    if want.is_none() {
                        let pname = p.text().trim().to_string();
                        let d = Diagnostic::error("E0308", self.loc(p.trimmed_span()), format!("the type of closure parameter `{pname}` cannot be inferred"))
                            .label("needs a type")
                            .note("a closure parameter's type comes from the type the closure is expected to have; with none, write it: `fn(x: Int) => ...` (6.6)");
                        self.err(d);
                        Ty::Error
                    } else {
                        self.fresh()
                    }
                }
            };
            let inout = p.token(INOUT_KW).is_some();
            if let Some(pat) = p.children().find(|c| crate::pats::is_pattern(c.kind())) {
                if !matches!(pat.kind(), BIND_PAT | WILDCARD_PAT) {
                    // A closure parameter, like a function's, must match
                    // every argument (5.8).
                    self.check_pattern(&pat, &t);
                    self.irrefutable(&pat, &t, "a closure parameter");
                }
                self.bind_pattern(&pat, &t, false, true);
                if inout {
                    if let Some(name) = ident(&pat) {
                        if let Some(at) = self.find_local(name.text()) {
                            self.local_mut(at).mutable = true;
                            self.local_mut(at).inout = true;
                        }
                    }
                }
            }
            ptys.push(ParamTy {
                ty: t,
                inout,
                label: None,
            });
        }
        self.flush_lower();
        if let Some(w) = &want {
            if w.params.len() != params.len() && n.child(PARAM_LIST).is_some() {
                let d = Diagnostic::error(
                    "E0302",
                    self.loc(n.trimmed_span()),
                    format!(
                        "this closure takes {} parameter{}, but {} {} expected",
                        params.len(),
                        if params.len() == 1 { "" } else { "s" },
                        w.params.len(),
                        if w.params.len() == 1 { "is" } else { "are" }
                    ),
                )
                .label("wrong number of parameters");
                self.err(d);
            }
        }
        let index_effects_start = self.pending_index_effects.len();
        let saved_loops = std::mem::take(&mut self.loops);
        let saved_div = self.diverged;
        let body = n
            .children()
            .filter(|c| crate::infer::is_expr(c.kind()))
            .last();
        if let Some(b) = &body {
            let t = self.expr(b, Some(&ret));
            if !self.diverged || !self.is_never(&t) {
                let unit_ok = self.resolve(&ret).is_unit() && b.kind() != BLOCK;
                if !unit_ok {
                    self.coerce(&t, &ret, tail_span(b));
                }
            }
        }
        self.diverged = saved_div;
        self.loops = saved_loops;
        self.pop_scope();
        self.finish_index_effects(index_effects_start);
        // Captures describe the environment when the closure is created.
        // A return or reassignment in its body only affects the body's flow.
        self.restore_captures(scopes, &incoming);
        let cx = self.closures.pop().unwrap();
        // `?` returns from the closure, so the closure must return a
        // `Result` or an option (10.3).
        let rr = self.literal_defaults(&self.resolve(&ret));
        if !matches!(rr, Ty::Var(_) | Ty::Error) {
            for (qspan, is_res) in &cx.tries {
                let head = if *is_res {
                    self.b.result
                } else {
                    self.b.option
                };
                if !self.head_is(&rr, head) {
                    let rs = self.show(&rr);
                    let what = if *is_res { "a `Result`" } else { "an option" };
                    let d = Diagnostic::error("E0309", self.loc(*qspan), format!("`?` returns early with {what} from the closure, but the closure returns `{rs}`"))
                        .label("returns from the closure, not the function")
                        .note("`?` inside a closure returns from the closure (10.3); handle the error inside it, or make the closure return a `Result`");
                    self.err(d);
                    break;
                }
            }
        }
        // Captures also count as captures of an enclosing closure.
        if !self.closures.is_empty() {
            let outer_depth = self.depth();
            let outside: Vec<bool> = cx
                .captures
                .iter()
                .map(|(name, _)| {
                    self.find_local(name)
                        .is_none_or(|at| self.local(at).depth < outer_depth)
                })
                .collect();
            let outer = self.closures.last_mut().unwrap();
            for ((name, t), declared_outside) in cx.captures.iter().zip(outside) {
                if declared_outside && !outer.captures.iter().any(|(n2, _)| n2 == name) {
                    outer.captures.push((name.clone(), t.clone()));
                }
            }
        }
        let caps: Vec<String> = cx
            .captures
            .iter()
            .filter(|(name, _)| {
                self.find_local(name)
                    .is_some_and(|at| self.local(at).depth < self.depth() + 1)
            })
            .map(|(n, _)| n.clone())
            .collect();
        if cx.captures.iter().any(|(name, t)| {
            self.find_local(name)
                .is_some_and(|at| self.local(at).captures_scope)
                || matches!(self.shallow(t), Ty::Named(id, _) if Some(id) == self.b.scope)
        }) {
            let sp = n.span();
            self.scope_values.insert((sp.start, sp.end));
        }
        if let Some(bad) = self.unsendable_capture(&cx.captures) {
            let sp = n.trimmed_span();
            self.closure_unsendable.insert((sp.start, sp.end), bad);
        }
        if let Some(name) = cx.captures.iter().find_map(|(name, _)| {
            let local = self.local(self.find_local(name)?);
            if local.star {
                Some(name.clone())
            } else {
                local.captured_star.clone()
            }
        }) {
            let sp = n.span();
            self.value_star.insert((sp.start, sp.end), name);
        }
        let f = FnTy {
            params: ptys,
            ret,
            effects: cx.declared.unwrap_or(cx.effects),
            star: false,
        };
        let ty = Ty::Fn(Arc::new(f));
        self.rec_expr(n, &ty);
        (ty, caps)
    }
}

pub fn tail_span(b: &SyntaxNode) -> Span {
    if b.kind() == BLOCK {
        if let Some(last) = b.children().filter(|c| c.kind() == EXPR_STMT).last() {
            return last.trimmed_span();
        }
    }
    b.trimmed_span()
}

/// Two places overlap when one is a prefix of the other.
/// A place (3.3) as a root variable and a path of fields and indexes.
#[derive(Clone, Debug)]
pub struct Place {
    root: String,
    /// The span of the root name, to find the binding it names.
    root_span: Span,
    /// What the root is: its binding's declaration when known, else its
    /// name. Set by `Infer::key_place`.
    key: String,
    path: Vec<PlaceSeg>,
    text: String,
}

#[derive(Clone, Debug, PartialEq)]
enum PlaceSeg {
    Field(String),
    /// An index: its value when it is an integer literal.
    Index(Option<i128>),
}

impl Place {
    /// Two places overlap when one is the other or a part of it; indexes
    /// overlap unless they are distinct integer literals (3.5).
    fn overlaps(&self, o: &Place) -> bool {
        self.key == o.key
            && self
                .path
                .iter()
                .zip(o.path.iter())
                .all(|(a, b)| match (a, b) {
                    (PlaceSeg::Field(x), PlaceSeg::Field(y)) => x == y,
                    (PlaceSeg::Index(Some(x)), PlaceSeg::Index(Some(y))) => x == y,
                    (PlaceSeg::Index(_), PlaceSeg::Index(_)) => true,
                    _ => false,
                })
    }
}

fn int_literal(e: &SyntaxNode) -> Option<i128> {
    if e.kind() == PAREN_EXPR {
        return exprs(e).next().and_then(|x| int_literal(&x));
    }
    if e.kind() != LITERAL {
        return None;
    }
    let t = e.first_token()?;
    if t.kind() != INT {
        return None;
    }
    crate::pats::parse_int(t.text())
}

/// The place `e` names, if it is one.
pub fn place_of(e: &SyntaxNode) -> Option<Place> {
    let text = || e.text().split_whitespace().collect::<String>();
    match e.kind() {
        PATH_EXPR => {
            let t = e.text().trim().to_string();
            (!t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || c == '_')).then(|| Place {
                root: t.clone(),
                root_span: e.trimmed_span(),
                key: String::new(),
                path: Vec::new(),
                text: t,
            })
        }
        SELF_EXPR => Some(Place {
            root: "self".into(),
            root_span: e.trimmed_span(),
            key: String::new(),
            path: Vec::new(),
            text: "self".into(),
        }),
        PAREN_EXPR => exprs(e).next().and_then(|x| place_of(&x)),
        FIELD_EXPR => {
            let base = e.children().next()?;
            let name = e
                .child_tokens()
                .filter(|t| t.kind() == IDENT || t.kind() == INT)
                .last()?;
            let mut p = place_of(&base)?;
            p.path.push(PlaceSeg::Field(name.text().to_string()));
            p.text = text();
            Some(p)
        }
        INDEX_EXPR if e.child(TYPE_ARGS).is_none() => {
            let mut kids = exprs(e);
            let base = kids.next()?;
            let idx = kids.next()?;
            let mut p = place_of(&base)?;
            p.path.push(PlaceSeg::Index(int_literal(&idx)));
            p.text = text();
            Some(p)
        }
        _ => None,
    }
}

/// The places read by the index expressions inside the place `e`.
fn index_reads(e: &SyntaxNode, out: &mut dyn FnMut(Place, Span)) {
    match e.kind() {
        PAREN_EXPR => {
            if let Some(x) = exprs(e).next() {
                index_reads(&x, out);
            }
        }
        FIELD_EXPR => {
            if let Some(b) = e.children().next() {
                index_reads(&b, out);
            }
        }
        INDEX_EXPR => {
            let mut kids = exprs(e);
            if let Some(b) = kids.next() {
                index_reads(&b, out);
            }
            for k in kids {
                place_reads(&k, out);
            }
        }
        _ => {}
    }
}

/// Every place the expression `e` reads, outermost first, including the
/// captures of closures, which may run during the call. Names are matched
/// to their bindings afterwards, so a closure parameter or inner `let` that
/// shadows a name is a different place.
fn place_reads(e: &SyntaxNode, out: &mut dyn FnMut(Place, Span)) {
    if matches!(
        e.kind(),
        PATH_EXPR | SELF_EXPR | FIELD_EXPR | INDEX_EXPR | PAREN_EXPR
    ) {
        if let Some(p) = place_of(e) {
            out(p, e.trimmed_span());
            index_reads(e, out);
            return;
        }
    }
    for c in e.children() {
        place_reads(&c, out);
    }
}

/// `t` with `from` replaced by `to`.
pub fn replace(t: &Ty, from: &Ty, to: &Ty) -> Ty {
    if t == from {
        return to.clone();
    }
    match t {
        Ty::Named(h, a) => Ty::Named(*h, a.iter().map(|x| replace(x, from, to)).collect()),
        Ty::Tuple(a) => Ty::Tuple(a.iter().map(|x| replace(x, from, to)).collect()),
        Ty::Fn(f) => Ty::Fn(Arc::new(FnTy {
            params: f
                .params
                .iter()
                .map(|p| ParamTy {
                    ty: replace(&p.ty, from, to),
                    inout: p.inout,
                    label: p.label.clone(),
                })
                .collect(),
            ret: replace(&f.ret, from, to),
            effects: f.effects,
            star: f.star,
        })),
        _ => t.clone(),
    }
}

/// Method names from other languages and the Vow method each one means.
/// The fix applies only when the type has the Vow method.
const METHOD_ALIASES: &[(&str, &str)] = &[
    ("length", "len"),
    ("size", "len"),
    ("count", "len"),
    ("add", "push"),
    ("push_back", "push"),
    ("pop_back", "pop"),
    ("includes", "contains"),
    ("has", "contains"),
    ("contains_key", "contains"),
    ("startsWith", "starts_with"),
    ("endsWith", "ends_with"),
    ("toLowerCase", "to_lower"),
    ("toUpperCase", "to_upper"),
    ("lower", "to_lower"),
    ("upper", "to_upper"),
    ("to_lowercase", "to_lower"),
    ("to_uppercase", "to_upper"),
    ("toString", "to_str"),
    ("to_string", "to_str"),
    ("strip", "trim"),
    ("isEmpty", "is_empty"),
    ("empty", "is_empty"),
    ("indexOf", "index_of"),
    ("unwrap_or", "or"),
    ("get_or", "or"),
];

/// An associated constant's type, with `Self` the type it was read from.
pub fn replace_self(t: &Ty, s: &Ty) -> Ty {
    t.subst(&|_, i| if i == u32::MAX { Some(s.clone()) } else { None })
}

/// The effects of the functions in `actual` at the places where `decl`, a
/// declared parameter type of `owner`, has one of the type parameters
/// `ks` (8.5).
fn fn_effects_at(decl: &Ty, actual: &Ty, owner: ItemId, ks: &[usize]) -> Effects {
    match (decl, actual) {
        (Ty::Param(o, k, _), Ty::Fn(f)) if *o == owner && ks.contains(&(*k as usize)) => f.effects,
        (Ty::Tuple(xs), Ty::Tuple(ys)) | (Ty::Named(_, xs), Ty::Named(_, ys))
            if xs.len() == ys.len() =>
        {
            xs.iter().zip(ys.iter()).fold(Effects::NONE, |e, (x, y)| {
                e.union(fn_effects_at(x, y, owner, ks))
            })
        }
        _ => Effects::NONE,
    }
}

//! Checking one item's body: setting up its parameters and running the
//! checks that need the whole body.

use std::sync::Arc;

use vow_db::{Db, Workspace};
use vow_diag::{Diagnostic, Span};
use vow_hir::items::{item_info, ItemKind};
use vow_hir::modules::module_of;
use vow_hir::{Diag, ItemId};
use vow_syntax::{SyntaxKind::*, SyntaxNode};

use crate::infer::{exprs, BodyKind, Contract, Infer, Local};
use crate::lower::{fn_sig, info, owner_context, syntax};
use crate::ty::{Effects, Ty};

#[salsa::tracked]
pub fn body_diagnostics(db: &dyn Db, id: ItemId) -> Arc<Vec<Diag>> {
    let Some(it) = info(db, id) else {
        return Arc::new(Vec::new());
    };
    let Some(n) = syntax(db, id) else {
        return Arc::new(Vec::new());
    };
    if vow_hir::items::is_std_path(id.file(db).path(db)) {
        return Arc::new(Vec::new());
    }
    let diags = match it.kind {
        ItemKind::Fn | ItemKind::Method => {
            check_body(db, id, &n, &it.name, BodyKind::Fn, BodyOutput::Diagnostics).0
        }
        ItemKind::Test => {
            check_body(
                db,
                id,
                &n,
                &it.name,
                BodyKind::Test,
                BodyOutput::Diagnostics,
            )
            .0
        }
        ItemKind::Const | ItemKind::AssocConst => {
            check_body(
                db,
                id,
                &n,
                &it.name,
                BodyKind::Const,
                BodyOutput::Diagnostics,
            )
            .0
        }
        // An alias's target is checked where it is written: unknown names,
        // and `Never`, which is only a return type (2.6, 2.14).
        ItemKind::Alias => {
            let mut cx = crate::lower::Lower::new(db, id);
            cx.generics(&n, id);
            if let Some(t) = n.children().find(|c| crate::lower::is_type_node(c.kind())) {
                cx.ty(&t);
            }
            cx.diags
        }
        _ => Vec::new(),
    };
    Arc::new(diags)
}

/// The effects the package of `id` may use: its own `[effects] allow`
/// (8.9) and the `[policy]` entries of packages depending on it or on a
/// package that depends on it (12.7). Both apply; the stricter wins.
fn package_cap(db: &dyn Db, id: ItemId) -> Option<crate::infer::Cap> {
    let ws = Workspace::get(db);
    let m = module_of(db, id.file(db))?;
    let pkg = ws.modules(db)[m as usize].package;
    let pkgs = ws.packages(db);
    let set_of = |names: &[String]| {
        names
            .iter()
            .filter_map(|e| Effects::of(e))
            .fold(Effects::NONE, Effects::union)
    };
    let allow = pkgs[pkg as usize].effects_allow.as_deref().map(set_of);
    // A policy caps the dependency it names. What that dependency reaches
    // in packages further down shows in the declared effects of the
    // functions it calls, which are checked here at each call (12.7), so a
    // package it depends on is not capped as a whole: another package may
    // use it freely.
    let mut policy: Option<Effects> = None;
    for other in pkgs.iter() {
        for (dep, allowed) in &other.policy {
            if *dep == pkg {
                let set = set_of(allowed);
                policy = Some(policy.map_or(set, |c| Effects(c.0 & set.0)));
            }
        }
    }
    if allow.is_none() && policy.is_none() {
        return None;
    }
    Some(crate::infer::Cap { allow, policy })
}

/// The checked body of `id` with every decision recorded, for code
/// generation. Standard library bodies are checked too.
pub fn typed(db: &dyn Db, id: ItemId) -> crate::record::TypedBody {
    let (Some(it), Some(n)) = (info(db, id), syntax(db, id)) else {
        return Default::default();
    };
    let (diags, rec, _) = match it.kind {
        ItemKind::Fn | ItemKind::Method => {
            check_body(db, id, &n, &it.name, BodyKind::Fn, BodyOutput::Record)
        }
        ItemKind::Test => check_body(db, id, &n, &it.name, BodyKind::Test, BodyOutput::Record),
        ItemKind::Const | ItemKind::AssocConst => {
            check_body(db, id, &n, &it.name, BodyKind::Const, BodyOutput::Record)
        }
        _ => (Vec::new(), None, CallbackCalls::default()),
    };
    crate::record::TypedBody {
        rec: rec.map(|r| *r).unwrap_or_default(),
        errors: diags
            .iter()
            .any(|d| d.severity == vow_diag::Severity::Error),
        messages: diags
            .iter()
            .filter(|d| d.severity == vow_diag::Severity::Error)
            .map(|d| {
                (
                    d.primary.loc.span.start,
                    format!("{}: {}", d.code, d.message),
                )
            })
            .collect(),
    }
}

#[derive(Clone, Copy)]
enum BodyOutput {
    Diagnostics,
    Record,
    CallbackCalls,
}

pub type CallbackParam = (ItemId, u32);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallbackCalls {
    pub direct: Vec<CallbackParam>,
    pub forwarded: Vec<(CallbackParam, ItemId, CallbackParam)>,
}

#[salsa::tracked]
pub fn callback_calls(db: &dyn Db, id: ItemId) -> Arc<CallbackCalls> {
    let (Some(it), Some(n)) = (info(db, id), syntax(db, id)) else {
        return Arc::default();
    };
    Arc::new(
        check_body(
            db,
            id,
            &n,
            &it.name,
            BodyKind::Fn,
            BodyOutput::CallbackCalls,
        )
        .2,
    )
}

/// Follow substitutions through helper calls. Visiting each item/parameter pair
/// once handles recursive wrappers without introducing recursive Salsa queries.
pub fn calls_callback(db: &dyn Db, item: ItemId, param: CallbackParam) -> bool {
    let mut work = vec![(item, param)];
    let mut visited = std::collections::HashSet::new();
    while let Some((item, param)) = work.pop() {
        if !visited.insert((item, param)) {
            continue;
        }
        let calls = callback_calls(db, item);
        if calls.direct.contains(&param) {
            return true;
        }
        for &(source, target, destination) in &calls.forwarded {
            if source == param {
                if !fn_sig(db, target).sig.has_body
                    && crate::lower::reached_fn_params(db, target, destination.0, false)
                        .contains(&destination.1)
                {
                    return true;
                }
                work.push((target, destination));
            }
        }
    }
    false
}

type Checked = (Vec<Diag>, Option<Box<crate::record::Record>>, CallbackCalls);

fn contains_callback(ty: &Ty) -> bool {
    let mut found = false;
    ty.walk(&mut |t| found |= matches!(t, Ty::Fn(_)));
    found
}

fn check_body(
    db: &dyn Db,
    id: ItemId,
    n: &SyntaxNode,
    name: &str,
    kind: BodyKind,
    output: BodyOutput,
) -> Checked {
    let mut index_inputs = Default::default();
    let mut captures = Default::default();
    let mut receivers = std::collections::HashMap::new();
    let mut function_bindings = Default::default();
    let mut loop_origins = Default::default();
    loop {
        let mut cx = Infer::new(db, id, kind);
        cx.dispatch_receivers = receivers;
        cx.function_bindings = function_bindings;
        cx.capture_types = captures;
        cx.loop_origins = loop_origins;
        cx.index_inputs = index_inputs;
        cx.collecting_callback_calls = matches!(output, BodyOutput::CallbackCalls);
        if matches!(output, BodyOutput::Record) {
            cx.rec = Some(Default::default());
        }
        if kind == BodyKind::Const {
            check_const(&mut cx, n, name);
        } else {
            check_fn(&mut cx, n, name);
        }
        // Preserve unconstrained numeric literals for overload resolution.
        index_inputs = std::mem::take(&mut cx.index_inputs);
        let mut late_indexes = Vec::new();
        let mut late_receivers = Vec::new();
        let mut late_captures = Vec::new();
        let previous_indexes = index_inputs.len();
        for (site, receiver, key) in std::mem::take(&mut cx.pending_index_inputs) {
            let resolved = |ty| {
                let ty = cx.normalize(&cx.resolve(ty));
                (!ty.has_unknowns() && !ty.has_error()).then_some(ty)
            };
            let pair = (resolved(&receiver), resolved(&key));
            if pair.0.iter().chain(&pair.1).any(contains_callback) {
                late_indexes.push((site, pair));
            } else {
                index_inputs.insert(site, pair);
            }
        }
        finish(&mut cx);
        // Use the other branch only if later statements supplied no type.
        for (branch, fallback) in std::mem::take(&mut cx.branch_fallbacks) {
            if matches!(cx.resolve(&branch), Ty::Var(_)) {
                cx.unify(&branch, &fallback);
            }
        }

        // Recheck in the original lexical and effect scopes once later statements
        // have established a receiver. Partial types retain their shape, with fresh variables on replay.
        receivers = std::mem::take(&mut cx.dispatch_receivers);
        let known = receivers.len();
        for (span, ty) in std::mem::take(&mut cx.pending_dispatch) {
            let actual = cx.normalize(&cx.resolve(&ty));
            if !matches!(actual, Ty::Var(_)) && !actual.has_error() {
                let site = (span.start, span.end);
                if contains_callback(&actual) {
                    late_receivers.push((site, actual));
                } else {
                    receivers.insert(site, actual);
                }
            } else {
                cx.err(Diagnostic::error(
                    "E0308",
                    cx.loc(span),
                    "cannot infer the receiver type for this operation",
                ));
            }
        }
        captures = std::mem::take(&mut cx.capture_types);
        let previous_captures = captures.len();
        for (binding, ty) in std::mem::take(&mut cx.pending_capture_types) {
            let ty = cx.normalize(&cx.resolve(&ty));
            if !ty.has_unknowns() && !ty.has_error() {
                if contains_callback(&ty) {
                    late_captures.push((binding, ty));
                } else {
                    captures.insert(binding, ty);
                }
            }
        }
        // Effects in a closure signature depend on dispatch inside its body.
        // Replay newly discovered data types before retaining those signatures.
        if receivers.len() == known
            && captures.len() == previous_captures
            && index_inputs.len() == previous_indexes
        {
            let resolved_dispatch = !late_receivers.is_empty() || !late_indexes.is_empty();
            receivers.extend(late_receivers);
            if !resolved_dispatch {
                captures.extend(late_captures);
            }
            index_inputs.extend(late_indexes);
        }
        function_bindings = std::mem::take(&mut cx.function_bindings);
        let previous_functions = function_bindings.len();
        for (span, ty) in std::mem::take(&mut cx.pending_binding_types) {
            if matches!(cx.normalize(&cx.resolve(&ty)), Ty::Fn(_)) {
                function_bindings.insert(span);
            }
        }
        loop_origins = std::mem::take(&mut cx.loop_origins);
        let stable_types = receivers.len() == known
            && captures.len() == previous_captures
            && function_bindings.len() == previous_functions
            && index_inputs.len() == previous_indexes;
        if !stable_types {
            loop_origins.clear();
        } else if !cx.loop_origins_changed {
            if kind == BodyKind::Const {
                cx.diags
                    .extend(crate::consts::const_checks(db, id, &cx.const_refs));
            }
            return (cx.diags, cx.rec, cx.callback_calls);
        }
    }
}

fn check_fn(cx: &mut Infer<'_>, n: &SyntaxNode, name: &str) {
    let (db, id, kind) = (cx.db, cx.item, cx.kind);
    cx.fn_name = if kind == BodyKind::Test {
        format!("test {name}")
    } else {
        name.to_string()
    };
    cx.body_root = Some(n.clone());
    cx.cap = package_cap(db, id);
    let sig = fn_sig(db, id).sig.clone();
    let owner = sig.owner;
    if let Some(o) = owner {
        owner_context(db, o, &mut cx.lower);
    }
    // The type parameters in scope: the owner's and the function's.
    let mut generics = cx.lower.params.clone();
    generics.extend(sig.generics.params.iter().cloned());
    cx.generics = generics.clone();
    cx.preds = sig.generics.preds.clone();
    cx.assoc_eqs = sig.generics.eqs.clone();
    if let Some(o) = owner {
        if info(db, o).map(|i| i.kind) == Some(ItemKind::Impl) {
            let generics = &crate::lower::impl_def(db, o).generics;
            cx.preds.extend(generics.preds.iter().cloned());
            cx.assoc_eqs.extend(generics.eqs.iter().cloned());
        }
    }
    cx.lower.params = generics;
    cx.ret = sig.ret.clone();
    // Tests may use every effect (14.1).
    cx.effects = if kind == BodyKind::Test {
        Effects::ALL
    } else {
        sig.effects
    };
    cx.effects_span = sig.effects_span;
    cx.sig_end = n
        .child(RET_TYPE)
        .map(|r| r.trimmed_span().end)
        .or_else(|| n.child(PARAM_LIST).map(|p| p.trimmed_span().end))
        .unwrap_or(0);
    // Parameters.
    if let Some(inout) = sig.self_param {
        let st = cx.lower.self_ty.clone().unwrap_or(Ty::Error);
        let span = n
            .child(PARAM_LIST)
            .and_then(|p| p.child(SELF_PARAM))
            .map(|s| s.trimmed_span())
            .unwrap_or(Span::at(0));
        cx.declare(Local {
            name: "self".into(),
            ty: st,
            mutable: inout,
            inout,
            span,
            depth: 0,
            init: true,
            star: false,
            let_span: None,
            used: false,
            unused: None,
            captured_star: None,
            captures_scope: false,
            unsendable: None,
        });
    }
    let star = sig.star_params();
    for (i, p) in sig.params.iter().enumerate() {
        if p.pattern {
            if let Some(pl) = n.child(PARAM_LIST) {
                if let Some(pn) = pl.children_of(PARAM).nth(i) {
                    if let Some(pat) = pn.children().find(|c| crate::pats::is_pattern(c.kind())) {
                        cx.check_pattern(&pat, &p.ty);
                        cx.irrefutable(&pat, &p.ty, "a parameter");
                        let start = cx.scopes.last().unwrap().len();
                        cx.bind_pattern(&pat, &p.ty, false, true);
                        if star.contains(&i) {
                            for local in &mut cx.scopes.last_mut().unwrap()[start..] {
                                local.star = true;
                            }
                        }
                    }
                }
            }
            continue;
        }
        cx.declare(Local {
            name: p.name.clone(),
            ty: p.ty.clone(),
            mutable: p.inout,
            inout: p.inout,
            span: p.name_span,
            depth: 0,
            init: true,
            star: star.contains(&i),
            let_span: None,
            used: false,
            unused: None,
            captured_star: None,
            captures_scope: false,
            unsendable: None,
        });
    }
    // Property test parameters: `test "name" for (x: T)`.
    if kind == BodyKind::Test {
        test_params(cx, n);
    }
    // Contracts.
    for c in n.children_of(CONTRACT) {
        // Checking a clause must not change the incoming flow state of the body.
        let scopes = cx.scopes.len();
        let incoming = cx.capture_state(scopes);
        let diverged = cx.diverged;
        let unreachable = cx.flow_unreachable;
        let ensures = c.token(ENSURES_KW).is_some();
        cx.contract = if ensures {
            Contract::Ensures
        } else {
            Contract::Requires
        };
        cx.push_scope();
        if ensures {
            let rt = cx.ret.clone();
            cx.declare(Local {
                name: "result".into(),
                ty: rt,
                mutable: false,
                inout: false,
                span: c.trimmed_span(),
                depth: 0,
                init: true,
                star: false,
                let_span: None,
                used: false,
                unused: None,
                captured_star: None,
                captures_scope: false,
                unsendable: None,
            });
        }
        if let Some(e) = exprs(&c).next() {
            // W0005: a clause that holds whatever the function does.
            if e.kind() == LITERAL && e.first_token().is_some_and(|t| t.kind() == TRUE_KW) {
                let kw = if ensures { "ensures" } else { "requires" };
                let d = Diagnostic::error("W0005", cx.loc(c.trimmed_span()), format!("`{kw} true` can never fail"))
                    .label("always holds")
                    .note(format!("a contract documents and checks a property that a wrong program could break (9.7); state the property, for example `{kw} {}`, or remove the clause", if ensures { "result >= 0" } else { "x > 0" }));
                cx.err(d);
            }
            let t = cx.expr(&e, None);
            let bt = cx.bool_ty();
            if !cx.unify(&t, &bt) {
                let s = cx.show(&t);
                let d = Diagnostic::error(
                    "E0703",
                    cx.loc(e.trimmed_span()),
                    format!("a contract must be a `Bool` condition, found `{s}`"),
                )
                .label(format!("this is `{s}`"))
                .note("`requires` and `ensures` take a condition that must hold (9.1)");
                cx.err(d);
            }
        }
        cx.pop_scope();
        cx.restore_captures(scopes, &incoming);
        cx.diverged = diverged;
        cx.flow_unreachable = unreachable;
        cx.contract = Contract::None;
    }
    // The body.
    if let Some(body) = n.child(BLOCK) {
        let ret = cx.ret.clone();
        let unit = cx.resolve(&ret).is_unit();
        let want = if unit { None } else { Some(&ret) };
        cx.discard_tail = unit;
        let t = cx.block(&body, want);
        if let Some(tail) = crate::stmt::block_tail(&body).filter(|_| !unit) {
            cx.star_escape(&tail);
        }
        let diverged = cx.diverged || cx.is_never(&t);
        if !unit && !diverged {
            let last = body
                .children()
                .filter(|c| matches!(c.kind(), LET_STMT | ASSIGN_STMT | EXPR_STMT))
                .last();
            let tail_unit = cx.resolve(&t).is_unit();
            match last {
                Some(l) if l.kind() == EXPR_STMT && !tail_unit => {
                    cx.coerce(&t, &ret, crate::call::tail_span(&body));
                }
                _ => {
                    let rs = cx.show(&ret);
                    let (span, label) = match &last {
                        Some(l) => (
                            l.trimmed_span(),
                            "the function ends here without a value".to_string(),
                        ),
                        None => (body.trimmed_span(), "empty body".to_string()),
                    };
                    let d = Diagnostic::error("E0305", cx.loc(span), format!("`{name}` must return `{rs}`, but this path reaches the end without a value"))
                        .label(label)
                        .note(format!("the last expression of the body is the return value (6.3); end every path with a `{rs}` value or `return`"));
                    cx.err(d);
                }
            }
        }
    }
}

/// `test "name" for (x: T, ...)`: every parameter type must implement
/// `Arbitrary` (14.4).
fn test_params(cx: &mut Infer, n: &SyntaxNode) {
    let Some(pl) = n.child(PARAM_LIST) else {
        return;
    };
    let sig = fn_sig(cx.db, cx.item).sig.clone();
    for (p, param) in pl.children_of(PARAM).zip(sig.params.iter()) {
        let r = cx.resolve(&param.ty);
        if let Some(arb) = cx.b.arbitrary {
            if !r.has_unknowns() && !arbitrary(cx, &r, arb) {
                let s = cx.show(&r);
                let d = Diagnostic::error("E1101", cx.loc(p.trimmed_span()), format!("`{s}` does not implement `Arbitrary`, so the test cannot generate values for `{}`", param.name))
                    .label("cannot be generated")
                    .note("a property test's parameters are generated randomly, so their types must implement `Arbitrary` (14.4); implement it, or build the value inside the test");
                cx.err(d);
            }
        }
    }
}

/// Built-in types, and compositions of `Arbitrary` types, implement
/// `Arbitrary` (14.4).
fn arbitrary(cx: &Infer, t: &Ty, arb: ItemId) -> bool {
    let b = &cx.b;
    match t {
        Ty::Tuple(ts) => ts.iter().all(|x| arbitrary(cx, x, arb)),
        Ty::Named(h, args) => {
            let prim = b.int_kind(*h).is_some()
                || b.is_float(*h)
                || Some(*h) == b.bool_
                || Some(*h) == b.str_;
            let container = [b.list, b.option, b.result, b.map, b.set].contains(&Some(*h));
            if prim {
                return true;
            }
            if container {
                return args.iter().all(|a| arbitrary(cx, a, arb));
            }
            cx.env().explicit_impl(*h, args, arb, 0).is_some()
        }
        Ty::Error => true,
        _ => false,
    }
}

fn check_const(cx: &mut Infer<'_>, n: &SyntaxNode, name: &str) {
    let (db, id) = (cx.db, cx.item);
    cx.fn_name = name.to_string();
    cx.body_root = Some(n.clone());
    if let Some(o) = item_info(db, id).clone().and_then(|i| i.parent) {
        owner_context(db, o, &mut cx.lower);
    }
    let ty = crate::lower::const_ty(db, id).clone();
    // Report problems in the written type once, here.
    if let Some(t) = n.children().find(|c| crate::lower::is_type_node(c.kind())) {
        cx.lower.ty(&t);
        cx.flush_lower();
    }
    if let Some(e) = exprs(n).next() {
        cx.check(&e, &ty);
    }
}

impl Infer<'_> {
    /// Discharge known projections until no further receiver types become known.
    fn apply_projections(&mut self) {
        let mut pending = std::mem::take(&mut self.pending_projections);
        loop {
            let previous = pending.len();
            pending.retain(|(span, projection, inferred)| {
                let actual = self.normalize(&self.resolve(projection));
                if actual.has_unknowns() {
                    return true;
                }
                if !self.unify_index_types(&actual, inferred) {
                    self.mismatch(&actual, inferred, *span);
                }
                false
            });
            if pending.is_empty() || pending.len() == previous {
                break;
            }
        }
        self.pending_projections = pending;
    }

    fn apply_projection_coercions(&mut self) {
        loop {
            self.apply_projections();
            let pending = std::mem::take(&mut self.pending_projection_coercions);
            let mut applied = false;
            for (span, found, want) in pending {
                if !matches!(self.shallow(&found), Ty::Var(_)) {
                    self.coerce(&found, &want, span);
                    applied = true;
                } else {
                    self.pending_projection_coercions.push((span, found, want));
                }
            }
            if !applied {
                break;
            }
        }
    }

    // A prior pass can discover the constructor while leaving some arguments
    // open. Its variable numbers identify equal holes only within that shape.
    fn instantiate_receiver(
        &mut self,
        ty: &Ty,
        holes: &mut std::collections::HashMap<u32, Ty>,
    ) -> Ty {
        match ty {
            Ty::Var(v) => holes.entry(*v).or_insert_with(|| self.fresh()).clone(),
            _ => ty.map_children(|child| self.instantiate_receiver(child, holes)),
        }
    }

    pub(crate) fn dispatch_type(&mut self, ty: &Ty, span: Span) -> Ty {
        if matches!(self.shallow(ty), Ty::Var(_)) && !self.pending_projections.is_empty() {
            self.apply_projections();
        }
        let receiver = self.resolve(ty);
        if matches!(receiver, Ty::Var(_)) {
            if let Some(known) = self
                .dispatch_receivers
                .get(&(span.start, span.end))
                .cloned()
            {
                let known = if known.has_unknowns() {
                    self.instantiate_receiver(&known, &mut Default::default())
                } else {
                    known
                };
                if self.unify_index_types(&receiver, &known) {
                    return known;
                }
                self.mismatch(&receiver, &known, span);
            } else {
                self.pending_dispatch.push((span, receiver.clone()));
            }
        }
        receiver
    }
}

/// Checks that need every constraint of the body: unresolved types,
/// deferred bounds and literal ranges.
fn finish(cx: &mut Infer) {
    cx.apply_projection_coercions();
    cx.default_literals();
    cx.apply_projection_coercions();
    let pending = std::mem::take(&mut cx.pending_projections);
    for (span, projection, inferred) in pending {
        let actual = cx.normalize(&cx.resolve(&projection));
        if !cx.unify_index_types(&actual, &inferred) {
            cx.mismatch(&actual, &inferred, span);
        }
    }
    for (span, found, want) in std::mem::take(&mut cx.pending_projection_coercions) {
        cx.coerce(&found, &want, span);
    }
    cx.finish_index_effects(0);
    for (span, ty, op, text) in std::mem::take(&mut cx.pending_operators) {
        let ty = cx.resolve(&ty);
        if !matches!(ty, Ty::Var(_)) && !cx.is_never(&ty) {
            cx.check_operator(span, &ty, op, &text);
        }
    }
    // E0102: integer literals out of range of their type.
    for (span, text, neg, t) in std::mem::take(&mut cx.int_literals) {
        let r = cx.resolve(&t);
        let Ty::Named(h, _) = r else { continue };
        let Some(k) = cx.b.int_kind(h) else { continue };
        let v = crate::pats::parse_int(&text);
        let val = v.map(|v| if neg { -v } else { v });
        let ok = val.is_some_and(|v| v >= k.min() && v <= k.max());
        if !ok {
            let tn = cx.b.display_name(cx.db, h);
            let d = Diagnostic::error(
                "E0102",
                cx.loc(span),
                format!(
                    "`{}{text}` does not fit in `{tn}`",
                    if neg { "-" } else { "" }
                ),
            )
            .label(format!("`{tn}` holds {} to {}", k.min(), k.max()))
            .note(
                "integer literals must fit their type (1.6); use a wider type or a smaller value",
            );
            cx.err(d);
        }
    }
    for (span, t, iface, args) in std::mem::take(&mut cx.pending_index_args) {
        let t = cx.normalize(&cx.resolve(&t));
        let args: Vec<_> = args.iter().map(|a| cx.normalize(&cx.resolve(a))).collect();
        if !cx.env().implements_with_args(&t, iface, &args) {
            cx.err(Diagnostic::error(
                "E0307",
                cx.loc(span),
                "index key does not satisfy the required interface arguments",
            ));
        }
    }
    for (span, t, iface, why) in std::mem::take(&mut cx.pending_bounds) {
        let r = cx.resolve(&t);
        if r.has_unknowns() {
            continue;
        }
        cx.require_now(&r, iface, span, why);
    }
    for (expr, t) in std::mem::take(&mut cx.pending_negation) {
        let r = cx.normalize(&cx.resolve(&t));
        if !r.has_unknowns() {
            cx.check_negation(&expr, &r);
        }
    }
    for (span, t, iface, ordering) in std::mem::take(&mut cx.pending_compare) {
        let r = cx.resolve(&t);
        if r.has_unknowns() {
            continue;
        }
        cx.compare_check(span, &r, iface, ordering);
    }
    for (span, args) in std::mem::take(&mut cx.pending_index_instantiations) {
        if args
            .iter()
            .any(|ty| cx.normalize(&cx.resolve(ty)).has_unknowns())
        {
            cx.err(Diagnostic::error(
                "E0308",
                cx.loc(span),
                "cannot infer the type arguments for this index implementation",
            ));
        }
    }
    // E0308: a binding whose type is still unknown.
    let mut reported = Vec::new();
    let mut reported_vars = std::collections::HashSet::new();
    for (span, t) in std::mem::take(&mut cx.pending_lets) {
        let r = cx.resolve(&t);
        let mut unknown = false;
        r.walk(&mut |x| {
            if matches!(x, Ty::Var(_)) {
                unknown = true;
            }
        });
        if unknown && !r.has_error() && !reported.contains(&span) {
            reported.push(span);
            r.walk(&mut |ty| {
                if let Ty::Var(v) = ty {
                    reported_vars.insert(*v);
                }
            });
            let s = cx.show(&r);
            let d = Diagnostic::error("E0308", cx.loc(span), format!("cannot infer the full type of this binding: `{s}`"))
                .label("type annotation needed")
                .note("nothing in the function says what the `_` parts are; write the type, for example `let xs: [Int] = []` (4.2)");
            cx.err(d);
        }
    }
    // Empty collections can receive their element types from later uses.
    // Report an unresolved literal even when it is nested inside an operand.
    for (span, ty) in std::mem::take(&mut cx.pending_empty_literals) {
        let resolved = cx.resolve(&ty);
        let mut needs_type = false;
        resolved.walk(&mut |ty| {
            if let Ty::Var(v) = ty {
                needs_type |= !reported_vars.contains(v);
            }
        });
        if needs_type && !resolved.has_error() {
            cx.err(
                Diagnostic::error(
                    "E0308",
                    cx.loc(span),
                    "cannot infer the type of this empty collection",
                )
                .label("type annotation needed"),
            );
        }
    }
    cx.resolve_record();
}

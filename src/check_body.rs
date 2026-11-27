//! Type checking of function bodies, effects, mutability, and patterns.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::check::*;
use crate::diag::Diagnostic;
use crate::source::Span;
use crate::types::*;

struct ClosureFrame {
    level_scope: usize,
    captures: Vec<LocalId>,
    effects: Effects,
    effect_sites: Vec<(Effects, Span)>,
    ret: Ty,
    loop_depth: u32,
}

pub(crate) struct FnCtx {
    fn_id: FnId,
    module: ModId,
    locals: Vec<LocalInfo>,
    local_level: Vec<usize>,
    /// Span of the `let` keyword for each local, for let->var fixes.
    local_kw: Vec<Option<Span>>,
    scopes: Vec<HashMap<String, LocalId>>,
    ret: Ty,
    effects: Effects,
    effect_sites: Vec<(Effects, Span)>,
    loop_depth: u32,
    closures: Vec<ClosureFrame>,
    generics: HashMap<String, ParamId>,
    self_ty: Option<Ty>,
    pending_bounds: Vec<(Ty, IfaceId, Span)>,
    touched: Vec<ExprId>,
    /// Counts effect uses and local mutations, to tell whether a statement did anything.
    side_effects: u64,
    is_test: bool,
    /// Expressions whose value is a `uses *` parameter in an allowed position.
    star_ok: HashSet<ExprId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Static {
    Module(ModId),
}

impl FnCtx {
    fn level(&self) -> usize {
        self.closures.len()
    }
}

impl<'a> Checker<'a> {
    // ------------------------------------------------------------------ entry points

    pub fn check_bodies(&mut self) {
        for c in 0..self.consts.len() {
            self.check_const(c as ConstId);
        }
        for f in 0..self.fns.len() {
            let def = &self.fns[f];
            if matches!(def.owner, FnOwner::Iface(_)) || def.extern_name.is_some() {
                continue;
            }
            self.check_fn(f as FnId);
        }
        if let Some(main) = self.main_fn {
            let (bad, sp, ret) = {
                let d = &self.fns[main as usize];
                (!d.params.is_empty() || !d.generics.is_empty(), d.span, d.ret.clone())
            };
            if bad {
                self.err(Diagnostic::error("E0221", sp, "`main` takes no parameters").help("read arguments with `env.args()` (needs `uses env`)"));
            }
            let ok = ret == Ty::Unit || matches!(&ret, Ty::Adt(id, args) if *id == self.result_adt && args.first() == Some(&Ty::Unit));
            if !ok {
                let sp = self.fns[main as usize].span;
                self.err(Diagnostic::error("E0221", sp, "`main` must return `()` or `Result[(), E]`"));
            }
        }
    }

    fn check_const(&mut self, c: ConstId) {
        let (m, idx) = (self.consts[c as usize].module, self.consts[c as usize].item);
        let value = match &self.modules[m as usize].ast.items[idx] {
            Item::Const(cd) => cd.value.clone(),
            _ => unreachable!(),
        };
        let mut cx = self.new_ctx(u32::MAX, m, Ty::Unit, HashMap::new(), None);
        let expected = self.consts[c as usize].ty.clone();
        let exp = if expected.is_error() { None } else { Some(expected.clone()) };
        let t = self.check_expr(&mut cx, &value, exp.as_ref());
        if let Some(e) = exp {
            self.expect_ty(&t, &e, value.span);
        } else {
            self.consts[c as usize].ty = self.zonk(&t);
        }
        if !cx.effects.is_empty() {
            self.err(Diagnostic::error("E0405", value.span, "constants cannot perform effects"));
        }
        self.finish_ctx(&mut cx);
    }

    fn new_ctx(&self, fn_id: FnId, module: ModId, ret: Ty, generics: HashMap<String, ParamId>, self_ty: Option<Ty>) -> FnCtx {
        FnCtx {
            fn_id,
            module,
            locals: vec![],
            local_level: vec![],
            local_kw: vec![],
            scopes: vec![HashMap::new()],
            ret,
            effects: Effects::NONE,
            effect_sites: vec![],
            loop_depth: 0,
            closures: vec![],
            generics,
            self_ty,
            pending_bounds: vec![],
            touched: vec![],
            side_effects: 0,
            is_test: false,
            star_ok: HashSet::new(),
        }
    }

    fn fn_decl(&self, f: FnId) -> Option<FnDecl> {
        let (m, idx, mi) = self.fns[f as usize].loc;
        match (&self.modules[m as usize].ast.items[idx], mi) {
            (Item::Fn(d), None) => Some(d.clone()),
            (Item::Impl(imp), Some(i)) => Some(imp.methods[i].clone()),
            _ => None,
        }
    }

    fn check_fn(&mut self, f: FnId) {
        let owner = self.fns[f as usize].owner;
        let m = self.fns[f as usize].module;
        if owner == FnOwner::Test {
            let (_, idx, _) = self.fns[f as usize].loc;
            let body = match &self.modules[m as usize].ast.items[idx] {
                Item::Test(t) => t.body.clone(),
                _ => unreachable!(),
            };
            let mut cx = self.new_ctx(f, m, Ty::Unit, HashMap::new(), None);
            cx.is_test = true;
            let t = self.check_block(&mut cx, &body, Some(&Ty::Unit));
            let _ = t;
            self.finish_ctx(&mut cx);
            self.fns[f as usize].body = Some(FnBody { locals: cx.locals, param_locals: vec![], self_local: None });
            return;
        }
        let decl = match self.fn_decl(f) {
            Some(d) => d,
            None => return,
        };
        let body = match &decl.body {
            Some(b) => b.clone(),
            None => return,
        };
        let generics: HashMap<String, ParamId> =
            self.fns[f as usize].generics.iter().map(|p| (self.params[*p as usize].name.clone(), *p)).collect();
        let ret = self.fns[f as usize].ret.clone();
        let self_ty = self.fns[f as usize].self_ty.clone();
        let mut cx = self.new_ctx(f, m, ret.clone(), generics, self_ty.clone());
        let mut self_local = None;
        if let Some(k) = self.fns[f as usize].self_kind {
            let st = self_ty.clone().unwrap_or(Ty::Error);
            let sp = decl.self_param.map(|s| s.1).unwrap_or(decl.name.span);
            let id = self.add_local(&mut cx, "self", st, false, k == SelfKind::Inout, sp, None);
            self_local = Some(id);
        }
        let mut param_locals = Vec::new();
        let params = self.fns[f as usize].params.clone();
        for (p, pd) in params.iter().zip(&decl.params) {
            let star = matches!(&p.ty, Ty::Fn(ft) if ft.star);
            let id = self.add_local(&mut cx, &p.name, p.ty.clone(), false, p.inout, pd.name.span, None);
            cx.locals[id as usize].star = star;
            param_locals.push(id);
        }
        // contracts
        for r in &decl.requires {
            let t = self.check_expr(&mut cx, r, Some(&Ty::Bool));
            self.expect_ty(&t, &Ty::Bool, r.span);
        }
        if !decl.ensures.is_empty() {
            cx.scopes.push(HashMap::new());
            let rid = self.add_local(&mut cx, "result", ret.clone(), false, false, decl.name.span, None);
            let _ = rid;
            for e in &decl.ensures {
                let t = self.check_expr(&mut cx, e, Some(&Ty::Bool));
                self.expect_ty(&t, &Ty::Bool, e.span);
            }
            cx.scopes.pop();
        }
        let contract_effects = cx.effects;
        cx.effects = Effects::NONE;
        cx.effect_sites.clear();
        if !contract_effects.is_empty() {
            self.err(Diagnostic::error("E0406", decl.sig_span, "contracts (`requires`/`ensures`) must be pure"));
        }
        let bt = self.check_block(&mut cx, &body, Some(&ret));
        let bt_r = self.resolve(&bt);
        // A unit function discards the value of its last expression (as a statement would).
        let unit_fn = self.resolve(&ret) == Ty::Unit;
        if bt_r != Ty::Never && !unit_fn && !self.coerce(&bt, &ret) {
            let name = self.fns[f as usize].name.clone();
            let ends_with_expr = matches!(body.stmts.last(), Some(Stmt { kind: StmtKind::Expr(_), .. }));
            if ends_with_expr {
                let last = body.stmts.last().unwrap().span;
                let rs = self.show(&ret);
                let bs = self.show(&bt);
                self.err(
                    Diagnostic::error("E0301", last, format!("mismatched types: `{name}` returns `{rs}`, but this evaluates to `{bs}`"))
                        .label(decl.ret.as_ref().map(|r| r.span).unwrap_or(decl.name.span), "return type declared here"),
                );
            } else {
                let rs = self.show(&ret);
                let end = Span::new(body.span.file, body.span.hi.saturating_sub(1), body.span.hi);
                self.err(
                    Diagnostic::error("E0305", end, format!("`{name}` must return `{rs}`, but the end of its body can be reached without a return"))
                        .help("add a `return` at the end, or make the last line an expression of the return type"),
                );
            }
        }
        // effects
        let declared = self.fns[f as usize].effects;
        let missing = cx.effects.minus(declared);
        if !missing.is_empty() && !self.modules[m as usize].is_std {
            self.report_missing_effects(f, &decl, missing, &cx.effect_sites);
        }
        if let Some(policy) = self.effect_policy {
            if !self.modules[m as usize].is_std {
                let over = declared.minus(policy);
                if !over.is_empty() {
                    let sp = decl.effects.as_ref().map(|e| e.span).unwrap_or(decl.name.span);
                    self.err(
                        Diagnostic::error(
                            "E0801",
                            sp,
                            format!("this package's vow.toml does not allow the effect{} `{}`", if over.names().len() > 1 { "s" } else { "" }, over.names().join("`, `")),
                        )
                        .help("vow.toml lists the effects the package may use under `effects = [...]`; remove the effectful code or widen the policy deliberately"),
                    );
                }
            }
        }
        self.finish_ctx(&mut cx);
        self.fns[f as usize].body = Some(FnBody { locals: cx.locals, param_locals, self_local });
    }

    fn report_missing_effects(&mut self, f: FnId, decl: &FnDecl, missing: Effects, sites: &[(Effects, Span)]) {
        let name = self.fns[f as usize].name.clone();
        let names = missing.names();
        let (insert_at, text) = match &decl.effects {
            Some(spec) => (spec.span.end(), format!(", {}", names.join(", "))),
            None => (decl.sig_span.end(), format!(" uses {}", names.join(", "))),
        };
        let mut d = Diagnostic::error(
            "E0404",
            decl.name.span,
            format!("`{name}` performs the effect{} `{}` but does not declare it", if names.len() > 1 { "s" } else { "" }, names.join("`, `")),
        );
        for n in &names {
            let e = Effects::from_name(n).unwrap();
            if let Some((_, sp)) = sites.iter().find(|(es, _)| es.contains(e)) {
                d = d.label(*sp, format!("`{n}` ({}) is used here", crate::effects::describe(n)));
            }
        }
        d = d.help(format!("declare it in the signature: `fn {name}(...) uses {}`; every caller must then declare it too", names.join(", ")));
        d.fixes.push(crate::diag::Fix { applicable: false,
            message: format!("declare `uses {}` (suggestion: widening effects is a design decision)", names.join(", ")),
            edits: vec![crate::diag::Edit { span: insert_at, replacement: text }],
        });
        d.notes.push("suggestion-only: `vow fix` does not apply effect changes".into());
        self.err(d);
    }

    fn finish_ctx(&mut self, cx: &mut FnCtx) {
        // bound checks
        let bounds = std::mem::take(&mut cx.pending_bounds);
        for (t, iface, span) in bounds {
            let t = self.zonk(&t);
            if t.has_vars() || t.has_error() {
                continue;
            }
            if !self.supports(&t, iface) {
                let ts = self.show(&t);
                let iname = self.ifaces[iface as usize].name.clone();
                let mut d = Diagnostic::error("E0307", span, format!("`{ts}` does not implement `{iname}`"));
                if let Some(why) = self.why_not_supports(&t, iface) {
                    d = d.note(why);
                }
                if iface == IFACE_ORD || iface == IFACE_EQ || iface == IFACE_HASH {
                    d = d.help("Eq, Ord, Hash and Show are derived automatically when every field supports them; functions are never comparable or hashable, and maps and sets are not ordered");
                } else {
                    d = d.help(format!("add `impl {iname} for {ts} {{ ... }}`"));
                }
                self.err(d);
            }
        }
        // zonk recorded types
        let mut reported = false;
        let touched = std::mem::take(&mut cx.touched);
        for id in touched {
            let t = self.zonk(&self.expr_ty[id as usize]);
            if t.has_vars() && !reported {
                reported = true;
            }
            self.expr_ty[id as usize] = t;
            if let Some(r) = self.res[id as usize].clone() {
                let r2 = match r {
                    Res::Fn(f, ts) => Res::Fn(f, ts.iter().map(|t| self.zonk(t)).collect()),
                    Res::Variant(a, v, ts) => Res::Variant(a, v, ts.iter().map(|t| self.zonk(t)).collect()),
                    Res::Method(f, ts) => Res::Method(f, ts.iter().map(|t| self.zonk(t)).collect()),
                    Res::IfaceMethod(i, n, t) => Res::IfaceMethod(i, n, self.zonk(&t)),
                    Res::Structural(i, t) => Res::Structural(i, self.zonk(&t)),
                    Res::StructLitAdt(a, ts) => Res::StructLitAdt(a, ts.iter().map(|t| self.zonk(t)).collect()),
                    Res::Type(t) => Res::Type(self.zonk(&t)),
                    other => other,
                };
                self.res[id as usize] = Some(r2);
            }
        }
        for l in cx.locals.iter_mut() {
            l.ty = self.zonk(&l.ty);
        }
        for (i, l) in cx.locals.iter().enumerate() {
            if l.ty.has_vars() {
                let sp = l.span;
                let name = l.name.clone();
                let ts = self.show(&l.ty);
                let _ = i;
                self.err(
                    Diagnostic::error("E0308", sp, format!("cannot infer the type of `{name}` (`{ts}`)"))
                        .help(format!("add a type annotation, for example `let {name}: [Int] = []`")),
                );
                break;
            }
        }
        let _ = reported;
        let ids: Vec<ExprId> = self.closures.keys().copied().collect();
        for id in ids {
            let c = self.closures.get(&id).unwrap().clone();
            if c.owner == cx.fn_id {
                let ft = FnTy {
                    params: c.fn_ty.params.iter().map(|t| self.zonk(t)).collect(),
                    ret: self.zonk(&c.fn_ty.ret),
                    effects: c.fn_ty.effects,
                    star: false,
                };
                self.closures.get_mut(&id).unwrap().fn_ty = ft;
            }
        }
    }

    // ------------------------------------------------------------------ locals & scopes

    #[allow(clippy::too_many_arguments)]
    fn add_local(&mut self, cx: &mut FnCtx, name: &str, ty: Ty, mutable: bool, inout: bool, span: Span, kw: Option<Span>) -> LocalId {
        let id = cx.locals.len() as LocalId;
        cx.locals.push(LocalInfo { name: name.to_string(), ty, mutable, inout, star: false, span });
        cx.local_level.push(cx.level());
        cx.local_kw.push(kw);
        let scope = cx.scopes.last_mut().unwrap();
        if name != "_" {
            scope.insert(name.to_string(), id);
        }
        id
    }

    fn lookup_local(&mut self, cx: &mut FnCtx, name: &str) -> Option<LocalId> {
        for s in cx.scopes.iter().rev() {
            if let Some(id) = s.get(name) {
                let id = *id;
                let def_level = cx.local_level[id as usize];
                let cur = cx.level();
                if def_level < cur {
                    for frame in cx.closures.iter_mut().skip(def_level) {
                        if !frame.captures.contains(&id) {
                            frame.captures.push(id);
                        }
                    }
                }
                return Some(id);
            }
        }
        None
    }

    /// A call to a named function or method whose arguments are not closures.
    fn is_plain_call(&self, e: &Expr) -> bool {
        let args = match &e.kind {
            ExprKind::Call { callee, args } => {
                if !matches!(self.res[callee.id as usize], Some(Res::Fn(..))) && !matches!(callee.kind, ExprKind::Field { .. }) {
                    return false;
                }
                args
            }
            _ => return false,
        };
        args.iter().all(|a| !matches!(a.expr.kind, ExprKind::Closure { .. }) && !matches!(self.expr_ty[a.expr.id as usize], Ty::Fn(_)))
    }

    fn record(&mut self, cx: &mut FnCtx, e: &Expr, t: Ty) -> Ty {
        self.expr_ty[e.id as usize] = t.clone();
        cx.touched.push(e.id);
        t
    }

    fn set_res(&mut self, cx: &mut FnCtx, e: &Expr, r: Res) {
        self.res[e.id as usize] = Some(r);
        cx.touched.push(e.id);
    }

    fn use_effects(&mut self, cx: &mut FnCtx, eff: Effects, span: Span) {
        if eff.is_empty() {
            return;
        }
        cx.side_effects += 1;
        if let Some(frame) = cx.closures.last_mut() {
            frame.effects = frame.effects.union(eff);
            frame.effect_sites.push((eff, span));
        } else {
            cx.effects = cx.effects.union(eff);
            cx.effect_sites.push((eff, span));
        }
    }

    pub fn expect_ty(&mut self, actual: &Ty, expected: &Ty, span: Span) -> bool {
        if self.coerce(actual, expected) {
            return true;
        }
        let a = self.zonk(actual);
        let e = self.zonk(expected);
        if a.has_error() || e.has_error() {
            return false;
        }
        let as_ = self.show(&a);
        let es = self.show(&e);
        let mut d = Diagnostic::error("E0301", span, format!("mismatched types: expected `{es}`, found `{as_}`"));
        let snippet = self.sm.snippet(span).to_string();
        match (&a, &e) {
            (Ty::Int, Ty::Float) => {
                if snippet.chars().all(|c| c.is_ascii_digit() || c == '-') && !snippet.is_empty() {
                    d = d.fix("write a float literal", span, format!("{snippet}.0"));
                } else {
                    d = d.fix("convert with `.to_float()`", span.end(), ".to_float()");
                }
                d = d.note("Vow never converts numbers implicitly");
            }
            (Ty::Float, Ty::Int) => {
                d = d.help("convert explicitly: `.to_int()` truncates, `.round()` rounds").note("Vow never converts numbers implicitly");
            }
            (_, Ty::Str) if !matches!(a, Ty::Str) => {
                d = d.help(format!("convert with `.to_str()` or interpolate: \"{{{snippet}}}\""));
            }
            (Ty::Adt(id, _), _) if *id == self.option_adt && self.unify_probe(&a, &Ty::Adt(self.option_adt, vec![e.clone()])) => {
                d = d.help("this value is optional; handle `None` with `match`, `if let Some(x) = ...`, `.or(default)`, or propagate with `?`");
            }
            (_, Ty::Adt(id, args)) if *id == self.option_adt && args.len() == 1 && self.unify_probe(&a, &args[0]) => {
                d = d.fix("wrap the value in `Some(...)`", span, format!("Some({snippet})"));
            }
            (Ty::Adt(id, _), _) if *id == self.result_adt => {
                d = d.help("this is a `Result`; handle the error with `match`, or propagate it with `?`");
            }
            _ => {}
        }
        self.err(d);
        false
    }

    /// Test whether two types would unify, without binding anything.
    fn unify_probe(&mut self, a: &Ty, b: &Ty) -> bool {
        let saved = self.vars.clone();
        let ok = self.unify(a, b);
        self.vars = saved;
        ok
    }

    // ------------------------------------------------------------------ blocks & statements

    fn check_block(&mut self, cx: &mut FnCtx, b: &Block, expected: Option<&Ty>) -> Ty {
        cx.scopes.push(HashMap::new());
        let mut ty = Ty::Unit;
        let mut diverges = false;
        let n = b.stmts.len();
        for (i, s) in b.stmts.iter().enumerate() {
            let last = i + 1 == n;
            if diverges {
                self.err(Diagnostic::warning("W0001", s.span, "unreachable code"));
                diverges = false; // report once
                ty = Ty::Never;
                let _ = self.check_stmt(cx, s, false, None);
                continue;
            }
            // An `if`/`match` used as a statement discards its value, so its
            // branches may have different types.
            let stmt_unit = matches!(&s.kind, StmtKind::Expr(x) if matches!(x.kind, ExprKind::If { .. } | ExprKind::IfLet { .. } | ExprKind::Match { .. }));
            let exp = if last { expected } else if stmt_unit { Some(&Ty::Unit) } else { None };
            let (t, div) = self.check_stmt(cx, s, last, exp);
            if last {
                ty = t;
            }
            if div {
                diverges = true;
                ty = Ty::Never;
            }
        }
        if diverges {
            ty = Ty::Never;
        }
        cx.scopes.pop();
        ty
    }

    /// Returns (value type, diverges).
    fn check_stmt(&mut self, cx: &mut FnCtx, s: &Stmt, is_last: bool, expected: Option<&Ty>) -> (Ty, bool) {
        match &s.kind {
            StmtKind::Let { pat, ty, value, mutable } => {
                let ann = ty.as_ref().map(|t| {
                    let g = cx.generics.clone();
                    let st = cx.self_ty.clone();
                    self.resolve_type(cx.module, t, &g, st.as_ref())
                });
                let vt = match value {
                    Some(v) => {
                        let t = self.check_expr(cx, v, ann.as_ref());
                        if let Some(a) = &ann {
                            self.expect_ty(&t, a, v.span);
                            a.clone()
                        } else {
                            t
                        }
                    }
                    None => {
                        let kw = if *mutable { "var" } else { "let" };
                        let mut d = Diagnostic::error("E0311", s.span, "variables must be initialized when declared");
                        if let Some(a) = &ann {
                            let init = match self.zonk(a) {
                                Ty::Int => "0",
                                Ty::Float => "0.0",
                                Ty::Str => "\"\"",
                                Ty::Bool => "false",
                                Ty::List(_) => "[]",
                                Ty::Map(..) => "{}",
                                _ => "...",
                            };
                            d = d.help(format!("write `{kw} {} = {init}`", self.sm.snippet(pat.span)));
                        }
                        self.err(d);
                        ann.clone().unwrap_or(Ty::Error)
                    }
                };
                let vt = if self.resolve(&vt) == Ty::Never { Ty::Error } else { vt };
                let kw_span = Span::new(s.span.file, s.span.lo, s.span.lo + 3);
                self.bind_pattern_irrefutable(cx, pat, &vt, *mutable, Some(kw_span));
                if *mutable {
                    if let PatternKind::Bind { .. } = pat.kind {
                    } else if !matches!(pat.kind, PatternKind::Tuple(_)) {
                        // nothing
                    }
                }
                let div = value.as_ref().is_some_and(|v| self.resolve(&self.expr_ty[v.id as usize]) == Ty::Never);
                (Ty::Unit, div)
            }
            StmtKind::Assign { target, op, value } => {
                self.check_assign(cx, target, *op, value, s.span);
                (Ty::Unit, false)
            }
            StmtKind::Expr(e) => {
                let before = cx.side_effects;
                let t = self.check_expr(cx, e, expected);
                let rt = self.resolve(&t);
                if !is_last && cx.side_effects == before && self.is_plain_call(e) && !matches!(rt, Ty::Unit | Ty::Never | Ty::Error) && !matches!(&rt, Ty::Adt(id, _) if *id == self.result_adt) {
                    let ts = self.show(&rt);
                    self.err(
                        Diagnostic::error("E0310", e.span, format!("the result of this call (`{ts}`) is unused, and the call has no other effect"))
                            .help("it does not change its arguments; use the result (`s = s.trim()`) or discard it deliberately with `let _ = ...`"),
                    );
                }
                if let Ty::Adt(id, _) = &rt {
                    if *id == self.result_adt && !(is_last && expected.is_some_and(|x| matches!(self.resolve(x), Ty::Adt(i, _) if i == self.result_adt))) {
                        let has_q = self.fn_returns_result(cx);
                        let mut d = Diagnostic::error("E0306", e.span, "this `Result` is ignored; errors must be handled")
                            .help("propagate with `?`, handle with `match`, or discard deliberately with `let _ = ...`");
                        if has_q {
                            d.fixes.push(crate::diag::Fix { applicable: false,
                                message: "propagate the error with `?` (suggestion)".into(),
                                edits: vec![crate::diag::Edit { span: e.span.end(), replacement: "?".into() }],
                            });
                        }
                        d.notes.push("suggestion-only: `vow fix` does not silence ignored errors".into());
                        self.err(d);
                    }
                }
                let div = rt == Ty::Never;
                (t, div)
            }
            StmtKind::Return(v) => {
                let ret = match cx.closures.last() {
                    Some(f) => f.ret.clone(),
                    None => cx.ret.clone(),
                };
                match v {
                    Some(v) => {
                        let t = self.check_expr(cx, v, Some(&ret));
                        self.expect_ty(&t, &ret, v.span);
                    }
                    None => {
                        if !self.unify(&ret, &Ty::Unit) {
                            let rs = self.show(&ret);
                            self.err(Diagnostic::error("E0301", s.span, format!("`return` needs a value of type `{rs}`")));
                        }
                    }
                }
                (Ty::Never, true)
            }
            StmtKind::Break | StmtKind::Continue => {
                let depth = match cx.closures.last() {
                    Some(f) => cx.loop_depth - f.loop_depth,
                    None => cx.loop_depth,
                };
                if depth == 0 {
                    let kw = if matches!(s.kind, StmtKind::Break) { "break" } else { "continue" };
                    self.err(Diagnostic::error("E0312", s.span, format!("`{kw}` outside of a loop")));
                }
                (Ty::Never, true)
            }
            StmtKind::While { cond, body } => {
                let t = self.check_expr(cx, cond, Some(&Ty::Bool));
                self.expect_ty(&t, &Ty::Bool, cond.span);
                cx.loop_depth += 1;
                self.check_block(cx, body, Some(&Ty::Unit));
                cx.loop_depth -= 1;
                let infinite = matches!(cond.kind, ExprKind::Bool(true)) && !block_has_break(body);
                (Ty::Unit, infinite)
            }
            StmtKind::Loop(body) => {
                cx.loop_depth += 1;
                self.check_block(cx, body, Some(&Ty::Unit));
                cx.loop_depth -= 1;
                (Ty::Unit, !block_has_break(body))
            }
            StmtKind::For { pat, iter, body } => {
                let it = self.check_expr(cx, iter, None);
                let elem = match self.resolve(&it) {
                    Ty::List(t) | Ty::Set(t) => *t,
                    Ty::Map(k, v) => Ty::Tuple(vec![*k, *v]),
                    Ty::Str => Ty::Str,
                    Ty::Adt(id, _) if id == self.range_adt => Ty::Int,
                    Ty::Error => Ty::Error,
                    other => {
                        let ts = self.show(&other);
                        self.err(
                            Diagnostic::error("E0313", iter.span, format!("cannot iterate over `{ts}`"))
                                .help("`for` works over lists, sets, maps (as `(key, value)`), strings (as characters), and ranges like `0..n`"),
                        );
                        Ty::Error
                    }
                };
                cx.scopes.push(HashMap::new());
                self.bind_pattern_irrefutable(cx, pat, &elem, false, None);
                cx.loop_depth += 1;
                self.check_block(cx, body, Some(&Ty::Unit));
                cx.loop_depth -= 1;
                cx.scopes.pop();
                (Ty::Unit, false)
            }
        }
    }

    fn fn_returns_result(&self, cx: &FnCtx) -> bool {
        let ret = match cx.closures.last() {
            Some(f) => f.ret.clone(),
            None => cx.ret.clone(),
        };
        matches!(self.resolve(&ret), Ty::Adt(id, _) if id == self.result_adt)
    }

    fn check_assign(&mut self, cx: &mut FnCtx, target: &Expr, op: AssignOp, value: &Expr, span: Span) {
        let tt = self.check_place(cx, target, true);
        let vt = self.check_expr(cx, value, Some(&tt));
        match op {
            AssignOp::Set => {
                self.expect_ty(&vt, &tt, value.span);
            }
            _ => {
                let bop = match op {
                    AssignOp::Add => BinOp::Add,
                    AssignOp::Sub => BinOp::Sub,
                    AssignOp::Mul => BinOp::Mul,
                    AssignOp::Div => BinOp::Div,
                    _ => BinOp::Rem,
                };
                let rt = self.binary_result(bop, &tt, &vt, span, value.span);
                self.expect_ty(&rt, &tt, span);
            }
        }
    }

    /// Check an expression used as an assignable place. Returns its type.
    fn check_place(&mut self, cx: &mut FnCtx, e: &Expr, for_assign: bool) -> Ty {
        let t = self.check_place_inner(cx, e, for_assign);
        self.record(cx, e, t)
    }

    fn check_place_inner(&mut self, cx: &mut FnCtx, e: &Expr, for_assign: bool) -> Ty {
        match &e.kind {
            ExprKind::Ident(name) => {
                let t = self.check_expr(cx, e, None);
                if let Some(id) = self.lookup_local(cx, name) {
                    self.require_mutable_local(cx, id, e.span, for_assign);
                } else if !t.is_error() {
                    self.err(Diagnostic::error("E0602", e.span, format!("cannot assign to `{name}`")).help("only local variables declared with `var` can be assigned"));
                }
                t
            }
            ExprKind::SelfValue => {
                let t = self.check_expr(cx, e, None);
                if let Some(id) = self.lookup_local(cx, "self") {
                    self.require_mutable_local(cx, id, e.span, for_assign);
                }
                t
            }
            ExprKind::Field { obj, name } => {
                if self.static_of(cx, obj).is_some() {
                    self.err(Diagnostic::error("E0602", e.span, "cannot assign to a module item"));
                    return self.check_expr(cx, e, None);
                }
                let _ = self.check_place(cx, obj, for_assign);
                let _ = name;
                self.check_expr_field_only(cx, e)
            }
            ExprKind::Index { obj, indices } => {
                let ot = self.check_place(cx, obj, for_assign);
                let _ = ot;
                let _ = indices;
                self.check_index_only(cx, e, true)
            }
            _ => {
                self.err(
                    Diagnostic::error("E0602", e.span, "this expression cannot be assigned to")
                        .help("assign to a variable, a field (`p.x = 1`), or an element (`xs[i] = 1`, `m[key] = v`)"),
                );
                self.check_expr(cx, e, None)
            }
        }
    }

    fn require_mutable_local(&mut self, cx: &mut FnCtx, id: LocalId, span: Span, for_assign: bool) {
        cx.side_effects += 1;
        let l = cx.locals[id as usize].clone();
        if l.mutable || l.inout {
            if cx.local_level[id as usize] < cx.level() {
                self.err(
                    Diagnostic::error("E0604", span, format!("cannot modify captured variable `{}` inside a closure", l.name))
                        .help("closures capture variables by value; return the new value from the closure instead"),
                );
            }
            return;
        }
        let what = if for_assign { "assign to" } else { "mutate" };
        let mut d = Diagnostic::error("E0601", span, format!("cannot {what} `{}` because it is not declared with `var`", l.name));
        if let Some(kw) = cx.local_kw[id as usize] {
            if self.sm.snippet(kw) == "let" {
                d = d.label(l.span, "declared here").fix("declare it with `var`", kw, "var");
            }
        } else if l.name == "self" {
            d = d.help("declare the method with `inout self` to modify the receiver");
        } else {
            d = d.help("parameters are immutable; declare the parameter `inout`, or copy it into a `var`");
        }
        self.err(d);
    }

    // ------------------------------------------------------------------ patterns

    fn bind_pattern_irrefutable(&mut self, cx: &mut FnCtx, p: &Pattern, t: &Ty, mutable: bool, kw: Option<Span>) {
        if is_refutable(p) && !matches!(p.kind, PatternKind::Struct { .. }) {
            self.err(
                Diagnostic::error("E0501", p.span, "this pattern might not match")
                    .help("use `if let PATTERN = value { ... }` or `match` for patterns that can fail"),
            );
        }
        self.check_pattern(cx, p, t, mutable, kw);
    }

    fn check_pattern(&mut self, cx: &mut FnCtx, p: &Pattern, t: &Ty, mutable: bool, kw: Option<Span>) {
        let rt = self.resolve(t);
        match &p.kind {
            PatternKind::Wildcard => {}
            PatternKind::Bind { name, mutable: m2 } => {
                let id = self.add_local(cx, name, t.clone(), mutable || *m2, false, p.span, kw);
                self.pat_local.insert((p.span.file, p.span.lo, p.span.hi), id);
            }
            PatternKind::Int(_) | PatternKind::Range { .. } => {
                if !self.unify(&rt, &Ty::Int) {
                    let ts = self.show(&rt);
                    self.err(Diagnostic::error("E0502", p.span, format!("integer pattern cannot match a value of type `{ts}`")));
                }
            }
            PatternKind::Str(_) => {
                if !self.unify(&rt, &Ty::Str) {
                    let ts = self.show(&rt);
                    self.err(Diagnostic::error("E0502", p.span, format!("string pattern cannot match a value of type `{ts}`")));
                }
            }
            PatternKind::Bool(_) => {
                if !self.unify(&rt, &Ty::Bool) {
                    let ts = self.show(&rt);
                    self.err(Diagnostic::error("E0502", p.span, format!("boolean pattern cannot match a value of type `{ts}`")));
                }
            }
            PatternKind::Tuple(ps) => {
                let elems: Vec<Ty> = match &rt {
                    Ty::Tuple(ts) if ts.len() == ps.len() => ts.clone(),
                    Ty::Var(_) => {
                        let ts: Vec<Ty> = ps.iter().map(|_| self.fresh()).collect();
                        self.unify(&rt, &Ty::Tuple(ts.clone()));
                        ts
                    }
                    Ty::Error => vec![Ty::Error; ps.len()],
                    _ => {
                        let ts = self.show(&rt);
                        self.err(Diagnostic::error("E0502", p.span, format!("tuple pattern with {} elements cannot match `{ts}`", ps.len())));
                        vec![Ty::Error; ps.len()]
                    }
                };
                for (q, et) in ps.iter().zip(elems) {
                    self.check_pattern(cx, q, &et, mutable, kw);
                }
            }
            PatternKind::Or(alts) => {
                for a in alts {
                    if pattern_binds(a) {
                        self.err(Diagnostic::error("E0503", a.span, "alternatives in an `|` pattern cannot bind variables"));
                    }
                    self.check_pattern(cx, a, t, mutable, kw);
                }
            }
            PatternKind::Variant { path, fields, has_parens } => {
                let (adt, vi) = match self.resolve_variant_path(cx, path, &rt, p.span) {
                    Some(x) => x,
                    None => {
                        for f in fields {
                            self.check_pattern(cx, f, &Ty::Error, mutable, kw);
                        }
                        return;
                    }
                };
                let targs = self.adt_args_for(adt, &rt, p.span);
                let vinfo = match &self.adts[adt as usize].kind {
                    AdtKind::Enum { variants } => variants[vi as usize].clone(),
                    _ => unreachable!(),
                };
                let gens = self.adts[adt as usize].generics.clone();
                let subst = |q: ParamId| gens.iter().position(|g| *g == q).map(|i| targs[i].clone());
                if vinfo.fields.len() != fields.len() && !(fields.is_empty() && !has_parens && vinfo.fields.is_empty()) {
                    let vname = vinfo.name.clone();
                    let mut d = Diagnostic::error(
                        "E0504",
                        p.span,
                        format!("variant `{vname}` has {} field{}, but the pattern has {}", vinfo.fields.len(), if vinfo.fields.len() == 1 { "" } else { "s" }, fields.len()),
                    );
                    if fields.is_empty() && !vinfo.fields.is_empty() {
                        let blanks = vec!["_"; vinfo.fields.len()].join(", ");
                        d = d.fix("match the fields", p.span.end(), format!("({blanks})"));
                    }
                    self.err(d);
                }
                for (i, f) in fields.iter().enumerate() {
                    let ft = vinfo.fields.get(i).map(|(_, t)| t.subst(&subst)).unwrap_or(Ty::Error);
                    self.check_pattern(cx, f, &ft, mutable, kw);
                }
            }
            PatternKind::Struct { path, fields, rest } => {
                let st = self.resolve_struct_path(cx, path, p.span);
                let Some(adt) = st else { return };
                let targs = self.adt_args_for(adt, &rt, p.span);
                let gens = self.adts[adt as usize].generics.clone();
                let subst = |q: ParamId| gens.iter().position(|g| *g == q).map(|i| targs[i].clone());
                let sfields = match &self.adts[adt as usize].kind {
                    AdtKind::Struct { fields } => fields.clone(),
                    _ => {
                        self.err(Diagnostic::error("E0502", p.span, "struct pattern on a non-struct type"));
                        return;
                    }
                };
                for (fname, fp) in fields {
                    match sfields.iter().position(|(n, _, _)| n == &fname.name) {
                        Some(i) => {
                            let ft = sfields[i].1.subst(&subst);
                            self.check_pattern(cx, fp, &ft, mutable, kw);
                        }
                        None => {
                            self.err(Diagnostic::error("E0314", fname.span, format!("no field `{}`", fname.name)));
                        }
                    }
                }
                if !rest && fields.len() < sfields.len() {
                    let missing: Vec<String> =
                        sfields.iter().filter(|(n, _, _)| !fields.iter().any(|(f, _)| &f.name == n)).map(|(n, _, _)| n.clone()).collect();
                    self.err(
                        Diagnostic::error("E0505", p.span, format!("pattern does not mention field{} `{}`", if missing.len() > 1 { "s" } else { "" }, missing.join("`, `")))
                            .help("list the fields, or add `..` to ignore the rest"),
                    );
                }
            }
        }
    }

    /// Instantiate (or reuse) type arguments for `adt` so that `Adt(adt, args)` unifies with `t`.
    fn adt_args_for(&mut self, adt: AdtId, t: &Ty, span: Span) -> Vec<Ty> {
        let n = self.adts[adt as usize].generics.len();
        let args: Vec<Ty> = (0..n).map(|_| self.fresh()).collect();
        let want = Ty::Adt(adt, args.clone());
        if !self.unify(t, &want) {
            let ts = self.show(t);
            let name = self.adts[adt as usize].name.clone();
            self.err(Diagnostic::error("E0502", span, format!("pattern of type `{name}` cannot match a value of type `{ts}`")));
        }
        args
    }

    fn resolve_variant_path(&mut self, cx: &mut FnCtx, path: &[Ident], expected: &Ty, span: Span) -> Option<(AdtId, u32)> {
        let m = cx.module;
        if path.len() == 1 {
            let name = &path[0].name;
            // prefer the expected enum's variants
            if let Ty::Adt(id, _) = self.resolve(expected) {
                if let AdtKind::Enum { variants } = &self.adts[id as usize].kind {
                    if let Some(i) = variants.iter().position(|v| &v.name == name) {
                        return Some((id, i as u32));
                    }
                }
            }
            match self.lookup(m, name) {
                Some(Def::Variant(a, v)) => return Some((a, v)),
                Some(Def::AmbiguousVariant) => {
                    self.err(Diagnostic::error("E0222", span, format!("`{name}` is a variant of several enums")).help("qualify it: `EnumName.Variant`"));
                    return None;
                }
                _ => {}
            }
            let mut d = Diagnostic::error("E0223", path[0].span, format!("unknown enum variant `{name}`"));
            if let Ty::Adt(id, _) = self.resolve(expected) {
                if let AdtKind::Enum { variants } = &self.adts[id as usize].kind {
                    let names: Vec<String> = variants.iter().map(|v| v.name.clone()).collect();
                    if let Some(s) = best_match(name, &names) {
                        d = d.fix(format!("did you mean `{s}`?"), path[0].span, s);
                    } else {
                        d = d.help(format!("variants are: {}", names.join(", ")));
                    }
                }
            }
            self.err(d);
            return None;
        }
        // Enum.Variant or module.Enum.Variant
        let (enum_path, vname) = path.split_at(path.len() - 1);
        let adt = self.resolve_struct_path(cx, enum_path, span)?;
        match &self.adts[adt as usize].kind {
            AdtKind::Enum { variants } => match variants.iter().position(|v| v.name == vname[0].name) {
                Some(i) => Some((adt, i as u32)),
                None => {
                    let names: Vec<String> = variants.iter().map(|v| v.name.clone()).collect();
                    let ename = self.adts[adt as usize].name.clone();
                    let mut d = Diagnostic::error("E0223", vname[0].span, format!("`{ename}` has no variant `{}`", vname[0].name));
                    if let Some(s) = best_match(&vname[0].name, &names) {
                        d = d.fix(format!("did you mean `{s}`?"), vname[0].span, s);
                    }
                    self.err(d);
                    None
                }
            },
            _ => {
                let n = self.adts[adt as usize].name.clone();
                self.err(Diagnostic::error("E0223", span, format!("`{n}` is a struct, not an enum")));
                None
            }
        }
    }

    fn resolve_struct_path(&mut self, cx: &mut FnCtx, path: &[Ident], span: Span) -> Option<AdtId> {
        let m = cx.module;
        let def = if path.len() == 1 {
            self.lookup(m, &path[0].name)
        } else if path.len() == 2 {
            match self.modules[m as usize].imports.get(&path[0].name).copied() {
                Some(t) => self.lookup_in_module(m, t, &path[1]),
                None => None,
            }
        } else {
            None
        };
        match def {
            Some(Def::Adt(a)) => Some(a),
            Some(Def::Alias(al)) => match self.resolve_alias_pub(al) {
                Ty::Adt(a, _) => Some(a),
                _ => None,
            },
            _ => {
                let name = path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(".");
                let mut d = Diagnostic::error("E0208", span, format!("unknown type `{name}`"));
                let cands: Vec<String> = self.modules[m as usize]
                    .ns
                    .iter()
                    .chain(self.modules[self.prelude as usize].ns.iter())
                    .filter(|(_, d)| matches!(d, Def::Adt(_)))
                    .map(|(k, _)| k.clone())
                    .collect();
                if let Some(s) = best_match(&name, &cands) {
                    d = d.fix(format!("did you mean `{s}`?"), path.last().unwrap().span, s);
                }
                self.err(d);
                None
            }
        }
    }

    fn resolve_alias_pub(&mut self, a: u32) -> Ty {
        let te = {
            let (m, idx, cached) = self.aliases[a as usize].clone();
            if let Some(t) = cached {
                return t;
            }
            match &self.modules[m as usize].ast.items[idx] {
                Item::TypeAlias(al) => (m, al.ty.clone()),
                _ => unreachable!(),
            }
        };
        let t = self.resolve_type(te.0, &te.1, &HashMap::new(), None);
        self.aliases[a as usize].2 = Some(t.clone());
        t
    }

    // ------------------------------------------------------------------ expressions

    /// What a path-like expression names statically (module), if anything.
    fn static_of(&mut self, cx: &mut FnCtx, e: &Expr) -> Option<Static> {
        if let ExprKind::Ident(name) = &e.kind {
            if cx.scopes.iter().any(|s| s.contains_key(name)) {
                return None;
            }
            if let Some(m) = self.modules[cx.module as usize].imports.get(name) {
                return Some(Static::Module(*m));
            }
        }
        None
    }

    /// A type named by a path expression (`Point`, `geo.Point`, `Map`, `Stack[Int]`).
    fn type_of_path(&mut self, cx: &mut FnCtx, e: &Expr) -> Option<Ty> {
        match &e.kind {
            ExprKind::Ident(name) => {
                if cx.scopes.iter().any(|s| s.contains_key(name)) {
                    return None;
                }
                if let Some(p) = cx.generics.get(name) {
                    return Some(Ty::Param(*p));
                }
                if name == "Self" {
                    return cx.self_ty.clone();
                }
                match self.lookup(cx.module, name) {
                    Some(Def::Adt(a)) => {
                        let n = self.adts[a as usize].generics.len();
                        let args = (0..n).map(|_| self.fresh()).collect();
                        Some(Ty::Adt(a, args))
                    }
                    Some(Def::Alias(al)) => Some(self.resolve_alias_pub(al)),
                    Some(Def::Prim(p)) => Some(match p {
                        Prim::Int => Ty::Int,
                        Prim::Float => Ty::Float,
                        Prim::Bool => Ty::Bool,
                        Prim::Str => Ty::Str,
                        Prim::Never => Ty::Never,
                        Prim::List => Ty::List(Box::new(self.fresh())),
                        Prim::Set => Ty::Set(Box::new(self.fresh())),
                        Prim::Map => {
                            let k = self.fresh();
                            let v = self.fresh();
                            Ty::Map(Box::new(k), Box::new(v))
                        }
                    }),
                    _ => None,
                }
            }
            ExprKind::Field { obj, name } => {
                if let Some(Static::Module(m)) = self.static_of(cx, obj) {
                    match self.modules[m as usize].ns.get(&name.name).copied() {
                        Some(Def::Adt(a)) => {
                            let n = self.adts[a as usize].generics.len();
                            let args = (0..n).map(|_| self.fresh()).collect();
                            Some(Ty::Adt(a, args))
                        }
                        Some(Def::Alias(al)) => Some(self.resolve_alias_pub(al)),
                        _ => None,
                    }
                } else {
                    None
                }
            }
            ExprKind::Index { obj, indices } => {
                let base = self.type_of_path(cx, obj)?;
                let mut targs = Vec::new();
                for ix in indices {
                    let te = crate::parser::expr_to_type(ix)?;
                    let g = cx.generics.clone();
                    let st = cx.self_ty.clone();
                    targs.push(self.resolve_type(cx.module, &te, &g, st.as_ref()));
                }
                match base {
                    Ty::Adt(a, args) if args.len() == targs.len() => Some(Ty::Adt(a, targs)),
                    Ty::List(_) if targs.len() == 1 => Some(Ty::List(Box::new(targs.pop().unwrap()))),
                    Ty::Set(_) if targs.len() == 1 => Some(Ty::Set(Box::new(targs.pop().unwrap()))),
                    Ty::Map(..) if targs.len() == 2 => {
                        let v = targs.pop().unwrap();
                        let k = targs.pop().unwrap();
                        Some(Ty::Map(Box::new(k), Box::new(v)))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn check_expr(&mut self, cx: &mut FnCtx, e: &Expr, expected: Option<&Ty>) -> Ty {
        let t = self.check_expr_inner(cx, e, expected);
        self.record(cx, e, t)
    }

    fn check_expr_inner(&mut self, cx: &mut FnCtx, e: &Expr, expected: Option<&Ty>) -> Ty {
        match &e.kind {
            ExprKind::Int(_) => Ty::Int,
            ExprKind::Float(_) => Ty::Float,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Unit => Ty::Unit,
            ExprKind::Error => Ty::Error,
            ExprKind::Str(pieces) => {
                for p in pieces {
                    if let StrPiece::Expr(x) = p {
                        let t = self.check_expr(cx, x, None);
                        if matches!(self.resolve(&t), Ty::Unit) {
                            self.err(Diagnostic::warning("W0002", x.span, "interpolating `()` prints nothing useful"));
                        }
                    }
                }
                Ty::Str
            }
            ExprKind::SelfValue => match self.lookup_local(cx, "self") {
                Some(id) => {
                    self.set_res(cx, e, Res::Local(id));
                    cx.locals[id as usize].ty.clone()
                }
                None => {
                    self.err(Diagnostic::error("E0224", e.span, "`self` is only available in methods with a `self` parameter"));
                    Ty::Error
                }
            },
            ExprKind::Ident(name) => self.check_ident(cx, e, name, expected),
            ExprKind::Field { obj, name } => self.check_field(cx, e, obj, name, expected),
            ExprKind::Call { callee, args } => self.check_call(cx, e, callee, args, expected),
            ExprKind::Index { .. } => {
                // explicit generic instantiation used as a value: `parse[Int]`
                self.check_index_only(cx, e, false)
            }
            ExprKind::Unary { op, expr } => {
                let t = self.check_expr(cx, expr, expected);
                let rt = self.resolve(&t);
                match op {
                    UnOp::Neg => {
                        if !matches!(rt, Ty::Int | Ty::Float | Ty::Error) {
                            let ts = self.show(&rt);
                            self.err(Diagnostic::error("E0303", e.span, format!("cannot negate a value of type `{ts}`")));
                            return Ty::Error;
                        }
                        rt
                    }
                    UnOp::Not => {
                        if !self.unify(&rt, &Ty::Bool) {
                            let ts = self.show(&rt);
                            let mut d = Diagnostic::error("E0303", e.span, format!("`!` needs a `Bool`, found `{ts}`"));
                            if matches!(&rt, Ty::Adt(id, _) if *id == self.option_adt) {
                                d = d.help("use `.is_none()` to test an optional value");
                            } else if matches!(rt, Ty::List(_) | Ty::Str | Ty::Map(..)) {
                                d = d.help("use `.is_empty()`");
                            }
                            self.err(d);
                        }
                        Ty::Bool
                    }
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                if matches!(op, BinOp::And | BinOp::Or) {
                    let a = self.check_expr(cx, lhs, Some(&Ty::Bool));
                    self.expect_bool(&a, lhs.span, *op);
                    let b = self.check_expr(cx, rhs, Some(&Ty::Bool));
                    self.expect_bool(&b, rhs.span, *op);
                    return Ty::Bool;
                }
                let a = self.check_expr(cx, lhs, None);
                let hint = if self.resolve(&a).has_vars() { None } else { Some(a.clone()) };
                let b = self.check_expr(cx, rhs, hint.as_ref());
                if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
                    if !self.unify(&a, &b) {
                        let (as_, bs) = (self.show(&a), self.show(&b));
                        let mut d = Diagnostic::error("E0304", e.span, format!("cannot compare `{as_}` with `{bs}`"));
                        if matches!((self.resolve(&a), self.resolve(&b)), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int)) {
                            d = d.help("convert one side with `.to_float()` or `.to_int()`");
                        }
                        if matches!(self.resolve(&b), Ty::Adt(id, _) if id == self.option_adt) || matches!(self.resolve(&a), Ty::Adt(id, _) if id == self.option_adt) {
                            d = d.help("compare optional values with `Some(x)` / `None`, or use `.is_some()`");
                        }
                        self.err(d);
                    } else {
                        let iface = if matches!(op, BinOp::Eq | BinOp::Ne) { IFACE_EQ } else { IFACE_ORD };
                        cx.pending_bounds.push((a.clone(), iface, e.span));
                    }
                    return Ty::Bool;
                }
                self.binary_result(*op, &a, &b, e.span, rhs.span)
            }
            ExprKind::If { cond, then, els } => {
                let ct = self.check_expr(cx, cond, Some(&Ty::Bool));
                if !self.coerce(&ct, &Ty::Bool) {
                    let ts = self.show(&ct);
                    let mut d = Diagnostic::error("E0301", cond.span, format!("`if` condition must be `Bool`, found `{ts}`"));
                    if matches!(self.resolve(&ct), Ty::Adt(id, _) if id == self.option_adt) {
                        d = d.help("to test an optional value use `if let Some(x) = value { ... }` or `.is_some()`");
                    } else if matches!(self.resolve(&ct), Ty::Int) {
                        d = d.help("compare explicitly, for example `x != 0`");
                    }
                    self.err(d);
                }
                self.check_if_branches(cx, then, els.as_deref(), expected)
            }
            ExprKind::IfLet { pat, value, then, els } => {
                let vt = self.check_expr(cx, value, None);
                cx.scopes.push(HashMap::new());
                self.check_pattern(cx, pat, &vt, false, None);
                let tt = self.check_block(cx, then, if els.is_some() { expected } else { Some(&Ty::Unit) });
                cx.scopes.pop();
                match els {
                    None => Ty::Unit,
                    Some(el) => {
                        let et = self.check_expr(cx, el, Some(&tt));
                        if expected.is_some_and(|x| self.resolve(x) == Ty::Unit) && !self.coerce(&et, &tt) {
                            return Ty::Unit;
                        }
                        self.join_types(&tt, &et, el.span)
                    }
                }
            }
            ExprKind::Match { scrut, arms } => self.check_match(cx, e, scrut, arms, expected),
            ExprKind::Block(b) => self.check_block(cx, b, expected),
            ExprKind::List(elems) => {
                let et = match expected.map(|t| self.resolve(t)) {
                    Some(Ty::List(t)) => *t,
                    _ => self.fresh(),
                };
                for x in elems {
                    let t = self.check_expr(cx, x, Some(&et));
                    self.expect_ty(&t, &et, x.span);
                }
                Ty::List(Box::new(et))
            }
            ExprKind::Map(entries) => {
                let (kt, vt) = match expected.map(|t| self.resolve(t)) {
                    Some(Ty::Map(k, v)) => (*k, *v),
                    _ => (self.fresh(), self.fresh()),
                };
                for (k, v) in entries {
                    let t = self.check_expr(cx, k, Some(&kt));
                    self.expect_ty(&t, &kt, k.span);
                    let t = self.check_expr(cx, v, Some(&vt));
                    self.expect_ty(&t, &vt, v.span);
                }
                cx.pending_bounds.push((kt.clone(), IFACE_HASH, e.span));
                Ty::Map(Box::new(kt), Box::new(vt))
            }
            ExprKind::Tuple(elems) => {
                let exp: Option<Vec<Ty>> = match expected.map(|t| self.resolve(t)) {
                    Some(Ty::Tuple(ts)) if ts.len() == elems.len() => Some(ts),
                    _ => None,
                };
                let ts = elems
                    .iter()
                    .enumerate()
                    .map(|(i, x)| {
                        let ex = exp.as_ref().map(|v| v[i].clone());
                        self.check_expr(cx, x, ex.as_ref())
                    })
                    .collect();
                Ty::Tuple(ts)
            }
            ExprKind::StructLit { path, type_args, fields, spread } => self.check_struct_lit(cx, e, path, type_args, fields, spread.as_deref(), expected),
            ExprKind::Closure { params, ret, body } => self.check_closure(cx, e, params, ret.as_ref(), body, expected),
            ExprKind::Range { lo, hi, .. } => {
                let a = self.check_expr(cx, lo, Some(&Ty::Int));
                self.expect_ty(&a, &Ty::Int, lo.span);
                let b = self.check_expr(cx, hi, Some(&Ty::Int));
                self.expect_ty(&b, &Ty::Int, hi.span);
                Ty::Adt(self.range_adt, vec![])
            }
            ExprKind::Try(inner) => {
                let t = self.check_expr(cx, inner, None);
                let rt = self.resolve(&t);
                let ret = match cx.closures.last() {
                    Some(f) => f.ret.clone(),
                    None => cx.ret.clone(),
                };
                let ret_r = self.resolve(&ret);
                match &rt {
                    Ty::Adt(id, args) if *id == self.option_adt => {
                        self.try_is_option.insert(e.id, true);
                        if !matches!(&ret_r, Ty::Adt(rid, _) if *rid == self.option_adt) {
                            let rs = self.show(&ret);
                            self.err(
                                Diagnostic::error("E0309", e.span, format!("`?` on an optional value needs the function to return an optional value, but it returns `{rs}`"))
                                    .help("handle `None` here with `match`, `if let`, or `.or(default)`; or convert with `.ok_or(error)?` in a function returning `Result`"),
                            );
                        }
                        args[0].clone()
                    }
                    Ty::Adt(id, args) if *id == self.result_adt => {
                        self.try_is_option.insert(e.id, false);
                        match &ret_r {
                            Ty::Adt(rid, rargs) if *rid == self.result_adt => {
                                if !self.unify(&args[1], &rargs[1]) {
                                    let (a, b) = (self.show(&args[1]), self.show(&rargs[1]));
                                    self.err(
                                        Diagnostic::error("E0309", e.span, format!("`?` cannot convert error type `{a}` into `{b}`"))
                                            .help("Vow never converts errors implicitly; use `.map_err(fn(e) => ...)?` to convert"),
                                    );
                                }
                            }
                            _ => {
                                let rs = self.show(&ret);
                                self.err(
                                    Diagnostic::error("E0309", e.span, format!("`?` needs the function to return a `Result`, but it returns `{rs}`"))
                                        .help("change the return type to `Result[..., E]`, or handle the error here with `match`"),
                                );
                            }
                        }
                        args[0].clone()
                    }
                    Ty::Error => Ty::Error,
                    other => {
                        let ts = self.show(other);
                        self.err(Diagnostic::error("E0309", e.span, format!("`?` only works on `Result` and optional values, not `{ts}`")));
                        Ty::Error
                    }
                }
            }
        }
    }

    fn expect_bool(&mut self, t: &Ty, span: Span, op: BinOp) {
        if !self.coerce(t, &Ty::Bool) {
            let ts = self.show(t);
            self.err(Diagnostic::error("E0303", span, format!("`{}` needs `Bool` operands, found `{ts}`", op.text())));
        }
    }

    fn check_if_branches(&mut self, cx: &mut FnCtx, then: &Block, els: Option<&Expr>, expected: Option<&Ty>) -> Ty {
        match els {
            None => {
                let t = self.check_block(cx, then, Some(&Ty::Unit));
                let _ = t;
                Ty::Unit
            }
            Some(el) => {
                let tt = self.check_block(cx, then, expected);
                let hint = if self.resolve(&tt) == Ty::Never { expected.cloned() } else { Some(tt.clone()) };
                let et = self.check_expr(cx, el, hint.as_ref());
                if expected.is_some_and(|x| self.resolve(x) == Ty::Unit) && !self.coerce(&et, &tt) {
                    return Ty::Unit; // statement position: branch values are discarded
                }
                self.join_types(&tt, &et, el.span)
            }
        }
    }

    fn join_types(&mut self, a: &Ty, b: &Ty, span: Span) -> Ty {
        let ra = self.resolve(a);
        let rb = self.resolve(b);
        if ra == Ty::Never {
            return rb;
        }
        if rb == Ty::Never {
            return ra;
        }
        if !self.unify(&ra, &rb) {
            let (x, y) = (self.show(&ra), self.show(&rb));
            self.err(Diagnostic::error("E0301", span, format!("branches have different types: `{x}` and `{y}`")));
            return Ty::Error;
        }
        ra
    }

    pub(crate) fn binary_result(&mut self, op: BinOp, a: &Ty, b: &Ty, span: Span, rhs_span: Span) -> Ty {
        let ra = self.resolve(a);
        let rb = self.resolve(b);
        if ra.is_error() || rb.is_error() {
            return Ty::Error;
        }
        match op {
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                match (&ra, &rb) {
                    (Ty::Int, Ty::Int) => return Ty::Int,
                    (Ty::Float, Ty::Float) => return Ty::Float,
                    (Ty::Str, Ty::Str) if op == BinOp::Add => return Ty::Str,
                    (Ty::List(_), Ty::List(_)) if op == BinOp::Add => {
                        if self.unify(&ra, &rb) {
                            return ra;
                        }
                    }
                    (Ty::Var(_), _) | (_, Ty::Var(_)) => {
                        if self.unify(&ra, &rb) {
                            let r = self.resolve(&ra);
                            if matches!(r, Ty::Int | Ty::Float | Ty::Var(_)) || (op == BinOp::Add && matches!(r, Ty::Str | Ty::List(_))) {
                                return r;
                            }
                        }
                    }
                    _ => {}
                }
                let (x, y) = (self.show(&ra), self.show(&rb));
                let mut d = Diagnostic::error("E0303", span, format!("cannot apply `{}` to `{x}` and `{y}`", op.text()));
                match (&ra, &rb) {
                    (Ty::Int, Ty::Float) => {
                        d = d.help("convert the `Int` with `.to_float()`").note("Vow never converts numbers implicitly");
                    }
                    (Ty::Float, Ty::Int) => {
                        let snip = self.sm.snippet(rhs_span).to_string();
                        if !snip.is_empty() && snip.chars().all(|c| c.is_ascii_digit()) {
                            d = d.fix("write a float literal", rhs_span, format!("{snip}.0"));
                        } else {
                            d = d.fix("convert with `.to_float()`", rhs_span.end(), ".to_float()");
                        }
                        d = d.note("Vow never converts numbers implicitly");
                    }
                    (Ty::Str, _) | (_, Ty::Str) if op == BinOp::Add => {
                        d = d.help("build strings with interpolation: \"text {value}\", or convert with `.to_str()`");
                    }
                    _ => {}
                }
                self.err(d);
                Ty::Error
            }
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr => {
                if self.unify(&ra, &Ty::Int) && self.unify(&rb, &Ty::Int) {
                    Ty::Int
                } else {
                    let (x, y) = (self.show(&ra), self.show(&rb));
                    let mut d = Diagnostic::error("E0303", span, format!("bitwise `{}` needs `Int` operands, found `{x}` and `{y}`", op.text()));
                    if matches!(ra, Ty::Bool) {
                        d = d.help(format!("for booleans use `{}`", if op == BinOp::BitAnd { "&&" } else { "||" }));
                    }
                    self.err(d);
                    Ty::Error
                }
            }
            _ => Ty::Bool,
        }
    }

    // ------------------------------------------------------------------ identifiers & fields

    fn check_ident(&mut self, cx: &mut FnCtx, e: &Expr, name: &str, expected: Option<&Ty>) -> Ty {
        if let Some(id) = self.lookup_local(cx, name) {
            self.set_res(cx, e, Res::Local(id));
            let l = &cx.locals[id as usize];
            if l.star && !cx.star_ok.contains(&e.id) {
                let n = l.name.clone();
                self.err(
                    Diagnostic::error("E0407", e.span, format!("`{n}` forwards its caller's effects (`uses *`), so it can only be called or passed on"))
                        .help("an effect-forwarding function cannot be stored, returned, or captured; declare a concrete effect list instead"),
                );
            }
            if l.star && cx.local_level[id as usize] < cx.level() {
                let n = cx.locals[id as usize].name.clone();
                self.err(
                    Diagnostic::error("E0407", e.span, format!("`{n}` forwards its caller's effects (`uses *`) and cannot be captured by a closure"))
                        .help("declare a concrete effect list on the parameter instead of `uses *`"),
                );
            }
            return cx.locals[id as usize].ty.clone();
        }
        match self.lookup(cx.module, name) {
            Some(Def::Fn(f)) => self.fn_value(cx, e, f, None),
            Some(Def::Const(c)) => {
                self.set_res(cx, e, Res::Const(c));
                self.consts[c as usize].ty.clone()
            }
            Some(Def::Variant(a, v)) => self.variant_value(cx, e, a, v, expected),
            Some(Def::AmbiguousVariant) => {
                // try the expected type
                if let Some(Ty::Adt(id, _)) = expected.map(|t| self.resolve(t)) {
                    if let AdtKind::Enum { variants } = &self.adts[id as usize].kind {
                        if let Some(i) = variants.iter().position(|v| v.name == name) {
                            return self.variant_value(cx, e, id, i as u32, expected);
                        }
                    }
                }
                self.err(Diagnostic::error("E0222", e.span, format!("`{name}` is a variant of several enums")).help("qualify it: `EnumName.Variant`"));
                Ty::Error
            }
            Some(Def::Adt(a)) => {
                let n = self.adts[a as usize].name.clone();
                let mut d = Diagnostic::error("E0225", e.span, format!("`{n}` is a type, not a value"));
                if matches!(self.adts[a as usize].kind, AdtKind::Struct { .. }) {
                    d = d.help(format!("construct it with `{n} {{ field: value, ... }}`"));
                }
                self.err(d);
                Ty::Error
            }
            Some(Def::Prim(_)) | Some(Def::Alias(_)) | Some(Def::Iface(_)) => {
                self.err(Diagnostic::error("E0225", e.span, format!("`{name}` is a type, not a value")));
                Ty::Error
            }
            None => {
                if self.modules[cx.module as usize].imports.contains_key(name) {
                    self.err(Diagnostic::error("E0226", e.span, format!("`{name}` is a module; use `{name}.item`")));
                    return Ty::Error;
                }
                self.unknown_name(cx, e.span, name);
                Ty::Error
            }
        }
    }

    fn unknown_name(&mut self, cx: &mut FnCtx, span: Span, name: &str) {
        let mut cands: Vec<String> = cx.scopes.iter().flat_map(|s| s.keys().cloned()).collect();
        for ns in [&self.modules[cx.module as usize].ns, &self.modules[self.prelude as usize].ns] {
            for (k, d) in ns {
                if matches!(d, Def::Fn(_) | Def::Const(_) | Def::Variant(..)) {
                    cands.push(k.clone());
                }
            }
        }
        let mut d = Diagnostic::error("E0227", span, format!("unknown name `{name}`"));
        let known_module = matches!(name, "io" | "fs" | "env" | "json" | "math" | "time" | "rand" | "proc" | "strings");
        if known_module {
            d = d.help(format!("add `import {name}` at the top of the file"));
        } else if matches!(name, "println" | "printf" | "console") {
            d = d.fix("use `print`", span, "print");
        } else if name == "len" {
            d = d.help("length is a method: `xs.len()`");
        } else if let Some(s) = best_match(name, &cands) {
            d = d.fix(format!("did you mean `{s}`?"), span, s);
        }
        self.err(d);
    }

    fn fn_value(&mut self, cx: &mut FnCtx, e: &Expr, f: FnId, explicit: Option<Vec<Ty>>) -> Ty {
        let def = &self.fns[f as usize];
        let gens = def.generics.clone();
        let targs: Vec<Ty> = match explicit {
            Some(ts) => {
                if ts.len() != gens.len() {
                    let n = def.name.clone();
                    self.err(Diagnostic::error("E0228", e.span, format!("`{n}` takes {} type argument(s), found {}", gens.len(), ts.len())));
                }
                let mut ts = ts;
                while ts.len() < gens.len() {
                    ts.push(self.fresh());
                }
                ts.truncate(gens.len());
                ts
            }
            None => gens.iter().map(|_| self.fresh()).collect(),
        };
        for (g, t) in gens.iter().zip(&targs) {
            for b in self.params[*g as usize].bounds.clone() {
                cx.pending_bounds.push((t.clone(), b, e.span));
            }
        }
        let def = &self.fns[f as usize];
        let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| targs[i].clone());
        let params: Vec<Ty> = def.params.iter().map(|p| p.ty.subst(&subst)).collect();
        let ret = def.ret.subst(&subst);
        let ft = FnTy { params, ret, effects: def.effects, star: false };
        self.set_res(cx, e, Res::Fn(f, targs));
        Ty::Fn(Box::new(ft))
    }

    fn variant_value(&mut self, cx: &mut FnCtx, e: &Expr, a: AdtId, v: u32, expected: Option<&Ty>) -> Ty {
        let n = self.adts[a as usize].generics.len();
        let targs: Vec<Ty> = match expected.map(|t| self.resolve(t)) {
            Some(Ty::Adt(id, args)) if id == a => args,
            _ => (0..n).map(|_| self.fresh()).collect(),
        };
        self.set_res(cx, e, Res::Variant(a, v, targs.clone()));
        let vinfo = match &self.adts[a as usize].kind {
            AdtKind::Enum { variants } => variants[v as usize].clone(),
            _ => unreachable!(),
        };
        let adt_ty = Ty::Adt(a, targs.clone());
        if vinfo.fields.is_empty() {
            adt_ty
        } else {
            let gens = self.adts[a as usize].generics.clone();
            let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| targs[i].clone());
            let params = vinfo.fields.iter().map(|(_, t)| t.subst(&subst)).collect();
            Ty::Fn(Box::new(FnTy { params, ret: adt_ty, effects: Effects::NONE, star: false }))
        }
    }

    fn check_field(&mut self, cx: &mut FnCtx, e: &Expr, obj: &Expr, name: &Ident, expected: Option<&Ty>) -> Ty {
        // module.item
        if let Some(Static::Module(m)) = self.static_of(cx, obj) {
            let from = cx.module;
            match self.lookup_in_module(from, m, name) {
                Some(Def::Fn(f)) => return self.fn_value(cx, e, f, None),
                Some(Def::Const(c)) => {
                    self.set_res(cx, e, Res::Const(c));
                    return self.consts[c as usize].ty.clone();
                }
                Some(Def::Variant(a, v)) => return self.variant_value(cx, e, a, v, expected),
                Some(_) => {
                    self.err(Diagnostic::error("E0225", e.span, format!("`{}` is a type, not a value", name.name)));
                    return Ty::Error;
                }
                None => {
                    let mname = self.modules[m as usize].name.clone();
                    let cands: Vec<String> = self.modules[m as usize]
                        .ns
                        .iter()
                        .filter(|(_, d)| self.def_is_pub(**d))
                        .map(|(k, _)| k.clone())
                        .collect();
                    let mut d = Diagnostic::error("E0229", name.span, format!("module `{mname}` has no item `{}`", name.name));
                    if let Some(s) = best_match(&name.name, &cands) {
                        d = d.fix(format!("did you mean `{s}`?"), name.span, s);
                    } else {
                        d = d.help(format!("run `vow api {mname}` to list what it provides"));
                    }
                    self.err(d);
                    return Ty::Error;
                }
            }
        }
        // Type.Variant or Type.static_fn
        if let Some(t) = self.type_of_path(cx, obj) {
            return self.check_static_member(cx, e, &t, name, expected);
        }
        let ot = self.check_expr(cx, obj, None);
        self.field_of_value(cx, e, &ot, name)
    }

    fn check_expr_field_only(&mut self, cx: &mut FnCtx, e: &Expr) -> Ty {
        // Used by check_place: obj already checked.
        if let ExprKind::Field { obj, name } = &e.kind {
            let ot = self.expr_ty[obj.id as usize].clone();
            let t = self.field_of_value(cx, e, &ot, name);
            return self.record(cx, e, t);
        }
        unreachable!()
    }

    fn field_of_value(&mut self, cx: &mut FnCtx, e: &Expr, ot: &Ty, name: &Ident) -> Ty {
        let rt = self.resolve(ot);
        match &rt {
            Ty::Error => Ty::Error,
            Ty::Tuple(ts) => match name.name.parse::<usize>() {
                Ok(i) if i < ts.len() => {
                    self.set_res(cx, e, Res::TupleField(i as u32));
                    ts[i].clone()
                }
                _ => {
                    self.err(Diagnostic::error("E0314", name.span, format!("tuple has {} elements; `.{}` is out of range", ts.len(), name.name)));
                    Ty::Error
                }
            },
            Ty::Adt(id, args) => {
                let adt_kind = self.adts[*id as usize].kind.clone();
                let adt_module = self.adts[*id as usize].module;
                let adt_name = self.adts[*id as usize].name.clone();
                let adt_generics = self.adts[*id as usize].generics.clone();
                match &adt_kind {
                    AdtKind::Struct { fields } => match fields.iter().position(|(n, _, _)| n == &name.name) {
                        Some(i) => {
                            let (_, ft, is_pub) = fields[i].clone();
                            if !is_pub && adt_module != cx.module && !self.modules[adt_module as usize].is_std {
                                let sname = adt_name.clone();
                                self.err(
                                    Diagnostic::error("E0203", name.span, format!("field `{}` of `{sname}` is private", name.name))
                                        .help("mark the field `pub` in its struct declaration"),
                                );
                            }
                            let gens = adt_generics.clone();
                            let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| args[i].clone());
                            self.set_res(cx, e, Res::Field(i as u32));
                            ft.subst(&subst)
                        }
                        None => {
                            let names: Vec<String> = fields.iter().map(|(n, _, _)| n.clone()).collect();
                            let sname = adt_name.clone();
                            let mut d = Diagnostic::error("E0314", name.span, format!("`{sname}` has no field `{}`", name.name));
                            if let Some(s) = best_match(&name.name, &names) {
                                d = d.fix(format!("did you mean `{s}`?"), name.span, s);
                            } else if self.lookup_method(&rt, &name.name).is_some() {
                                d = d.help(format!("`{}` is a method; call it: `.{}()`", name.name, name.name));
                            } else {
                                d = d.help(format!("fields are: {}", names.join(", ")));
                            }
                            self.err(d);
                            Ty::Error
                        }
                    },
                    AdtKind::Enum { .. } => {
                        let ts = self.show(&rt);
                        let mut d = Diagnostic::error("E0314", name.span, format!("`{ts}` is an enum and has no fields"));
                        if self.lookup_method(&rt, &name.name).is_some() {
                            d = d.help(format!("`{}` is a method; call it: `.{}()`", name.name, name.name));
                        } else {
                            d = d.help("use `match` to get at the data inside a variant");
                        }
                        self.err(d);
                        Ty::Error
                    }
                }
            }
            _ => {
                let ts = self.show(&rt);
                let mut d = Diagnostic::error("E0314", name.span, format!("`{ts}` has no field `{}`", name.name));
                if self.lookup_method(&rt, &name.name).is_some() || matches!(name.name.as_str(), "len" | "length" | "size") {
                    d = d.help(format!("`{}` is a method; call it with `()`", name.name));
                }
                self.err(d);
                Ty::Error
            }
        }
    }

    fn check_static_member(&mut self, cx: &mut FnCtx, e: &Expr, t: &Ty, name: &Ident, expected: Option<&Ty>) -> Ty {
        let rt = self.resolve(t);
        if let Ty::Adt(a, _) = &rt {
            if let AdtKind::Enum { variants } = &self.adts[*a as usize].kind {
                if let Some(i) = variants.iter().position(|v| v.name == name.name) {
                    let exp = match expected.map(|x| self.resolve(x)) {
                        Some(Ty::Adt(id, args)) if id == *a => Some(Ty::Adt(id, args)),
                        _ => Some(rt.clone()),
                    };
                    return self.variant_value(cx, e, *a, i as u32, exp.as_ref());
                }
            }
        }
        // static method: impl fn without self
        match self.lookup_method(&rt, &name.name) {
            Some((f, targs)) => {
                if self.fns[f as usize].self_kind.is_some() {
                    let tn = self.show(&rt);
                    self.err(
                        Diagnostic::error("E0230", e.span, format!("`{}` is a method of `{tn}` and needs a receiver", name.name))
                            .help(format!("call it on a value: `value.{}(...)`", name.name)),
                    );
                    return Ty::Error;
                }
                self.check_fn_visibility(cx, f, name.span);
                let ft = self.instantiate_method(cx, f, &targs, e.span);
                self.set_res(cx, e, Res::Method(f, targs));
                Ty::Fn(Box::new(ft))
            }
            None => {
                let tn = self.show(&rt);
                let mut d = Diagnostic::error("E0231", name.span, format!("`{tn}` has no associated function or variant `{}`", name.name));
                if let Ty::Adt(a, _) = &rt {
                    if let AdtKind::Enum { variants } = &self.adts[*a as usize].kind {
                        let names: Vec<String> = variants.iter().map(|v| v.name.clone()).collect();
                        if let Some(s) = best_match(&name.name, &names) {
                            d = d.fix(format!("did you mean `{s}`?"), name.span, s);
                        }
                    }
                }
                self.err(d);
                Ty::Error
            }
        }
    }

    fn check_fn_visibility(&mut self, cx: &FnCtx, f: FnId, span: Span) {
        let d = &self.fns[f as usize];
        if !d.is_pub && d.module != cx.module && !self.modules[d.module as usize].is_std {
            let n = d.name.clone();
            self.err(Diagnostic::error("E0203", span, format!("`{n}` is private")).help("mark it `pub` where it is defined"));
        }
    }

    /// Signature of method `f` instantiated with `targs` (impl generics then method generics).
    /// Does not include the receiver.
    fn instantiate_method(&mut self, cx: &mut FnCtx, f: FnId, targs: &[Ty], span: Span) -> FnTy {
        let gens = self.fns[f as usize].generics.clone();
        for (g, t) in gens.iter().zip(targs) {
            for b in self.params[*g as usize].bounds.clone() {
                cx.pending_bounds.push((t.clone(), b, span));
            }
        }
        let def = &self.fns[f as usize];
        let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| targs[i].clone());
        FnTy { params: def.params.iter().map(|p| p.ty.subst(&subst)).collect(), ret: def.ret.subst(&subst), effects: def.effects, star: false }
    }

    /// Find a method named `name` for receiver type `recv`. Returns the function
    /// and fresh type arguments with impl generics unified against `recv`.
    pub(crate) fn lookup_method(&mut self, recv: &Ty, name: &str) -> Option<(FnId, Vec<Ty>)> {
        let rt = self.resolve(recv);
        let head_ok = |target: &Ty| -> bool {
            matches!(
                (target, &rt),
                (Ty::Int, Ty::Int)
                    | (Ty::Float, Ty::Float)
                    | (Ty::Bool, Ty::Bool)
                    | (Ty::Str, Ty::Str)
                    | (Ty::List(_), Ty::List(_))
                    | (Ty::Map(..), Ty::Map(..))
                    | (Ty::Set(_), Ty::Set(_))
                    | (Ty::Tuple(_), Ty::Tuple(_))
            ) || matches!((target, &rt), (Ty::Adt(a, _), Ty::Adt(b, _)) if a == b)
        };
        // inherent impls first, then interface impls
        for pass in 0..2 {
            for i in 0..self.impls.len() {
                let imp = &self.impls[i];
                if (pass == 0) != imp.iface.is_none() {
                    continue;
                }
                if !head_ok(&imp.target) {
                    continue;
                }
                let Some((_, f)) = imp.methods.iter().find(|(n, _)| n == name) else { continue };
                let f = *f;
                let gens = imp.generics.clone();
                let target = imp.target.clone();
                let saved = self.vars.clone();
                let impl_args: Vec<Ty> = gens.iter().map(|_| self.fresh()).collect();
                let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| impl_args[i].clone());
                let inst = target.subst(&subst);
                if self.unify(&inst, &rt) {
                    let own = self.fns[f as usize].generics.len() - gens.len();
                    let mut targs = impl_args.clone();
                    for _ in 0..own {
                        targs.push(self.fresh());
                    }
                    return Some((f, targs));
                }
                self.vars = saved;
            }
        }
        None
    }

    // ------------------------------------------------------------------ calls

    fn check_call(&mut self, cx: &mut FnCtx, e: &Expr, callee: &Expr, args: &[Arg], expected: Option<&Ty>) -> Ty {
        // Method call: value.method(args)
        if let ExprKind::Field { obj, name } = &callee.kind {
            let is_static = self.static_of(cx, obj).is_some() || self.type_of_path_probe(cx, obj);
            if !is_static {
                return self.check_method_call(cx, e, callee, obj, name, args, expected);
            }
        }
        if let ExprKind::Ident(_) = &callee.kind {
            cx.star_ok.insert(callee.id);
        }
        // Explicit generic instantiation `f[Int](x)`
        let ct = if let ExprKind::Index { .. } = &callee.kind {
            self.check_expr(cx, callee, None)
        } else if let ExprKind::Ident(_) | ExprKind::Field { .. } = &callee.kind {
            // resolve with knowledge of the expected result for variant constructors
            let exp_fn = expected.map(|t| Ty::Fn(Box::new(FnTy { params: vec![], ret: t.clone(), effects: Effects::NONE, star: false })));
            let _ = exp_fn;
            let hint = expected.cloned();
            let t = self.check_expr(cx, callee, hint.as_ref());
            t
        } else {
            self.check_expr(cx, callee, None)
        };
        let res = self.res[callee.id as usize].clone();
        let rt = self.resolve(&ct);
        match rt {
            Ty::Fn(ft) => {
                let (inouts, names, star_params, callee_fn): (Vec<bool>, Vec<Option<String>>, Vec<bool>, Option<FnId>) = match &res {
                    Some(Res::Fn(f, _)) | Some(Res::Method(f, _)) => {
                        let d = &self.fns[*f as usize];
                        (
                            d.params.iter().map(|p| p.inout).collect(),
                            d.params.iter().map(|p| Some(p.name.clone())).collect(),
                            d.params.iter().map(|p| matches!(&p.ty, Ty::Fn(f) if f.star)).collect(),
                            Some(*f),
                        )
                    }
                    Some(Res::Variant(a, v, _)) => {
                        let names = match &self.adts[*a as usize].kind {
                            AdtKind::Enum { variants } => variants[*v as usize].fields.iter().map(|(n, _)| n.clone()).collect(),
                            _ => vec![],
                        };
                        (vec![false; ft.params.len()], names, vec![false; ft.params.len()], None)
                    }
                    _ => {
                        self.set_res(cx, e, Res::CallValue);
                        (vec![false; ft.params.len()], vec![None; ft.params.len()], vec![false; ft.params.len()], None)
                    }
                };
                if let Some(f) = callee_fn {
                    if let Some(Res::Fn(..)) = &res {
                        self.check_fn_visibility(cx, f, callee.span);
                    }
                }
                if let Some(Res::Variant(..)) = &res {
                    // constructor result type can inform generic args
                    if let Some(x) = expected {
                        let _ = self.unify_probe(&ft.ret, x) && self.unify(&ft.ret, x);
                    }
                }
                self.check_args(cx, e, callee.span, &ft, args, &inouts, &names, &star_params, None);
                // effects of the callee itself
                self.use_effects(cx, ft.effects, callee.span);
                ft.ret.clone()
            }
            Ty::Error => {
                for a in args {
                    self.check_expr(cx, &a.expr, None);
                }
                Ty::Error
            }
            other => {
                for a in args {
                    self.check_expr(cx, &a.expr, None);
                }
                let ts = self.show(&other);
                let mut d = Diagnostic::error("E0315", callee.span, format!("`{ts}` is not a function"));
                if let Ty::Adt(a, _) = &other {
                    if let AdtKind::Enum { .. } = &self.adts[*a as usize].kind {
                        d = d.help("this variant has no fields; remove the parentheses");
                    }
                }
                self.err(d);
                Ty::Error
            }
        }
    }

    fn type_of_path_probe(&mut self, cx: &mut FnCtx, e: &Expr) -> bool {
        let saved = self.vars.len();
        let r = self.type_of_path(cx, e).is_some();
        self.vars.truncate(saved);
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn check_method_call(&mut self, cx: &mut FnCtx, e: &Expr, callee: &Expr, obj: &Expr, name: &Ident, args: &[Arg], _expected: Option<&Ty>) -> Ty {
        let ot = self.check_expr(cx, obj, None);
        let rt = self.resolve(&ot);
        if rt.is_error() {
            for a in args {
                self.check_expr(cx, &a.expr, None);
            }
            return Ty::Error;
        }
        if let Ty::Var(_) = rt {
            for a in args {
                self.check_expr(cx, &a.expr, None);
            }
            self.err(
                Diagnostic::error("E0308", obj.span, format!("the type of this value must be known before calling `.{}()`", name.name))
                    .help("add a type annotation where the value is declared"),
            );
            return Ty::Error;
        }
        // generic parameter: interface methods from its bounds
        if let Ty::Param(p) = &rt {
            let bounds = self.params[*p as usize].bounds.clone();
            for b in bounds {
                let methods = self.ifaces[b as usize].methods.clone();
                if let Some((_, decl)) = methods.iter().find(|(n, _)| n == &name.name) {
                    let sp = self.ifaces[b as usize].self_param;
                    let d = &self.fns[*decl as usize];
                    let subst = |q: ParamId| if q == sp { Some(rt.clone()) } else { None };
                    let ft = FnTy { params: d.params.iter().map(|x| x.ty.subst(&subst)).collect(), ret: d.ret.subst(&subst), effects: d.effects, star: false };
                    let inouts: Vec<bool> = d.params.iter().map(|x| x.inout).collect();
                    let names: Vec<Option<String>> = d.params.iter().map(|x| Some(x.name.clone())).collect();
                    let self_inout = d.self_kind == Some(SelfKind::Inout);
                    if self_inout {
                        self.check_place(cx, obj, false);
                        self.inout_recv.insert(e.id, true);
                    }
                    self.set_res(cx, callee, Res::IfaceMethod(b, name.name.clone(), rt.clone()));
                    let stars = vec![false; ft.params.len()];
                    self.check_args(cx, e, callee.span, &ft, args, &inouts, &names, &stars, if self_inout { Some(obj) } else { None });
                    self.use_effects(cx, ft.effects, callee.span);
                    return ft.ret;
                }
            }
        }
        match self.lookup_method(&rt, &name.name) {
            Some((f, targs)) => {
                let def = &self.fns[f as usize];
                if def.self_kind.is_none() {
                    let tn = self.show(&rt);
                    self.err(
                        Diagnostic::error("E0230", name.span, format!("`{}` is an associated function of `{tn}`, not a method", name.name))
                            .help(format!("call it as `{tn}.{}(...)`", name.name)),
                    );
                    for a in args {
                        self.check_expr(cx, &a.expr, None);
                    }
                    return Ty::Error;
                }
                let self_inout = def.self_kind == Some(SelfKind::Inout);
                let inouts: Vec<bool> = def.params.iter().map(|p| p.inout).collect();
                let names: Vec<Option<String>> = def.params.iter().map(|p| Some(p.name.clone())).collect();
                let stars: Vec<bool> = def.params.iter().map(|p| matches!(&p.ty, Ty::Fn(f) if f.star)).collect();
                self.check_fn_visibility(cx, f, name.span);
                let ft = self.instantiate_method(cx, f, &targs, e.span);
                if self_inout {
                    self.check_place(cx, obj, false);
                    self.inout_recv.insert(e.id, true);
                }
                self.set_res(cx, callee, Res::Method(f, targs));
                self.check_args(cx, e, callee.span, &ft, args, &inouts, &names, &stars, if self_inout { Some(obj) } else { None });
                self.use_effects(cx, ft.effects, callee.span);
                ft.ret
            }
            None => {
                // structural interface methods available on every type
                let structural = match name.name.as_str() {
                    "to_str" => Some((IFACE_SHOW, vec![], Ty::Str)),
                    "eq" => Some((IFACE_EQ, vec![rt.clone()], Ty::Bool)),
                    "cmp" => Some((IFACE_ORD, vec![rt.clone()], Ty::Int)),
                    "hash" => Some((IFACE_HASH, vec![], Ty::Int)),
                    "debug" => Some((IFACE_DEBUG, vec![], Ty::Str)),
                    _ => None,
                };
                if let Some((iface, params, ret)) = structural {
                    let bound = if iface == IFACE_DEBUG { IFACE_SHOW } else { iface };
                    cx.pending_bounds.push((rt.clone(), bound, e.span));
                    self.set_res(cx, callee, Res::Structural(iface, rt.clone()));
                    let ft = FnTy { params, ret: ret.clone(), effects: Effects::NONE, star: false };
                    let n = ft.params.len();
                    self.check_args(cx, e, callee.span, &ft, args, &vec![false; n], &vec![None; n], &vec![false; n], None);
                    return ret;
                }
                // field of function type
                if let Ty::Adt(a, targs) = &rt {
                    if let AdtKind::Struct { fields } = &self.adts[*a as usize].kind {
                        if let Some(i) = fields.iter().position(|(n, _, _)| n == &name.name) {
                            let gens = self.adts[*a as usize].generics.clone();
                            let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| targs[i].clone());
                            let ft = fields[i].1.subst(&subst);
                            if let Ty::Fn(ft) = self.resolve(&ft) {
                                self.set_res(cx, callee, Res::Field(i as u32));
                                self.record(cx, callee, Ty::Fn(ft.clone()));
                                self.set_res(cx, e, Res::CallValue);
                                let n = ft.params.len();
                                self.check_args(cx, e, callee.span, &ft, args, &vec![false; n], &vec![None; n], &vec![false; n], None);
                                self.use_effects(cx, ft.effects, callee.span);
                                return ft.ret.clone();
                            }
                        }
                    }
                }
                for a in args {
                    self.check_expr(cx, &a.expr, None);
                }
                let ts = self.show(&rt);
                let mut d = Diagnostic::error("E0316", name.span, format!("`{ts}` has no method `{}`", name.name));
                let cands = self.method_names(&rt);
                let alias = method_alias(&rt, &name.name).filter(|a| cands.iter().any(|c| c == a));
                let iterish = matches!(name.name.as_str(), "iter" | "into_iter" | "collect" | "to_vec" | "iter_mut" | "cloned");
                if iterish && matches!(self.resolve(&rt), Ty::List(_) | Ty::Set(_) | Ty::Map(..) | Ty::Str) {
                    d = d.help("Vow has no iterators: call `map`, `filter`, `fold`, `enumerate` and friends directly on the list, and they return lists");
                } else if let Some(a) = alias {
                    d = d.fix(format!("use `{a}`"), name.span, a);
                } else if let Some(s) = best_match(&name.name, &cands) {
                    d = d.fix(format!("did you mean `{s}`?"), name.span, s);
                } else if !cands.is_empty() {
                    let mut c = cands.clone();
                    c.sort();
                    c.truncate(20);
                    d = d.help(format!("methods include: {}", c.join(", ")));
                }
                self.err(d);
                Ty::Error
            }
        }
    }

    fn method_names(&mut self, rt: &Ty) -> Vec<String> {
        let mut names = Vec::new();
        for i in 0..self.impls.len() {
            let t = self.impls[i].target.clone();
            let same = matches!(
                (&t, rt),
                (Ty::Int, Ty::Int) | (Ty::Float, Ty::Float) | (Ty::Bool, Ty::Bool) | (Ty::Str, Ty::Str) | (Ty::List(_), Ty::List(_)) | (Ty::Map(..), Ty::Map(..)) | (Ty::Set(_), Ty::Set(_))
            ) || matches!((&t, rt), (Ty::Adt(a, _), Ty::Adt(b, _)) if a == b);
            if same {
                for (n, f) in &self.impls[i].methods {
                    if self.fns[*f as usize].self_kind.is_some() {
                        names.push(n.clone());
                    }
                }
            }
        }
        names.extend(["to_str", "debug", "eq", "cmp", "hash"].iter().map(|s| s.to_string()));
        names
    }

    /// Check call arguments against a function type.
    #[allow(clippy::too_many_arguments)]
    fn check_args(
        &mut self,
        cx: &mut FnCtx,
        call: &Expr,
        callee_span: Span,
        ft: &FnTy,
        args: &[Arg],
        inouts: &[bool],
        names: &[Option<String>],
        stars: &[bool],
        inout_recv: Option<&Expr>,
    ) {
        if args.len() != ft.params.len() {
            let sig = format!(
                "({})",
                ft.params
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let n = names.get(i).cloned().flatten().map(|n| format!("{n}: ")).unwrap_or_default();
                        let io = if inouts.get(i).copied().unwrap_or(false) { "inout " } else { "" };
                        format!("{io}{n}{}", self.show(t))
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            self.err(
                Diagnostic::error(
                    "E0302",
                    call.span,
                    format!("expected {} argument{}, found {}", ft.params.len(), if ft.params.len() == 1 { "" } else { "s" }, args.len()),
                )
                .label(callee_span, format!("parameters: {sig}")),
            );
            for a in args {
                self.check_expr(cx, &a.expr, None);
            }
            return;
        }
        // Non-closure arguments first so closure parameter types can be inferred.
        let order: Vec<usize> = (0..args.len())
            .filter(|i| !matches!(args[*i].expr.kind, ExprKind::Closure { .. }))
            .chain((0..args.len()).filter(|i| matches!(args[*i].expr.kind, ExprKind::Closure { .. })))
            .collect();
        let mut inout_roots: Vec<(String, Span)> = Vec::new();
        if let Some(r) = inout_recv {
            if let Some(root) = place_root(r) {
                inout_roots.push((root, r.span));
            }
        }
        for i in order {
            let a = &args[i];
            let pt = ft.params[i].clone();
            if let (Some(n), Some(Some(pn))) = (&a.name, names.get(i)) {
                if &n.name != pn {
                    self.err(
                        Diagnostic::error("E0317", n.span, format!("argument label `{}` does not match parameter `{pn}`", n.name))
                            .fix(format!("use `{pn}`"), n.span, pn.clone()),
                    );
                }
            }
            let want_inout = inouts.get(i).copied().unwrap_or(false);
            if want_inout != a.inout {
                if want_inout {
                    self.err(
                        Diagnostic::error("E0603", a.expr.span, "this parameter is `inout`; mark the argument `inout` to show it will be modified")
                            .fix("add `inout`", a.expr.span.empty_at(), "inout "),
                    );
                } else {
                    self.err(Diagnostic::error("E0603", a.expr.span, "this parameter is not `inout`").help("remove `inout` from the argument"));
                }
            }
            if want_inout {
                let t = self.check_place(cx, &a.expr, false);
                if !self.unify(&t, &pt) {
                    self.expect_ty(&t, &pt, a.expr.span);
                }
                if let Some(root) = place_root(&a.expr) {
                    if let Some((_, prev)) = inout_roots.iter().find(|(r, _)| r == &root) {
                        self.err(
                            Diagnostic::error("E0605", a.expr.span, format!("`{root}` is passed `inout` more than once in this call"))
                                .label(*prev, "also passed here")
                                .help("overlapping `inout` access is not allowed; copy one side into a temporary `var` first"),
                        );
                    } else {
                        inout_roots.push((root, a.expr.span));
                    }
                }
                continue;
            }
            // star params: allow forwarding a star local directly
            if stars.get(i).copied().unwrap_or(false) {
                cx.star_ok.insert(a.expr.id);
            }
            let t = self.check_expr(cx, &a.expr, Some(&pt));
            if !self.coerce(&t, &pt) {
                self.expect_ty(&t, &pt, a.expr.span);
            }
            if stars.get(i).copied().unwrap_or(false) {
                // forwarded effects become the caller's
                if let Ty::Fn(af) = self.resolve(&t) {
                    let is_forward = matches!(&a.expr.kind, ExprKind::Ident(_)) && matches!(self.res[a.expr.id as usize], Some(Res::Local(l)) if cx.locals[l as usize].star);
                    if !is_forward {
                        self.use_effects(cx, af.effects, a.expr.span);
                    }
                }
            }
        }
    }

    fn check_index_only(&mut self, cx: &mut FnCtx, e: &Expr, obj_checked: bool) -> Ty {
        let ExprKind::Index { obj, indices } = &e.kind else { unreachable!() };
        // explicit generic function instantiation
        if !obj_checked {
            let fdef = match &obj.kind {
                ExprKind::Ident(n) if !cx.scopes.iter().any(|s| s.contains_key(n)) => match self.lookup(cx.module, n) {
                    Some(Def::Fn(f)) => Some(f),
                    _ => None,
                },
                ExprKind::Field { obj: o, name } => match self.static_of(cx, o) {
                    Some(Static::Module(m)) => match self.modules[m as usize].ns.get(&name.name) {
                        Some(Def::Fn(f)) => Some(*f),
                        _ => None,
                    },
                    None => None,
                },
                _ => None,
            };
            if let Some(f) = fdef {
                let mut ts = Vec::new();
                for ix in indices {
                    match crate::parser::expr_to_type(ix) {
                        Some(te) => {
                            let g = cx.generics.clone();
                            let st = cx.self_ty.clone();
                            ts.push(self.resolve_type(cx.module, &te, &g, st.as_ref()));
                        }
                        None => {
                            self.err(Diagnostic::error("E0228", ix.span, "expected a type argument"));
                            ts.push(Ty::Error);
                        }
                    }
                }
                let t = self.fn_value(cx, e, f, Some(ts));
                // mirror resolution onto the callee expression too
                let r = self.res[e.id as usize].clone();
                if let Some(r) = r {
                    self.set_res(cx, obj, r);
                }
                return t;
            }
        }
        let ot = if obj_checked { self.expr_ty[obj.id as usize].clone() } else { self.check_expr(cx, obj, None) };
        if indices.len() != 1 {
            self.err(Diagnostic::error("E0318", e.span, "indexing takes exactly one index"));
            return Ty::Error;
        }
        let ix = &indices[0];
        let rt = self.resolve(&ot);
        match &rt {
            Ty::List(el) => {
                let it = self.check_expr(cx, ix, Some(&Ty::Int));
                match self.resolve(&it) {
                    Ty::Adt(id, _) if id == self.range_adt => Ty::List(el.clone()),
                    _ => {
                        if !self.coerce(&it, &Ty::Int) {
                            let ts = self.show(&it);
                            self.err(Diagnostic::error("E0318", ix.span, format!("list index must be `Int` or a range, found `{ts}`")));
                        }
                        (**el).clone()
                    }
                }
            }
            Ty::Map(k, v) => {
                let it = self.check_expr(cx, ix, Some(k));
                self.expect_ty(&it, k, ix.span);
                (**v).clone()
            }
            Ty::Str => {
                let it = self.check_expr(cx, ix, None);
                match self.resolve(&it) {
                    Ty::Adt(id, _) if id == self.range_adt => Ty::Str,
                    _ => {
                        self.err(
                            Diagnostic::error("E0318", e.span, "strings cannot be indexed by position")
                                .help("use `s.chars()[i]`, `s.byte_at(i)`, or slice with a range: `s[0..3]` (byte offsets)"),
                        );
                        Ty::Error
                    }
                }
            }
            Ty::Error => {
                self.check_expr(cx, ix, None);
                Ty::Error
            }
            other => {
                self.check_expr(cx, ix, None);
                let ts = self.show(other);
                self.err(Diagnostic::error("E0318", e.span, format!("`{ts}` cannot be indexed")));
                Ty::Error
            }
        }
    }

    // ------------------------------------------------------------------ struct literals, closures, match

    #[allow(clippy::too_many_arguments)]
    fn check_struct_lit(
        &mut self,
        cx: &mut FnCtx,
        e: &Expr,
        path: &[Ident],
        type_args: &[TypeExpr],
        fields: &[(Ident, Expr)],
        spread: Option<&Expr>,
        expected: Option<&Ty>,
    ) -> Ty {
        let Some(adt) = self.resolve_struct_path(cx, path, path.last().unwrap().span) else {
            for (_, v) in fields {
                self.check_expr(cx, v, None);
            }
            return Ty::Error;
        };
        let sfields = match &self.adts[adt as usize].kind {
            AdtKind::Struct { fields } => fields.clone(),
            AdtKind::Enum { variants } => {
                let n = self.adts[adt as usize].name.clone();
                let v0 = variants.first().map(|v| v.name.clone()).unwrap_or_default();
                self.err(
                    Diagnostic::error("E0319", e.span, format!("`{n}` is an enum; construct a variant instead"))
                        .help(format!("for example `{n}.{v0}(...)`")),
                );
                return Ty::Error;
            }
        };
        let gens = self.adts[adt as usize].generics.clone();
        let targs: Vec<Ty> = if !type_args.is_empty() {
            let g = cx.generics.clone();
            let st = cx.self_ty.clone();
            type_args.iter().map(|t| self.resolve_type(cx.module, t, &g, st.as_ref())).collect()
        } else {
            match expected.map(|t| self.resolve(t)) {
                Some(Ty::Adt(id, args)) if id == adt => args,
                _ => gens.iter().map(|_| self.fresh()).collect(),
            }
        };
        let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| targs[i].clone());
        let adt_mod = self.adts[adt as usize].module;
        let sname = self.adts[adt as usize].name.clone();
        let mut seen: Vec<String> = Vec::new();
        for (fname, val) in fields {
            match sfields.iter().position(|(n, _, _)| n == &fname.name) {
                Some(i) => {
                    if seen.contains(&fname.name) {
                        self.err(Diagnostic::error("E0210", fname.span, format!("field `{}` is set twice", fname.name)));
                    }
                    seen.push(fname.name.clone());
                    if !sfields[i].2 && adt_mod != cx.module && !self.modules[adt_mod as usize].is_std {
                        self.err(Diagnostic::error("E0203", fname.span, format!("field `{}` of `{sname}` is private", fname.name)));
                    }
                    let ft = sfields[i].1.subst(&subst);
                    let t = self.check_expr(cx, val, Some(&ft));
                    self.expect_ty(&t, &ft, val.span);
                }
                None => {
                    self.check_expr(cx, val, None);
                    let names: Vec<String> = sfields.iter().map(|(n, _, _)| n.clone()).collect();
                    let mut d = Diagnostic::error("E0314", fname.span, format!("`{sname}` has no field `{}`", fname.name));
                    if let Some(s) = best_match(&fname.name, &names) {
                        d = d.fix(format!("did you mean `{s}`?"), fname.span, s);
                    } else {
                        d = d.help(format!("fields are: {}", names.join(", ")));
                    }
                    self.err(d);
                }
            }
        }
        let st = Ty::Adt(adt, targs.clone());
        if let Some(sp) = spread {
            let t = self.check_expr(cx, sp, Some(&st));
            self.expect_ty(&t, &st, sp.span);
        } else {
            let missing: Vec<&(String, Ty, bool)> = sfields.iter().filter(|(n, _, _)| !seen.contains(n)).collect();
            if !missing.is_empty() {
                let names: Vec<String> = missing.iter().map(|(n, _, _)| n.clone()).collect();
                self.err(
                    Diagnostic::error(
                        "E0320",
                        e.span,
                        format!("missing field{} `{}` in `{sname}`", if names.len() > 1 { "s" } else { "" }, names.join("`, `")),
                    )
                    .help("every field must be given a value (or copy the rest from another value with `..other`)"),
                );
            }
        }
        self.set_res(cx, e, Res::StructLitAdt(adt, targs));
        st
    }

    fn check_closure(&mut self, cx: &mut FnCtx, e: &Expr, params: &[ClosureParam], ret: Option<&TypeExpr>, body: &Expr, expected: Option<&Ty>) -> Ty {
        let exp_fn = match expected.map(|t| self.resolve(t)) {
            Some(Ty::Fn(f)) if f.params.len() == params.len() => Some(*f),
            _ => None,
        };
        let g = cx.generics.clone();
        let st = cx.self_ty.clone();
        let mut ptys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = match &p.ty {
                Some(te) => self.resolve_type(cx.module, te, &g, st.as_ref()),
                None => match &exp_fn {
                    Some(f) => f.params[i].clone(),
                    None => self.fresh(),
                },
            };
            ptys.push(t);
        }
        let ret_ty = match ret {
            Some(te) => self.resolve_type(cx.module, te, &g, st.as_ref()),
            None => match &exp_fn {
                Some(f) => f.ret.clone(),
                None => self.fresh(),
            },
        };
        cx.closures.push(ClosureFrame {
            level_scope: cx.scopes.len(),
            captures: vec![],
            effects: Effects::NONE,
            effect_sites: vec![],
            ret: ret_ty.clone(),
            loop_depth: cx.loop_depth,
        });
        cx.scopes.push(HashMap::new());
        let mut plocals = Vec::new();
        for (p, t) in params.iter().zip(&ptys) {
            let id = self.add_local(cx, &p.name.name, t.clone(), false, false, p.name.span, None);
            plocals.push(id);
        }
        let bt = self.check_expr(cx, body, Some(&ret_ty));
        if !self.coerce(&bt, &ret_ty) {
            self.expect_ty(&bt, &ret_ty, body.span);
        }
        cx.scopes.pop();
        let frame = cx.closures.pop().unwrap();
        let _ = frame.level_scope;
        // effects of the closure body are not effects of the enclosing function,
        // they become part of the closure's type.
        let ft = FnTy { params: ptys, ret: ret_ty, effects: frame.effects, star: false };
        // captures that belong to outer closures were already propagated by lookup_local
        self.closures.insert(e.id, ClosureInfo { captures: frame.captures, params: plocals, fn_ty: ft.clone(), owner: cx.fn_id });
        let _ = &frame.effect_sites;
        Ty::Fn(Box::new(ft))
    }

    fn check_match(&mut self, cx: &mut FnCtx, e: &Expr, scrut: &Expr, arms: &[MatchArm], expected: Option<&Ty>) -> Ty {
        let st = self.check_expr(cx, scrut, None);
        let mut result: Option<Ty> = None;
        let mut hint = expected.cloned();
        for arm in arms {
            cx.scopes.push(HashMap::new());
            self.check_pattern(cx, &arm.pat, &st, false, None);
            if let Some(g) = &arm.guard {
                let t = self.check_expr(cx, g, Some(&Ty::Bool));
                self.expect_ty(&t, &Ty::Bool, g.span);
            }
            let bt = self.check_expr(cx, &arm.body, hint.as_ref());
            cx.scopes.pop();
            let r = self.resolve(&bt);
            if r == Ty::Never {
                continue;
            }
            match &result {
                None => {
                    result = Some(bt.clone());
                    if hint.is_none() {
                        hint = Some(bt.clone());
                    }
                }
                Some(prev) => {
                    let prev = prev.clone();
                    if !self.coerce(&bt, &prev) {
                        if expected.is_some_and(|x| self.resolve(x) == Ty::Unit) {
                            // statement position: arm values are discarded
                        } else {
                            let (a, b) = (self.show(&prev), self.show(&bt));
                            self.err(Diagnostic::error("E0301", arm.body.span, format!("match arms have different types: `{a}` and `{b}`")));
                        }
                    }
                }
            }
        }
        let st_z = self.zonk(&st);
        if !st_z.has_error() {
            crate::patterns::check_exhaustive(self, &st_z, arms, e.span, scrut.span);
        }
        match result {
            Some(t) => {
                if expected.is_some_and(|x| self.resolve(x) == Ty::Unit) && arms.iter().any(|a| self.resolve(&self.expr_ty[a.body.id as usize]) != self.resolve(&t)) {
                    return Ty::Unit;
                }
                t
            }
            None => Ty::Never,
        }
    }

    // ------------------------------------------------------------------ interface support

    pub fn supports(&mut self, t: &Ty, iface: IfaceId) -> bool {
        let mut seen = HashSet::new();
        self.supports_inner(t, iface, &mut seen)
    }

    fn supports_inner(&mut self, t: &Ty, iface: IfaceId, seen: &mut HashSet<Ty>) -> bool {
        if seen.contains(t) {
            return true;
        }
        match t {
            Ty::Error | Ty::Never | Ty::Var(_) => return true,
            Ty::Param(_) if iface == IFACE_SHOW => return true,
            Ty::Param(p) => return self.params[*p as usize].bounds.contains(&iface),
            _ => {}
        }
        // user impl?
        if self.has_impl(t, iface) {
            return true;
        }
        if iface > IFACE_SHOW {
            return false;
        }
        if iface == IFACE_SHOW {
            return true;
        }
        seen.insert(t.clone());
        let r = match t {
            Ty::Int | Ty::Bool | Ty::Str | Ty::Unit => true,
            Ty::Float => true,
            Ty::Fn(_) => false,
            Ty::List(x) => self.supports_inner(x, iface, seen),
            Ty::Set(x) | Ty::Map(x, _) if iface == IFACE_ORD => {
                let _ = x;
                false
            }
            Ty::Set(x) => self.supports_inner(x, iface, seen),
            Ty::Map(k, v) => self.supports_inner(k, iface, seen) && self.supports_inner(v, iface, seen),
            Ty::Tuple(ts) => ts.iter().all(|x| self.supports_inner(x, iface, seen)),
            Ty::Adt(id, args) => {
                let gens = self.adts[*id as usize].generics.clone();
                let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| args[i].clone());
                let ftys: Vec<Ty> = match &self.adts[*id as usize].kind {
                    AdtKind::Struct { fields } => fields.iter().map(|(_, t, _)| t.subst(&subst)).collect(),
                    AdtKind::Enum { variants } => variants.iter().flat_map(|v| v.fields.iter().map(|(_, t)| t.subst(&subst))).collect(),
                };
                ftys.iter().all(|x| self.supports_inner(x, iface, seen))
            }
            _ => false,
        };
        seen.remove(t);
        r
    }

    fn why_not_supports(&mut self, t: &Ty, iface: IfaceId) -> Option<String> {
        if let Ty::Adt(id, args) = t {
            let gens = self.adts[*id as usize].generics.clone();
            let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| args[i].clone());
            if let AdtKind::Struct { fields } = &self.adts[*id as usize].kind.clone() {
                for (n, ft, _) in fields {
                    let ft = ft.subst(&subst);
                    if !self.supports(&ft, iface) {
                        let fs = self.show(&ft);
                        return Some(format!("field `{n}` has type `{fs}`, which does not support it"));
                    }
                }
            }
        }
        None
    }

    pub fn has_impl(&mut self, t: &Ty, iface: IfaceId) -> bool {
        for i in 0..self.impls.len() {
            if self.impls[i].iface != Some(iface) {
                continue;
            }
            let gens = self.impls[i].generics.clone();
            let target = self.impls[i].target.clone();
            let saved = self.vars.clone();
            let args: Vec<Ty> = gens.iter().map(|_| self.fresh()).collect();
            let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| args[i].clone());
            let ok = self.unify(&target.subst(&subst), t);
            self.vars = saved;
            if ok {
                return true;
            }
        }
        false
    }
}

fn method_alias(t: &Ty, name: &str) -> Option<&'static str> {
    Some(match (t, name) {
        (Ty::List(_), "append" | "add" | "push_back") => "push",
        (Ty::List(_) | Ty::Str | Ty::Map(..) | Ty::Set(_), "length" | "size" | "count") => "len",
        (Ty::Str, "toUpperCase" | "upper" | "to_uppercase") => "to_upper",
        (Ty::Str, "toLowerCase" | "lower" | "to_lowercase") => "to_lower",
        (Ty::Str, "strip") => "trim",
        (Ty::Str, "startswith" | "startsWith") => "starts_with",
        (Ty::Str, "endswith" | "endsWith") => "ends_with",
        (Ty::Str | Ty::List(_), "includes" | "has") => "contains",
        (Ty::Str, "indexOf" | "index_of") => "find",
        (Ty::Map(..), "contains_key" | "has_key" | "containsKey" | "has") => "contains",
        (Ty::Map(..), "remove_key" | "delete") => "remove",
        (_, "toString" | "to_string" | "string") => "to_str",
        (Ty::Adt(..), "unwrap_or" | "unwrap_or_default" | "or_else" | "getOrElse") => "or",
        (Ty::Adt(..), "flat_map" | "flatMap") => "and_then",
        (Ty::Str, "substring" | "substr") => "slice",
        (Ty::Str, "split_whitespace") => "words",
        (Ty::Str, "is_numeric" | "isdigit") => "is_digit",
        (Ty::Str, "isalpha" | "is_alphabetic") => "is_alpha",
        (Ty::Str, "parse" | "to_int") => "parse_int",
        (Ty::List(_), "sort_unstable") => "sort",
        (Ty::List(_), "extend" | "concat") => "append",
        (Ty::List(_), "remove") => "remove_at",
        (Ty::List(_), "indexOf" | "find_index") => "index_of",
        (Ty::List(_), "some") => "any",
        (Ty::List(_), "every") => "all",
        (Ty::List(_), "reduce") => "fold",
        (Ty::List(_), "forEach" | "for_each") => "each",
        (Ty::Set(_), "insert" | "push") => "add",
        (Ty::Map(..), "set" | "put") => "insert",
        (Ty::Map(..), "items" | "iter") => "entries",
        (_, "clone" | "copy") => return None,
        _ => return None,
    })
}

fn place_root(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n.clone()),
        ExprKind::SelfValue => Some("self".into()),
        ExprKind::Field { obj, .. } | ExprKind::Index { obj, .. } => place_root(obj),
        _ => None,
    }
}

pub fn is_refutable(p: &Pattern) -> bool {
    match &p.kind {
        PatternKind::Wildcard | PatternKind::Bind { .. } => false,
        PatternKind::Tuple(ps) => ps.iter().any(is_refutable),
        PatternKind::Struct { fields, .. } => fields.iter().any(|(_, p)| is_refutable(p)),
        _ => true,
    }
}

fn pattern_binds(p: &Pattern) -> bool {
    match &p.kind {
        PatternKind::Bind { .. } => true,
        PatternKind::Tuple(ps) | PatternKind::Or(ps) => ps.iter().any(pattern_binds),
        PatternKind::Variant { fields, .. } => fields.iter().any(pattern_binds),
        PatternKind::Struct { fields, .. } => fields.iter().any(|(_, p)| pattern_binds(p)),
        _ => false,
    }
}

fn block_has_break(b: &Block) -> bool {
    b.stmts.iter().any(stmt_has_break)
}

fn stmt_has_break(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::Break => true,
        StmtKind::Expr(e) => expr_has_break(e),
        StmtKind::Let { value: Some(v), .. } => expr_has_break(v),
        // nested loops own their breaks
        StmtKind::While { .. } | StmtKind::For { .. } | StmtKind::Loop(_) => false,
        _ => false,
    }
}

fn expr_has_break(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Block(b) => block_has_break(b),
        ExprKind::If { then, els, .. } => block_has_break(then) || els.as_ref().is_some_and(|x| expr_has_break(x)),
        ExprKind::IfLet { then, els, .. } => block_has_break(then) || els.as_ref().is_some_and(|x| expr_has_break(x)),
        ExprKind::Match { arms, .. } => arms.iter().any(|a| expr_has_break(&a.body)),
        _ => false,
    }
}

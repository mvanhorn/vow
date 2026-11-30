//! Blocks, statements, control flow and mutation.

use vow_diag::{Diagnostic, Safety, Span};
use vow_hir::items::ItemKind;
use vow_syntax::{SyntaxKind::*, SyntaxNode};

use crate::expr::Res;
use crate::infer::{exprs, ident, CaptureOrigin, CaptureState, Infer, Local, LoopCx};
use crate::ty::{Effects, Ty};

impl Infer<'_> {
    /// A block's value is its last expression statement.
    pub fn block(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let discard = std::mem::take(&mut self.discard_tail);
        self.push_scope();
        let stmts: Vec<SyntaxNode> = n
            .children()
            .filter(|c| matches!(c.kind(), LET_STMT | ASSIGN_STMT | EXPR_STMT | NESTED_ITEM))
            .collect();
        let mut ty = Ty::unit();
        let last = stmts.len().saturating_sub(1);
        let mut diverged = false;
        let mut warned = false;
        let prior_unreachable = self.flow_unreachable;
        for (i, s) in stmts.iter().enumerate() {
            self.flow_unreachable = prior_unreachable || diverged;
            // W0003: statements after one that never finishes (4.14).
            if diverged && !warned {
                warned = true;
                let end = stmts
                    .last()
                    .map(|l| l.trimmed_span().end)
                    .unwrap_or(s.trimmed_span().end);
                let d = Diagnostic::error("W0003", self.loc(Span::new(s.trimmed_span().start, end)), "this code can never run")
                    .label("unreachable")
                    .secondary(self.loc(stmts[i - 1].trimmed_span()), "the block never gets past this")
                    .note("the statement before it returns, breaks, continues or panics on every path (4.14); remove the unreachable code or move it before that statement");
                self.err(d);
            }
            self.diverged = false;
            match s.kind() {
                LET_STMT => self.let_stmt(s),
                ASSIGN_STMT => self.assign(s),
                EXPR_STMT => {
                    let Some(e) = exprs(s).next() else { continue };
                    if i == last && discard {
                        self.discard_tail = matches!(
                            e.kind(),
                            IF_EXPR | MATCH_EXPR | SELECT_EXPR | LOOP_EXPR | BLOCK | PAREN_EXPR
                        );
                        let t = self.expr(&e, None);
                        self.discard_tail = false;
                        self.discarded(&e, &t);
                        ty = Ty::unit();
                    } else if i == last {
                        ty = self.expr(&e, want);
                    } else {
                        self.discard_tail = matches!(
                            e.kind(),
                            IF_EXPR | MATCH_EXPR | SELECT_EXPR | LOOP_EXPR | BLOCK | PAREN_EXPR
                        );
                        let t = self.expr(&e, None);
                        self.discarded(&e, &t);
                    }
                }
                _ => {}
            }
            diverged |= self.diverged;
        }
        self.flow_unreachable = prior_unreachable;
        if stmts.last().is_none_or(|s| s.kind() != EXPR_STMT) {
            ty = Ty::unit();
        } else if let Some(bad) = block_tail(n).and_then(|t| self.value_unsendable(&t)) {
            let sp = n.trimmed_span();
            self.block_unsendable.insert((sp.start, sp.end), bad);
        }
        self.pop_scope();
        self.diverged = diverged;
        if diverged && !self.is_never(&ty) {
            return self.never_ty();
        }
        ty
    }

    /// A value computed and dropped by an expression statement (4.12).
    pub fn discarded(&mut self, e: &SyntaxNode, t: &Ty) {
        self.discarded_at(e, t, None);
    }

    pub(super) fn discarded_at(&mut self, e: &SyntaxNode, t: &Ty, break_loop: Option<&SyntaxNode>) {
        if e.kind() == PAREN_EXPR {
            if let Some(inner) = exprs(e).next() {
                self.discarded_at(&inner, t, break_loop);
            }
            return;
        }
        // A literal's type is still a kinded variable here; it is `Int` or
        // `Float` all the same (4.1).
        let r = self.literal_defaults(&self.resolve(t));
        if r.is_unit() || matches!(r, Ty::Error | Ty::Var(_)) || self.is_never(&r) {
            return;
        }
        let drop_fix = |d: vow_hir::Diag, label| {
            if let Some(lp) = break_loop {
                d.fix_edit(
                    Safety::Suggestion,
                    "drop the loop result explicitly",
                    self.loc(lp.trimmed_span()),
                    format!("match {} {{ _ => () }}", lp.text().trim()),
                )
            } else {
                d.fix_edit(
                    Safety::Suggestion,
                    label,
                    self.loc(Span::at(e.trimmed_span().start)),
                    "let _ = ",
                )
            }
        };
        if !matches!(e.kind(), CALL_EXPR | METHOD_CALL_EXPR) {
            if matches!(
                e.kind(),
                IF_EXPR
                    | MATCH_EXPR
                    | BLOCK
                    | LOOP_EXPR
                    | WHILE_EXPR
                    | FOR_EXPR
                    | SELECT_EXPR
                    | ASSIGN_STMT
            ) {
                return;
            }
            let s = self.show(&r);
            let d = Diagnostic::error("E0310", self.loc(e.trimmed_span()), format!("this `{s}` value is computed and then dropped"))
                .label("unused value")
                .note("a literal, variable or operator result dropped as a statement does nothing (4.1); bind the value with `let _ = ...` if dropping it is intended")
                ;
            self.err(drop_fix(d, "bind it to `_`"));
            return;
        }
        if self.last_call_discardable {
            return;
        }
        let name = call_name(e);
        if self.head_is(&r, self.b.result) {
            let d = Diagnostic::error("E0306", self.loc(e.trimmed_span()), format!("the `Result` of `{name}` is ignored"))
                .label("may have failed")
                .note("a failed call is not noticed unless its `Result` is used (10.2); propagate it with `?`, handle it with `match`, or drop it explicitly with `let _ = ...`")
                ;
            self.err(drop_fix(d, "drop it explicitly"));
            return;
        }
        if self.last_call_effects.is_empty() {
            let s = self.show(&r);
            let mut d = Diagnostic::error("E0310", self.loc(e.trimmed_span()), format!("the `{s}` returned by `{name}` is computed and then dropped"))
                .label("unused value")
                .note(format!("`{name}` has no effects, so calling it only for its result and dropping the result does nothing (4.1)"));
            if e.kind() == METHOD_CALL_EXPR {
                if let Some(recv) = e.children().next() {
                    let rtext = recv.text().trim().to_string();
                    if name == "sorted" || name == "reversed" {
                        let m = if name == "sorted" { "sort" } else { "reverse" };
                        d = d.note(format!(
                            "to change `{rtext}` in place, call `{rtext}.{m}()` on a `var`"
                        ));
                    }
                }
            }
            self.err(drop_fix(d, "bind it to `_`"));
        }
    }

    fn let_stmt(&mut self, s: &SyntaxNode) {
        let mutable = s.token(VAR_KW).is_some();
        let pat = s.children().find(|c| crate::pats::is_pattern(c.kind()));
        let ann_node = s.children().find(|c| crate::lower::is_type_node(c.kind()));
        let ann = ann_node.as_ref().map(|t| self.lower.ty(t));
        self.flush_lower();
        let value = exprs(s).next();
        let let_else = s.child(LET_ELSE);
        let t = match (&ann, &value) {
            (Some(a), Some(v)) => {
                self.check(v, a);
                a.clone()
            }
            (None, Some(v)) => self.expr(v, None),
            (Some(a), None) => a.clone(),
            (None, None) => {
                if let Some(binding) = &pat {
                    self.err(
                        Diagnostic::error(
                            "E0308",
                            self.loc(binding.trimmed_span()),
                            "a binding without an initializer needs a type annotation",
                        )
                        .note("declare its type before assigning a value (3.2)"),
                    );
                }
                Ty::Error
            }
        };
        let mut pending_span = None;
        if ann.is_none() && value.is_some() {
            if let Some(p) = &pat {
                pending_span = Some(p.trimmed_span());
            }
        }
        if let Some(le) = &let_else {
            // `let PATTERN = e else { ... }`: the else block must not fall
            // through (5.6).
            if let Some(b) = le.child(BLOCK) {
                let saved = self.diverged;
                let scopes = self.scopes.len();
                let incoming = self.capture_state(scopes);
                self.diverged = false;
                let unreachable = self.flow_unreachable;
                self.flow_unreachable |= saved;
                let bt = self.block(&b, None);
                self.flow_unreachable = unreachable;
                if !self.diverged && !self.is_never(&bt) {
                    let d = Diagnostic::error("E0323", self.loc(le.trimmed_span()), "the `else` block of `let ... else` must not finish normally")
                        .label("falls through")
                        .note("when the pattern does not match, the `else` block must leave the scope with `return`, `break`, `continue` or a call that never returns, such as `panic` (5.6)");
                    self.err(d);
                }
                self.restore_captures(scopes, &incoming);
                self.diverged = saved;
            }
        }
        if let Some(p) = &pat {
            self.check_pattern(p, &t);
            if let_else.is_none() {
                self.irrefutable(p, &t, "a `let`");
            }
            let before = self.scopes.last().map(|s| s.len()).unwrap_or(0);
            // A closure that captures something not sendable stays so when
            // it is named (3.8).
            let value_type = if value.is_some() {
                self.dispatch_type(&t, p.trimmed_span())
            } else {
                self.resolve(&t)
            };
            if let Some(expr) = value
                .as_ref()
                .filter(|expr| matches!(expr.kind(), CALL_EXPR | METHOD_CALL_EXPR | INDEX_EXPR))
            {
                if self.data_result_type(&value_type, false, &mut Vec::new()) {
                    let span = expr.span();
                    self.plain_call_results.insert((span.start, span.end));
                }
            }
            let is_fn = self.is_callback_binding(p.trimmed_span(), &value_type);
            let unsendable = value.as_ref().and_then(|v| {
                if is_fn {
                    self.fn_value_unsendable(v)
                } else {
                    self.value_unsendable(v)
                }
            });
            let captures_scope = value.as_ref().is_some_and(|v| self.captures_scope(v));
            let captured_star = value.as_ref().and_then(|v| self.star_capture(v));
            // Keep the origins of tuple components separate across alternative arms.
            let mut components = Vec::new();
            if matches!(p.kind(), TUPLE_PAT | AT_PAT) {
                if let Some(v) = &value {
                    self.tuple_binding_origins(p, &value_leaves(v), &mut components);
                }
            }
            self.bind_pattern(p, &t, mutable, value.is_some());
            for (span, scope, star) in components {
                let Some(index) = self.scopes.last().and_then(|sc| {
                    sc.iter()
                        .enumerate()
                        .skip(before)
                        .find(|(_, b)| b.span == span)
                        .map(|(i, _)| i)
                }) else {
                    continue;
                };
                let ty = &self.scopes.last().unwrap()[index].ty;
                if !self.data_result_type(ty, false, &mut Vec::new()) {
                    let binding = &mut self.scopes.last_mut().unwrap()[index];
                    binding.captures_scope = scope;
                    binding.captured_star = star;
                }
            }
            if p.kind() == BIND_PAT && !mutable {
                if let Some(literal) = value.as_ref().and_then(|e| self.callback_literal(e)) {
                    if let Some(binding) = self
                        .scopes
                        .last()
                        .and_then(|sc| sc.get(before))
                        .filter(|b| !b.mutable)
                    {
                        self.callback_aliases
                            .insert((binding.span.start, binding.span.end), literal);
                    }
                }
            }
            if p.kind() == BIND_PAT {
                if let Some(binding) = self.scopes.last_mut().and_then(|sc| sc.get_mut(before)) {
                    binding.captured_star = captured_star;
                    binding.captures_scope = captures_scope;
                }
            }
            if (unsendable.is_some() || (is_fn && value.is_some())) && p.kind() == BIND_PAT {
                if let Some(sc) = self.scopes.last_mut() {
                    for l in sc.iter_mut().skip(before) {
                        l.unsendable = unsendable.clone();
                    }
                }
            }
            if let Some(ps) = pending_span {
                if let Some(sc) = self.scopes.last_mut() {
                    for l in sc.iter_mut().skip(before) {
                        l.let_span = Some(ps);
                    }
                }
                self.pending_lets.push((ps, t.clone()));
            }
        }
    }

    /// Declares the names a pattern binds.
    pub fn bind_pattern(&mut self, p: &SyntaxNode, t: &Ty, mutable: bool, init: bool) {
        let mut binds = Vec::new();
        self.pattern_bindings(p, t, &mut binds);
        let depth = self.depth();
        let in_or = p.kind() == OR_PAT || p.descendants().any(|d| d.kind() == OR_PAT);
        // One pattern binds each name once (5.3).
        for (i, (name, _, span, _)) in binds.iter().enumerate() {
            if let Some((_, _, first, _)) = binds[..i].iter().find(|b| b.0 == *name) {
                let d = Diagnostic::error("E0213", self.loc(*span), format!("`{name}` is bound twice in one pattern"))
                    .label("bound again here")
                    .secondary(self.loc(*first), "first bound here")
                    .note("a pattern binds each name once (5.3); rename one, or use `_` for a part you do not need");
                self.err(d);
            }
        }
        let mut seen: Vec<String> = Vec::new();
        for (name, ty, span, var) in binds {
            if seen.contains(&name) {
                continue;
            }
            seen.push(name.clone());
            let shorthand = p.descendants().any(|d| {
                d.kind() == STRUCT_PAT_FIELD
                    && d.token(COLON).is_none()
                    && ident(&d).is_some_and(|t| t.span() == span)
            });
            let fix = if in_or {
                None
            } else if shorthand {
                Some(format!("{name}: _{name}"))
            } else {
                Some(format!("_{name}"))
            };
            self.declare(Local {
                name,
                ty,
                mutable: mutable || var,
                inout: false,
                span,
                depth,
                init,
                star: false,
                let_span: None,
                used: false,
                unused: Some(fix),
                captured_star: None,
                captures_scope: false,
                unsendable: None,
            });
        }
    }

    fn assign(&mut self, s: &SyntaxNode) {
        self.contract_mutation(s.trimmed_span(), "assign");
        let es: Vec<SyntaxNode> = exprs(s).collect();
        let (Some(target), Some(value)) = (es.first(), es.get(1)) else {
            for e in &es {
                self.expr(e, None);
            }
            return;
        };
        let op = s.child_tokens().find(|t| {
            matches!(
                t.kind(),
                EQ | PLUSEQ
                    | MINUSEQ
                    | STAREQ
                    | SLASHEQ
                    | PERCENTEQ
                    | AMPEQ
                    | PIPEEQ
                    | CARETEQ
                    | SHLEQ
                    | SHREQ
            )
        });
        let compound = op.as_ref().is_some_and(|o| o.kind() != EQ);
        // A plain `x = v` to a `var` declared without a value initializes it.
        if !compound && target.kind() == PATH_EXPR {
            if let Some(name) = target.first_token() {
                if let Some(at) = self.find_local(name.text()) {
                    let l = self.local(at).clone();
                    if !l.init {
                        let lt = l.ty.clone();
                        self.rec_use(name.span(), l.span);
                        self.check(value, &lt);
                        self.assign_unsendable(target, value);
                        if !l.mutable {
                            self.not_mutable(target, &l);
                        }
                        if self.unconditional() {
                            self.local_mut(at).init = true;
                        } else {
                            self.assigned_in_branch.push(name.text().to_string());
                        }
                        return;
                    }
                }
            }
        }
        if !self.check_mutable_place(target, false) {
            self.expr(value, None);
            return;
        }
        let tt = self.expr(target, None);
        if compound {
            let vt = self.expr(value, Some(&tt));
            if !self.unify(&tt, &vt) {
                self.mismatch(&vt, &tt, value.trimmed_span());
            } else if let Some(o) = &op {
                // `x op= v` needs what `x op v` needs (3.3, 4.3).
                let bin = match o.kind() {
                    PLUSEQ => PLUS,
                    MINUSEQ => MINUS,
                    STAREQ => STAR,
                    SLASHEQ => SLASH,
                    PERCENTEQ => PERCENT,
                    AMPEQ => AMP,
                    PIPEEQ => PIPE,
                    CARETEQ => CARET,
                    SHLEQ => SHL,
                    _ => SHR,
                };
                let text = o.text().trim_end_matches('=').to_string();
                self.check_operator(s.trimmed_span(), &tt, bin, &text);
            }
        } else {
            self.check(value, &tt);
            self.assign_unsendable(target, value);
        }
    }

    /// Which boolean results can reach the next expression (true, false).
    fn outcomes(&self, n: &SyntaxNode) -> (bool, bool) {
        let span = n.span();
        let key = (span.start, span.end);
        if self.diverging_values.contains(&key) {
            return (false, false);
        }
        if let Some(&outcomes) = self.condition_outcomes.get(&key) {
            return outcomes;
        }
        if n.kind() == PAREN_EXPR || (n.kind() == PREFIX_EXPR && n.token(BANG).is_some()) {
            if let Some(child) = exprs(n).next() {
                let (yes, no) = self.outcomes(&child);
                return if n.kind() == PAREN_EXPR {
                    (yes, no)
                } else {
                    (no, yes)
                };
            }
        }
        (true, true)
    }

    pub(crate) fn short_circuit(
        &mut self,
        n: &SyntaxNode,
        lhs: &SyntaxNode,
        rhs: &SyntaxNode,
        check: impl FnOnce(&mut Self),
    ) {
        let and = n.token(AMP2).is_some();
        let (yes, no) = self.outcomes(lhs);
        let (run, skip) = if and { (yes, no) } else { (no, yes) };
        let scopes = self.scopes.len();
        let mut outgoing = if skip {
            self.capture_state(scopes)
        } else {
            CaptureState::new()
        };
        let lhs_diverges = std::mem::take(&mut self.diverged);
        let unreachable = self.flow_unreachable;
        self.flow_unreachable |= lhs_diverges || !run;
        let before = self.assigned_in_branch.len();
        self.branch_depth += 1;
        check(self);
        self.branch_depth -= 1;
        self.assigned_in_branch.truncate(before);
        let (rhs_yes, rhs_no) = if self.diverged {
            (false, false)
        } else {
            self.outcomes(rhs)
        };
        if !self.flow_unreachable && !self.diverged {
            join_states(&mut outgoing, self.capture_state(scopes));
        }
        self.restore_captures(scopes, &outgoing);
        let outcomes = if and {
            (run && rhs_yes, skip || (run && rhs_no))
        } else {
            (skip || (run && rhs_yes), run && rhs_no)
        };
        self.diverged = lhs_diverges || outcomes == (false, false);
        let span = n.span();
        if outcomes != (true, true) {
            self.condition_outcomes
                .insert((span.start, span.end), outcomes);
        }
        self.flow_unreachable = unreachable;
    }

    pub(crate) fn capture_state(&self, scope_count: usize) -> CaptureState {
        let mut state = CaptureState::new();
        for (scope, locals) in self.scopes[..scope_count].iter().enumerate() {
            for (slot, l) in locals.iter().enumerate() {
                if l.mutable
                    && (l.captured_star.is_some() || l.captures_scope || l.unsendable.is_some())
                {
                    state.insert(
                        (scope, slot),
                        CaptureOrigin {
                            star: l.captured_star.clone(),
                            scope: l.captures_scope,
                            unsendable: l.unsendable.clone(),
                        },
                    );
                }
            }
        }
        state
    }

    pub(crate) fn restore_captures(&mut self, scope_count: usize, state: &CaptureState) {
        for (scope, locals) in self.scopes[..scope_count].iter_mut().enumerate() {
            for (slot, l) in locals.iter_mut().enumerate().filter(|(_, l)| l.mutable) {
                let origin = state.get(&(scope, slot));
                l.captured_star = origin.and_then(|o| o.star.clone());
                l.captures_scope = origin.is_some_and(|o| o.scope);
                l.unsendable = origin.and_then(|o| o.unsendable.clone());
            }
        }
    }

    /// `x = v` gives `x` what `v` captures: a closure that captures
    /// something not sendable makes `x` one too, and in straight-line code a
    /// sendable value replaces what `x` held (13.8).
    fn assign_unsendable(&mut self, target: &SyntaxNode, value: &SyntaxNode) {
        let target = crate::call::unparenthesized(target.clone());
        if target.kind() != PATH_EXPR {
            return;
        }
        let Some(at) = self.find_local(target.text().trim()) else {
            return;
        };
        let ty = self.local(at).ty.clone();
        let is_fn = self.is_callback_binding(self.local(at).span, &ty);
        let bad = if is_fn {
            self.fn_value_unsendable(value)
        } else {
            self.value_unsendable(value)
        };
        let captures_scope = self.captures_scope(value);
        let captured_star = self.star_capture(value);
        // This assignment replaces the binding on the current path. Branch
        // joins and loop backedges carry any other reachable values forward.
        let binding = self.local_mut(at);
        binding.captures_scope = captures_scope;
        binding.captured_star = captured_star;
        binding.unsendable = bad;
    }

    /// Whether code here runs whenever the enclosing statement list does.
    fn unconditional(&self) -> bool {
        self.branch_depth == 0
    }

    /// Checks that `e` names something that may be changed. Reports and
    /// returns false otherwise.
    pub fn check_mutable_place(&mut self, e: &SyntaxNode, inout_arg: bool) -> bool {
        match e.kind() {
            PATH_EXPR | SELF_EXPR => {
                let Some(t) = e.first_token() else {
                    return true;
                };
                let name = t.text().to_string();
                let Some(at) = self.find_local(&name) else {
                    if let Some(Res::Item(_, ItemKind::Const)) =
                        self.resolve_name(&name, t.span(), None)
                    {
                        let d = Diagnostic::error(
                            "E0601",
                            self.loc(e.trimmed_span()),
                            format!("`{name}` is a constant and cannot be assigned"),
                        )
                        .label("constant");
                        self.err(d);
                        return false;
                    }
                    return true;
                };
                let l = self.local(at).clone();
                // A captured `inout` parameter is a copy too (3.6).
                if l.depth < self.depth() {
                    let d = Diagnostic::error("E0604", self.loc(e.trimmed_span()), format!("a closure cannot assign `{name}`, which it captures"))
                        .label("captured variable")
                        .secondary(self.loc(l.span), "declared outside the closure")
                        .note("closures capture variables by value (6.6); return the new value from the closure, or use a loop instead");
                    self.err(d);
                    return false;
                }
                if !l.mutable {
                    if inout_arg {
                        let d = Diagnostic::error("E0606", self.loc(e.trimmed_span()), format!("`{name}` is declared with `let`, so it cannot be passed as `inout`"))
                            .label("not a `var`")
                            .secondary(self.loc(l.span), "declared here")
                            .note("only a `var` can be changed by the function it is passed to (3.4)");
                        let d = self.var_fix(d, &l);
                        self.err(d);
                    } else {
                        self.not_mutable(e, &l);
                    }
                    return false;
                }
                true
            }
            FIELD_EXPR | INDEX_EXPR => {
                // The base must be a mutable place; `self` in an inout
                // method is.
                let Some(base) = e.children().next() else {
                    return true;
                };
                if matches!(base.kind(), CALL_EXPR | METHOD_CALL_EXPR) {
                    self.not_a_place(e);
                    return false;
                }
                if base.kind() == PATH_EXPR {
                    if let Some(t) = base.first_token() {
                        if self.find_local(t.text()).is_none() {
                            // A module or type path, reported elsewhere.
                            return true;
                        }
                    }
                }
                self.check_mutable_place(&base, inout_arg)
            }
            PAREN_EXPR => match exprs(e).next() {
                Some(x) => self.check_mutable_place(&x, inout_arg),
                None => true,
            },
            _ => {
                self.not_a_place(e);
                false
            }
        }
    }

    fn not_a_place(&mut self, e: &SyntaxNode) {
        let d = Diagnostic::error("E0602", self.loc(e.trimmed_span()), "only a variable, field or element can be assigned")
            .label("not a place")
            .note("the left side of `=` must name a variable, a field of one, or an element of one (4.13)");
        self.err(d);
    }

    fn not_mutable(&mut self, e: &SyntaxNode, l: &Local) {
        let name = &l.name;
        let what = if name == "self" {
            "`self` is not `inout` in this method".to_string()
        } else {
            format!("`{name}` is declared with `let`")
        };
        let d = Diagnostic::error(
            "E0601",
            self.loc(e.trimmed_span()),
            format!("cannot assign to `{name}`: {what}"),
        )
        .label("cannot assign")
        .secondary(self.loc(l.span), "declared here")
        .note("`let` bindings never change; declare it with `var` to allow assignment (3.4)");
        let d = self.var_fix(d, l);
        self.err(d);
    }

    /// A fix turning the `let` that declared `l` into `var`.
    fn var_fix(&self, d: vow_hir::Diag, l: &Local) -> vow_hir::Diag {
        if let Some(lk) = self.let_keyword_at(l.span) {
            return d.fix_edit(
                Safety::Safe,
                format!("declare `{}` with `var`", l.name),
                self.loc(lk),
                "var",
            );
        }
        d
    }

    /// The `let` keyword of the statement declaring the binding at `span`:
    /// the innermost `let` around it, since a closure or block in an outer
    /// `let`'s initializer can hold the real declaration.
    fn let_keyword_at(&self, span: Span) -> Option<Span> {
        let root = self.body_root.clone()?;
        let stmt = root
            .descendants()
            .filter(|n| n.kind() == LET_STMT && n.trimmed_span().contains(span.start))
            .last()?;
        stmt.token(LET_KW).map(|t| t.span())
    }

    /// A method with `inout self` called on a value that cannot change.
    pub fn mutating_receiver(&mut self, recv: &SyntaxNode, _t: &Ty, method: &str) {
        let root_name = place_root(recv);
        let Some(name) = root_name else {
            // `[1].push(2)`: a value that is not a place has nowhere to
            // keep the change (3.4).
            let d = Diagnostic::error(
                "E0607",
                self.loc(recv.trimmed_span()),
                format!("`{method}` changes its receiver, but this receiver is not a variable"),
            )
            .label(format!("`{method}` takes `inout self`"))
            .note("a method that changes its receiver must be called on a place rooted in a `var` (3.4); bind the value with `var` first");
            self.err(d);
            return;
        };
        let Some(at) = self.find_local(&name) else {
            return;
        };
        let l = self.local(at).clone();
        if l.depth < self.depth() {
            let d = Diagnostic::error(
                "E0604",
                self.loc(recv.trimmed_span()),
                format!(
                    "a closure cannot change `{name}`, which it captures, by calling `{method}`"
                ),
            )
            .label("captured variable")
            .note("closures capture variables by value (6.6)");
            self.err(d);
            return;
        }
        if !l.mutable {
            let d = Diagnostic::error(
                "E0607",
                self.loc(recv.trimmed_span()),
                format!("`{method}` changes `{name}`, which is declared with `let`"),
            )
            .label(format!("`{method}` takes `inout self`"))
            .secondary(self.loc(l.span), "declared here")
            .note("a method that changes its receiver needs a `var` (3.4)");
            let d = self.var_fix(d, &l);
            self.err(d);
        }
    }

    // ----- Control flow -----

    /// An `if` or `while` condition, which may contain `let` patterns
    /// joined by `&&`. Bindings go into the current scope.
    pub fn condition(&mut self, n: &SyntaxNode) {
        match n.kind() {
            LET_COND => {
                let pat = n.children().find(|c| crate::pats::is_pattern(c.kind()));
                let e = exprs(n).next();
                let t = match &e {
                    Some(e) => self.expr(e, None),
                    None => Ty::Error,
                };
                if let Some(p) = pat {
                    self.check_pattern(&p, &t);
                    self.bind_pattern(&p, &t, false, true);
                }
            }
            BIN_EXPR
                if n.token(AMP2).is_some() && n.descendants().any(|d| d.kind() == LET_COND) =>
            {
                let mut conditions = n.children();
                if let (Some(lhs), Some(rhs)) = (conditions.next(), conditions.next()) {
                    self.condition(&lhs);
                    self.short_circuit(n, &lhs, &rhs, |cx| cx.condition(&rhs));
                }
            }
            _ => {
                let bt = self.bool_ty();
                let t = self.expr(n, Some(&bt));
                let r = self.resolve(&t);
                if !self.unify(&r, &bt) {
                    let s = self.show(&r);
                    let mut d = Diagnostic::error(
                        "E0301",
                        self.loc(n.trimmed_span()),
                        format!("a condition must be `Bool`, found `{s}`"),
                    )
                    .label(format!("this is `{s}`"))
                    .note("Vow has no truthiness: compare explicitly (4.7)");
                    let text = n.text().trim().to_string();
                    if let Ty::Named(h, _) = &r {
                        if self.b.int_kind(*h).is_some() {
                            d = d.fix_edit(
                                Safety::Suggestion,
                                format!("write `{text} != 0`"),
                                self.loc(n.trimmed_span()),
                                format!("{text} != 0"),
                            );
                        } else if Some(*h) == self.b.option {
                            d = d.fix_edit(
                                Safety::Suggestion,
                                format!("write `{text}.is_some()`"),
                                self.loc(n.trimmed_span()),
                                format!("{text}.is_some()"),
                            );
                        } else if Some(*h) == self.b.str_ || Some(*h) == self.b.list {
                            d = d.fix_edit(
                                Safety::Suggestion,
                                format!("write `!{text}.is_empty()`"),
                                self.loc(n.trimmed_span()),
                                format!("!{text}.is_empty()"),
                            );
                        }
                    }
                    self.err(d);
                }
            }
        }
    }

    pub fn if_expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let kids: Vec<SyntaxNode> = n.children().collect();
        let Some(cond) = kids.first() else {
            return Ty::Error;
        };
        let discard = std::mem::take(&mut self.discard_tail);
        self.push_scope();
        self.condition(cond);
        let condition_diverges = std::mem::take(&mut self.diverged);
        let prior_unreachable = self.flow_unreachable;
        let (can_then, can_else) = self.outcomes(cond);
        self.flow_unreachable |= condition_diverges || !can_then;
        let scopes = self.scopes.len() - 1;
        let incoming = self.capture_state(scopes);
        let then = kids.get(1).cloned();
        let els = kids.get(2).cloned();
        // Without `else` the block's type is checked against `()` below,
        // whatever position the `if` is in (4.9).
        self.discard_tail = discard && els.is_some();
        self.branch_depth += 1;
        let before = self.assigned_in_branch.len();
        let tt = match &then {
            Some(b) => self.expr(b, want),
            None => Ty::unit(),
        };
        let then_div = self.diverged || !can_then;
        let then_state = self.capture_state(scopes);
        self.restore_captures(scopes, &incoming);
        self.pop_scope();
        let then_assigned: Vec<String> = self.assigned_in_branch.drain(before..).collect();
        self.diverged = false;
        self.flow_unreachable = prior_unreachable || condition_diverges || !can_else;
        let result = match &els {
            None => {
                if !then_div {
                    let mut joined = if can_else {
                        incoming.clone()
                    } else {
                        CaptureState::new()
                    };
                    join_states(&mut joined, then_state);
                    self.restore_captures(scopes, &joined);
                }
                self.branch_depth -= 1;
                self.diverged = then_div && !can_else;
                // Without `else` the block must have type `()` (4.9).
                let r = self.literal_defaults(&self.resolve(&tt));
                if !then_div
                    && !r.is_unit()
                    && !r.has_unknowns()
                    && !matches!(r, Ty::Error)
                    && !self.is_never(&r)
                {
                    if let Some(tail) = then.as_ref().and_then(block_tail) {
                        let s = self.show(&r);
                        let d = Diagnostic::error("E0301", self.loc(tail.trimmed_span()), format!("this `if` has no `else`, so its block must have type `()`, but it ends with a `{s}`"))
                            .label(format!("`{s}` value"))
                            .note("an `if` without `else` has type `()` (4.9); add an `else` branch to produce a value, or end the block with a statement");
                        self.err(d);
                    }
                }
                Ty::unit()
            }
            Some(e) => {
                self.discard_tail = discard;
                // A call can return a callback with more effects than the first
                // branch. Infer its result before joining the function types.
                let hint = want.or_else(|| {
                    let callback_call = matches!(self.resolve(&tt), Ty::Fn(_))
                        && block_tail(e).is_some_and(|tail| {
                            matches!(tail.kind(), CALL_EXPR | METHOD_CALL_EXPR | INDEX_EXPR)
                                && !tail.descendants().any(|node| node.kind() == CLOSURE_EXPR)
                        });
                    (!callback_call).then_some(&tt)
                });
                let et = self.expr(e, hint);
                self.discard_tail = false;
                let else_div = self.diverged || !can_else;
                let mut joined = if else_div {
                    CaptureState::new()
                } else {
                    self.capture_state(scopes)
                };
                if !then_div {
                    join_states(&mut joined, then_state);
                }
                self.restore_captures(scopes, &joined);
                let else_assigned: Vec<String> = self.assigned_in_branch.drain(before..).collect();
                self.branch_depth -= 1;
                // Assigned on both paths (or the other path leaves).
                for name in then_assigned
                    .iter()
                    .filter(|n| else_assigned.contains(n) || else_div)
                    .chain(else_assigned.iter().filter(|_| then_div))
                {
                    self.mark_init(name);
                }
                self.diverged = then_div && else_div;
                if self.is_never(&tt) {
                    et
                } else if self.is_never(&et) {
                    tt
                } else if let Some(w) = want.filter(|w| matches!(self.resolve(w), Ty::Fn(_))) {
                    // Both branches convert to the expected function type,
                    // which may have more effects than either (2.11).
                    let w = w.clone();
                    for (t, b) in [(&tt, then.as_ref()), (&et, Some(e))] {
                        let span = b.map(crate::call::tail_span).unwrap_or(n.trimmed_span());
                        self.coerce(t, &w, span);
                    }
                    w
                } else if want.is_none()
                    && (matches!(self.resolve(&tt), Ty::Fn(_))
                        || matches!(self.resolve(&et), Ty::Fn(_)))
                {
                    let then_block = then.as_ref().unwrap_or(n);
                    let first = self.dispatch_type(&tt, then_block.trimmed_span());
                    let second = self.dispatch_type(&et, e.trimmed_span());
                    // An unresolved branch is checked again once its projection
                    // settles. A known narrower callback converts to the wider one.
                    if matches!(first, Ty::Var(_)) {
                        self.branch_fallbacks.push((first, second.clone()));
                        second
                    } else if matches!(second, Ty::Var(_)) {
                        self.branch_fallbacks.push((second, first.clone()));
                        first
                    } else if Self::widened_fn(&first, &second).is_some() {
                        self.coerce(&first, &second, crate::call::tail_span(then_block));
                        second
                    } else {
                        self.coerce(&second, &first, crate::call::tail_span(e));
                        first
                    }
                } else {
                    if (want.is_none() || !self.resolve(want.unwrap()).is_unit())
                        && !self.unify_widening(&et, &tt)
                    {
                        let a = self.show(&tt);
                        let b = self.show(&et);
                        let d = Diagnostic::error("E0301", self.loc(crate::call::tail_span(e)), format!("`if` and `else` have different types: `{a}` and `{b}`"))
                                .label(format!("this is `{b}`"))
                                .note("both branches of an `if` used as a value must have the same type (4.7)");
                        self.err(d);
                    }
                    tt
                }
            }
        };
        if self.branch_depth > 0 {
            // Inside another branch, the assignment is still conditional.
            self.assigned_in_branch
                .extend(then_assigned.into_iter().filter(|_| false));
        }
        self.flow_unreachable = prior_unreachable;
        self.diverged |= condition_diverges;
        if condition_diverges {
            self.never_ty()
        } else {
            result
        }
    }

    fn mark_init(&mut self, name: &str) {
        if self.branch_depth > 0 {
            self.assigned_in_branch.push(name.to_string());
            return;
        }
        if let Some(at) = self.find_local(name) {
            self.local_mut(at).init = true;
        }
    }

    pub fn match_expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let Some(scrut) = exprs(n).next() else {
            return Ty::Error;
        };
        let discard = std::mem::take(&mut self.discard_tail);
        let st = self.expr(&scrut, None);
        let st = self.dispatch_type(&st, scrut.trimmed_span());
        let scrutinee_diverges = std::mem::take(&mut self.diverged);
        let prior_unreachable = self.flow_unreachable;
        self.flow_unreachable |= scrutinee_diverges;
        let arms: Vec<SyntaxNode> = n
            .child(MATCH_ARM_LIST)
            .map(|l| l.children_of(MATCH_ARM).collect())
            .unwrap_or_default();
        let mut result: Option<Ty> = want.cloned();
        let mut all_div = !arms.is_empty();
        let mut first_ty: Option<Ty> = None;
        self.branch_depth += 1;
        let before = self.assigned_in_branch.len();
        let mut per_arm: Vec<(Vec<String>, bool)> = Vec::new();
        let scopes = self.scopes.len();
        let mut incoming = self.capture_state(scopes);
        let mut joined = CaptureState::new();
        for arm in &arms {
            self.diverged = false;
            self.restore_captures(scopes, &incoming);
            let mut arm_div = false;
            let mut guard_diverges = false;
            self.push_scope();
            let pat = arm.children().find(|c| crate::pats::is_pattern(c.kind()));
            if let Some(p) = &pat {
                self.check_pattern(p, &st);
                self.bind_pattern(p, &st, false, true);
            }
            if let Some(g) = arm.child(MATCH_GUARD) {
                if let Some(ge) = exprs(&g).next() {
                    let bt = self.bool_ty();
                    self.check(&ge, &bt);
                    guard_diverges = self.diverged;
                    // A guard may mutate an outer binding and then fail. Later
                    // arms see that value or the unchanged one if the pattern missed.
                    if !guard_diverges {
                        join_states(&mut incoming, self.capture_state(scopes));
                    }
                }
            }
            self.diverged = false;
            self.flow_unreachable |= guard_diverges;
            let body = arm
                .children()
                .filter(|c| crate::infer::is_expr(c.kind()))
                .last();
            if let Some(b) = body {
                self.discard_tail = discard;
                let t = if discard {
                    let t = self.expr(&b, None);
                    if b.kind() != BLOCK {
                        self.discarded(&b, &t);
                    }
                    Ty::unit()
                } else {
                    self.expr(&b, result.as_ref())
                };
                self.discard_tail = false;
                let div = self.diverged || self.is_never(&t);
                arm_div = div || guard_diverges;
                all_div &= arm_div;
                if !self.is_never(&t) {
                    match &result {
                        Some(r) => {
                            let r = r.clone();
                            if (!self.resolve(&r).is_unit() || first_ty.is_some())
                                && !self.unify_widening(&t, &r)
                            {
                                let a = self.show(&r);
                                let b2 = self.show(&t);
                                let d = Diagnostic::error("E0301", self.loc(crate::call::tail_span(&b)), format!("match arms have different types: expected `{a}`, found `{b2}`"))
                                        .label(format!("this is `{b2}`"))
                                        .note("every arm of a `match` used as a value must have the same type (4.8)");
                                self.err(d);
                            }
                        }
                        None => result = Some(t.clone()),
                    }
                    if first_ty.is_none() {
                        first_ty = Some(t);
                    }
                }
            }
            self.flow_unreachable = prior_unreachable || scrutinee_diverges;
            if !arm_div {
                join_states(&mut joined, self.capture_state(scopes));
            }
            per_arm.push((self.assigned_in_branch.drain(before..).collect(), arm_div));
            self.pop_scope();
        }
        self.branch_depth -= 1;
        self.restore_captures(scopes, &joined);
        // Assigned on every arm that finishes; an arm that returns, breaks
        // or panics does not reach the code after the `match` (3.2).
        let live: Vec<&Vec<String>> = per_arm.iter().filter(|(_, d)| !d).map(|(a, _)| a).collect();
        if let Some(first) = live.first() {
            for name in (*first).clone() {
                if live.iter().all(|a| a.contains(&name)) {
                    self.mark_init(&name);
                }
            }
        }
        self.exhaustive(n, &st, &arms);
        self.flow_unreachable = prior_unreachable;
        self.diverged = all_div || scrutinee_diverges;
        if self.diverged {
            return self.never_ty();
        }
        match (first_ty, want) {
            (Some(t), _) => t,
            (None, Some(w)) => w.clone(),
            (None, None) => Ty::unit(),
        }
    }

    fn apply_loop_origins(&mut self, header: u32, outer_scopes: usize) {
        for local in self.scopes[..outer_scopes].iter_mut().flatten() {
            if let Some(origin) = self.loop_origins.get(&(header, local.span.start)) {
                if local.captured_star.is_none() {
                    local.captured_star.clone_from(&origin.star);
                }
                if local.unsendable.is_none() {
                    local.unsendable.clone_from(&origin.unsendable);
                }
                local.captures_scope |= origin.scope;
            }
        }
    }

    fn record_loop_backedge(&mut self, index: usize) {
        if self.flow_unreachable {
            return;
        }
        let lp = &self.loops[index];
        let header = lp.header;
        for (at, incoming) in self.capture_state(lp.outer_scopes) {
            let key = (header, self.local(at).span.start);
            let known = self.loop_origins.entry(key).or_default();
            let previous = known.clone();
            known.join(&incoming);
            self.loop_origins_changed |= *known != previous;
        }
    }

    pub fn loop_expr(&mut self, n: &SyntaxNode, _want: Option<&Ty>) -> Ty {
        let label = n
            .child(LABEL)
            .and_then(|l| ident(&l))
            .map(|t| t.text().to_string());
        let discard = std::mem::take(&mut self.discard_tail);
        let is_loop = n.kind() == LOOP_EXPR;
        let header = n.span().start;
        let outer_scopes = self.scopes.len();
        if n.kind() != FOR_EXPR {
            self.apply_loop_origins(header, outer_scopes);
        }
        self.push_scope();
        let mut can_enter = true;
        match n.kind() {
            WHILE_EXPR => {
                if let Some(c) = n
                    .children()
                    .find(|c| c.kind() != LABEL && c.kind() != BLOCK)
                {
                    self.condition(&c);
                    can_enter = self.outcomes(&c).0;
                }
            }
            FOR_EXPR => {
                let pat = n.children().find(|c| crate::pats::is_pattern(c.kind()));
                let iter = n
                    .children()
                    .find(|c| crate::infer::is_expr(c.kind()) && c.kind() != BLOCK);
                let elem = match &iter {
                    Some(e) => {
                        let t = self.expr(e, None);
                        let elem = self.element_type(&t, e.trimmed_span());
                        // The loop calls the iterator's `next` (8.3, 8.5).
                        let mut need = Effects::NONE;
                        for i in [self.b.iterator, self.b.iterable].into_iter().flatten() {
                            need = need.union(self.instance_effects(&t, i));
                        }
                        let what = format!("{}.next", self.show(&self.resolve(&t)));
                        self.perform(need, e.trimmed_span(), &what);
                        elem
                    }
                    None => Ty::Error,
                };
                self.apply_loop_origins(header, outer_scopes);
                if let Some(p) = pat {
                    self.check_pattern(&p, &elem);
                    self.irrefutable(&p, &elem, "a `for` loop");
                    self.bind_pattern(&p, &elem, false, true);
                }
            }
            _ => {}
        }
        let header_diverges = std::mem::take(&mut self.diverged);
        let prior_unreachable = self.flow_unreachable;
        self.flow_unreachable |= header_diverges || !can_enter;
        self.loops.push(LoopCx {
            header,
            outer_scopes,
            exit_origins: if is_loop {
                CaptureState::new()
            } else {
                self.capture_state(outer_scopes)
            },
            label,
            break_ty: None,
            depth: self.depth(),
            is_loop,
            broke: false,
            break_scope: false,
            break_star: None,
            break_unsendable: None,
            unresolved_break_capture: None,
            discard_break: self
                .discarded_break_leaves
                .get(&(n.span().start, n.span().end))
                .cloned()
                .or_else(|| discard.then(|| n.clone())),
        });
        self.branch_depth += usize::from(!is_loop);
        let before = self.assigned_in_branch.len();
        if let Some(b) = n.child(BLOCK) {
            self.discard_tail = true;
            let t = self.block(&b, None);
            let _ = t;
        }
        if !self.diverged && !header_diverges {
            self.record_loop_backedge(self.loops.len() - 1);
        }
        if !is_loop {
            self.assigned_in_branch.truncate(before);
            self.branch_depth -= 1;
        }
        self.pop_scope();
        let lp = self.loops.pop().unwrap();
        let span = n.span();
        if !discard && lp.break_scope {
            self.scope_values.insert((span.start, span.end));
        }
        if let Some(name) = lp.break_star.filter(|_| !discard) {
            self.value_star.insert((span.start, span.end), name);
        }
        if let Some(capture) = lp.break_unsendable.filter(|_| !discard) {
            let sp = n.trimmed_span();
            self.block_unsendable.insert((sp.start, sp.end), capture);
        }
        if let Some(capture) = lp.unresolved_break_capture.filter(|_| !discard) {
            let sp = n.trimmed_span();
            self.unresolved_loop_captures
                .insert((sp.start, sp.end), capture);
        }
        self.flow_unreachable = prior_unreachable;
        self.restore_captures(outer_scopes, &lp.exit_origins);
        if header_diverges {
            self.diverged = true;
            return self.never_ty();
        }
        if is_loop {
            if !lp.broke {
                self.diverged = true;
                return self.never_ty();
            }
            self.diverged = false;
            return lp.break_ty.unwrap_or_else(Ty::unit);
        }
        self.diverged = false;
        Ty::unit()
    }

    /// The type of the items `for` produces from `t` (7.9).
    pub fn element_type(&mut self, t: &Ty, span: Span) -> Ty {
        if let Ty::Var(v) = self.shallow(t) {
            match self.kinds[v as usize] {
                crate::infer::VarKind::Int => {
                    let i = self.int_ty();
                    self.unify(t, &i);
                }
                crate::infer::VarKind::Float => {
                    let f = self.float_ty();
                    self.unify(t, &f);
                }
                crate::infer::VarKind::General => {}
            }
        }
        let r = self.dispatch_type(t, span);
        let b = self.b.clone();
        match &r {
            Ty::Error | Ty::Var(_) => return Ty::Error,
            Ty::Named(h, a)
                if [b.list, b.set, b.range, b.iter].contains(&Some(*h)) && a.len() == 1 =>
            {
                return a[0].clone()
            }
            Ty::Named(h, a) if Some(*h) == b.map && a.len() == 2 => {
                return Ty::Tuple(vec![a[0].clone(), a[1].clone()].into())
            }
            _ => {}
        }
        for iface in [b.iterator, b.iterable].into_iter().flatten() {
            if self.env().implements(&r, iface) {
                if let Some(t) = self.env().assoc(&r, iface, "Item") {
                    return t;
                }
                if let Ty::Param(..) = r {
                    return self.where_eq(&Ty::Assoc(
                        std::sync::Arc::new(r.clone()),
                        iface,
                        "Item".into(),
                        Default::default(),
                    ));
                }
                return Ty::Error;
            }
        }
        let s = self.show(&r);
        let mut d = Diagnostic::error("E0313", self.loc(span), format!("`{s}` cannot be iterated"))
            .label("not iterable")
            .note("`for` takes a list, set, map, range, or a value implementing `Iterable` or `Iterator` (4.10)");
        if let Ty::Named(h, _) = &r {
            if b.int_kind(*h).is_some() {
                d = d.fix_edit(
                    Safety::Suggestion,
                    "iterate over a range",
                    self.loc(Span::at(span.start)),
                    "0..",
                );
            }
        }
        self.err(d);
        Ty::Error
    }

    fn find_loop_index(&mut self, n: &SyntaxNode, what: &str) -> Option<usize> {
        let label = n
            .child(LABEL)
            .and_then(|l| ident(&l))
            .map(|t| (t.text().to_string(), t.span()));
        let depth = self.depth();
        let usable: Vec<usize> = (0..self.loops.len())
            .filter(|&i| self.loops[i].depth == depth)
            .collect();
        if usable.is_empty() {
            let d = Diagnostic::error(
                "E0312",
                self.loc(n.trimmed_span()),
                format!("`{what}` outside of a loop"),
            )
            .label(format!("no loop to {what}"))
            .note(if depth > 0 {
                "a closure body is a separate function, so it cannot leave a loop around it (4.11)"
            } else {
                "`break` and `continue` work only inside `for`, `while` and `loop` (4.11)"
            });
            self.err(d);
            return None;
        }
        match label {
            None => usable.last().copied(),
            Some((l, span)) => {
                let found = usable
                    .iter()
                    .rev()
                    .find(|&&i| self.loops[i].label.as_deref() == Some(l.as_str()))
                    .copied();
                if found.is_none() {
                    let labels: Vec<String> = usable
                        .iter()
                        .filter_map(|&i| self.loops[i].label.clone())
                        .collect();
                    let mut d = Diagnostic::error(
                        "E0237",
                        self.loc(span),
                        format!("no enclosing loop is labeled `{l}`"),
                    )
                    .label("unknown label");
                    if labels.is_empty() {
                        d = d.note(format!("label the loop to leave: `{l}: for ...`, or drop the label to leave the innermost loop (4.11)"));
                    } else {
                        d = d.note(format!(
                            "the enclosing loops are labeled {}",
                            labels
                                .iter()
                                .map(|x| format!("`{x}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                    self.err(d);
                }
                found
            }
        }
    }

    pub fn find_loop(&mut self, n: &SyntaxNode, what: &str) {
        if let Some(index) = self.find_loop_index(n, what) {
            self.record_loop_backedge(index);
        }
        self.diverged = true;
    }

    fn record_break(&mut self, i: usize, value: Option<Ty>, span: Span) {
        if self.flow_unreachable || value.as_ref().is_some_and(|t| self.is_never(t)) {
            return;
        }
        let state = self.capture_state(self.loops[i].outer_scopes);
        join_states(&mut self.loops[i].exit_origins, state);
        let lp = &mut self.loops[i];
        if !lp.broke {
            lp.broke = true;
            lp.break_ty = value;
            return;
        }
        match (lp.break_ty.clone(), value) {
            (Some(previous), Some(found)) => {
                self.coerce(&found, &previous, span);
            }
            (None, None) => {}
            (previous, _) => {
                let message = if let Some(previous) = previous {
                    format!("this `break` has no value, but another `break` of the loop gives it a `{}`", self.show(&previous))
                } else {
                    "this `break` gives a value, but another `break` of the loop has none".into()
                };
                self.err(Diagnostic::error("E0301",self.loc(span),message)
                    .label("inconsistent break value")
                    .note("every reachable break of a loop must agree on whether it gives a value (4.11)"));
            }
        }
    }

    pub fn break_expr(&mut self, n: &SyntaxNode) -> Ty {
        // `break n` names a label only when a loop has that label; otherwise
        // `n` is a variable and its value is the loop's value.
        let label = n.child(LABEL).and_then(|l| ident(&l));
        if let Some(l) = &label {
            let depth = self.depth();
            let labeled = self
                .loops
                .iter()
                .any(|lp| lp.depth == depth && lp.label.as_deref() == Some(l.text()));
            if !labeled {
                if let Some(at) = self.find_local(l.text()) {
                    let t = self.use_local(at, l.span());
                    let idx = self.loops.iter().rposition(|lp| lp.depth == depth);
                    if let Some(i) = idx {
                        if !self.flow_unreachable {
                            if let Some(bad) = self.local(at).unsendable.clone() {
                                self.loops[i].break_unsendable = Some(bad);
                            }
                            self.loops[i].break_scope |= self.local(at).captures_scope;
                            let local = self.local(at);
                            if let Some(name) = local.star_origin(self.star_ok) {
                                self.loops[i].break_star = Some(name);
                            }
                        }
                        if let Some(lp) = self.loops[i].discard_break.clone() {
                            self.discarded_at(&n.child(LABEL).unwrap(), &t, Some(&lp));
                        }
                        self.record_break(i, Some(t), l.span());
                        if !self.loops[i].is_loop {
                            let d = Diagnostic::error(
                                "E0301",
                                self.loc(l.span()),
                                "only `loop` can produce a value with `break`",
                            )
                            .label("value not allowed here")
                            .note("`for` and `while` loops have type `()` (4.10)");
                            self.err(d);
                        }
                    } else {
                        let _ = self.find_loop_index(n, "break");
                    }
                    self.diverged = true;
                    return self.never_ty();
                }
            }
        }
        let idx = self.find_loop_index(n, "break");
        let value = exprs(n).next();
        if let Some(i) = idx {
            if let Some(v) = &value {
                // A break operand is always a value. Check discarded leaves
                // while their own call effects are current, without erasing
                // their types or leaking discard mode into nested conditions.
                if let Some(lp) = self.loops[i].discard_break.clone() {
                    for leaf in value_leaves(v) {
                        let sp = leaf.span();
                        self.discarded_break_leaves
                            .insert((sp.start, sp.end), lp.clone());
                    }
                }
                let want = self.loops[i].break_ty.clone();
                let t = self.expr(v, want.as_ref());
                if !self.diverged && !self.flow_unreachable {
                    let capture = if matches!(self.resolve(&t), Ty::Fn(_)) {
                        self.fn_value_unsendable(v)
                    } else {
                        self.value_unsendable(v)
                    };
                    if let Some(bad) = capture {
                        self.loops[i].break_unsendable = Some(bad);
                    }
                    if t.has_unknowns() && self.loops[i].unresolved_break_capture.is_none() {
                        self.loops[i].unresolved_break_capture = self.fn_value_unsendable(v);
                    }
                    self.record_break(i, Some(t), v.trimmed_span());
                    self.loops[i].break_scope |= self.captures_scope(v);
                    if let Some(name) = self.star_capture(v) {
                        self.loops[i].break_star = Some(name);
                    }
                }
                if !self.loops[i].is_loop {
                    let d = Diagnostic::error(
                        "E0301",
                        self.loc(v.trimmed_span()),
                        "only `loop` can produce a value with `break`",
                    )
                    .label("value not allowed here")
                    .note("`for` and `while` loops have type `()` (4.10)");
                    self.err(d);
                }
            } else {
                self.record_break(i, None, n.trimmed_span());
            }
        } else if let Some(v) = &value {
            self.expr(v, None);
        }
        self.diverged = true;
        self.never_ty()
    }

    fn tuple_binding_origins(
        &self,
        pattern: &SyntaxNode,
        sources: &[SyntaxNode],
        out: &mut Vec<(Span, bool, Option<String>)>,
    ) {
        if matches!(pattern.kind(), BIND_PAT | AT_PAT) {
            if let Some(name) = ident(pattern) {
                out.push((
                    name.span(),
                    sources.iter().any(|v| self.captures_scope(v)),
                    sources.iter().find_map(|v| self.star_capture(v)),
                ));
            }
        }
        let parts: Vec<_> = pattern
            .children()
            .filter(|n| crate::pats::is_pattern(n.kind()))
            .collect();
        for (i, part) in parts.iter().enumerate() {
            if pattern.kind() == AT_PAT {
                self.tuple_binding_origins(part, sources, out);
            } else if pattern.kind() == TUPLE_PAT && part.kind() != REST_PAT {
                let from_end = parts[..i].iter().any(|p| p.kind() == REST_PAT);
                let mut elements = Vec::new();
                for source in sources {
                    let projected = if source.kind() != TUPLE_EXPR {
                        None
                    } else if from_end {
                        exprs(source)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .nth(parts.len() - 1 - i)
                    } else {
                        exprs(source).nth(i)
                    };
                    if let Some(element) = projected {
                        elements.extend(value_leaves(&element));
                    } else {
                        elements.push(source.clone());
                    }
                }
                self.tuple_binding_origins(part, &elements, out);
            }
        }
    }

    pub fn select_expr(&mut self, n: &SyntaxNode, want: Option<&Ty>) -> Ty {
        let discard = std::mem::take(&mut self.discard_tail);
        let arms: Vec<SyntaxNode> = n.children_of(SELECT_ARM).collect();
        if arms.is_empty() {
            let d = Diagnostic::error("E0902", self.loc(n.trimmed_span()), "`select` needs at least one arm")
                .label("no arms")
                .note("a `select` with no arms would wait forever (13.5); add a `recv`, `send`, `after` or `default` arm");
            self.err(d);
            return Ty::Error;
        }
        let mut result = want.filter(|t| !self.is_never(t)).cloned();
        let mut default_seen: Option<Span> = None;
        let prior_diverged = self.diverged;
        let prior_unreachable = self.flow_unreachable;
        let mut header_diverges = false;
        let mut live_assignments: Option<Vec<String>> = None;
        let mut bodies = Vec::with_capacity(arms.len());
        for arm in arms {
            self.diverged = false;
            let kw = arm
                .first_token()
                .map(|t| t.text().to_string())
                .unwrap_or_default();
            if kw == "default" {
                let here = arm
                    .first_token()
                    .map(|t| t.span())
                    .unwrap_or(arm.trimmed_span());
                if let Some(first) = default_seen {
                    let d = Diagnostic::error(
                        "E0902",
                        self.loc(here),
                        "`select` has two `default` arms",
                    )
                    .label("second `default`")
                    .secondary(self.loc(first), "first `default` here")
                    .note("only one arm can run when no other is ready (13.5); remove one of them");
                    self.err(d);
                }
                default_seen = Some(here);
            }
            let args: Vec<SyntaxNode> = arm
                .child(ARG_LIST)
                .map(|a| {
                    a.children_of(ARG)
                        .filter_map(|x| exprs(&x).next())
                        .collect()
                })
                .unwrap_or_default();
            // `send(tx, value)` checks the value against the channel's
            // element type, so `{}` can be a set (2.9).
            let mut arg_tys: Vec<Ty> = Vec::new();
            for (i, a) in args.iter().enumerate() {
                let elem = match (kw.as_str(), i, arg_tys.first()) {
                    ("send", 1, Some(t)) => match self.resolve(t) {
                        Ty::Named(_, ta) if ta.len() == 1 => Some(ta[0].clone()),
                        _ => None,
                    },
                    _ => None,
                };
                self.diverged = false;
                self.flow_unreachable |= header_diverges;
                let t = self.expr(a, elem.as_ref());
                header_diverges |= self.diverged;
                arg_tys.push(if i == 0 {
                    self.dispatch_type(&t, a.trimmed_span())
                } else {
                    t
                });
            }
            let arity = match kw.as_str() {
                "recv" | "after" => Some(1),
                "send" => Some(2),
                "default" => Some(0),
                _ => None,
            };
            if arity != Some(args.len()) {
                let here = arm
                    .first_token()
                    .map(|t| t.span())
                    .unwrap_or(arm.trimmed_span());
                let msg = match arity {
                    Some(k) => format!(
                        "`{kw}` takes {k} argument{}, found {}",
                        if k == 1 { "" } else { "s" },
                        args.len()
                    ),
                    None => format!("`{kw}` is not a `select` arm"),
                };
                let d = Diagnostic::error("E0902", self.loc(here), msg)
                    .label("malformed arm")
                    .note("the arms of `select` are `recv(rx) -> pattern`, `send(tx, value)`, `after(duration)` and `default` (13.5)");
                self.err(d);
            }
            // `recv(rx)` takes a `Receiver[T]`, `send(tx, v)` a `Sender[T]`
            // and a `T`, and `after(d)` a `Duration` and the `clock` effect
            // (13.5).
            let std_named = |cx: &Self, t: &Ty, want: &str| -> Option<Vec<Ty>> {
                match cx.resolve(t) {
                    Ty::Named(h, a)
                        if cx.is_std_item(h)
                            && crate::lower::info(cx.db, h).is_some_and(|i| i.name == want) =>
                    {
                        Some(a.to_vec())
                    }
                    _ => None,
                }
            };
            let expect = |cx: &mut Self, i: usize, what: &str| {
                if let (Some(a), Some(t)) = (args.get(i), arg_tys.get(i)) {
                    let r = cx.literal_defaults(&cx.resolve(t));
                    if !matches!(r, Ty::Error | Ty::Var(_)) && !cx.is_never(&r) {
                        let ts = cx.show(&r);
                        let d = Diagnostic::error("E0301", cx.loc(a.trimmed_span()), format!("`{kw}` takes {what}, found `{ts}`"))
                            .label(format!("this is `{ts}`"))
                            .note("the arms of `select` are `recv(rx) -> pattern`, `send(tx, value)`, `after(duration)` and `default` (13.5)");
                        cx.err(d);
                    }
                }
            };
            match kw.as_str() {
                "recv" => {
                    if arg_tys
                        .first()
                        .is_some_and(|t| std_named(self, t, "Receiver").is_none())
                    {
                        expect(self, 0, "a `Receiver`");
                    }
                }
                "send" => match arg_tys.first().and_then(|t| std_named(self, t, "Sender")) {
                    Some(a) => {
                        if let (Some(v), Some(elem)) = (args.get(1), a.first()) {
                            let vt = arg_tys[1].clone();
                            self.coerce(&vt, elem, v.trimmed_span());
                        }
                    }
                    None if !arg_tys.is_empty() => expect(self, 0, "a `Sender`"),
                    None => {}
                },
                "after" => {
                    if arg_tys
                        .first()
                        .is_some_and(|t| std_named(self, t, "Duration").is_none())
                    {
                        expect(self, 0, "a `Duration`");
                    }
                    if let Some(clock) = crate::ty::Effects::of("clock") {
                        let sp = arm
                            .first_token()
                            .map(|t| t.span())
                            .unwrap_or(arm.trimmed_span());
                        self.perform(clock, sp, "after");
                    }
                }
                _ => {}
            }
            let received = (kw == "recv").then(|| match arg_tys.first().map(|t| self.resolve(t)) {
                Some(Ty::Named(_, a)) if a.len() == 1 => self.option_of(a[0].clone()),
                _ => Ty::Error,
            });
            bodies.push((arm, received));
        }
        if header_diverges {
            result = None;
        }
        let scopes = self.scopes.len();
        let incoming = self.capture_state(scopes);
        let mut joined = CaptureState::new();
        self.flow_unreachable |= header_diverges;
        for (arm, received) in bodies {
            self.restore_captures(scopes, &incoming);
            self.push_scope();
            if let (Some(item), Some(p)) = (
                received,
                arm.children().find(|c| crate::pats::is_pattern(c.kind())),
            ) {
                self.check_pattern(&p, &item);
                self.bind_pattern(&p, &item, false, true);
            }
            let body = arm
                .children()
                .filter(|c| crate::infer::is_expr(c.kind()) && c.kind() != ARG_LIST)
                .last();
            self.diverged = false;
            let before = self.assigned_in_branch.len();
            self.branch_depth += 1;
            if let Some(b) = body {
                self.discard_tail = discard;
                let t = self.expr(&b, if discard { None } else { result.as_ref() });
                self.discard_tail = false;
                if discard {
                    self.discarded(&b, &t);
                } else if !self.diverged && !self.is_never(&t) {
                    if let Some(r) = &result {
                        self.coerce(&t, r, crate::call::tail_span(&b));
                    } else {
                        result = Some(t);
                    }
                }
            }
            self.branch_depth -= 1;
            let assigned: Vec<_> = self.assigned_in_branch.drain(before..).collect();
            if !self.diverged {
                join_states(&mut joined, self.capture_state(scopes));
                if let Some(live) = &mut live_assignments {
                    live.retain(|name| assigned.contains(name));
                } else {
                    live_assignments = Some(assigned);
                }
            }
            self.pop_scope();
        }
        self.restore_captures(scopes, &joined);
        self.flow_unreachable = prior_unreachable;
        let diverges = header_diverges || live_assignments.is_none();
        self.diverged = prior_diverged || diverges;
        if diverges {
            self.never_ty()
        } else {
            for name in live_assignments.unwrap_or_default() {
                self.mark_init(&name);
            }
            result.unwrap_or_else(Ty::unit)
        }
    }
}

/// Expressions that supply the normal result of this branch. Header and
/// condition expressions do not contribute to its result.
pub(super) fn value_leaves(e: &SyntaxNode) -> Vec<SyntaxNode> {
    let tails: Vec<_> = match e.kind() {
        BLOCK => block_tail(e).into_iter().collect(),
        PAREN_EXPR => exprs(e).take(1).collect(),
        IF_EXPR => {
            let branches: Vec<_> = exprs(e).skip(1).collect();
            if branches.len() < 2 {
                Vec::new()
            } else {
                branches
            }
        }
        MATCH_EXPR => e
            .child(MATCH_ARM_LIST)
            .into_iter()
            .flat_map(|list| list.children_of(MATCH_ARM).collect::<Vec<_>>())
            .filter_map(|arm| exprs(&arm).last())
            .collect(),
        SELECT_EXPR => e
            .children_of(SELECT_ARM)
            .filter_map(|arm| exprs(&arm).last())
            .collect(),
        _ => return vec![e.clone()],
    };
    tails.iter().flat_map(value_leaves).collect()
}

/// The variable at the root of a place: `xs` in `xs[0].name`.
pub fn place_root(e: &SyntaxNode) -> Option<String> {
    match e.kind() {
        PATH_EXPR | SELF_EXPR => e.first_token().map(|t| t.text().to_string()),
        FIELD_EXPR | INDEX_EXPR | PAREN_EXPR => e.children().next().and_then(|b| place_root(&b)),
        _ => None,
    }
}

/// The name of the function a call expression calls.
pub fn call_name(e: &SyntaxNode) -> String {
    match e.kind() {
        METHOD_CALL_EXPR => e
            .child_tokens()
            .filter(|t| t.kind() == IDENT)
            .last()
            .map(|t| t.text().to_string())
            .unwrap_or_default(),
        CALL_EXPR => e
            .children()
            .next()
            .map(|c| c.text().trim().to_string())
            .unwrap_or_default(),
        _ => e.text().trim().to_string(),
    }
}

/// The final expression of a block, when it ends with one.
pub(crate) fn block_tail(b: &SyntaxNode) -> Option<SyntaxNode> {
    let last = b
        .children()
        .filter(|c| matches!(c.kind(), LET_STMT | ASSIGN_STMT | EXPR_STMT | NESTED_ITEM))
        .last()?;
    (last.kind() == EXPR_STMT)
        .then(|| exprs(&last).next())
        .flatten()
}

fn join_states(into: &mut CaptureState, other: CaptureState) {
    for (at, origin) in other {
        into.entry(at).or_default().join(&origin);
    }
}

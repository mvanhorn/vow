//! Checking function bodies: types (chapter 4), effects (chapter 8),
//! mutation (3.4), contracts (chapter 9) and patterns (chapter 5).
//!
//! Inference is bidirectional with unification variables. A type that
//! cannot be known is `Ty::Error`, which unifies with everything and is
//! never reported again, so one mistake gives one diagnostic.

use std::collections::HashMap;
use std::sync::Arc;

use vow_db::Db;
use vow_diag::{Diagnostic, Edit, Fix, Safety, Span};
use vow_hir::items::Vis;
use vow_hir::modules::{module, visible};
use vow_hir::{Diag, ItemId, Loc};
use vow_syntax::{SyntaxKind, SyntaxKind::*, SyntaxNode, SyntaxToken};

use crate::builtins::Builtins;
use crate::interfaces::Env;
use crate::lower::{Bound, GenericParam, Lower, Names};
use crate::ty::{Effects, FnTy, ParamTy, Show, Ty};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VarKind {
    General,
    Int,
    Float,
}

pub enum IndexEffectSource {
    Qualified {
        iface: ItemId,
        owner: ItemId,
        args: Vec<Ty>,
        name: String,
    },
    Callback(Ty),
    Interface(ItemId, Vec<Ty>),
}

#[derive(Clone, Debug)]
pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub inout: bool,
    pub span: Span,
    /// How many closures deep it was declared.
    pub depth: usize,
    /// Definitely assigned.
    pub init: bool,
    /// A `uses *` function parameter, which may only be called or passed on.
    pub star: bool,
    /// Parameter captured by this binding, including callbacks that are Send.
    pub captured_star: Option<String>,
    pub captures_scope: bool,
    /// Declared by `let` with a type the checker had to infer, for E0308.
    pub let_span: Option<Span>,
    /// Read at least once.
    pub used: bool,
    /// For a binding that is reported when never read: the text that
    /// replaces its name to keep it on purpose (`_x`, or `x: _x` in a
    /// struct pattern shorthand), or `None` when no edit is safe.
    pub unused: Option<Option<String>>,
    /// A closure that captures a value that is not sendable (3.8): the
    /// captured name and why it is not sendable.
    pub unsendable: Option<(String, String)>,
}

impl Local {
    pub fn star_origin(&self, forwarding: bool) -> Option<String> {
        self.captured_star
            .clone()
            .or_else(|| (forwarding && self.star).then(|| self.name.clone()))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptureOrigin {
    pub star: Option<String>,
    pub scope: bool,
    pub unsendable: Option<(String, String)>,
}

impl CaptureOrigin {
    pub fn join(&mut self, other: &Self) {
        if self.star.is_none() {
            self.star.clone_from(&other.star);
        }
        self.scope |= other.scope;
        if self.unsendable.is_none() {
            self.unsendable.clone_from(&other.unsendable);
        }
    }
}

pub type CaptureState = HashMap<(usize, usize), CaptureOrigin>;

#[derive(Clone, Debug)]
pub struct LoopCx {
    pub header: u32,
    pub outer_scopes: usize,
    pub exit_origins: CaptureState,
    pub label: Option<String>,
    pub break_ty: Option<Ty>,
    pub depth: usize,
    /// `loop` (whose value comes from `break`) rather than `for`/`while`.
    pub is_loop: bool,
    pub broke: bool,
    pub discard_break: Option<SyntaxNode>,
    pub unresolved_break_capture: Option<(String, String)>,
    pub break_scope: bool,
    pub break_star: Option<String>,
    pub break_unsendable: Option<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct ClosureCx {
    pub effects: Effects,
    /// The closure's written `uses` clause, which bounds its body (6.6).
    pub declared: Option<Effects>,
    pub ret: Ty,
    /// Locals of enclosing functions it uses.
    pub captures: Vec<(String, Ty)>,
    pub scope_depth: usize,
    /// `?` operators in the body while its return type was still unknown:
    /// (span, on a `Result`), checked once the body is done (10.3).
    pub tries: Vec<(vow_diag::Span, bool)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Contract {
    None,
    Requires,
    Ensures,
}

/// Where a body sits, which decides what it may do.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BodyKind {
    Fn,
    Test,
    Const,
}

pub struct Infer<'a> {
    pub db: &'a dyn Db,
    pub item: ItemId,
    pub b: Arc<Builtins>,
    pub names: Names,
    pub lower: Lower<'a>,
    pub vars: Vec<Option<Ty>>,
    pub kinds: Vec<VarKind>,
    pub scopes: Vec<Vec<Local>>,
    pub diags: Vec<Diag>,
    pub ret: Ty,
    pub effects: Effects,
    /// The function's declared effects, before any closure.
    pub fn_name: String,
    pub effects_span: Option<Span>,
    pub sig_end: u32,
    pub loops: Vec<LoopCx>,
    pub closures: Vec<ClosureCx>,
    pub contract: Contract,
    pub kind: BodyKind,
    pub generics: Vec<GenericParam>,
    pub preds: Vec<(Ty, Bound)>,
    /// `where C.Item == Int`: associated types the signature fixes (7.6).
    pub assoc_eqs: Vec<(Ty, Ty)>,
    /// Effects the package may use, from manifests (8.9, 12.7).
    pub cap: Option<Cap>,
    /// Bindings declared by `let` whose types are checked at the end.
    pub pending_lets: Vec<(Span, Ty)>,
    // Origins that reach the next iteration, keyed by loop and binding starts.
    pub loop_origins: HashMap<(u32, u32), CaptureOrigin>,
    pub flow_unreachable: bool,
    pub loop_origins_changed: bool,
    pub dispatch_receivers: HashMap<(u32, u32), Ty>,
    pub function_bindings: std::collections::HashSet<Span>,
    pub branch_fallbacks: Vec<(Ty, Ty)>,
    pub pending_binding_types: Vec<(Span, Ty)>,
    pub capture_types: HashMap<u32, Ty>,
    pub index_inputs: HashMap<Span, (Option<Ty>, Option<Ty>)>,
    pub pending_index_inputs: Vec<(Span, Ty, Ty)>,
    pub pending_capture_types: Vec<(u32, Ty)>,
    pub pending_dispatch: Vec<(Span, Ty)>,
    pub pending_empty_literals: Vec<(Span, Ty)>,
    /// Expressions already reported, to avoid duplicates.
    pub reported: Vec<Span>,
    /// The current statement cannot finish normally.
    pub diverged: bool,
    /// Bounds whose types were not known when the call was checked.
    pub pending_index_args: Vec<(Span, Ty, ItemId, Vec<Ty>)>,
    pub pending_index_instantiations: Vec<(Span, Vec<Ty>)>,
    /// Concrete interface instances already diagnosed on a qualified call.
    pub failed_qualified_instances: Vec<(Ty, ItemId, Vec<Ty>)>,
    pub pending_index_effects: Vec<(Span, Ty, IndexEffectSource, Contract)>,
    pub pending_projection_coercions: Vec<(Span, Ty, Ty)>,
    pub pending_projections: Vec<(Span, Ty, Ty)>,
    pub pending_bounds: Vec<(Span, Ty, ItemId, Option<String>)>,
    /// Comparisons whose operand types were not yet known.
    pub pending_negation: Vec<(SyntaxNode, Ty)>,
    pub pending_compare: Vec<(Span, Ty, ItemId, bool)>,
    pub pending_operators: Vec<(Span, Ty, SyntaxKind, String)>,
    /// Integer literals, checked against their type at the end (E0102).
    pub int_literals: Vec<(Span, String, bool, Ty)>,
    /// A `uses *` parameter may be named here (called or passed on).
    pub star_ok: bool,
    /// Constants a constant's initializer reads.
    pub const_refs: Vec<(ItemId, Span)>,
    /// How many conditional branches enclose the current statement.
    pub branch_depth: usize,
    /// Variables assigned inside the current conditional branches.
    pub assigned_in_branch: Vec<String>,
    pub body_root: Option<SyntaxNode>,
    pub discarded_break_leaves: HashMap<(u32, u32), SyntaxNode>,
    pub last_call_discardable: bool,
    /// Bindings already reported as unused.
    pub reported_unused: Vec<Span>,
    pub last_call_effects: Effects,
    /// The method whose arguments are being checked, its name's span and
    /// its first argument's span, for diagnostics that suggest a different
    /// method (4.8).
    pub method_name: Option<(String, Span, Option<Span>)>,
    /// The first capture of each closure checked so far that cannot cross
    /// tasks, by the closure's span (3.8, 13.8).
    pub closure_unsendable: HashMap<(u32, u32), (String, String)>,
    /// What a block's tail value captures, recorded before the block's
    /// locals go out of scope (3.8, 13.2).
    pub unresolved_loop_captures: HashMap<(u32, u32), (String, String)>,
    pub block_unsendable: HashMap<(u32, u32), (String, String)>,
    /// The first `uses *` (or forwarded, function-bounded) parameter a
    /// closure or local read captures, by its span; such a closure cannot
    /// outlive the call even when the parameter is also `Send` (8.4).
    pub value_star: HashMap<(u32, u32), String>,
    pub scope_values: std::collections::HashSet<(u32, u32)>,
    /// The declaration each use of a local resolved to, by the use's span.
    pub use_decl: HashMap<(u32, u32), (u32, u32)>,
    /// Capture status at a local read, retained after its arm scope closes.
    pub local_captures: HashMap<(u32, u32), Option<(String, String)>>,
    /// Expressions that cannot supply a value when a branch is joined.
    pub condition_outcomes: HashMap<(u32, u32), (bool, bool)>,
    pub diverging_values: std::collections::HashSet<(u32, u32)>,
    /// The value of the block being checked is dropped, so its tail
    /// expression is checked like a statement.
    pub discard_tail: bool,
    /// Literal callbacks whose returned values supply captures to the call result.
    pub callback_result_args: HashMap<(u32, u32), Vec<SyntaxNode>>,
    pub callback_aliases: HashMap<(u32, u32), SyntaxNode>,
    /// Calls whose inferred result cannot contain a closure or task scope.
    pub plain_call_results: std::collections::HashSet<(u32, u32)>,
    /// Decisions kept for code generation, when requested.
    pub collecting_callback_calls: bool,
    pub callback_calls: crate::body::CallbackCalls,
    pub rec: Option<Box<crate::record::Record>>,
}

/// The effects a package's code may use (8.9, 12.7).
#[derive(Clone, Copy, Debug)]
pub struct Cap {
    /// The package's own `[effects] allow`.
    pub allow: Option<Effects>,
    /// The `[policy]` of packages depending on it, directly or not.
    pub policy: Option<Effects>,
}

pub fn show(db: &dyn Db, b: &Builtins, t: &Ty) -> String {
    Show { db, ty: t, b }.to_string()
}

impl<'a> Infer<'a> {
    pub fn new(db: &'a dyn Db, item: ItemId, kind: BodyKind) -> Infer<'a> {
        let mut lower = Lower::new(db, item);
        lower.report = true;
        let names = lower.names.clone();
        let b = lower.b.clone();
        Infer {
            db,
            item,
            b,
            names,
            lower,
            vars: Vec::new(),
            kinds: Vec::new(),
            scopes: vec![Vec::new()],
            diags: Vec::new(),
            ret: Ty::unit(),
            effects: Effects::NONE,
            fn_name: String::new(),
            effects_span: None,
            sig_end: 0,
            loops: Vec::new(),
            closures: Vec::new(),
            contract: Contract::None,
            kind,
            generics: Vec::new(),
            preds: Vec::new(),
            assoc_eqs: Vec::new(),
            cap: None,
            pending_lets: Vec::new(),
            loop_origins: Default::default(),
            flow_unreachable: false,
            loop_origins_changed: false,
            dispatch_receivers: Default::default(),
            function_bindings: Default::default(),
            branch_fallbacks: Vec::new(),
            pending_binding_types: Vec::new(),
            capture_types: Default::default(),
            index_inputs: Default::default(),
            pending_index_inputs: Vec::new(),
            pending_capture_types: Vec::new(),
            pending_dispatch: Vec::new(),
            pending_empty_literals: Vec::new(),
            reported: Vec::new(),
            diverged: false,
            pending_index_args: Vec::new(),
            pending_index_instantiations: Vec::new(),
            failed_qualified_instances: Vec::new(),
            pending_index_effects: Vec::new(),
            pending_projection_coercions: Vec::new(),
            pending_projections: Vec::new(),
            pending_bounds: Vec::new(),
            pending_negation: Vec::new(),
            pending_compare: Vec::new(),
            pending_operators: Vec::new(),
            int_literals: Vec::new(),
            star_ok: false,
            const_refs: Vec::new(),
            branch_depth: 0,
            assigned_in_branch: Vec::new(),
            body_root: None,
            discarded_break_leaves: HashMap::new(),
            last_call_discardable: false,
            reported_unused: Vec::new(),
            last_call_effects: Effects::NONE,
            method_name: None,
            closure_unsendable: HashMap::new(),
            unresolved_loop_captures: HashMap::new(),
            block_unsendable: HashMap::new(),
            value_star: HashMap::new(),
            scope_values: Default::default(),
            use_decl: HashMap::new(),
            local_captures: Default::default(),
            condition_outcomes: Default::default(),
            diverging_values: Default::default(),
            discard_tail: false,
            callback_result_args: Default::default(),
            callback_aliases: Default::default(),
            plain_call_results: Default::default(),
            collecting_callback_calls: false,
            callback_calls: Default::default(),
            rec: None,
        }
    }

    pub fn loc(&self, span: Span) -> Loc {
        Loc::in_item(self.item.file(self.db), self.item, span)
    }

    pub fn err(&mut self, d: Diag) {
        let span = d.primary.loc.span;
        let code = d.code;
        if self
            .diags
            .iter()
            .any(|x| x.code == code && x.primary.loc.span == span)
        {
            return;
        }
        self.diags.push(d);
    }

    pub fn show(&self, t: &Ty) -> String {
        let t = self.resolve(t);
        let t = self.literal_defaults(&t);
        show(self.db, &self.b, &t)
    }

    /// `t` with unresolved literal variables shown as their default type.
    pub fn literal_defaults(&self, t: &Ty) -> Ty {
        match t {
            Ty::Var(v) => match self.kinds[*v as usize] {
                VarKind::Int => self
                    .b
                    .int
                    .map(|i| Ty::named(i, vec![]))
                    .unwrap_or(Ty::Error),
                VarKind::Float => self
                    .b
                    .float
                    .map(|i| Ty::named(i, vec![]))
                    .unwrap_or(Ty::Error),
                VarKind::General => t.clone(),
            },
            Ty::Named(h, a) => Ty::Named(*h, a.iter().map(|x| self.literal_defaults(x)).collect()),
            Ty::Tuple(a) => Ty::Tuple(a.iter().map(|x| self.literal_defaults(x)).collect()),
            Ty::Fn(f) => Ty::Fn(Arc::new(FnTy {
                params: f
                    .params
                    .iter()
                    .map(|p| ParamTy {
                        ty: self.literal_defaults(&p.ty),
                        inout: p.inout,
                        label: p.label.clone(),
                    })
                    .collect(),
                ret: self.literal_defaults(&f.ret),
                effects: f.effects,
                star: f.star,
            })),
            _ => t.clone(),
        }
    }

    pub fn env(&self) -> Env<'_> {
        Env {
            db: self.db,
            b: &self.b,
            params: &self.generics,
            preds: &self.preds,
            eqs: &self.assoc_eqs,
        }
    }

    // ----- Variables and unification -----

    pub fn fresh(&mut self) -> Ty {
        self.vars.push(None);
        self.kinds.push(VarKind::General);
        Ty::Var((self.vars.len() - 1) as u32)
    }

    pub fn fresh_kind(&mut self, k: VarKind) -> Ty {
        let t = self.fresh();
        if let Ty::Var(v) = t {
            self.kinds[v as usize] = k;
        }
        t
    }

    /// Follows bound variables at the top of `t`.
    pub fn shallow(&self, t: &Ty) -> Ty {
        let mut t = t.clone();
        while let Ty::Var(v) = t {
            match &self.vars[v as usize] {
                Some(x) => t = x.clone(),
                None => break,
            }
        }
        t
    }

    /// `t` with every bound variable replaced.
    pub fn resolve(&self, t: &Ty) -> Ty {
        self.resolve_with_path(t, &mut Vec::new())
    }

    fn resolve_with_path(&self, t: &Ty, path: &mut Vec<Ty>) -> Ty {
        match self.shallow(t) {
            Ty::Named(id, a) => Ty::Named(
                id,
                a.iter().map(|x| self.resolve_with_path(x, path)).collect(),
            ),
            Ty::Tuple(a) => Ty::Tuple(a.iter().map(|x| self.resolve_with_path(x, path)).collect()),
            Ty::Fn(f) => Ty::Fn(Arc::new(FnTy {
                params: f
                    .params
                    .iter()
                    .map(|p| ParamTy {
                        ty: self.resolve_with_path(&p.ty, path),
                        inout: p.inout,
                        label: p.label.clone(),
                    })
                    .collect(),
                ret: self.resolve_with_path(&f.ret, path),
                effects: f.effects,
                star: f.star,
            })),
            Ty::Any(i, bs) => Ty::Any(
                i,
                bs.iter()
                    .map(|(n, t)| (n.clone(), self.resolve_with_path(t, path)))
                    .collect(),
            ),
            Ty::Assoc(t, i, n, args) => {
                let base = self.resolve_with_path(&t, path);
                let args: Arc<[Ty]> = args
                    .iter()
                    .map(|a| self.resolve_with_path(a, path))
                    .collect();
                if self
                    .failed_qualified_instances
                    .iter()
                    .any(|(ty, iface, inputs)| {
                        ty == &base && *iface == i && inputs.as_slice() == args.as_ref()
                    })
                {
                    return Ty::Error;
                }
                let projection = Ty::Assoc(Arc::new(base.clone()), i, n.clone(), args.clone());
                if path.contains(&projection) || path.len() >= 64 {
                    return projection;
                }
                let env = self.env();
                let Some(value) = env
                    .projected_assoc(&base, i, &n, &args, 0)
                    .or_else(|| env.projection_equality(&projection).cloned())
                else {
                    return projection;
                };
                path.push(projection);
                let result = self.resolve_with_path(&value, path);
                path.pop();
                result
            }
            t => t,
        }
    }

    /// Defaults unconstrained literal variables: integers to `Int`, floats to
    /// `Float` (2.2).
    pub fn default_literals(&mut self) {
        for i in 0..self.vars.len() {
            if self.vars[i].is_none() {
                match self.kinds[i] {
                    VarKind::Int => self.vars[i] = self.b.int.map(|x| Ty::named(x, vec![])),
                    VarKind::Float => self.vars[i] = self.b.float.map(|x| Ty::named(x, vec![])),
                    VarKind::General => {}
                }
            }
        }
    }

    fn is_int_head(&self, id: ItemId) -> bool {
        self.b.int_kind(id).is_some() || crate::interfaces::is_ffi_int(self.db, &self.b, id)
    }

    fn occurs(&self, v: u32, t: &Ty) -> bool {
        let mut found = false;
        self.resolve(t).walk(&mut |x| {
            if *x == Ty::Var(v) {
                found = true;
            }
        });
        found
    }

    fn bind(&mut self, v: u32, t: Ty) -> bool {
        if t == Ty::Var(v) {
            return true;
        }
        let k = self.kinds[v as usize];
        match (&t, k) {
            (Ty::Var(w), _) => {
                let wk = self.kinds[*w as usize];
                let merged = match (k, wk) {
                    (VarKind::General, x) | (x, VarKind::General) => x,
                    (a, b) if a == b => a,
                    _ => return false,
                };
                self.kinds[*w as usize] = merged;
            }
            (Ty::Named(id, _), VarKind::Int) if !self.is_int_head(*id) => return false,
            (Ty::Named(id, _), VarKind::Float) if !self.b.is_float(*id) => return false,
            (Ty::Error, _) => {}
            (_, VarKind::Int | VarKind::Float) if !matches!(t, Ty::Named(..)) => return false,
            _ => {}
        }
        if self.occurs(v, &t) {
            return false;
        }
        self.vars[v as usize] = Some(t);
        true
    }

    pub fn is_never(&self, t: &Ty) -> bool {
        matches!(self.shallow(t), Ty::Named(id, _) if Some(id) == self.b.never)
    }

    /// Makes `a` and `b` the same type. False when they cannot be.
    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        self.unify_inner(a, b, true, &mut None)
    }

    // A diverging operand can stand in a value expression. Function signatures
    // describe actual callable values, so their parameter and return types unify exactly.
    fn unify_inner(
        &mut self,
        a: &Ty,
        b: &Ty,
        bottom: bool,
        deferred: &mut Option<Vec<(Ty, Ty)>>,
    ) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        if let Some(pairs) = deferred {
            // Compare projections after their sibling constraints have bound
            // the receiver. Never bind a variable to an unchecked projection.
            if (matches!(a, Ty::Assoc(..) | Ty::Var(_)) || matches!(b, Ty::Assoc(..) | Ty::Var(_)))
                && (Self::has_open_projection(&a) || Self::has_open_projection(&b))
            {
                pairs.push((a, b));
                return true;
            }
        }
        if bottom && (self.is_never(&a) || self.is_never(&b)) {
            return true;
        }
        match (&a, &b) {
            (Ty::Error, _) | (_, Ty::Error) => true,
            (Ty::Var(v), _) => self.bind(*v, b.clone()),
            (_, Ty::Var(v)) => self.bind(*v, a.clone()),
            (Ty::Named(x, xs), Ty::Named(y, ys)) => {
                if x == y && xs.len() == ys.len() {
                    let pairs: Vec<(Ty, Ty)> = xs.iter().cloned().zip(ys.iter().cloned()).collect();
                    pairs.iter().fold(true, |ok, (p, q)| {
                        self.unify_inner(p, q, bottom, deferred) && ok
                    })
                } else {
                    false
                }
            }
            (Ty::Tuple(xs), Ty::Tuple(ys)) => {
                if xs.len() != ys.len() {
                    return false;
                }
                let pairs: Vec<(Ty, Ty)> = xs.iter().cloned().zip(ys.iter().cloned()).collect();
                pairs.iter().fold(true, |ok, (p, q)| {
                    self.unify_inner(p, q, bottom, deferred) && ok
                })
            }
            (Ty::Fn(f), Ty::Fn(g)) => {
                if f.params.len() != g.params.len() {
                    return false;
                }
                // `inout` markers and effect sets are part of a function
                // type (2.11); `uses *` stands for any effects.
                let mut ok = f.star || g.star || f.effects == g.effects;
                for (p, q) in f.params.iter().zip(g.params.iter()) {
                    ok &= p.inout == q.inout;
                    ok &= self.unify_inner(&p.ty, &q.ty, false, deferred);
                }
                ok & self.unify_inner(&f.ret, &g.ret, false, deferred)
            }
            (Ty::Param(..), Ty::Param(..)) => a == b,
            // `any I[Item = A]` and `any I[Item = B]` are the same type only
            // when the bindings are (7.10).
            (Ty::Any(x, xb), Ty::Any(y, yb)) => {
                if x != y || xb.len() != yb.len() {
                    return false;
                }
                let pairs: Option<Vec<(Ty, Ty)>> = xb
                    .iter()
                    .map(|(n, t)| {
                        let (_, u) = yb.iter().find(|(m, _)| m == n)?;
                        Some((t.clone(), u.clone()))
                    })
                    .collect();
                let Some(pairs) = pairs else {
                    return false;
                };
                pairs.iter().fold(true, |ok, (p, q)| {
                    self.unify_inner(p, q, bottom, deferred) && ok
                })
            }
            (Ty::Assoc(..), _) | (_, Ty::Assoc(..)) => {
                let ra = self.where_eq(&self.resolve(&a));
                let rb = self.where_eq(&self.resolve(&b));
                // An associated type of a type still being inferred may
                // become anything. One of a type parameter is rigid: it is
                // only itself (7.6).
                let open =
                    |t: &Ty| matches!(t, Ty::Assoc(..)) && (t.has_unknowns() || t.has_error());
                match (&ra, &rb) {
                    _ if open(&ra) || open(&rb) => bottom || ra == rb,
                    (Ty::Assoc(..), Ty::Assoc(..)) => ra == rb,
                    (Ty::Assoc(..), Ty::Var(_) | Ty::Error)
                    | (Ty::Var(_) | Ty::Error, Ty::Assoc(..)) => {
                        self.unify_inner(&ra, &rb, bottom, deferred)
                    }
                    (Ty::Assoc(..), _) | (_, Ty::Assoc(..)) => false,
                    _ => self.unify_inner(&ra, &rb, bottom, deferred),
                }
            }
            _ => false,
        }
    }

    /// Checks that a value of type `found` can be used where `want` is
    /// expected, reporting E0301 at `span` if not. Values convert to
    /// `any I` when they implement `I` (7.10).
    /// `found` with the effects of `want` when both are function types and
    /// `found`'s effects are a strict subset of `want`'s (2.11).
    pub(crate) fn widened_fn(found: &Ty, want: &Ty) -> Option<Ty> {
        let (Ty::Fn(ff), Ty::Fn(wf)) = (found, want) else {
            return None;
        };
        (!ff.star && !wf.star && ff.effects != wf.effects && wf.effects.contains(ff.effects)).then(
            || {
                Ty::Fn(Arc::new(FnTy {
                    effects: wf.effects,
                    ..(**ff).clone()
                }))
            },
        )
    }

    /// `unify`, also letting a function value with fewer effects stand where
    /// one with more is expected: an `if` or `match` branch, or a list
    /// element, against the type the others or the context fix (2.11).
    pub fn unify_widening(&mut self, found: &Ty, want: &Ty) -> bool {
        let (f, w) = (self.resolve(found), self.resolve(want));
        match Self::widened_fn(&f, &w) {
            Some(widened) => self.unify(&widened, &w),
            None => self.unify(found, want),
        }
    }

    pub fn coerce(&mut self, found: &Ty, want: &Ty, span: Span) -> bool {
        let w = self.shallow(want);
        let f = self.shallow(found);
        // A conversion belongs to this use site. Binding the projection variable
        // to the destination would also convert other uses of the same value.
        if matches!(f, Ty::Var(_))
            && matches!(w, Ty::Any(..) | Ty::Fn(_))
            && self
                .pending_projections
                .iter()
                .any(|(_, _, result)| self.shallow(result) == f)
        {
            self.pending_projection_coercions.push((span, f, w));
            return true;
        }
        if self.is_never(&f) {
            return true;
        }
        if self.is_never(&w) && !matches!(f, Ty::Error) {
            self.mismatch(found, want, span);
            return false;
        }
        if let Ty::Any(i, binds) = &w {
            if !matches!(f, Ty::Any(..) | Ty::Var(_) | Ty::Error) {
                let rf = self.resolve(&f);
                if self.env().implements(&rf, *i) {
                    // The value's associated types must be the ones the
                    // `any` type fixes (7.10).
                    let mut ok = true;
                    for (name, bt) in binds.iter() {
                        // The interface that declares the associated type,
                        // which may be a super-interface of `I`.
                        let Some(owner) =
                            crate::lower::with_supers(self.db, *i)
                                .into_iter()
                                .find(|s| {
                                    crate::lower::interface_def(self.db, *s)
                                        .assoc
                                        .iter()
                                        .any(|a| a == &**name)
                                })
                        else {
                            continue;
                        };
                        let at = match self.env().assoc(&rf, owner, name) {
                            Some(at) => at,
                            // A type parameter's associated type is fixed only
                            // by a `where` clause; otherwise it is opaque.
                            None if matches!(rf, Ty::Param(..) | Ty::Assoc(..)) => {
                                self.where_eq(&Ty::Assoc(
                                    Arc::new(rf.clone()),
                                    owner,
                                    name.clone(),
                                    Default::default(),
                                ))
                            }
                            None => continue,
                        };
                        ok &= self.unify(&at, bt);
                    }
                    if ok {
                        self.rec_coercion(span, &w);
                        return true;
                    }
                    self.mismatch(found, want, span);
                    return false;
                }
            }
        }
        // A function value whose effects are a subset of the expected
        // type's converts to it (2.11).
        if let Some(widened) = Self::widened_fn(&f, &w) {
            if self.unify(&widened, &w) {
                return true;
            }
            self.mismatch(found, want, span);
            return false;
        }
        // `T` where `T?` is expected is not converted implicitly.
        if self.unify(&f, &w) {
            return true;
        }
        self.mismatch(found, want, span);
        false
    }

    pub fn mismatch(&mut self, found: &Ty, want: &Ty, span: Span) {
        let fs = self.show(found);
        let ws = self.show(want);
        let mut d = Diagnostic::error(
            "E0301",
            self.loc(span),
            format!("expected `{ws}`, found `{fs}`"),
        )
        .label(format!("this is `{fs}`"));
        let rf = self.resolve(found);
        let rw = self.resolve(want);
        // `xs.append(3)`: `append` adds a list; one element is `push` (4.8).
        if let (Some((m, mspan, arg)), Ty::Named(o, args)) = (self.method_name.clone(), &rw) {
            if m == "append"
                && arg == Some(span)
                && Some(*o) == self.b.list
                && args.len() == 1
                && self.unify_probe(&rf, &args[0])
            {
                d = d
                    .note("`append` adds every element of another list; `push` adds one element")
                    .fix_edit(Safety::Suggestion, "write `push`", self.loc(mspan), "push");
            }
        }
        if let Ty::Named(o, args) = &rw {
            if Some(*o) == self.b.option && args.len() == 1 && self.unify_probe(&rf, &args[0]) {
                d = d.note("wrap the value to make an option: `Some(...)`".to_string());
                d = d.fix(Fix {
                    message: "wrap it in `Some(...)`".into(),
                    safety: Safety::Suggestion,
                    edits: vec![
                        Edit {
                            loc: self.loc(Span::at(span.start)),
                            text: "Some(".into(),
                        },
                        Edit {
                            loc: self.loc(Span::at(span.end)),
                            text: ")".into(),
                        },
                    ],
                });
            }
        }
        if let (Ty::Named(a, _), Ty::Named(b, _)) = (&rf, &rw) {
            let fi = self.b.int_kind(*a).is_some() || self.b.is_float(*a);
            let wi = self.b.int_kind(*b).is_some() || self.b.is_float(*b);
            if fi && wi {
                let bn = self.b.display_name(self.db, *b);
                d = d.note(format!("numbers never convert implicitly; convert explicitly, for example `{bn}.from(x)` or `x.to_{}()` (2.2)", bn.to_lowercase()));
            }
        }
        self.err(d);
    }

    /// Whether `a` and `b` could unify, without binding anything.
    /// `t` replaced by the type a `where` equality fixes it to (7.6).
    pub fn where_eq(&self, t: &Ty) -> Ty {
        if let Ty::Assoc(..) = t {
            if let Some(r) = self.env().projection_equality(t) {
                return r.clone();
            }
        }
        t.clone()
    }

    fn has_open_projection(ty: &Ty) -> bool {
        let mut open = false;
        ty.walk(&mut |t| open |= matches!(t, Ty::Assoc(..)) && t.has_unknowns());
        open
    }

    pub fn unify_index_types(&mut self, a: &Ty, b: &Ty) -> bool {
        self.match_index_key(a, b, None)
    }

    pub(super) fn match_index_key(&mut self, a: &Ty, b: &Ty, unique: Option<Span>) -> bool {
        if !Self::has_open_projection(a) && !Self::has_open_projection(b) {
            return self.unify_inner(a, b, false, &mut None);
        }
        let saved = (self.vars.clone(), self.kinds.clone());
        let mut deferred = Some(Vec::new());
        let mut ok = self.unify_inner(a, b, false, &mut deferred);
        let mut pairs = deferred.unwrap_or_default();
        while ok && !pairs.is_empty() {
            let count = pairs.len();
            pairs.retain(|(a, b)| {
                let a = self.normalize(&self.resolve(a));
                let b = self.normalize(&self.resolve(b));
                if Self::has_open_projection(&a) || Self::has_open_projection(&b) {
                    return true;
                }
                ok &= self.unify_inner(&a, &b, false, &mut None);
                false
            });
            if ok && pairs.len() == count {
                // Sibling constraints have settled. Only a unique implementation
                // can leave the remaining equalities for later body inference.
                if let Some(span) = unique {
                    for (a, b) in pairs {
                        let (projection, other) = if Self::has_open_projection(&self.resolve(&a)) {
                            (a, b)
                        } else {
                            (b, a)
                        };
                        self.pending_projections.push((span, projection, other));
                    }
                    return true;
                }
                ok = false;
            }
        }
        if !ok {
            (self.vars, self.kinds) = saved;
        }
        ok
    }

    pub fn unify_probe(&mut self, a: &Ty, b: &Ty) -> bool {
        let saved = (self.vars.clone(), self.kinds.clone());
        let ok = self.unify(a, b);
        self.vars = saved.0;
        self.kinds = saved.1;
        ok
    }

    // ----- Locals -----

    pub fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    pub fn pop_scope(&mut self) {
        let Some(scope) = self.scopes.pop() else {
            return;
        };
        // W0001: a binding that is never read (3.2).
        for l in scope {
            let Some(fix) = &l.unused else { continue };
            if l.used || l.name.starts_with('_') || self.reported_unused.contains(&l.span) {
                continue;
            }
            self.reported_unused.push(l.span);
            let mut d = Diagnostic::error(
                "W0001",
                self.loc(l.span),
                format!("`{}` is never read", l.name),
            )
            .label("unused variable")
            .note(format!(
                "remove it, or name it `_{}` to keep it on purpose (3.2)",
                l.name
            ));
            if let Some(text) = fix {
                d = d.fix_edit(
                    Safety::Safe,
                    format!("rename it to `_{}`", l.name),
                    self.loc(l.span),
                    text.clone(),
                );
            }
            self.err(d);
        }
    }

    /// Replay sendability checks only for bindings that resolve to functions.
    pub fn is_callback_binding(&mut self, span: Span, ty: &Ty) -> bool {
        match self.resolve(ty) {
            Ty::Fn(_) => true,
            Ty::Var(_) | Ty::Assoc(..) if self.function_bindings.contains(&span) => true,
            Ty::Var(_) | Ty::Assoc(..) => {
                self.pending_binding_types.push((span, ty.clone()));
                false
            }
            _ => false,
        }
    }

    pub fn declare(&mut self, mut l: Local) {
        self.rec_bind(l.span, &l.ty);
        // A function value from a parameter, a pattern or a loop may hold
        // any closure; a `let` or assignment that shows which one replaces
        // this (3.8).
        if l.unsendable.is_none() && self.is_callback_binding(l.span, &l.ty) {
            l.unsendable = Some((l.name.clone(), crate::call::UNKNOWN_FN.to_string()));
        }
        if let Some(s) = self.scopes.last_mut() {
            s.push(l);
        }
    }

    pub fn depth(&self) -> usize {
        self.closures.len()
    }

    /// Finds a local, newest first: (scope index, index).
    pub fn find_local(&self, name: &str) -> Option<(usize, usize)> {
        for (si, s) in self.scopes.iter().enumerate().rev() {
            if let Some(li) = s.iter().rposition(|l| l.name == name) {
                return Some((si, li));
            }
        }
        None
    }

    pub fn local(&self, at: (usize, usize)) -> &Local {
        &self.scopes[at.0][at.1]
    }

    pub fn local_mut(&mut self, at: (usize, usize)) -> &mut Local {
        &mut self.scopes[at.0][at.1]
    }

    pub fn all_local_names(&self) -> Vec<String> {
        self.scopes
            .iter()
            .flatten()
            .map(|l| l.name.clone())
            .collect()
    }

    // ----- Effects -----

    /// What the innermost function or closure may do.
    pub fn allowed(&self) -> Option<Effects> {
        if self.closures.is_empty() {
            Some(self.effects)
        } else {
            None
        }
    }

    /// E0406: a contract that assigns or calls with `inout` changes the
    /// program it checks (9.3). Closures inside the contract may change
    /// their own locals.
    pub fn contract_mutation(&mut self, span: Span, what: &str) {
        if self.contract == Contract::None || !self.closures.is_empty() {
            return;
        }
        let d = Diagnostic::error("E0406", self.loc(span), format!("a contract cannot {what}"))
            .label("changes state")
            .note("contracts are checked at run time and must not change what the program does, so they may not assign or call with `inout` (9.3)");
        self.err(d);
    }

    /// Records that the code at `span` performs `need`, as part of calling
    /// `what`.
    pub fn perform(&mut self, need: Effects, span: Span, what: &str) {
        if need.is_empty() {
            return;
        }
        if self.contract != Contract::None {
            let d = Diagnostic::error("E0406", self.loc(span), format!("a contract cannot call `{what}`, which uses {}", need.list()))
                .label("has effects")
                .note("contracts are checked at run time and must not change what the program does, so they may only call functions without effects (9.1)");
            self.err(d);
            return;
        }
        if self.kind == BodyKind::Const && self.closures.is_empty() {
            let d = Diagnostic::error("E0405", self.loc(span), format!("a constant cannot call `{what}`, which uses {}", need.list()))
                .label("has effects")
                .note("constants are evaluated at compile time, where no effect can happen (6.11); compute the value in a function instead");
            self.err(d);
            return;
        }
        // A package's cap covers all of its code, closures included.
        if let Some(c) = self.closures.last_mut() {
            c.effects = c.effects.union(need);
            let over = c.declared.map(|d| need.minus(d)).unwrap_or(Effects::NONE);
            if !over.is_empty() {
                let list = over.list();
                let d = Diagnostic::error("E0404", self.loc(span), format!("`{what}` uses {list}, which this closure's `uses` clause does not declare"))
                    .label(format!("needs {list}"))
                    .note(format!("a closure that writes a `uses` clause performs only those effects (6.6); add {list} to it, or drop the clause to infer the effects"));
                self.err(d);
                return;
            }
            self.check_cap(need, span, what);
            return;
        }
        let missing = need.minus(self.effects);
        if !missing.is_empty() {
            self.missing_effects(missing, span, what);
            return;
        }
        self.check_cap(need, span, what);
    }

    /// E0801 and E0808: `need` exceeds the package's cap.
    fn check_cap(&mut self, need: Effects, span: Span, what: &str) {
        let Some(cap) = self.cap else {
            return;
        };
        if let Some(allow) = cap.allow {
            let over = need.minus(allow);
            if !over.is_empty() {
                let d = Diagnostic::error("E0801", self.loc(span), format!("`{what}` uses {}, which this package's `[effects] allow` does not permit", over.list()))
                    .label("not permitted for this package")
                    .note("a package's `vow.toml` caps the effects its code may use (8.9); add the effect to `[effects] allow` if the package should have it");
                self.err(d);
                return;
            }
        }
        if let Some(policy) = cap.policy {
            // Native code is not effect-checked, so reaching it counts as
            // using every effect (12.7).
            let ffi = Effects::of("ffi").unwrap_or(Effects::NONE);
            let (need, native) = if need.contains(ffi) && !ffi.is_empty() {
                (Effects::ALL, true)
            } else {
                (need, false)
            };
            let over = need.minus(policy);
            if !over.is_empty() {
                let msg = if native {
                    format!("`{what}` reaches native code, which counts as using every effect, but the `[policy]` of a package depending on this one does not permit {}", over.list())
                } else {
                    format!("`{what}` uses {}, which the `[policy]` of a package depending on this one does not permit", over.list())
                };
                let d = Diagnostic::error("E0808", self.loc(span), msg)
                    .label("not permitted for this package")
                    .note("the depending package's `[policy]` lists the effects this dependency may use (12.7); a dependency that calls native code must be allowed all nine effects; widen the policy there or remove the call");
                self.err(d);
            }
        }
    }

    fn missing_effects(&mut self, missing: Effects, span: Span, what: &str) {
        let names = missing.names();
        let list = missing.list();
        let fn_name = self.fn_name.clone();
        let mut d = Diagnostic::error(
            "E0404",
            self.loc(span),
            format!("`{what}` uses {list}, which `{fn_name}` does not declare"),
        )
        .label(format!("needs {list}"))
        .note(format!("a function performs only the effects in its `uses` clause (8.2); add {list} to the signature of `{fn_name}`"));
        if self.kind == BodyKind::Fn {
            let all = self.effects.union(missing);
            let text = all.names().join(", ");
            let (at, new) = match self.effects_span {
                Some(s) => (s, format!("uses {text}")),
                None => (Span::at(self.sig_end), format!(" uses {text}")),
            };
            d = d.fix_edit(
                Safety::Suggestion,
                format!("add `uses {}` to `{fn_name}`", names.join(", ")),
                self.loc(at),
                new,
            );
        }
        self.err(d);
    }

    pub fn module_name(&self, m: u32) -> String {
        module(self.db, m).name
    }

    pub fn is_visible(&self, vis: Vis, owner_module: u32) -> bool {
        match self.names.module {
            Some(me) => visible(self.db, vis, me, owner_module),
            None => true,
        }
    }
}

/// Text of the first IDENT token directly under `n`.
pub fn ident(n: &SyntaxNode) -> Option<SyntaxToken> {
    n.child_tokens().find(|t| t.kind() == IDENT)
}

pub fn is_expr(k: SyntaxKind) -> bool {
    matches!(
        k,
        LITERAL
            | STRING
            | PATH_EXPR
            | SELF_EXPR
            | PAREN_EXPR
            | TUPLE_EXPR
            | UNIT_EXPR
            | LIST_EXPR
            | MAP_EXPR
            | STRUCT_LIT
            | CALL_EXPR
            | INDEX_EXPR
            | FIELD_EXPR
            | METHOD_CALL_EXPR
            | TRY_EXPR
            | PREFIX_EXPR
            | BIN_EXPR
            | RANGE_EXPR
            | IF_EXPR
            | MATCH_EXPR
            | WHILE_EXPR
            | FOR_EXPR
            | LOOP_EXPR
            | BREAK_EXPR
            | CONTINUE_EXPR
            | RETURN_EXPR
            | CLOSURE_EXPR
            | SELECT_EXPR
            | BLOCK
            | LET_COND
    )
}

pub fn exprs(n: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> + '_ {
    n.children().filter(|c| is_expr(c.kind()))
}

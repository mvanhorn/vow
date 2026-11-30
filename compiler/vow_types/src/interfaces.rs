//! Implementations: which types implement which interfaces (7.3, 7.8), and
//! where a method comes from.

use std::collections::HashMap;
use std::sync::Arc;

use vow_db::{Db, Workspace};
use vow_hir::items::{file_items, item_info, ItemKind};
use vow_hir::modules::module;
use vow_hir::ItemId;

use crate::builtins::Builtins;
use crate::lower::{adt_def, impl_def, interface_def, with_supers, Bound, GenericParam, ImplDef};
use crate::ty::Ty;

/// Interpret each direct super-interface in the scope of this interface instance.
pub(crate) fn direct_super_args(
    db: &dyn Db,
    current: ItemId,
    actual: &[Ty],
    subject: &Ty,
) -> Vec<(ItemId, Vec<Ty>)> {
    interface_def(db, current)
        .supers
        .iter()
        .filter_map(|bound| {
            let Bound::Iface { iface, args, .. } = bound else {
                return None;
            };
            let args = args
                .iter()
                .map(|arg| {
                    arg.subst(&|owner, index| {
                        if owner != current {
                            return None;
                        }
                        if index == u32::MAX {
                            Some(subject.clone())
                        } else {
                            actual.get(index as usize).cloned()
                        }
                    })
                })
                .collect();
            Some((*iface, args))
        })
        .collect()
}

pub(crate) fn find_bound_args(
    db: &dyn Db,
    current: ItemId,
    actual: &[Ty],
    subject: &Ty,
    target: ItemId,
    path: &mut Vec<ItemId>,
    accept: &dyn Fn(&[Ty]) -> bool,
) -> Option<Vec<Ty>> {
    if current == target {
        return accept(actual).then(|| actual.to_vec());
    }
    if path.contains(&current) {
        return None;
    }
    path.push(current);
    let found = direct_super_args(db, current, actual, subject)
        .into_iter()
        .find_map(|(iface, args)| find_bound_args(db, iface, &args, subject, target, path, accept));
    path.pop();
    found
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct ImplIndex {
    /// Impls by the item at the head of their self type.
    pub by_head: Vec<(ItemId, Vec<ItemId>)>,
    /// Impls whose self type has no item at its head (tuples, functions,
    /// type parameters).
    pub other: Vec<ItemId>,
    /// Interface impls for a bare type parameter, `impl[T] I for T`, which
    /// apply to every head (7.4).
    pub blanket: Vec<ItemId>,
    /// Implementations of each interface, in program order.
    pub by_iface: std::collections::BTreeMap<salsa::Id, Vec<ItemId>>,
    /// Every impl, in program order.
    pub seq: Vec<ItemId>,
    /// Each impl's place in `seq`.
    pub pos: std::collections::BTreeMap<salsa::Id, usize>,
}

impl ImplIndex {
    pub fn for_head(&self, head: ItemId) -> &[ItemId] {
        self.by_head
            .iter()
            .find(|(h, _)| *h == head)
            .map(|(_, v)| v.as_slice())
            .unwrap_or(&[])
    }

    /// The impls for `head` followed by the blanket impls.
    pub fn with_blanket(&self, head: ItemId) -> Vec<ItemId> {
        let mut v = self.for_head(head).to_vec();
        v.extend(self.blanket.iter().copied());
        v
    }
}

/// Every impl of the program and the standard library.
#[salsa::tracked]
pub fn impl_index(db: &dyn Db, ws: Workspace) -> Arc<ImplIndex> {
    let mut by_head: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
    let mut order: Vec<ItemId> = Vec::new();
    let mut other = Vec::new();
    let mut blanket = Vec::new();
    let mut by_iface = std::collections::BTreeMap::<_, Vec<_>>::new();
    let mut seq = Vec::new();
    for i in 0..ws.modules(db).len() {
        let file = module(db, i as u32).file;
        for it in file_items(db, file).items.iter() {
            if it.kind != ItemKind::Impl {
                continue;
            }
            seq.push(it.id);
            let def = impl_def(db, it.id);
            if let Some((iface, _)) = &def.iface {
                by_iface
                    .entry(salsa::plumbing::AsId::as_id(iface))
                    .or_default()
                    .push(it.id);
            }
            match &def.self_ty {
                Ty::Named(h, _) => {
                    if !by_head.contains_key(h) {
                        order.push(*h);
                    }
                    by_head.entry(*h).or_default().push(it.id);
                }
                Ty::Param(..) => {
                    if def.iface.is_some() {
                        blanket.push(it.id);
                    }
                    other.push(it.id)
                }
                _ => other.push(it.id),
            }
        }
    }
    let by_head = order
        .into_iter()
        .map(|h| (h, by_head.remove(&h).unwrap_or_default()))
        .collect();
    let pos = seq
        .iter()
        .enumerate()
        .map(|(i, x)| (salsa::plumbing::AsId::as_id(x), i))
        .collect();
    Arc::new(ImplIndex {
        by_head,
        other,
        blanket,
        by_iface,
        seq,
        pos,
    })
}

/// Matches `pat`, written with the type parameters of `owner`, against `ty`,
/// binding the parameters in `subst`. Unknown parts of `ty` match anything.
pub fn match_ty(pat: &Ty, ty: &Ty, owner: ItemId, subst: &mut Vec<Option<Ty>>) -> bool {
    match_part(pat, ty, owner, subst, false)
}

fn match_part(
    pat: &Ty,
    ty: &Ty,
    owner: ItemId,
    subst: &mut Vec<Option<Ty>>,
    defer_projection: bool,
) -> bool {
    match (pat, ty) {
        // A partially known equality can supply evidence in a sibling position.
        // Never use an incomplete type as the witness for an impl parameter.
        (Ty::Param(o, _, _), _)
            if defer_projection && *o == owner && (ty.has_error() || ty.has_unknowns()) =>
        {
            true
        }
        (Ty::Param(o, i, _), _) if *o == owner => {
            let i = *i as usize;
            if subst.len() <= i {
                subst.resize(i + 1, None);
            }
            match &subst[i] {
                Some(prev) => prev.same_argument(ty) || prev.has_unknowns() || ty.has_unknowns(),
                None => {
                    subst[i] = Some(ty.clone());
                    true
                }
            }
        }
        (_, Ty::Var(_) | Ty::Error) => true,
        (Ty::Named(a, xs), Ty::Named(b, ys)) => {
            a == b
                && xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| match_part(x, y, owner, subst, defer_projection))
        }
        (Ty::Tuple(xs), Ty::Tuple(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| match_part(x, y, owner, subst, defer_projection))
        }
        (Ty::Fn(f), Ty::Fn(g)) => {
            f.effects == g.effects
                && f.star == g.star
                && f.params.len() == g.params.len()
                && f.params.iter().zip(g.params.iter()).all(|(x, y)| {
                    x.inout == y.inout && match_part(&x.ty, &y.ty, owner, subst, defer_projection)
                })
                && match_part(&f.ret, &g.ret, owner, subst, defer_projection)
        }
        (Ty::Any(a, xs), Ty::Any(b, ys)) => {
            a == b
                && xs.len() == ys.len()
                && xs.iter().all(|(name, x)| {
                    ys.iter()
                        .find(|(n, _)| n == name)
                        .is_some_and(|(_, y)| match_part(x, y, owner, subst, defer_projection))
                })
        }
        // Witness discovery may postpone a projection while binding its siblings.
        // The caller checks the full substituted pattern after inference settles.
        (Ty::Assoc(..), _) if defer_projection => true,
        (Ty::Assoc(x, a, m, xs), Ty::Assoc(y, b, n, ys)) => {
            a == b
                && m == n
                && match_part(x, y, owner, subst, defer_projection)
                && xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(x, y)| match_part(x, y, owner, subst, defer_projection))
        }
        (Ty::Param(..), Ty::Param(..)) => pat == ty,
        _ => false,
    }
}

/// What the checker knows about type parameters where a question is asked.
pub struct Env<'a> {
    pub db: &'a dyn Db,
    pub b: &'a Builtins,
    pub params: &'a [GenericParam],
    pub preds: &'a [(Ty, Bound)],
    pub eqs: &'a [(Ty, Ty)],
}

thread_local! {
    /// Types whose structural implementation is being decided, so a
    /// recursive type is assumed to implement the interface (7.8).
    static VISITING: std::cell::RefCell<Vec<(Ty, ItemId)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Interfaces the compiler derives structurally (7.8).
fn derivable(b: &Builtins, iface: ItemId) -> bool {
    [b.eq, b.ord, b.hash, b.show, b.send].contains(&Some(iface))
}

impl Env<'_> {
    pub fn fn_bound(&self, ty: &Ty) -> Option<std::sync::Arc<crate::ty::FnTy>> {
        self.params
            .iter()
            .filter(|p| &p.ty == ty)
            .flat_map(|p| &p.bounds)
            .chain(self.preds.iter().filter(|(t, _)| t == ty).map(|(_, b)| b))
            .find_map(|b| match b {
                Bound::Fn(f) => Some(f.clone()),
                _ => None,
            })
    }
    /// The interfaces a type parameter is bounded by, with what they require.
    pub fn param_bounds(&self, ty: &Ty) -> Vec<ItemId> {
        let mut out = Vec::new();
        if let Ty::Param(o, u32::MAX, _) = ty {
            out.extend(with_supers(self.db, *o));
        }
        for p in self.params.iter().filter(|p| &p.ty == ty) {
            for b in &p.bounds {
                if let Bound::Iface { iface, .. } = b {
                    out.extend(with_supers(self.db, *iface));
                }
            }
        }
        for (t, b) in self.preds {
            if t == ty {
                if let Bound::Iface { iface, .. } = b {
                    out.extend(with_supers(self.db, *iface));
                }
            }
        }
        out
    }

    pub fn implements(&self, ty: &Ty, iface: ItemId) -> bool {
        self.missing(ty, iface, 0).is_none()
    }

    /// Why `ty` does not implement `iface`: `Some("")` when it simply does
    /// not, `Some(path)` naming the part that lacks it. `None` when it does.
    pub fn missing(&self, ty: &Ty, iface: ItemId, depth: u32) -> Option<String> {
        if depth > 12 {
            return None;
        }
        let b = self.b;
        match ty {
            Ty::Var(_) | Ty::Error => None,
            Ty::Assoc(base, owner, name, _) => {
                // Not known yet: decided once the base is.
                if base.has_unknowns() || base.has_error() {
                    return None;
                }
                // A rigid associated type has the interfaces its declaration
                // and `where` clauses give it, and no others (7.6).
                let declared = crate::lower::interface_assoc_decls(self.db, *owner)
                    .iter()
                    .filter(|d| d.name.as_str() == &**name)
                    .flat_map(|d| d.bounds.iter())
                    .any(|bd| matches!(bd, Bound::Iface { iface: i, .. } if with_supers(self.db, *i).contains(&iface)));
                if declared
                    || self.param_bounds(ty).contains(&iface)
                    || self.blanket_with_args(ty, iface, &[], depth).is_some()
                {
                    None
                } else {
                    Some(String::new())
                }
            }
            // A type parameter is sendable only when bounded by `Send`
            // (3.8, 13.8).
            Ty::Param(..) => {
                if self.param_bounds(ty).contains(&iface)
                    || self.blanket_with_args(ty, iface, &[], depth).is_some()
                {
                    None
                } else {
                    Some(String::new())
                }
            }
            // `any I` implements `I`, `Show`, and `Send` when `I` requires
            // it (7.10).
            Ty::Any(i, _) => {
                if with_supers(self.db, *i).contains(&iface) || Some(iface) == b.show {
                    None
                } else {
                    Some(String::new())
                }
            }
            // A function type says nothing about what its closures
            // capture, so it is not `Send`; a closure whose captures the
            // checker can see is judged by them instead (3.8).
            Ty::Fn(_) => {
                if Some(iface) == b.show {
                    None
                } else {
                    Some(String::new())
                }
            }
            Ty::Tuple(xs) => {
                if !derivable(b, iface) {
                    return Some(String::new());
                }
                for (i, x) in xs.iter().enumerate() {
                    if let Some(m) = self.missing(x, iface, depth + 1) {
                        return Some(if m.is_empty() {
                            format!(".{i}")
                        } else {
                            format!(".{i}{m}")
                        });
                    }
                }
                None
            }
            Ty::Named(head, args) => {
                if Some(*head) == b.never {
                    return None;
                }
                if self.explicit_impl(*head, args, iface, depth).is_some() {
                    return None;
                }
                if !derivable(b, iface) {
                    return Some(String::new());
                }
                let key = (ty.clone(), iface);
                if VISITING.with(|v| v.borrow().contains(&key)) {
                    return None;
                }
                VISITING.with(|v| v.borrow_mut().push(key.clone()));
                let r = self.structural(*head, args, iface, depth);
                VISITING.with(|v| {
                    let mut v = v.borrow_mut();
                    if let Some(i) = v.iter().rposition(|k| *k == key) {
                        v.remove(i);
                    }
                });
                r
            }
        }
    }

    /// An impl of `iface` for `head[args]`, with its bounds satisfied.
    pub fn explicit_impl(
        &self,
        head: ItemId,
        args: &[Ty],
        iface: ItemId,
        depth: u32,
    ) -> Option<(ItemId, Vec<Option<Ty>>)> {
        let idx = impl_index(self.db, Workspace::get(self.db));
        let ty = Ty::Named(head, args.into());
        for imp in idx.with_blanket(head) {
            let d = impl_def(self.db, imp);
            let Some((i, _)) = &d.iface else { continue };
            if !with_supers(self.db, *i).contains(&iface)
                || (*i != iface && !self.implements_direct(*i, iface))
            {
                continue;
            }
            let mut subst = Vec::new();
            if !match_ty(&d.self_ty, &ty, imp, &mut subst) {
                continue;
            }
            if self.bounds_hold(imp, d, &mut subst, depth) {
                return Some((imp, subst));
            }
        }
        None
    }

    /// Whether `ty` implements `iface` with the interface arguments `args`
    /// (7.6). Arguments that are not fully known are taken to match.
    pub fn implements_with_args(&self, ty: &Ty, iface: ItemId, args: &[Ty]) -> bool {
        self.implements_with_args_at(ty, iface, args, 0)
    }

    fn implements_with_args_at(&self, ty: &Ty, iface: ItemId, args: &[Ty], depth: u32) -> bool {
        if depth > 12 {
            return false;
        }
        if args.is_empty() {
            return self.missing(ty, iface, depth).is_none();
        }
        if !matches!(ty, Ty::Named(..) | Ty::Tuple(..) | Ty::Fn(_)) {
            if let Ty::Param(owner, u32::MAX, _) = ty {
                let actual: Vec<_> = interface_def(self.db, *owner)
                    .generics
                    .params
                    .iter()
                    .map(|p| p.ty.clone())
                    .collect();
                if self.bound_has_args(*owner, &actual, ty, (iface, args), &mut Vec::new(), depth) {
                    return true;
                }
            }
            let declared = match ty {
                Ty::Assoc(_, owner, name, _) => {
                    crate::lower::interface_assoc_decls(self.db, *owner)
                        .iter()
                        .find(|d| d.name.as_str() == name.as_ref())
                        .map(|d| d.bounds.as_slice())
                        .unwrap_or_default()
                }
                _ => &[],
            };
            if let Ty::Assoc(base, owner, _, _) = ty {
                // Interpret the declaration in the projected receiver's scope.
                // For S: Source[Int], Source[A]'s Read[A] means Read[Int].
                for bound in self
                    .params
                    .iter()
                    .filter(|p| &p.ty == base.as_ref())
                    .flat_map(|p| &p.bounds)
                    .chain(
                        self.preds
                            .iter()
                            .filter(|(t, _)| t == base.as_ref())
                            .map(|(_, b)| b),
                    )
                {
                    let Bound::Iface {
                        iface: source,
                        args: inputs,
                        ..
                    } = bound
                    else {
                        continue;
                    };
                    if find_bound_args(
                        self.db,
                        *source,
                        inputs,
                        base,
                        *owner,
                        &mut Vec::new(),
                        &|inputs| {
                            declared.iter().any(|requirement| {
                                let Bound::Iface {
                                    iface: required,
                                    args: declared_args,
                                    ..
                                } = requirement
                                else {
                                    return false;
                                };
                                let actual: Vec<_> = declared_args
                                    .iter()
                                    .map(|arg| {
                                        arg.subst(&|id, index| {
                                            if id != *owner {
                                                return None;
                                            }
                                            if index == u32::MAX {
                                                Some(base.as_ref().clone())
                                            } else {
                                                inputs.get(index as usize).cloned()
                                            }
                                        })
                                    })
                                    .collect();
                                self.bound_has_args(
                                    *required,
                                    &actual,
                                    ty,
                                    (iface, args),
                                    &mut Vec::new(),
                                    depth,
                                )
                            })
                        },
                    )
                    .is_some()
                    {
                        return true;
                    }
                }
            }
            let declared_match = self
                .params
                .iter()
                .filter(|p| &p.ty == ty)
                .flat_map(|p| &p.bounds)
                .chain(self.preds.iter().filter(|(t, _)| t == ty).map(|(_, b)| b))
                .chain(declared)
                .any(|bound| match bound {
                    Bound::Iface {
                        iface: i,
                        args: actual,
                        ..
                    } => self.bound_has_args(*i, actual, ty, (iface, args), &mut Vec::new(), depth),
                    Bound::Fn(_) => false,
                });
            return declared_match
                || (matches!(ty, Ty::Param(..) | Ty::Assoc(..))
                    && self.blanket_with_args(ty, iface, args, depth).is_some());
        }
        self.impl_with_args(ty, iface, args, depth).is_some()
    }

    pub fn impl_with_args(
        &self,
        ty: &Ty,
        iface: ItemId,
        args: &[Ty],
        depth: u32,
    ) -> Option<(ItemId, Vec<Option<Ty>>)> {
        let idx = impl_index(self.db, Workspace::get(self.db));
        match ty {
            Ty::Named(head, _) => self.match_impl_args(
                idx.with_blanket(*head).into_iter(),
                ty,
                (iface, iface),
                args,
                depth,
            ),
            Ty::Tuple(_) | Ty::Fn(_) => {
                self.match_impl_args(idx.other.iter().copied(), ty, (iface, iface), args, depth)
            }
            Ty::Param(..) | Ty::Assoc(..) => self.blanket_with_args(ty, iface, args, depth),
            _ => None,
        }
    }

    pub(crate) fn selected_assoc(
        &self,
        ty: &Ty,
        iface: ItemId,
        args: &[Ty],
        name: &str,
        depth: u32,
    ) -> Option<Ty> {
        let (imp, values) = self.impl_with_args(ty, iface, args, depth)?;
        impl_def(self.db, imp)
            .assoc
            .iter()
            .find(|(n, _)| n.as_ref() == name)
            .map(|(_, ty)| inst(ty, imp, &values))
    }

    pub(crate) fn blanket_with_args(
        &self,
        ty: &Ty,
        iface: ItemId,
        args: &[Ty],
        depth: u32,
    ) -> Option<(ItemId, Vec<Option<Ty>>)> {
        let idx = impl_index(self.db, Workspace::get(self.db));
        self.match_impl_args(idx.blanket.iter().copied(), ty, (iface, iface), args, depth)
    }

    /// The selected qualifier must provide the same parent interface arguments
    /// as the method call. Another implementation of the parent is insufficient.
    pub fn implements_through(
        &self,
        ty: &Ty,
        qualifier: ItemId,
        owner: ItemId,
        args: &[Ty],
    ) -> bool {
        if let Ty::Named(head, _) = ty {
            let idx = impl_index(self.db, Workspace::get(self.db));
            return self
                .match_impl_args(
                    idx.with_blanket(*head).into_iter(),
                    ty,
                    (qualifier, owner),
                    args,
                    0,
                )
                .is_some();
        }
        let follows = |iface, inputs: &[Ty]| {
            find_bound_args(
                self.db,
                iface,
                inputs,
                ty,
                qualifier,
                &mut Vec::new(),
                &|qual_args| {
                    self.bound_has_args(qualifier, qual_args, ty, (owner, args), &mut Vec::new(), 0)
                },
            )
            .is_some()
        };
        if let Ty::Param(i, u32::MAX, _) = ty {
            let inputs: Vec<_> = interface_def(self.db, *i)
                .generics
                .params
                .iter()
                .map(|p| p.ty.clone())
                .collect();
            if follows(*i, &inputs) {
                return true;
            }
        }
        if let Ty::Any(i, _) = ty {
            return follows(*i, &[]);
        }
        self.params
            .iter()
            .filter(|p| &p.ty == ty)
            .flat_map(|p| &p.bounds)
            .chain(self.preds.iter().filter(|(t, _)| t == ty).map(|(_, b)| b))
            .any(|bd| matches!(bd, Bound::Iface { iface, args, .. } if follows(*iface, args)))
    }

    fn match_impl_args(
        &self,
        mut candidates: impl Iterator<Item = ItemId>,
        ty: &Ty,
        interfaces: (ItemId, ItemId),
        args: &[Ty],
        depth: u32,
    ) -> Option<(ItemId, Vec<Option<Ty>>)> {
        let (iface, owner) = interfaces;
        candidates.find_map(|imp| {
            let d = impl_def(self.db, imp);
            let (i, iargs) = d.iface.as_ref()?;
            let mut subst = Vec::new();
            if *i != iface || !match_ty(&d.self_ty, ty, imp, &mut subst) {
                return None;
            }
            let inherited;
            let iargs = if owner == iface {
                iargs
            } else {
                inherited =
                    find_bound_args(self.db, iface, iargs, ty, owner, &mut Vec::new(), &|_| true)?;
                &inherited
            };
            if depth > 12 || iargs.len() != args.len() {
                return None;
            }
            // Interface arguments and associated equalities can each supply a
            // parameter required by the other. Match until no new witness appears.
            loop {
                let before = subst.iter().flatten().count();
                for (pattern, actual) in iargs.iter().zip(args) {
                    self.infer_pattern(imp, pattern, actual, &mut subst, depth);
                }
                if subst.iter().flatten().count() < d.generics.params.len() {
                    self.infer_bound_arguments(imp, d, &mut subst, depth);
                }
                let after = subst.iter().flatten().count();
                if after == before || after == d.generics.params.len() {
                    break;
                }
            }
            (iargs.iter().zip(args).all(|(p, t)| {
                self.resolve_projections(&inst(p, imp, &subst), depth)
                    .same_argument(&self.resolve_projections(t, depth))
            }) && self.bounds_hold(imp, d, &mut subst, depth))
            .then_some((imp, subst))
        })
    }

    fn bound_has_args(
        &self,
        current: ItemId,
        actual: &[Ty],
        subject: &Ty,
        required: (ItemId, &[Ty]),
        path: &mut Vec<ItemId>,
        depth: u32,
    ) -> bool {
        let (target, expected) = required;
        find_bound_args(self.db, current, actual, subject, target, path, &|actual| {
            actual.len() == expected.len()
                && actual.iter().zip(expected).all(|(a, b)| {
                    self.resolve_projections(a, depth)
                        .same_argument(&self.resolve_projections(b, depth))
                })
        })
        .is_some()
    }

    fn infer_pattern(
        &self,
        imp: ItemId,
        pattern: &Ty,
        actual: &Ty,
        subst: &mut Vec<Option<Ty>>,
        depth: u32,
    ) {
        let partially_bound = pattern.subst(&|owner, i| {
            (owner == imp)
                .then(|| subst.get(i as usize).cloned().flatten())
                .flatten()
        });
        // Matching projections preserve a known witness even when normalization
        // would erase it. The complete arguments and bounds are checked afterward.
        let mut has_projection = false;
        actual.walk(&mut |ty| has_projection |= matches!(ty, Ty::Assoc(..)));
        if has_projection && !actual.has_unknowns() && !actual.has_error() {
            let mut symbolic = subst.clone();
            if match_ty(&partially_bound, actual, imp, &mut symbolic) {
                *subst = symbolic;
                return;
            }
        }
        let pattern = self.resolve_projections(&partially_bound, depth);
        let actual = self.resolve_projections(actual, depth);
        let mut trial = subst.clone();
        if match_part(&pattern, &actual, imp, &mut trial, true) {
            *subst = trial;
        }
    }

    pub(crate) fn bound_projection(
        &self,
        subject: &Ty,
        iface: ItemId,
        args: &[Ty],
        name: &str,
    ) -> Option<Ty> {
        let owner = with_supers(self.db, iface)
            .into_iter()
            .find(|i| interface_def(self.db, *i).assoc.iter().any(|n| n == name))?;
        let inputs = find_bound_args(
            self.db,
            iface,
            args,
            subject,
            owner,
            &mut Vec::new(),
            &|_| true,
        )?;
        Some(Ty::Assoc(
            subject.clone().into(),
            owner,
            name.into(),
            inputs.into(),
        ))
    }

    /// An associated equality can be the only witness for an impl parameter,
    /// as in `impl[T: Source[Item = U], U: Tag] Outer for Boxed[T]`.
    fn infer_bound_arguments(
        &self,
        imp: ItemId,
        d: &ImplDef,
        subst: &mut Vec<Option<Ty>>,
        depth: u32,
    ) {
        let mut pairs = d.generics.eqs.clone();
        for (subject, bound) in d
            .generics
            .params
            .iter()
            .flat_map(|p| p.bounds.iter().map(move |b| (&p.ty, b)))
            .chain(d.generics.preds.iter().map(|(ty, b)| (ty, b)))
        {
            let Bound::Iface { iface, args, assoc } = bound else {
                continue;
            };
            for (name, binding) in assoc {
                let Some(projection) = self.bound_projection(subject, *iface, args, name) else {
                    continue;
                };
                pairs.push((projection, binding.clone()));
            }
        }
        loop {
            let before = subst.iter().flatten().count();
            for (lhs, rhs) in &pairs {
                for (source, pattern) in [(lhs, rhs), (rhs, lhs)] {
                    let source = self.resolve_projections(&inst(source, imp, subst), depth + 1);
                    self.infer_pattern(imp, pattern, &source, subst, depth + 1);
                }
            }
            if subst.iter().flatten().count() == before {
                break;
            }
        }
    }

    /// Whether the impl's type parameters, bound to `subst` by matching its
    /// self type, satisfy the impl's bounds.
    fn bounds_hold(
        &self,
        imp: ItemId,
        d: &ImplDef,
        subst: &mut Vec<Option<Ty>>,
        depth: u32,
    ) -> bool {
        self.check_impl_bounds(imp, d, subst, depth, false)
    }

    // Method-name discovery can defer parameters supplied only by interface
    // arguments. Selecting the implementation after checking a call is strict.
    fn check_impl_bounds(
        &self,
        imp: ItemId,
        d: &ImplDef,
        subst: &mut Vec<Option<Ty>>,
        depth: u32,
        discover: bool,
    ) -> bool {
        if depth > 12 {
            return false;
        }
        if (0..d.generics.params.len()).any(|k| subst.get(k).is_none_or(Option::is_none)) {
            self.infer_bound_arguments(imp, d, subst, depth);
        }
        let mut deferred = Vec::new();
        if discover {
            if let Some((_, inputs)) = &d.iface {
                for input in inputs {
                    input.walk(&mut |t| {
                        if let Ty::Param(o, k, _) = t {
                            if *o == imp && subst.get(*k as usize).is_none_or(Option::is_none) {
                                deferred.push(*k as usize);
                            }
                        }
                    });
                }
            }
        }
        let pending = |t: &Ty| {
            let mut found = false;
            if !deferred.is_empty() {
                t.walk(&mut |part| {
                    if let Ty::Param(o, k, _) = part {
                        found |= *o == imp && deferred.contains(&(*k as usize));
                    }
                });
            }
            found
        };
        let resolved = |ty: &Ty| self.resolve_projections(&inst(ty, imp, subst), depth);
        let holds = |arg: &Ty, bd: &Bound| match bd {
            Bound::Iface { iface, args, assoc } => {
                if args.iter().any(&pending) {
                    return true;
                }
                let args: Vec<_> = args.iter().map(resolved).collect();
                self.implements_with_args_at(arg, *iface, &args, depth + 1)
                    && assoc.iter().all(|(name, expected)| {
                        pending(expected)
                            || self.bound_projection(arg, *iface, &args, name).is_some_and(
                                |projection| {
                                    let actual = self.resolve_projections(&projection, depth + 1);
                                    !actual.has_error() && actual.same_argument(&resolved(expected))
                                },
                            )
                    })
            }
            Bound::Fn(required) => {
                if pending(&Ty::Fn(required.clone())) {
                    return true;
                }
                let want = inst(&Ty::Fn(required.clone()), imp, subst);
                let found = self
                    .fn_bound(arg)
                    .map(Ty::Fn)
                    .unwrap_or_else(|| arg.clone());
                let (Ty::Fn(actual), Ty::Fn(expected)) = (&found, &want) else {
                    return false;
                };
                let same = |a: &Ty, b: &Ty| {
                    self.resolve_projections(a, depth)
                        .same_argument(&self.resolve_projections(b, depth))
                };
                same(&actual.ret, &expected.ret)
                    && actual.params.len() == expected.params.len()
                    && actual
                        .params
                        .iter()
                        .zip(&expected.params)
                        .all(|(a, b)| a.inout == b.inout && same(&a.ty, &b.ty))
            }
        };
        d.generics.params.iter().enumerate().all(|(k, gp)| {
            deferred.contains(&k)
                || subst.get(k).and_then(Option::as_ref).is_some_and(|arg| {
                    let arg = self.resolve_projections(arg, depth);
                    !arg.has_error() && gp.bounds.iter().all(|bd| holds(&arg, bd))
                })
        }) && d.generics.preds.iter().all(|(ty, bd)| {
            let subject = resolved(ty);
            pending(ty) || (!subject.has_error() && holds(&subject, bd))
        }) && d
            .generics
            .eqs
            .iter()
            .all(|(a, b)| pending(a) || pending(b) || resolved(a).same_argument(&resolved(b)))
    }

    /// Orient a declared equality toward its non-projection side. Between
    /// two projections retain the declared direction to avoid a rewrite cycle.
    pub(crate) fn projection_equality(&self, projection: &Ty) -> Option<&Ty> {
        self.eqs.iter().find_map(|(lhs, rhs)| {
            if lhs == projection {
                Some(rhs)
            } else if rhs == projection && !matches!(lhs, Ty::Assoc(..)) {
                Some(lhs)
            } else {
                None
            }
        })
    }

    fn resolve_projections(&self, ty: &Ty, depth: u32) -> Ty {
        if depth >= 64 {
            return ty.clone();
        }
        let ty = ty.map_children(|child| self.resolve_projections(child, depth + 1));
        if let Ty::Assoc(base, iface, name, args) = &ty {
            if let Some(resolved) = self
                .projected_assoc(base, *iface, name, args, depth + 1)
                .or_else(|| self.projection_equality(&ty).cloned())
            {
                if resolved != ty {
                    return self.resolve_projections(&resolved, depth + 1);
                }
            }
        }
        ty
    }

    fn implements_direct(&self, _i: ItemId, _iface: ItemId) -> bool {
        // An impl of `Ord` makes the type `Eq` only if `Eq` is also
        // implemented; the requirement is checked where the impl is.
        false
    }

    fn structural(&self, head: ItemId, args: &[Ty], iface: ItemId, depth: u32) -> Option<String> {
        let b = self.b;
        let kind = item_info(self.db, head).clone().map(|i| i.kind);
        // Built-in containers implement them when their parts do.
        let std = Some(head) == b.option
            || Some(head) == b.result
            || Some(head) == b.list
            || Some(head) == b.set
            || Some(head) == b.map
            || Some(head) == b.range;
        if std {
            if Some(head) == b.map && Some(iface) == b.ord {
                return Some(String::new());
            }
            for a in args {
                if let Some(m) = self.missing(a, iface, depth + 1) {
                    return Some(m);
                }
            }
            return None;
        }
        match kind {
            Some(ItemKind::Struct) | Some(ItemKind::Enum) => {
                let is_std = vow_hir::items::is_std_path(head.file(self.db).path(self.db));
                // Plain data in the standard library (`FsError`) derives
                // the structural interfaces like user types do.
                let derivable = [b.send, b.eq, b.hash, b.show].contains(&Some(iface));
                if is_std && !derivable {
                    // Standard types declare what they implement.
                    return if Some(iface) == b.show {
                        None
                    } else {
                        Some(String::new())
                    };
                }
                let def = adt_def(self.db, head);
                let sub = |t: &Ty| {
                    t.subst(&|o, i| {
                        if o == head {
                            args.get(i as usize).cloned()
                        } else {
                            None
                        }
                    })
                };
                for f in &def.fields {
                    let t = sub(&f.ty);
                    if matches!(&t, Ty::Named(h, _) if *h == head) {
                        continue;
                    }
                    if let Some(m) = self.missing(&t, iface, depth + 1) {
                        return Some(if m.is_empty() {
                            format!(".{}", f.name)
                        } else {
                            format!(".{}{m}", f.name)
                        });
                    }
                }
                for v in &def.variants {
                    for t in &v.fields {
                        let t = sub(t);
                        if matches!(&t, Ty::Named(h, _) if *h == head) {
                            continue;
                        }
                        if let Some(m) = self.missing(&t, iface, depth + 1) {
                            return Some(if m.is_empty() {
                                format!(" ({})", v.name)
                            } else {
                                m
                            });
                        }
                    }
                }
                None
            }
            Some(ItemKind::Handle) => {
                // `@sendable` declares a handle safe to move between tasks.
                let sendable =
                    Some(iface) == b.send && crate::lower::has_attribute(self.db, head, "sendable");
                if Some(iface) == b.show || sendable {
                    None
                } else {
                    Some(String::new())
                }
            }
            _ => {
                // Opaque standard types are sendable unless they are tied to
                // one task.
                if (Some(iface) == b.send && Some(head) != b.scope) || Some(iface) == b.show {
                    None
                } else {
                    Some(String::new())
                }
            }
        }
    }
}

/// Where a method was found.
#[derive(Clone, Debug)]
pub struct MethodRef {
    pub item: ItemId,
    /// The impl or interface it belongs to.
    pub owner: ItemId,
    /// Arguments for the owner's type parameters.
    pub owner_args: Vec<Ty>,
    /// What `Self` means for this call.
    pub self_ty: Ty,
}

impl Env<'_> {
    /// Key, output and method from each applicable Index implementation.
    pub fn index_methods(&self, ty: &Ty) -> Vec<(Ty, Ty, MethodRef)> {
        let (Ty::Named(head, _), Some(index)) = (ty, self.b.index) else {
            return Vec::new();
        };
        let mut candidates = Vec::new();
        for imp in impl_index(self.db, Workspace::get(self.db)).with_blanket(*head) {
            let d = impl_def(self.db, imp);
            let Some((iface, keys)) = &d.iface else {
                continue;
            };
            if *iface != index {
                continue;
            }
            if let (Some(key), Some((_, output)), Some((_, item))) = (
                keys.first(),
                d.assoc.iter().find(|(n, _)| n.as_ref() == "Output"),
                d.methods.iter().find(|(n, _)| n == "index"),
            ) {
                candidates.push((
                    key.clone(),
                    output.clone(),
                    MethodRef {
                        item: *item,
                        owner: imp,
                        owner_args: Vec::new(),
                        self_ty: ty.clone(),
                    },
                ));
            }
        }
        candidates
    }

    /// Finds `name` on `ty`: inherent methods first, then interface methods.
    /// `assoc` also finds functions without `self`.
    pub fn method(&self, ty: &Ty, name: &str) -> Option<MethodRef> {
        let b = self.b;
        match ty {
            Ty::Param(..) => {
                for i in self.param_bounds(ty) {
                    if let Some(m) = iface_method(self.db, i, name) {
                        return Some(MethodRef {
                            item: m,
                            owner: i,
                            owner_args: self
                                .params
                                .iter()
                                .filter(|p| &p.ty == ty)
                                .flat_map(|p| &p.bounds)
                                .chain(self.preds.iter().filter(|(t, _)| t == ty).map(|(_, b)| b))
                                .find_map(|b| match b {
                                    Bound::Iface { iface, args, .. } => find_bound_args(
                                        self.db,
                                        *iface,
                                        args,
                                        ty,
                                        i,
                                        &mut Vec::new(),
                                        &|_| true,
                                    ),
                                    _ => None,
                                })
                                .or_else(|| {
                                    let Ty::Param(owner, u32::MAX, _) = ty else {
                                        return None;
                                    };
                                    let args: Vec<_> = interface_def(self.db, *owner)
                                        .generics
                                        .params
                                        .iter()
                                        .map(|p| p.ty.clone())
                                        .collect();
                                    find_bound_args(
                                        self.db,
                                        *owner,
                                        &args,
                                        ty,
                                        i,
                                        &mut Vec::new(),
                                        &|_| true,
                                    )
                                })?,
                            self_ty: ty.clone(),
                        });
                    }
                }
                self.derived_method(ty, name)
            }
            Ty::Any(i, _) => {
                for i in with_supers(self.db, *i) {
                    if let Some(m) = iface_method(self.db, i, name) {
                        return Some(MethodRef {
                            item: m,
                            owner: i,
                            owner_args: Vec::new(),
                            self_ty: ty.clone(),
                        });
                    }
                }
                None
            }
            Ty::Named(head, args) => {
                let idx = impl_index(self.db, Workspace::get(self.db));
                let mut heads = vec![*head];
                if b.int_kind(*head).is_some() {
                    heads.extend(b.int);
                }
                if b.is_float(*head) {
                    heads.extend(b.float);
                }
                if let Some(ffi_int) = self.ffi_int_head(*head) {
                    heads.push(ffi_int);
                }
                // Inherent impls.
                for h in &heads {
                    for &imp in idx.for_head(*h) {
                        let d = impl_def(self.db, imp);
                        if d.iface.is_some() {
                            continue;
                        }
                        let mut subst = Vec::new();
                        // Preserve method lookup during recovery from an invalid receiver type.
                        if (*h != *head || match_ty(&d.self_ty, ty, imp, &mut subst))
                            && (ty.has_error() || self.bounds_hold(imp, d, &mut subst, 0))
                        {
                            if let Some(m) = self.in_impl(imp, d, ty, &subst, name) {
                                return Some(m);
                            }
                        }
                    }
                }
                // Interface impls, with the interface's default methods.
                for imp in idx.with_blanket(*head) {
                    let d = impl_def(self.db, imp);
                    let Some((iface, iargs)) = &d.iface else {
                        continue;
                    };
                    let mut subst = Vec::new();
                    if !match_ty(&d.self_ty, ty, imp, &mut subst) {
                        continue;
                    }
                    // An impl whose bounds `ty` does not meet provides
                    // nothing, as in `method_ifaces`.
                    if !self.bounds_hold(imp, d, &mut subst, 0) {
                        continue;
                    }
                    if let Some(m) = self.in_impl(imp, d, ty, &subst, name) {
                        return Some(m);
                    }
                    for i in with_supers(self.db, *iface) {
                        if let Some(m) = iface_method(self.db, i, name) {
                            let inputs: Vec<_> =
                                iargs.iter().map(|t| inst(t, imp, &subst)).collect();
                            let Some(owner_args) = find_bound_args(
                                self.db,
                                *iface,
                                &inputs,
                                ty,
                                i,
                                &mut Vec::new(),
                                &|_| true,
                            ) else {
                                continue;
                            };
                            return Some(MethodRef {
                                item: m,
                                owner: i,
                                owner_args,
                                self_ty: ty.clone(),
                            });
                        }
                    }
                }
                let _ = args;
                self.derived_method(ty, name)
            }
            Ty::Tuple(_) | Ty::Fn(_) => self.derived_method(ty, name),
            _ => None,
        }
    }

    /// The interfaces whose implementations for `ty` provide a method
    /// `name`, when `ty` has no method of that name of its own (4.8).
    pub fn method_ifaces(&self, ty: &Ty, name: &str) -> Vec<ItemId> {
        if matches!(ty, Ty::Param(..) | Ty::Any(..)) {
            let bounds = match ty {
                Ty::Any(iface, _) => with_supers(self.db, *iface),
                _ => self.param_bounds(ty),
            };
            let mut providers = Vec::new();
            for iface in bounds {
                if !providers.contains(&iface) && iface_method(self.db, iface, name).is_some() {
                    providers.push(iface);
                }
            }
            return providers;
        }
        let Ty::Named(head, _) = ty else {
            return Vec::new();
        };
        let idx = impl_index(self.db, Workspace::get(self.db));
        let mut out = Vec::new();
        for imp in idx.with_blanket(*head) {
            let d = impl_def(self.db, imp);
            let mut subst = Vec::new();
            if !match_ty(&d.self_ty, ty, imp, &mut subst) {
                continue;
            }
            // An impl whose bounds `ty` does not meet provides nothing.
            if d.iface.is_some() && !self.check_impl_bounds(imp, d, &mut subst, 0, true) {
                continue;
            }
            match &d.iface {
                None if d.methods.iter().any(|(n, _)| n == name) => return Vec::new(),
                None => {}
                Some((iface, _)) => {
                    if let Some(i) = with_supers(self.db, *iface)
                        .into_iter()
                        .find(|i| iface_method(self.db, *i, name).is_some())
                    {
                        if !out.contains(&i) {
                            out.push(i);
                        }
                    }
                }
            }
        }
        out
    }

    /// Methods of the structurally derived interfaces, such as `to_str`.
    fn derived_method(&self, ty: &Ty, name: &str) -> Option<MethodRef> {
        let b = self.b;
        for i in [b.show, b.eq, b.ord, b.hash].into_iter().flatten() {
            if let Some(m) = iface_method(self.db, i, name) {
                if self.implements(ty, i) {
                    return Some(MethodRef {
                        item: m,
                        owner: i,
                        owner_args: Vec::new(),
                        self_ty: ty.clone(),
                    });
                }
            }
        }
        None
    }

    fn in_impl(
        &self,
        imp: ItemId,
        d: &crate::lower::ImplDef,
        ty: &Ty,
        subst: &[Option<Ty>],
        name: &str,
    ) -> Option<MethodRef> {
        let (_, m) = d
            .methods
            .iter()
            .chain(d.consts.iter())
            .find(|(n, _)| n == name)?;
        let owner_args = (0..d.generics.params.len())
            .map(|k| subst.get(k).cloned().flatten().unwrap_or(Ty::Error))
            .collect();
        Some(MethodRef {
            item: *m,
            owner: imp,
            owner_args,
            self_ty: ty.clone(),
        })
    }

    /// The `ffi` integer types share the methods of `Int`.
    fn ffi_int_head(&self, head: ItemId) -> Option<ItemId> {
        if is_ffi_int(self.db, self.b, head) {
            self.b.int
        } else {
            None
        }
    }

    /// The type bound to `name` by `ty`'s implementation of `iface`.
    pub fn projected_assoc(
        &self,
        base: &Ty,
        iface: ItemId,
        name: &str,
        args: &[Ty],
        depth: u32,
    ) -> Option<Ty> {
        if depth > 12 {
            return None;
        }
        if !args.is_empty() && matches!(base, Ty::Named(..) | Ty::Tuple(..) | Ty::Fn(_)) {
            if base.has_unknowns() || args.iter().any(Ty::has_unknowns) {
                return None;
            }
            return self.selected_assoc(base, iface, args, name, depth);
        }
        if !args.is_empty() && matches!(base, Ty::Param(..) | Ty::Assoc(..)) {
            return self
                .params
                .iter()
                .filter(|p| &p.ty == base)
                .flat_map(|p| &p.bounds)
                .chain(self.preds.iter().filter(|(t, _)| t == base).map(|(_, b)| b))
                .find_map(|bound| {
                    let Bound::Iface {
                        iface: declared,
                        args: inputs,
                        assoc,
                        ..
                    } = bound
                    else {
                        return None;
                    };
                    if !self.bound_has_args(
                        *declared,
                        inputs,
                        base,
                        (iface, args),
                        &mut Vec::new(),
                        depth + 1,
                    ) {
                        return None;
                    }
                    assoc
                        .iter()
                        .find(|(n, _)| n.as_ref() == name)
                        .map(|(_, t)| t.clone())
                })
                .or_else(|| self.selected_assoc(base, iface, args, name, depth + 1));
        }
        self.assoc_at(base, iface, name, depth)
    }

    pub fn assoc(&self, ty: &Ty, iface: ItemId, name: &str) -> Option<Ty> {
        self.assoc_at(ty, iface, name, 0)
    }

    fn assoc_at(&self, ty: &Ty, iface: ItemId, name: &str, depth: u32) -> Option<Ty> {
        match ty {
            Ty::Named(head, _) => {
                let idx = impl_index(self.db, Workspace::get(self.db));
                for imp in idx.with_blanket(*head) {
                    let d = impl_def(self.db, imp);
                    let Some((i, _)) = &d.iface else { continue };
                    if !with_supers(self.db, *i).contains(&iface) && *i != iface {
                        continue;
                    }
                    let mut subst = Vec::new();
                    if !match_ty(&d.self_ty, ty, imp, &mut subst)
                        || !self.bounds_hold(imp, d, &mut subst, depth)
                    {
                        continue;
                    }
                    // Matching tolerates unknowns for candidate discovery. A
                    // projection may use a generic impl that preserves those
                    // variables, but cannot assume a concrete specialization.
                    if ty.has_unknowns() && !inst(&d.self_ty, imp, &subst).same_argument(ty) {
                        return None;
                    }
                    if let Some((_, t)) = d.assoc.iter().find(|(n, _)| &**n == name) {
                        return Some(inst(t, imp, &subst));
                    }
                }
                None
            }
            Ty::Any(_, binds) => binds
                .iter()
                .find(|(n, _)| &**n == name)
                .map(|(_, t)| t.clone()),
            Ty::Param(..) | Ty::Assoc(..) => self
                .params
                .iter()
                .filter(|p| &p.ty == ty)
                .flat_map(|p| &p.bounds)
                .chain(self.preds.iter().filter(|(t, _)| t == ty).map(|(_, b)| b))
                .find_map(|bound| match bound {
                    Bound::Iface {
                        iface: i, assoc, ..
                    } if with_supers(self.db, *i).contains(&iface) => assoc
                        .iter()
                        .find(|(n, _)| n.as_ref() == name)
                        .map(|(_, t)| t.clone()),
                    _ => None,
                }),
            _ => None,
        }
    }
}

/// `t` with the owner's parameters replaced by what was matched.
pub fn inst(t: &Ty, owner: ItemId, subst: &[Option<Ty>]) -> Ty {
    t.subst(&|o, i| {
        if o == owner {
            subst.get(i as usize).cloned().flatten().or(Some(Ty::Error))
        } else {
            None
        }
    })
}

/// A method declared in an interface body.
pub fn iface_method(db: &dyn Db, iface: ItemId, name: &str) -> Option<ItemId> {
    interface_def(db, iface)
        .methods
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, m)| *m)
}

pub fn is_ffi_int(db: &dyn Db, b: &Builtins, head: ItemId) -> bool {
    b.is_ffi(head)
        && item_info(db, head).clone().is_some_and(|i| {
            matches!(
                i.name.as_str(),
                "CInt" | "CUInt" | "CLong" | "CULong" | "CSize" | "CChar"
            )
        })
}

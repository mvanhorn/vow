//! Signatures: types written in item headers, lowered to [`Ty`].

use std::sync::Arc;

use vow_db::{Db, SourceFile, Workspace};
use vow_diag::{close_matches, Diagnostic, Safety, Span};
use vow_hir::items::{item_children, item_info, item_syntax, ItemKind, Vis};
use vow_hir::modules::{module, module_of, module_scope, visible, Def, ModuleScope};
use vow_hir::{Diag, ItemId, Loc};
use vow_syntax::{SyntaxKind::*, SyntaxNode, SyntaxToken};

use crate::builtins::{builtins, Builtins};
use crate::ty::{Effects, FnTy, ParamTy, Ty};

/// The syntax of an item, rooted at offset 0.
pub fn syntax(db: &dyn Db, id: ItemId) -> Option<SyntaxNode> {
    item_syntax(db, id).clone().map(|g| SyntaxNode::at(g, 0))
}

pub fn info(db: &dyn Db, id: ItemId) -> Option<vow_hir::items::ItemInfo> {
    item_info(db, id).clone()
}

pub fn b(db: &dyn Db) -> Arc<Builtins> {
    builtins(db, Workspace::get(db)).clone()
}

/// The names visible in a file: its module scope and the prelude.
#[derive(Clone)]
pub struct Names {
    pub file: SourceFile,
    pub module: Option<u32>,
    pub scope: Arc<ModuleScope>,
    pub prelude: Option<Arc<ModuleScope>>,
}

impl Names {
    pub fn new(db: &dyn Db, file: SourceFile) -> Names {
        let bi = b(db);
        Names {
            file,
            module: module_of(db, file),
            scope: module_scope(db, file).clone(),
            prelude: bi
                .prelude
                .map(|p| module_scope(db, module(db, p).file).clone()),
        }
    }

    /// An item, import or prelude item by name, in resolution order (11.5).
    pub fn lookup(&self, name: &str) -> Option<Def> {
        if let Some((id, ..)) = self.scope.item(name) {
            return Some(Def::Item(id));
        }
        if let Some(d) = self.scope.import(name) {
            return Some(d);
        }
        if let Some(p) = &self.prelude {
            if let Some((id, _, vis)) = p.item(name) {
                if vis != Vis::Private {
                    return Some(Def::Item(id));
                }
            }
        }
        None
    }

    /// Every name a lookup could find, for close-match suggestions.
    pub fn all_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.scope.items.iter().map(|i| i.0.clone()).collect();
        v.extend(self.scope.imports.iter().map(|i| i.name.clone()));
        if let Some(p) = &self.prelude {
            v.extend(
                p.items
                    .iter()
                    .filter(|i| i.3 != Vis::Private)
                    .map(|i| i.0.clone()),
            );
        }
        v
    }
}

/// A member of another module: `m.name`.
pub fn module_member(db: &dyn Db, m: u32, name: &str) -> Option<(ItemId, ItemKind, Vis)> {
    module_scope(db, module(db, m).file).item(name)
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Bound {
    Iface {
        iface: ItemId,
        args: Vec<Ty>,
        assoc: Vec<(Arc<str>, Ty)>,
    },
    Fn(Arc<FnTy>),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GenericParam {
    pub name: Arc<str>,
    pub ty: Ty,
    pub bounds: Vec<Bound>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Generics {
    pub params: Vec<GenericParam>,
    /// `where I.Item == Int`.
    pub eqs: Vec<(Ty, Ty)>,
    /// `where T.Item: Show`, for types other than plain parameters.
    pub preds: Vec<(Ty, Bound)>,
}

/// Context for lowering types inside one item.
pub struct Lower<'a> {
    pub db: &'a dyn Db,
    pub item: ItemId,
    pub names: Names,
    pub b: Arc<Builtins>,
    /// Type parameters in scope, innermost last.
    pub params: Vec<GenericParam>,
    /// What `Self` means here.
    pub self_ty: Option<Ty>,
    /// Associated type bindings of the enclosing impl, for `Self.Item`.
    pub self_assoc: Vec<(Arc<str>, Ty)>,
    /// The interface whose body this is.
    pub self_iface: Option<ItemId>,
    self_iface_args: Arc<[Ty]>,
    pub diags: Vec<Diag>,
    /// Aliases being expanded, to stop self reference.
    alias_stack: Vec<ItemId>,
    /// The type being lowered is a return type, where `Never` may be
    /// written (2.6). Cleared on entering `ty`, so it covers only the top.
    allow_never: bool,
    /// Whether errors are reported. Signatures are lowered by several
    /// queries; only the owner reports.
    pub report: bool,
}

impl<'a> Lower<'a> {
    pub fn new(db: &'a dyn Db, item: ItemId) -> Lower<'a> {
        Lower {
            db,
            item,
            names: Names::new(db, item.file(db)),
            b: b(db),
            params: Vec::new(),
            self_ty: None,
            self_assoc: Vec::new(),
            self_iface: None,
            self_iface_args: Default::default(),
            diags: Vec::new(),
            alias_stack: Vec::new(),
            allow_never: false,
            report: true,
        }
    }

    pub fn loc(&self, span: Span) -> Loc {
        Loc::in_item(self.item.file(self.db), self.item, span)
    }

    pub fn err(&mut self, d: Diag) {
        if self.report {
            self.diags.push(d);
        }
    }

    fn param(&self, name: &str) -> Option<&GenericParam> {
        self.params.iter().rev().find(|p| &*p.name == name)
    }

    /// A return type: `ty`, but `Never` is allowed (2.6).
    pub fn ret_ty(&mut self, n: &SyntaxNode) -> Ty {
        self.allow_never = true;
        self.ty(n)
    }

    /// A type from syntax.
    pub fn ty(&mut self, n: &SyntaxNode) -> Ty {
        let allow_never = std::mem::take(&mut self.allow_never);
        match n.kind() {
            PATH_TYPE => self.path_type(n, allow_never),
            LIST_TYPE => {
                let inner = n
                    .children()
                    .next()
                    .map(|c| self.ty(&c))
                    .unwrap_or(Ty::Error);
                match self.b.list {
                    Some(l) => Ty::named(l, vec![inner]),
                    None => Ty::Error,
                }
            }
            OPTION_TYPE => {
                let inner = n
                    .children()
                    .next()
                    .map(|c| self.ty(&c))
                    .unwrap_or(Ty::Error);
                match self.b.option {
                    Some(o) => Ty::named(o, vec![inner]),
                    None => Ty::Error,
                }
            }
            UNIT_TYPE => Ty::unit(),
            TUPLE_TYPE => {
                // `(A)` is `A` (2.7), so `-> (Never)` is still a return type.
                let one = n.children().count() == 1;
                let elems: Vec<Ty> = n
                    .children()
                    .map(|c| {
                        self.allow_never = one && allow_never;
                        self.ty(&c)
                    })
                    .collect();
                if elems.len() == 1 {
                    elems.into_iter().next().unwrap()
                } else {
                    Ty::Tuple(elems.into())
                }
            }
            FN_TYPE => Ty::Fn(Arc::new(self.fn_type(n, false))),
            ANY_TYPE => self.any_type(n),
            _ => Ty::Error,
        }
    }

    /// A function type; `allow_star` when it is the type of a parameter.
    pub fn fn_type(&mut self, n: &SyntaxNode, allow_star: bool) -> FnTy {
        let mut params = Vec::new();
        for p in n.children_of(FN_TYPE_PARAM) {
            let inout = p.token(INOUT_KW).is_some();
            let label = if p.token(COLON).is_some() {
                p.child_tokens()
                    .find(|t| t.kind() == IDENT)
                    .map(|t| Arc::from(t.text()))
            } else {
                None
            };
            let ty = p
                .children()
                .next()
                .map(|c| self.ty(&c))
                .unwrap_or(Ty::Error);
            params.push(ParamTy { ty, inout, label });
        }
        let ret = n
            .child(RET_TYPE)
            .and_then(|r| r.children().next())
            .map(|c| self.ret_ty(&c))
            .unwrap_or_else(Ty::unit);
        let (effects, star, star_span) = n
            .child(EFFECTS)
            .map(|e| self.effects(&e))
            .unwrap_or_default();
        if star && !allow_star {
            if let Some(s) = star_span {
                self.star_misplaced(s);
            }
        }
        FnTy {
            params,
            ret,
            effects,
            star,
        }
    }

    pub fn star_misplaced(&mut self, span: Span) {
        let d = Diagnostic::error("E0402", self.loc(span), "`uses *` is allowed only on the type of a function parameter")
            .label("not a parameter's function type")
            .note("`uses *` lets a higher-order function forward the effects of a function it is given (8.4); list the effects here instead");
        self.err(d);
    }

    /// An `EFFECTS` node: the set, whether it has `*`, and where `*` is.
    pub fn effects(&mut self, n: &SyntaxNode) -> (Effects, bool, Option<Span>) {
        let mut set = Effects::NONE;
        let mut star = false;
        let mut star_span = None;
        for t in n.child_tokens() {
            match t.kind() {
                STAR => {
                    star = true;
                    star_span = Some(t.span());
                }
                IDENT => match Effects::of(t.text()) {
                    Some(e) => set = set.union(e),
                    None => {
                        let close = close_matches(t.text(), crate::ty::EFFECT_NAMES);
                        let mut d = Diagnostic::error(
                            "E0401",
                            self.loc(t.span()),
                            format!("unknown effect `{}`", t.text()),
                        )
                        .label("not an effect")
                        .note(format!(
                            "the effects are {}; Vow has no user-defined effects",
                            crate::ty::EFFECT_NAMES.join(", ")
                        ));
                        if let Some(c) = close.first() {
                            d = d.label(format!("did you mean `{c}`?"));
                            d = d.fix_edit(
                                Safety::Suggestion,
                                format!("write `{c}`"),
                                self.loc(t.span()),
                                c.clone(),
                            );
                        }
                        self.err(d);
                    }
                },
                _ => {}
            }
        }
        (set, star, star_span)
    }

    fn any_type(&mut self, n: &SyntaxNode) -> Ty {
        let Some(p) = n.child(PATH_TYPE) else {
            return Ty::Error;
        };
        let segs = segments(&p);
        let span = p.trimmed_span();
        match self.resolve_path(&segs, span) {
            Some(Resolved::Item(id, ItemKind::Interface)) => {
                let mut assoc = Vec::new();
                if let Some(args) = p.child(TYPE_ARGS) {
                    for a in args.children_of(ASSOC_BINDING) {
                        let name = a
                            .first_token()
                            .map(|t| t.text().to_string())
                            .unwrap_or_default();
                        let ty = a
                            .children()
                            .next()
                            .map(|c| self.ty(&c))
                            .unwrap_or(Ty::Error);
                        // The name must be an associated type of `I` (7.6).
                        let known = with_supers(self.db, id)
                            .into_iter()
                            .any(|i| interface_assoc_names(self.db, i).contains(&name));
                        if !known {
                            let iname = info(self.db, id).map(|i| i.name).unwrap_or_default();
                            let at = a.first_token().map(|t| t.span()).unwrap_or(span);
                            let d = Diagnostic::error("E0235", self.loc(at), format!("`{iname}` has no associated type `{name}`"))
                                .label("unknown associated type")
                                .note("`any I[Name = T]` fixes an associated type that `I` or one of its super-interfaces declares (7.6, 7.10)");
                            self.err(d);
                            continue;
                        }
                        assoc.push((Arc::from(name.as_str()), ty));
                    }
                }
                // Every associated type must be fixed: `any Source[Item = Int]`.
                let unfixed = with_supers(self.db, id).into_iter().find_map(|i| {
                    interface_assoc_names(self.db, i)
                        .into_iter()
                        .find(|a| !assoc.iter().any(|(n, _)| &**n == a.as_str()))
                });
                let why = not_object_safe(self.db, id).or_else(|| {
                    unfixed.map(|a| {
                        format!("its associated type `{a}` is not fixed; write `[{a} = ...]`")
                    })
                });
                if let Some(why) = why {
                    let name = info(self.db, id).map(|i| i.name).unwrap_or_default();
                    let d = Diagnostic::error("E0233", self.loc(span), format!("`{name}` cannot be used with `any`: {why}"))
                        .label("not usable as `any`")
                        .note("`any I` needs every method to take `self`, mention `Self` nowhere else, have no type parameters and not declare `uses *` (7.10); use a type parameter `[T: I]` instead");
                    self.err(d);
                    return Ty::Error;
                }
                Ty::Any(id, assoc.into())
            }
            Some(Resolved::Error) | None => Ty::Error,
            Some(_) => {
                let d = Diagnostic::error(
                    "E0209",
                    self.loc(span),
                    format!(
                        "`any` needs an interface, and `{}` is not one",
                        p.text().trim()
                    ),
                )
                .label("not an interface");
                self.err(d);
                Ty::Error
            }
        }
    }

    fn path_type(&mut self, n: &SyntaxNode, allow_never: bool) -> Ty {
        // `&T` and similar were reported by the parser.
        if n.child(PATH).is_none() {
            return n
                .children()
                .find(|c| c.kind() != PATH)
                .map(|c| self.ty(&c))
                .unwrap_or(Ty::Error);
        }
        let segs = segments(n);
        let span = n
            .child(PATH)
            .map(|p| p.trimmed_span())
            .unwrap_or(n.trimmed_span());
        let args_node = n.child(TYPE_ARGS);
        let args: Vec<Ty> = args_node
            .as_ref()
            .map(|a| {
                a.children()
                    .filter(|c| c.kind() != ASSOC_BINDING)
                    .map(|c| self.ty(&c))
                    .collect()
            })
            .unwrap_or_default();
        let resolved = self.resolve_path(&segs, span);
        // `Never` is written only as a return type (2.6).
        if let Some(Resolved::Item(id, _)) = &resolved {
            if Some(*id) == self.b.never && !allow_never {
                let d = Diagnostic::error("E0206", self.loc(n.trimmed_span()), "`Never` can only be a return type")
                    .label("not a return type")
                    .note("`Never` is the type of expressions that do not produce a value, so no parameter, field or variable can hold one (2.6); use `-> Never` on a function that never returns");
                self.err(d);
                return Ty::Error;
            }
        }
        match resolved {
            None | Some(Resolved::Error) => Ty::Error,
            Some(Resolved::Ty(t)) => {
                if args_node.is_some() {
                    if let Ty::Param(..) = t {
                        let d = Diagnostic::error(
                            "E0205",
                            self.loc(n.trimmed_span()),
                            format!("type parameter `{}` cannot take type arguments", segs[0].0),
                        )
                        .label("type parameter");
                        self.err(d);
                    }
                }
                t
            }
            Some(Resolved::Item(id, kind)) => match kind {
                ItemKind::Interface => {
                    let name = segs.last().map(|s| s.0.clone()).unwrap_or_default();
                    let d = Diagnostic::error("E0207", self.loc(span), format!("`{name}` is an interface, not a type"))
                        .label("interface used as a type")
                        .note(format!("use a type parameter with a bound, `[T: {name}]`, or a value of any implementing type, `any {name}` (7.10)"))
                        .fix_edit(Safety::Suggestion, format!("write `any {name}`"), self.loc(span), format!("any {name}"));
                    self.err(d);
                    Ty::Error
                }
                ItemKind::Alias => self.expand_alias(id, args, n.trimmed_span()),
                ItemKind::Struct
                | ItemKind::Enum
                | ItemKind::Handle
                | ItemKind::ExternStruct
                | ItemKind::ExternEnum => {
                    let want = generic_count(self.db, id);
                    let name = segs.last().map(|s| s.0.clone()).unwrap_or_default();
                    if args.len() != want && !(want > 0 && args.is_empty() && self.lenient_args()) {
                        self.wrong_arg_count(&name, want, args.len(), n.trimmed_span());
                        return Ty::Error;
                    }
                    Ty::named(id, args)
                }
                _ => {
                    let name = segs.last().map(|s| s.0.clone()).unwrap_or_default();
                    let d = Diagnostic::error(
                        "E0208",
                        self.loc(span),
                        format!("`{name}` is not a type"),
                    )
                    .label("not a type");
                    self.err(d);
                    Ty::Error
                }
            },
        }
    }

    /// In standard library declarations `Self` types may omit arguments.
    fn lenient_args(&self) -> bool {
        false
    }

    pub fn wrong_arg_count(&mut self, name: &str, want: usize, got: usize, span: Span) {
        let d = Diagnostic::error(
            "E0228",
            self.loc(span),
            format!(
                "`{name}` takes {want} type argument{}, but {got} {} given",
                if want == 1 { "" } else { "s" },
                if got == 1 { "was" } else { "were" }
            ),
        )
        .label(format!("expected {want}"));
        self.err(d);
    }

    fn expand_alias(&mut self, id: ItemId, args: Vec<Ty>, span: Span) -> Ty {
        if self.alias_stack.contains(&id) {
            return Ty::Error;
        }
        let Some(node) = syntax(self.db, id) else {
            return Ty::Error;
        };
        let gp: Vec<String> = generic_names(&node);
        if gp.len() != args.len() {
            let name = info(self.db, id).map(|i| i.name).unwrap_or_default();
            self.wrong_arg_count(&name, gp.len(), args.len(), span);
            return Ty::Error;
        }
        let Some(target) = node.children().find(|c| is_type_node(c.kind())) else {
            // `type Int` with no definition: an opaque standard type.
            return Ty::named(id, args);
        };
        // Lower the target in the alias's own module, with its parameters
        // bound to the arguments.
        let mut inner = Lower::new(self.db, id);
        inner.report = false;
        inner.alias_stack = self.alias_stack.clone();
        inner.alias_stack.push(id);
        for (i, n) in gp.iter().enumerate() {
            inner.params.push(GenericParam {
                name: Arc::from(n.as_str()),
                ty: args[i].clone(),
                bounds: Vec::new(),
            });
        }
        inner.ty(&target)
    }

    /// Resolves the path of a type: a parameter, `Self`, `Self.Item`,
    /// `T.Item`, an item, or `module.Item`.
    pub fn resolve_path(&mut self, segs: &[(String, Span)], span: Span) -> Option<Resolved> {
        let first = &segs.first()?.0;
        if first == "Self" {
            let Some(st) = self.self_ty.clone() else {
                let d = Diagnostic::error(
                    "E0204",
                    self.loc(segs[0].1),
                    "`Self` is only meaningful inside an `impl` or `interface`",
                )
                .label("no `Self` here")
                .note("name the type instead");
                self.err(d);
                return Some(Resolved::Error);
            };
            if segs.len() == 1 {
                return Some(Resolved::Ty(st));
            }
            let r = self.assoc_of(st, &segs[1].0, segs[1].1, true);
            return Some(self.assoc_chain(r, &segs[2..]));
        }
        if let Some(p) = self.param(first).cloned() {
            if segs.len() == 1 {
                return Some(Resolved::Ty(p.ty));
            }
            let r = self.assoc_of(p.ty, &segs[1].0, segs[1].1, false);
            return Some(self.assoc_chain(r, &segs[2..]));
        }
        let names = self.names.clone();
        let def = if segs.len() == 1 {
            names.lookup(first)
        } else {
            match names.lookup(first) {
                Some(Def::Module(m)) => self.member(m, &segs[1].0, segs[1].1),
                Some(Def::Item(_)) | Some(Def::Variant(..)) => None,
                None if first == "ffi" => self
                    .b
                    .ffi_module
                    .and_then(|m| self.member(m, &segs[1].0, segs[1].1)),
                None => None,
            }
        };
        match def {
            Some(Def::Item(id)) => {
                let kind = info(self.db, id)
                    .map(|i| i.kind)
                    .unwrap_or(ItemKind::Struct);
                Some(Resolved::Item(id, kind))
            }
            Some(_) => None,
            None => {
                if segs.len() > 1
                    && !matches!(names.lookup(first), Some(Def::Module(_)))
                    && first != "ffi"
                {
                    self.unknown_type(first, segs[0].1);
                } else {
                    let (name, sp) = segs.last().cloned().unwrap_or_default();
                    self.unknown_type(&name, if segs.len() == 1 { span } else { sp });
                }
                Some(Resolved::Error)
            }
        }
    }

    fn member(&mut self, m: u32, name: &str, span: Span) -> Option<Def> {
        let (id, _, vis) = module_member(self.db, m, name)?;
        if let Some(me) = self.names.module {
            if !visible(self.db, vis, me, m) {
                let mname = module(self.db, m).name;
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
        }
        Some(Def::Item(id))
    }

    fn unknown_type(&mut self, name: &str, span: Span) {
        let mut cands: Vec<String> = self.names.all_names();
        cands.extend(self.params.iter().map(|p| p.name.to_string()));
        let types: Vec<String> = cands
            .into_iter()
            .filter(|c| c.starts_with(|ch: char| ch.is_ascii_uppercase()))
            .collect();
        let close = close_matches(name, types.iter().map(String::as_str));
        let mut d = Diagnostic::error("E0208", self.loc(span), format!("unknown type `{name}`"))
            .label("not found");
        // A public type of an imported module is written with the module's
        // name: `task.Sender`.
        let matches: Vec<String> = self
            .names
            .scope
            .imported_modules
            .iter()
            .filter_map(|(i, m)| {
                let ms = module_scope(self.db, module(self.db, *m).file);
                let (_, kind, vis) = ms.item(name)?;
                let is_type = matches!(
                    kind,
                    ItemKind::Struct
                        | ItemKind::Enum
                        | ItemKind::Handle
                        | ItemKind::Alias
                        | ItemKind::ExternStruct
                        | ItemKind::ExternEnum
                );
                (is_type && vis != Vis::Private)
                    .then(|| format!("{}.{name}", self.names.scope.imports[*i].name))
            })
            .collect();
        if let [q] = matches.as_slice() {
            d = d
                .label(format!("did you mean `{q}`?"))
                .note("items of an imported module are named through the module (11.3)")
                .fix_edit(
                    Safety::Safe,
                    format!("write `{q}`"),
                    self.loc(span),
                    q.clone(),
                );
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
        self.err(d);
    }

    /// `Self.Iter.Item`: associated types of an associated type, through
    /// the bounds the interface declares on it (7.6).
    fn assoc_chain(&mut self, mut r: Resolved, rest: &[(String, Span)]) -> Resolved {
        for (name, span) in rest {
            let Resolved::Ty(base) = r else {
                return r;
            };
            let mut found = None;
            match &base {
                Ty::Assoc(_, iface, an, _) => {
                    'outer: for bi in assoc_bound_ifaces(self.db, *iface, an.clone()).clone() {
                        for i in with_supers(self.db, bi) {
                            if interface_assoc_names(self.db, i).iter().any(|n| n == name) {
                                found = Some(Ty::Assoc(
                                    Arc::new(base.clone()),
                                    i,
                                    Arc::from(name.as_str()),
                                    Default::default(),
                                ));
                                break 'outer;
                            }
                        }
                    }
                }
                Ty::Named(..) => {
                    let env = crate::interfaces::Env {
                        db: self.db,
                        b: &self.b,
                        params: &self.params,
                        preds: &[],
                        eqs: &[],
                    };
                    let idx =
                        crate::interfaces::impl_index(self.db, vow_db::Workspace::get(self.db));
                    if let Ty::Named(h, _) = &base {
                        for &imp in idx.for_head(*h) {
                            if let Some((i, _)) = &impl_def(self.db, imp).iface {
                                if let Some(t) = env.assoc(&base, *i, name) {
                                    found = Some(t);
                                    break;
                                }
                            }
                        }
                    }
                }
                Ty::Error => return Resolved::Error,
                _ => {}
            }
            match found {
                Some(t) => r = Resolved::Ty(t),
                None => {
                    let d = Diagnostic::error(
                        "E0235",
                        self.loc(*span),
                        format!("this type has no associated type `{name}`"),
                    )
                    .label("unknown associated type")
                    .note("associated types come from the interfaces in a type's bounds (7.6)");
                    self.err(d);
                    return Resolved::Error;
                }
            }
        }
        r
    }

    /// `T.Item` or `Self.Item`.
    fn assoc_of(&mut self, base: Ty, name: &str, span: Span, is_self: bool) -> Resolved {
        if is_self {
            if let Some((_, t)) = self.self_assoc.iter().find(|(n, _)| &**n == name) {
                return Resolved::Ty(t.clone());
            }
            if let Some(iface) = self.self_iface {
                if interface_assoc_names(self.db, iface)
                    .iter()
                    .any(|n| n == name)
                {
                    return Resolved::Ty(Ty::Assoc(
                        Arc::new(base),
                        iface,
                        Arc::from(name),
                        self.self_iface_args.clone(),
                    ));
                }
            }
        }
        if let Ty::Param(..) = base {
            let bounds: Vec<Bound> = self
                .params
                .iter()
                .filter(|p| p.ty == base)
                .flat_map(|p| p.bounds.clone())
                .collect();
            for bd in bounds {
                if let Bound::Iface { iface, args, .. } = bd {
                    for i in with_supers(self.db, iface) {
                        if interface_assoc_names(self.db, i).iter().any(|n| n == name) {
                            if let Some(owner_args) = crate::interfaces::find_bound_args(
                                self.db,
                                iface,
                                &args,
                                &base,
                                i,
                                &mut Vec::new(),
                                &|_| true,
                            ) {
                                return Resolved::Ty(Ty::Assoc(
                                    Arc::new(base),
                                    i,
                                    Arc::from(name),
                                    owner_args.into(),
                                ));
                            }
                        }
                    }
                }
            }
        }
        let shown = match &base {
            Ty::Param(_, _, n) => n.to_string(),
            _ => "Self".into(),
        };
        let d = Diagnostic::error(
            "E0235",
            self.loc(span),
            format!("`{shown}` has no associated type `{name}`"),
        )
        .label("unknown associated type")
        .note("associated types come from the interfaces in a type parameter's bounds (7.6)");
        self.err(d);
        Resolved::Error
    }

    /// A bound: an interface (with arguments) or a function type.
    pub fn bound(&mut self, n: &SyntaxNode) -> Option<Bound> {
        if n.kind() == FN_TYPE {
            let mut f = self.fn_type(n, true);
            f.star = true;
            return Some(Bound::Fn(Arc::new(f)));
        }
        if n.kind() != PATH_TYPE {
            return None;
        }
        let segs = segments(n);
        let span = n.trimmed_span();
        match self.resolve_path(&segs, span)? {
            Resolved::Item(id, ItemKind::Interface) => {
                let mut args = Vec::new();
                let mut assoc = Vec::new();
                if let Some(a) = n.child(TYPE_ARGS) {
                    for c in a.children() {
                        if c.kind() == ASSOC_BINDING {
                            let name = c
                                .first_token()
                                .map(|t| t.text().to_string())
                                .unwrap_or_default();
                            let ty = c
                                .children()
                                .next()
                                .map(|x| self.ty(&x))
                                .unwrap_or(Ty::Error);
                            assoc.push((Arc::from(name.as_str()), ty));
                        } else {
                            args.push(self.ty(&c));
                        }
                    }
                }
                Some(Bound::Iface {
                    iface: id,
                    args,
                    assoc,
                })
            }
            Resolved::Error => None,
            _ => {
                let text = n.text().trim().to_string();
                let d = Diagnostic::error("E0209", self.loc(span), format!("`{text}` is not an interface, so it cannot be a bound"))
                    .label("not an interface")
                    .note("a bound names an interface, `T: Show`, or a function type, `F: fn(Int) -> Int` (7.2)");
                self.err(d);
                None
            }
        }
    }

    /// Declares the generic parameters of `n` (owner `owner`), with bounds
    /// and `where` clauses.
    pub fn generics(&mut self, n: &SyntaxNode, owner: ItemId) -> Generics {
        let mut g = Generics::default();
        let start = self.params.len();
        if let Some(gp) = n.child(GENERIC_PARAMS) {
            for (i, p) in gp.children_of(GENERIC_PARAM).enumerate() {
                let Some(name) = p.first_token() else {
                    continue;
                };
                if name.text().starts_with(|c: char| c.is_ascii_lowercase()) {
                    let fixed = upper_first(name.text());
                    let d = Diagnostic::error(
                        "E0201",
                        self.loc(name.span()),
                        format!(
                            "type parameter `{}` must start with an uppercase letter",
                            name.text()
                        ),
                    )
                    .label(format!("write `{fixed}`"));
                    self.err(d);
                }
                let gpar = GenericParam {
                    name: Arc::from(name.text()),
                    ty: Ty::Param(owner, i as u32, Arc::from(name.text())),
                    bounds: Vec::new(),
                };
                self.params.push(gpar);
            }
            // A projection in one bound can need an interface declared by a
            // later bound. Resolve those prerequisites before projecting.
            let mut pending = Vec::new();
            for (i, p) in gp.children_of(GENERIC_PARAM).enumerate() {
                if let Some(bs) = p.child(BOUNDS) {
                    for (order, node) in bs.children().enumerate() {
                        pending.push((start + i, order, node));
                    }
                }
            }
            let mut orders = vec![Vec::new(); self.params.len() - start];
            let report = self.report;
            let mut retry = true;
            while !pending.is_empty() {
                let before = pending.len();
                pending.retain(|(i, order, node)| {
                    let diagnostics = self.diags.len();
                    self.report = report || retry;
                    let bound = self.bound(node);
                    self.report = report;
                    let deferred =
                        retry && self.diags[diagnostics..].iter().any(|d| d.code == "E0235");
                    if deferred || !report {
                        self.diags.truncate(diagnostics);
                    }
                    if deferred {
                        return true;
                    }
                    if let (Some(bound), Some(param)) = (bound, self.params.get_mut(*i)) {
                        let ordered = &mut orders[*i - start];
                        let pos = ordered.partition_point(|prev| prev < order);
                        ordered.insert(pos, *order);
                        param.bounds.insert(pos, bound);
                    }
                    false
                });
                retry = pending.len() < before;
            }
        }
        if let Some(w) = n.child(WHERE_CLAUSE) {
            self.where_clause(&w, start, &mut g);
        }
        g.params = self.params[start..].to_vec();
        g
    }

    pub fn where_clause(&mut self, w: &SyntaxNode, start: usize, g: &mut Generics) {
        for pred in w.children_of(WHERE_PRED) {
            let mut kids = pred.children();
            let Some(lhs) = kids.next() else { continue };
            let lt = self.ty(&lhs);
            if let Some(bs) = pred.child(BOUNDS) {
                let bounds: Vec<Bound> = bs.children().filter_map(|c| self.bound(&c)).collect();
                if let Some(gp) = self.params.iter_mut().skip(start).find(|p| p.ty == lt) {
                    gp.bounds.extend(bounds);
                } else if let Some(gp) = self.params.iter_mut().find(|p| p.ty == lt) {
                    // A bound on an outer parameter, as in a method's
                    // `where T: Ord` on its impl's `T`.
                    let _ = gp;
                    for bd in bounds {
                        g.preds.push((lt.clone(), bd));
                    }
                } else {
                    for bd in bounds {
                        g.preds.push((lt.clone(), bd));
                    }
                }
            } else if let Some(rhs) = kids.next() {
                let rt = self.ty(&rhs);
                g.eqs.push((lt, rt));
            }
        }
    }
}

pub enum Resolved {
    Ty(Ty),
    Item(ItemId, ItemKind),
    Error,
}

pub fn upper_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
        None => String::new(),
    }
}

pub fn is_type_node(k: vow_syntax::SyntaxKind) -> bool {
    matches!(
        k,
        PATH_TYPE
            | LIST_TYPE
            | MAP_TYPE
            | OPTION_TYPE
            | TUPLE_TYPE
            | UNIT_TYPE
            | FN_TYPE
            | ANY_TYPE
            | SELF_TYPE
    )
}

/// The segments of a path type or path: names with spans.
pub fn segments(n: &SyntaxNode) -> Vec<(String, Span)> {
    let path = if n.kind() == PATH {
        Some(n.clone())
    } else {
        n.child(PATH)
    };
    let Some(path) = path else { return Vec::new() };
    path.children_of(PATH_SEGMENT)
        .filter_map(|s| s.first_token())
        .map(|t| (t.text().to_string(), t.span()))
        .collect()
}

pub fn generic_names(n: &SyntaxNode) -> Vec<String> {
    n.child(GENERIC_PARAMS)
        .map(|g| {
            g.children_of(GENERIC_PARAM)
                .filter_map(|p| p.first_token())
                .map(|t| t.text().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// How many type parameters an item declares.
pub fn generic_count(db: &dyn Db, id: ItemId) -> usize {
    syntax(db, id).map(|n| generic_names(&n).len()).unwrap_or(0)
}

/// The names of an interface's associated types.
pub fn interface_assoc_names(db: &dyn Db, iface: ItemId) -> Vec<String> {
    let Some(n) = syntax(db, iface) else {
        return Vec::new();
    };
    n.child(ITEM_LIST)
        .map(|l| {
            l.children_of(ASSOC_TYPE)
                .filter_map(|a| a.child_tokens().find(|t| t.kind() == IDENT))
                .map(|t| t.text().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// The interfaces an interface's associated type `name` is bounded by:
/// `Iterator` for `type Iter: Iterator`.
#[salsa::tracked]
pub fn assoc_bound_ifaces(db: &dyn Db, iface: ItemId, name: Arc<str>) -> Vec<ItemId> {
    let mut out = Vec::new();
    let Some(n) = syntax(db, iface) else {
        return out;
    };
    let mut cx = Lower::new(db, iface);
    cx.report = false;
    if let Some(l) = n.child(ITEM_LIST) {
        for a in l.children_of(ASSOC_TYPE) {
            if a.child_tokens()
                .find(|t| t.kind() == IDENT)
                .map(|t| t.text().to_string())
                .as_deref()
                != Some(&*name)
            {
                continue;
            }
            if let Some(bs) = a.child(BOUNDS) {
                for c in bs.children() {
                    if let Some(Bound::Iface { iface, .. }) = cx.bound(&c) {
                        out.push(iface);
                    }
                }
            }
        }
    }
    out
}

/// What an interface requires of one of its associated types (7.6):
/// `type Iter: Iterator where Self.Iter.Item == Self.Item`.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct AssocDecl {
    pub name: String,
    pub bounds: Vec<Bound>,
    pub eqs: Vec<(Ty, Ty)>,
    pub preds: Vec<(Ty, Bound)>,
}

#[salsa::tracked]
pub fn interface_assoc_decls(db: &dyn Db, iface: ItemId) -> Arc<Vec<AssocDecl>> {
    let mut out = Vec::new();
    let Some(n) = syntax(db, iface) else {
        return Arc::new(out);
    };
    let mut cx = Lower::new(db, iface);
    cx.report = false;
    owner_context(db, iface, &mut cx);
    cx.self_ty = Some(self_param(iface));
    cx.self_iface = Some(iface);
    if let Some(l) = n.child(ITEM_LIST) {
        for a in l.children_of(ASSOC_TYPE) {
            let Some(name) = a.child_tokens().find(|t| t.kind() == IDENT) else {
                continue;
            };
            let mut d = AssocDecl {
                name: name.text().to_string(),
                ..AssocDecl::default()
            };
            if let Some(bs) = a.child(BOUNDS) {
                d.bounds = bs.children().filter_map(|c| cx.bound(&c)).collect();
            }
            if let Some(w) = a.child(WHERE_CLAUSE) {
                let mut g = Generics::default();
                let start = cx.params.len();
                cx.where_clause(&w, start, &mut g);
                d.eqs = g.eqs;
                d.preds = g.preds;
            }
            out.push(d);
        }
    }
    Arc::new(out)
}

/// The interface and every interface it requires, transitively.
pub fn with_supers(db: &dyn Db, iface: ItemId) -> Vec<ItemId> {
    let mut out = vec![iface];
    let mut i = 0;
    while i < out.len() {
        for s in interface_def(db, out[i]).supers.iter() {
            if let Bound::Iface { iface, .. } = s {
                if !out.contains(iface) {
                    out.push(*iface);
                }
            }
        }
        i += 1;
    }
    out
}

/// The attributes of an item: name and string argument, if any. A query of
/// its own so that a body edit, which changes the item's syntax but not its
/// attributes, does not make users of the item check again.
#[salsa::tracked]
pub fn item_attributes(db: &dyn Db, id: ItemId) -> Arc<Vec<(String, Option<String>)>> {
    let Some(n) = syntax(db, id) else {
        return Arc::new(Vec::new());
    };
    let out = attributes(&n)
        .into_iter()
        .map(|(name, _, node)| {
            let text = node.text().to_string();
            let arg = match (text.find('"'), text.rfind('"')) {
                (Some(a), Some(b)) if b > a => Some(text[a + 1..b].to_string()),
                _ => None,
            };
            (name, arg)
        })
        .collect();
    Arc::new(out)
}

/// Whether item `id` carries `@name`.
pub fn has_attribute(db: &dyn Db, id: ItemId, name: &str) -> bool {
    item_attributes(db, id).iter().any(|a| a.0 == name)
}

pub fn attributes(n: &SyntaxNode) -> Vec<(String, Span, SyntaxNode)> {
    n.children_of(ATTRIBUTE)
        .filter_map(|a| {
            let t = a.child_tokens().find(|t| t.kind() == IDENT)?;
            Some((t.text().to_string(), t.span(), a.clone()))
        })
        .collect()
}

// ----- Item definitions -----

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Param {
    pub name: String,
    pub ty: Ty,
    pub inout: bool,
    pub span: Span,
    /// The name's span, or the pattern's.
    pub name_span: Span,
    /// The parameter is a pattern rather than a name.
    pub pattern: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FnSig {
    pub generics: Generics,
    /// The impl or interface this is a member of.
    pub owner: Option<ItemId>,
    /// `Some(inout)` for a method.
    pub self_param: Option<bool>,
    pub params: Vec<Param>,
    pub ret: Ty,
    pub ret_written: bool,
    pub effects: Effects,
    /// `uses *` on the function itself (interface methods only).
    pub star: bool,
    pub effects_span: Option<Span>,
    pub discardable: bool,
    pub has_body: bool,
    pub default: bool,
}

impl FnSig {
    /// A callback can escape inside a result that mentions its function-bounded type.
    pub fn returns_fn_param(&self) -> bool {
        let mut found = false;
        self.ret.walk(&mut |ty| {
            found |=
                self.generics.params.iter().any(|g| {
                    &g.ty == ty && g.bounds.iter().any(|bound| matches!(bound, Bound::Fn(_)))
                });
        });
        found
    }

    /// The parameters that accept any effects: `uses *` function types and
    /// type parameters with function bounds.
    pub fn star_params(&self) -> Vec<usize> {
        self.params
            .iter()
            .enumerate()
            .filter(|(_, p)| match &p.ty {
                Ty::Fn(f) => f.star,
                Ty::Param(..) => self
                    .generics
                    .params
                    .iter()
                    .any(|g| g.ty == p.ty && g.bounds.iter().any(|b| matches!(b, Bound::Fn(_)))),
                _ => false,
            })
            .map(|(i, _)| i)
            .collect()
    }
}

/// The type parameters of `owner` with function bounds whose values the body of `id`
/// can run: those whose type appears in the type of a parameter binding the
/// body mentions (8.5). A call performs the effects of what these are
/// instantiated with. The typed summary also records calls through inferred locals
/// and associated types. A function without a body may run every callback.
#[salsa::tracked]
pub fn reached_fn_params(db: &dyn Db, id: ItemId, owner: ItemId, typed: bool) -> Arc<Vec<u32>> {
    let sig = &fn_sig(db, id).sig;
    let implementation = (owner != id).then(|| impl_def(db, owner));
    let generics = implementation
        .as_ref()
        .map_or(&sig.generics, |d| &d.generics);
    let bounded: Vec<u32> = generics
        .params
        .iter()
        .enumerate()
        .filter(|(_, g)| {
            g.bounds.iter().any(|b| matches!(b, Bound::Fn(_)))
                || generics
                    .preds
                    .iter()
                    .any(|(ty, bound)| ty == &g.ty && matches!(bound, Bound::Fn(_)))
        })
        .map(|(k, _)| k as u32)
        .collect();
    if bounded.is_empty() {
        return Arc::new(Vec::new());
    }
    let Some(n) = syntax(db, id).filter(|_| sig.has_body) else {
        return Arc::new(bounded);
    };
    let mentions = |ty: &Ty, found: &mut Vec<u32>| {
        ty.walk(&mut |node| {
            if let Ty::Param(o, k, _) = node {
                if *o == owner && !found.contains(k) {
                    found.push(*k);
                }
            }
        });
    };
    // Each name a parameter binds, with its type.
    let mut binds: Vec<(String, Ty)> = Vec::new();
    if let Some(d) = &implementation {
        if sig.self_param.is_some() {
            binds.push(("self".into(), d.self_ty.clone()));
        }
    }
    let pnodes: Vec<SyntaxNode> = n
        .child(PARAM_LIST)
        .map(|l| l.children_of(PARAM).collect())
        .unwrap_or_default();
    let mut patterns = None;
    for (i, p) in sig.params.iter().enumerate() {
        if !p.pattern {
            binds.push((p.name.clone(), p.ty.clone()));
            continue;
        }
        if let Some(pat) = pnodes
            .get(i)
            .and_then(|pn| pn.children().find(|c| crate::pats::is_pattern(c.kind())))
        {
            let cx = patterns.get_or_insert_with(|| {
                crate::infer::Infer::new(db, id, crate::infer::BodyKind::Fn)
            });
            let mut fields = Vec::new();
            cx.pattern_bindings(&pat, &p.ty, &mut fields);
            binds.extend(fields.into_iter().map(|(name, ty, _, _)| (name, ty)));
        }
    }
    let mut out = Vec::new();
    let mut annotation_types = None;
    collect_parameter_uses(
        &n,
        &mut Vec::new(),
        &mut Vec::new(),
        None,
        &mut |name, fields, annotation, accessor| {
            let ty = match annotation {
                Some(call) if call.kind() == METHOD_CALL_EXPR => (|| {
                    let receiver = call.children().next()?;
                    let receiver_name = receiver.text();
                    if binds.iter().any(|(name, _)| name == receiver_name.trim()) {
                        return None;
                    }
                    let param = generics
                        .params
                        .iter()
                        .find(|p| p.name.as_ref() == receiver_name.trim())?;
                    let method_name = call.child_tokens().find(|t| t.kind() == IDENT)?;
                    let env = crate::interfaces::Env {
                        db,
                        b: &b(db),
                        params: &generics.params,
                        preds: &generics.preds,
                        eqs: &generics.eqs,
                    };
                    let method = env.method(&param.ty, method_name.text())?;
                    let sig = &fn_sig(db, method.item).sig;
                    if sig.self_param.is_some() {
                        return None;
                    }
                    Some(sig.ret.subst(&|owner, k| {
                        if k == u32::MAX {
                            Some(param.ty.clone())
                        } else if owner == method.owner {
                            method.owner_args.get(k as usize).cloned()
                        } else {
                            None
                        }
                    }))
                })(),
                Some(annotation) => Some(
                    annotation_types
                        .get_or_insert_with(|| {
                            let mut lower = Lower::new(db, id);
                            if let Some(owner) = sig.owner {
                                owner_context(db, owner, &mut lower);
                            }
                            lower.params.extend(sig.generics.params.iter().cloned());
                            lower
                        })
                        .ty(annotation),
                ),
                None => binds
                    .iter()
                    .find(|(binding, _)| binding == name)
                    .map(|(_, ty)| ty.clone()),
            };
            if let Some(mut reached) = ty {
                for field in fields.iter().rev() {
                    let cx = patterns.get_or_insert_with(|| {
                        crate::infer::Infer::new(db, id, crate::infer::BodyKind::Fn)
                    });
                    let Some(next) = cx.field_type(&reached, field) else {
                        mentions(&reached, &mut out);
                        return;
                    };
                    reached = next;
                }
                // A pure interface accessor returning plain data cannot invoke
                // or return a callback supplied by the receiver's bounds.
                if let (Ty::Param(..), Some(accessor)) = (&reached, accessor) {
                    let env = crate::interfaces::Env {
                        db,
                        b: &b(db),
                        params: &generics.params,
                        preds: &generics.preds,
                        eqs: &generics.eqs,
                    };
                    if let Some(method) = env.method(&reached, accessor) {
                        let target = &fn_sig(db, method.item).sig;
                        let cx = patterns.get_or_insert_with(|| {
                            crate::infer::Infer::new(db, id, crate::infer::BodyKind::Fn)
                        });
                        if target.self_param == Some(false)
                            && target.params.is_empty()
                            && !target.star
                            && target.effects.is_empty()
                            && cx.data_result_type(&target.ret, false, &mut Vec::new())
                        {
                            return;
                        }
                    }
                }
                mentions(&reached, &mut out);
            }
        },
    );
    // A used parameter can supply a callback through an associated item,
    // including chains such as T.Item = U and U.Callback = F.
    let bounds = generics
        .params
        .iter()
        .flat_map(|p| p.bounds.iter().map(move |b| (&p.ty, b)))
        .chain(generics.preds.iter().map(|(ty, b)| (ty, b)));
    let mut cursor = 0;
    while let Some(&k) = out.get(cursor) {
        cursor += 1;
        let Some(param) = generics.params.get(k as usize) else {
            continue;
        };
        let rooted_at_parameter = |mut ty: &Ty| {
            while let Ty::Assoc(base, ..) = ty {
                ty = base;
            }
            ty == &param.ty
        };
        for (subject, bound) in bounds.clone() {
            if rooted_at_parameter(subject) {
                if let Bound::Iface { assoc, .. } = bound {
                    for (_, ty) in assoc {
                        mentions(ty, &mut out);
                    }
                }
            }
        }
        for (a, b) in &generics.eqs {
            for (source, value) in [(a, b), (b, a)] {
                if matches!(source, Ty::Assoc(..)) && rooted_at_parameter(source) {
                    mentions(value, &mut out);
                }
            }
        }
    }
    if typed {
        for &(source, k) in crate::body::called_callback_params(db, id).iter() {
            if source == owner && !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out.retain(|k| bounded.contains(k));
    out.sort();
    Arc::new(out)
}

/// Local let bindings take effect after their initializer and else block,
/// and disappear on leaving the declaring block.
fn collect_parameter_uses(
    node: &SyntaxNode,
    locals: &mut Vec<(String, Option<SyntaxNode>)>,
    fields: &mut Vec<String>,
    accessor: Option<&str>,
    visit: &mut impl FnMut(&str, &[String], Option<&SyntaxNode>, Option<&str>),
) {
    if node.kind() == FIELD_EXPR {
        if let (Some(base), Some(field)) = (
            node.children().next(),
            node.child_tokens().filter(|t| t.kind() == IDENT).last(),
        ) {
            fields.push(field.text().to_string());
            collect_parameter_uses(&base, locals, fields, accessor, visit);
            fields.pop();
            return;
        }
    }
    let name = match node.kind() {
        PATH_EXPR | SELF_EXPR => Some(node.text().trim().to_string()),
        STRUCT_LIT_FIELD if crate::infer::exprs(node).next().is_none() => {
            crate::infer::ident(node).map(|name| name.text().to_string())
        }
        _ => None,
    };
    if let Some(name) = name {
        match locals.iter().rev().find(|(local, _)| local == &name) {
            Some((_, Some(annotation))) => visit(&name, fields, Some(annotation), accessor),
            Some((_, None)) => {}
            None => visit(&name, fields, None, accessor),
        }
    }
    let start = locals.len();
    // Only consecutive field selections describe the binding being read.
    // Calls, indexing and other expressions evaluate their children separately.
    let mut inner_fields = Vec::new();
    let method = (node.kind() == METHOD_CALL_EXPR)
        .then(|| node.child_tokens().find(|t| t.kind() == IDENT))
        .flatten();
    for (index, child) in node.children().enumerate() {
        // Discarding a binding or one of its fields cannot invoke a callback.
        // Keep walking through evaluated receivers, such as make(f).field.
        if node.kind() == LET_STMT && node.child(WILDCARD_PAT).is_some() {
            let mut base = child.clone();
            while matches!(base.kind(), FIELD_EXPR | PAREN_EXPR) {
                let Some(inner) = crate::infer::exprs(&base).next() else {
                    break;
                };
                base = inner;
            }
            if matches!(base.kind(), PATH_EXPR | SELF_EXPR) {
                continue;
            }
        }
        collect_parameter_uses(
            &child,
            locals,
            if node.kind() == PAREN_EXPR {
                fields
            } else {
                &mut inner_fields
            },
            if node.kind() == PAREN_EXPR {
                accessor
            } else if index == 0 {
                method.as_ref().map(|t| t.text())
            } else {
                None
            },
            visit,
        );
        if node.kind() == BLOCK && child.kind() == LET_STMT {
            if let Some(pattern) = child.children().find(|c| crate::pats::is_pattern(c.kind())) {
                for binding in pattern.descendants().filter(|p| {
                    matches!(p.kind(), BIND_PAT | AT_PAT | REST_PAT)
                        || (p.kind() == STRUCT_PAT_FIELD
                            && !p.children().any(|c| crate::pats::is_pattern(c.kind())))
                }) {
                    if let Some(name) = crate::infer::ident(&binding) {
                        let annotation = if pattern.kind() == BIND_PAT {
                            child
                                .children()
                                .find(|c| is_type_node(c.kind()))
                                .or_else(|| {
                                    crate::infer::exprs(&child).next().filter(|e| {
                                        e.kind() == METHOD_CALL_EXPR
                                            && e.children().next().is_some_and(|r| {
                                                r.kind() == PATH_EXPR
                                                    && !locals
                                                        .iter()
                                                        .any(|(name, _)| name == r.text().trim())
                                            })
                                    })
                                })
                        } else {
                            None
                        };
                        locals.push((name.text().to_string(), annotation));
                    }
                }
            }
        }
    }
    locals.truncate(start);
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct SigResult {
    pub sig: FnSig,
    pub diags: Vec<Diag>,
}

/// The context a member of an impl or interface is lowered in.
pub fn owner_context(db: &dyn Db, owner: ItemId, cx: &mut Lower) {
    let kind = info(db, owner).map(|i| i.kind);
    match kind {
        Some(ItemKind::Impl) => {
            let d = impl_def(db, owner);
            cx.params.extend(d.generics.params.iter().cloned());
            cx.self_ty = Some(d.self_ty.clone());
            // `impl Int` and `impl Float` in the standard library stand for
            // every integer or float type: `Self` is the receiver's type.
            if let Ty::Named(h, _) = &d.self_ty {
                let bi = b(db);
                let numeric = bi.int_kind(*h).is_some() || bi.is_float(*h);
                if d.iface.is_none()
                    && numeric
                    && vow_hir::items::is_std_path(owner.file(db).path(db))
                {
                    cx.self_ty = Some(Ty::Param(owner, u32::MAX, Arc::from("Self")));
                }
            }
            cx.self_assoc = d.assoc.clone();
            if let Some((iface, args)) = &d.iface {
                cx.self_iface = Some(*iface);
                cx.self_iface_args = args.clone().into();
            }
        }
        Some(ItemKind::Interface) => {
            let d = interface_def(db, owner);
            cx.params.extend(d.generics.params.iter().cloned());
            cx.self_ty = Some(self_param(owner));
            cx.self_iface = Some(owner);
            cx.self_iface_args = d.generics.params.iter().map(|p| p.ty.clone()).collect();
        }
        _ => {}
    }
}

/// `Self` inside an interface: a parameter bounded by the interface.
pub fn self_param(iface: ItemId) -> Ty {
    Ty::Param(iface, u32::MAX, Arc::from("Self"))
}

#[salsa::tracked]
pub fn fn_sig(db: &dyn Db, id: ItemId) -> Arc<SigResult> {
    let mut cx = Lower::new(db, id);
    let it = info(db, id);
    let owner = it.as_ref().and_then(|i| i.parent);
    if let Some(o) = owner {
        owner_context(db, o, &mut cx);
    }
    let Some(n) = syntax(db, id) else {
        return Arc::new(SigResult {
            sig: empty_sig(),
            diags: Vec::new(),
        });
    };
    let in_interface = owner.and_then(|o| info(db, o)).map(|i| i.kind) == Some(ItemKind::Interface);
    let generics = cx.generics(&n, id);
    let mut self_param = None;
    let mut params = Vec::new();
    if let Some(pl) = n.child(PARAM_LIST) {
        for p in pl.children() {
            match p.kind() {
                SELF_PARAM => {
                    if self_param.is_none() && params.is_empty() {
                        self_param = Some(p.token(INOUT_KW).is_some());
                    }
                }
                PARAM => params.push(lower_param(&mut cx, &p)),
                _ => {}
            }
        }
    }
    let (ret, ret_written) = match n.child(RET_TYPE).and_then(|r| r.children().next()) {
        Some(t) => (cx.ret_ty(&t), true),
        None => (Ty::unit(), false),
    };
    let mut effects = Effects::NONE;
    let mut star = false;
    let mut effects_span = None;
    if let Some(e) = n.child(EFFECTS) {
        let (set, st, sspan) = cx.effects(&e);
        effects = set;
        effects_span = Some(e.trimmed_span());
        if st {
            if in_interface || owner.is_some() && vow_hir::items::is_std_path(id.file(db).path(db))
            {
                star = true;
            } else if let Some(s) = sspan {
                cx.star_misplaced(s);
                // Avoid follow-on effect errors in the body.
                effects = Effects::ALL;
            }
        }
    }
    let attrs = attributes(&n);
    let sig = FnSig {
        generics,
        owner,
        self_param,
        params,
        ret,
        ret_written,
        effects,
        star,
        effects_span,
        discardable: attrs.iter().any(|a| a.0 == "discardable"),
        has_body: n.child(BLOCK).is_some(),
        default: n.child(BLOCK).is_some() || attrs.iter().any(|a| a.0 == "default"),
    };
    Arc::new(SigResult {
        sig,
        diags: cx.diags,
    })
}

pub fn empty_sig() -> FnSig {
    FnSig {
        generics: Generics::default(),
        owner: None,
        self_param: None,
        params: Vec::new(),
        ret: Ty::Error,
        ret_written: false,
        effects: Effects::NONE,
        star: false,
        effects_span: None,
        discardable: false,
        has_body: false,
        default: false,
    }
}

pub fn lower_param(cx: &mut Lower, p: &SyntaxNode) -> Param {
    let inout = p.token(INOUT_KW).is_some();
    let name_tok: Option<SyntaxToken> = p.child_tokens().find(|t| t.kind() == IDENT);
    let pat = p
        .children()
        .find(|c| !is_type_node(c.kind()) && c.kind() != ATTRIBUTE);
    let ty_node = p.children().filter(|c| is_type_node(c.kind())).last();
    let ty = match &ty_node {
        Some(t) if t.kind() == FN_TYPE => Ty::Fn(Arc::new(cx.fn_type(t, true))),
        Some(t) => cx.ty(t),
        None => Ty::Error,
    };
    let (name, name_span, pattern) = match (&name_tok, &pat) {
        (Some(t), _) => (t.text().to_string(), t.span(), false),
        (None, Some(pn)) => (pn.text().trim().to_string(), pn.trimmed_span(), true),
        _ => (String::new(), p.trimmed_span(), false),
    };
    Param {
        name,
        ty,
        inout,
        span: p.trimmed_span(),
        name_span,
        pattern,
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Field {
    pub name: String,
    pub ty: Ty,
    pub vis: Vis,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<Ty>,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct AdtDef {
    pub generics: Generics,
    pub fields: Vec<Field>,
    pub variants: Vec<Variant>,
    pub is_enum: bool,
    pub diags: Vec<Diag>,
}

#[salsa::tracked]
pub fn adt_def(db: &dyn Db, id: ItemId) -> Arc<AdtDef> {
    let mut cx = Lower::new(db, id);
    let mut d = AdtDef::default();
    let Some(n) = syntax(db, id) else {
        return Arc::new(d);
    };
    d.generics = cx.generics(&n, id);
    cx.self_ty = Some(Ty::named(
        id,
        d.generics.params.iter().map(|p| p.ty.clone()).collect(),
    ));
    if let Some(fl) = n.child(FIELD_LIST) {
        for f in fl.children_of(FIELD) {
            let Some(name) = f.child_tokens().find(|t| t.kind() == IDENT) else {
                continue;
            };
            let ty = match f.children().find(|c| is_type_node(c.kind())) {
                Some(t) if t.kind() == FN_TYPE => Ty::Fn(Arc::new(cx.fn_type(&t, false))),
                Some(t) => cx.ty(&t),
                None => Ty::Error,
            };
            d.fields.push(Field {
                name: name.text().to_string(),
                ty,
                vis: vow_hir::items::visibility(&f),
                span: name.span(),
            });
        }
    }
    if let Some(vl) = n.child(VARIANT_LIST) {
        d.is_enum = true;
        for v in vl.children_of(VARIANT) {
            let Some(name) = v.child_tokens().find(|t| t.kind() == IDENT) else {
                continue;
            };
            let mut fields = Vec::new();
            for c in v.children() {
                match c.kind() {
                    TUPLE_TYPE => fields.extend(
                        c.children()
                            .filter(|x| is_type_node(x.kind()))
                            .map(|x| cx.ty(&x)),
                    ),
                    UNIT_TYPE => {}
                    FIELD_LIST => {
                        // Named fields were reported by the parser (E0115).
                        for f in c.children_of(FIELD) {
                            if let Some(t) = f.children().find(|x| is_type_node(x.kind())) {
                                fields.push(cx.ty(&t));
                            }
                        }
                    }
                    k if is_type_node(k) => fields.push(cx.ty(&c)),
                    _ => {}
                }
            }
            d.variants.push(Variant {
                name: name.text().to_string(),
                fields,
                span: name.span(),
            });
        }
    }
    if n.kind() == ENUM {
        d.is_enum = true;
    }
    d.diags = cx.diags;
    Arc::new(d)
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct InterfaceDef {
    pub generics: Generics,
    pub supers: Vec<Bound>,
    pub assoc: Vec<String>,
    /// Methods: (name, item).
    pub methods: Vec<(String, ItemId)>,
    pub diags: Vec<Diag>,
}

#[salsa::tracked]
pub fn interface_def(db: &dyn Db, id: ItemId) -> Arc<InterfaceDef> {
    let mut cx = Lower::new(db, id);
    let mut d = InterfaceDef::default();
    let Some(n) = syntax(db, id) else {
        return Arc::new(d);
    };
    d.generics = cx.generics(&n, id);
    cx.self_ty = Some(self_param(id));
    cx.self_iface = Some(id);
    cx.self_iface_args = d.generics.params.iter().map(|p| p.ty.clone()).collect();
    if let Some(s) = n.child(SUPER_INTERFACES) {
        for bs in s.children_of(BOUNDS) {
            for c in bs.children() {
                if let Some(bd) = cx.bound(&c) {
                    d.supers.push(bd);
                }
            }
        }
    }
    d.assoc = interface_assoc_names(db, id);
    for c in item_children(db, id).iter() {
        if let Some(i) = info(db, *c) {
            if i.kind == ItemKind::Method {
                d.methods.push((i.name, *c));
            }
        }
    }
    d.diags = cx.diags;
    Arc::new(d)
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ImplDef {
    pub generics: Generics,
    pub iface: Option<(ItemId, Vec<Ty>)>,
    pub iface_span: Span,
    pub self_ty: Ty,
    pub self_span: Span,
    pub assoc: Vec<(Arc<str>, Ty)>,
    pub methods: Vec<(String, ItemId)>,
    pub consts: Vec<(String, ItemId)>,
    pub diags: Vec<Diag>,
}

#[salsa::tracked]
pub fn impl_def(db: &dyn Db, id: ItemId) -> Arc<ImplDef> {
    let mut cx = Lower::new(db, id);
    let empty = ImplDef {
        generics: Generics::default(),
        iface: None,
        iface_span: Span::at(0),
        self_ty: Ty::Error,
        self_span: Span::at(0),
        assoc: Vec::new(),
        methods: Vec::new(),
        consts: Vec::new(),
        diags: Vec::new(),
    };
    let Some(n) = syntax(db, id) else {
        return Arc::new(empty);
    };
    let generics = cx.generics(&n, id);
    let types: Vec<SyntaxNode> = n.children().filter(|c| is_type_node(c.kind())).collect();
    let has_for = n.token(FOR_KW).is_some();
    let (iface_node, self_node) = if has_for && types.len() >= 2 {
        (Some(types[0].clone()), types[1].clone())
    } else if let Some(t) = types.first() {
        (None, t.clone())
    } else {
        return Arc::new(empty);
    };
    let self_ty = cx.ty(&self_node);
    cx.self_ty = Some(self_ty.clone());
    let mut iface = None;
    let mut iface_span = Span::at(0);
    if let Some(i) = &iface_node {
        iface_span = i.trimmed_span();
        if let Some(Bound::Iface {
            iface: id, args, ..
        }) = cx.bound(i)
        {
            iface = Some((id, args));
        }
    }
    let mut assoc = Vec::new();
    if let Some(l) = n.child(ITEM_LIST) {
        for a in l.children_of(ASSOC_TYPE) {
            let Some(name) = a.child_tokens().find(|t| t.kind() == IDENT) else {
                continue;
            };
            if let Some(t) = a.children().find(|c| is_type_node(c.kind())) {
                let ty = cx.ty(&t);
                assoc.push((Arc::from(name.text()), ty));
            }
        }
    }
    let mut methods = Vec::new();
    let mut consts = Vec::new();
    for c in item_children(db, id).iter() {
        if let Some(i) = info(db, *c) {
            match i.kind {
                ItemKind::Method => methods.push((i.name, *c)),
                ItemKind::AssocConst => consts.push((i.name, *c)),
                _ => {}
            }
        }
    }
    Arc::new(ImplDef {
        generics,
        iface,
        iface_span,
        self_ty,
        self_span: self_node.trimmed_span(),
        assoc,
        methods,
        consts,
        diags: cx.diags,
    })
}

/// The declared type of a constant.
#[salsa::tracked]
pub fn const_ty(db: &dyn Db, id: ItemId) -> Ty {
    let mut cx = Lower::new(db, id);
    cx.report = false;
    if let Some(o) = info(db, id).and_then(|i| i.parent) {
        owner_context(db, o, &mut cx);
    }
    let Some(n) = syntax(db, id) else {
        return Ty::Error;
    };
    let t = n.children().find(|c| is_type_node(c.kind()));
    t.map(|t| cx.ty(&t)).unwrap_or(Ty::Error)
}

/// Why an interface cannot be used as `any I` (7.10), naming the method.
/// Read from the methods' syntax, not their lowered signatures: a method
/// may mention `any I` of its own interface, and lowering that signature
/// asks this question.
pub fn not_object_safe(db: &dyn Db, iface: ItemId) -> Option<String> {
    for i in with_supers(db, iface) {
        for c in item_children(db, i).iter() {
            let Some(it) = info(db, *c) else { continue };
            if it.kind != ItemKind::Method {
                continue;
            }
            let Some(m) = syntax(db, *c) else { continue };
            if let Some(why) = method_not_object_safe(&m) {
                return Some(format!("its method `{}` {why}", it.name));
            }
        }
    }
    None
}

fn method_not_object_safe(m: &SyntaxNode) -> Option<&'static str> {
    // A default method is not part of what an implementation provides.
    if m.child(BLOCK).is_some() {
        return None;
    }
    let star = |n: &SyntaxNode| {
        n.descendants()
            .filter(|d| d.kind() == EFFECTS)
            .any(|e| e.token(STAR).is_some())
    };
    let params = m.child(PARAM_LIST);
    let ret = m.child(RET_TYPE);
    if m.child(EFFECTS).is_some_and(|e| e.token(STAR).is_some())
        || params.as_ref().is_some_and(star)
    {
        return Some("declares `uses *`");
    }
    if params.as_ref().and_then(|p| p.child(SELF_PARAM)).is_none() {
        return Some("does not take `self`");
    }
    if m.child(GENERIC_PARAMS)
        .is_some_and(|g| g.children_of(GENERIC_PARAM).next().is_some())
    {
        return Some("has type parameters");
    }
    // `Self` other than `Self.Item`, whose associated type `any` fixes.
    let mentions_self = |n: &SyntaxNode| {
        let toks: Vec<_> = n.tokens().filter(|t| !t.kind().is_trivia()).collect();
        toks.iter().enumerate().any(|(k, t)| {
            t.kind() == SELF_TYPE_KW && toks.get(k + 1).is_none_or(|nx| nx.kind() != DOT)
        })
    };
    let in_params = params.as_ref().is_some_and(|p| {
        p.children()
            .filter(|c| c.kind() != SELF_PARAM)
            .any(|c| mentions_self(&c))
    });
    if in_params || ret.as_ref().is_some_and(mentions_self) {
        return Some("mentions `Self`");
    }
    None
}

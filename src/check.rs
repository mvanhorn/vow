//! Name resolution, declaration collection, and signature checking.
//! Function bodies are checked in `check_body.rs`.

use std::collections::HashMap;

use crate::ast::{self, *};
use crate::diag::{Diagnostic, Diagnostics};
use crate::source::{SourceMap, Span};
use crate::types::*;

pub type ModId = u32;
pub type LocalId = u32;
pub type ConstId = u32;

pub const IFACE_EQ: IfaceId = 0;
pub const IFACE_ORD: IfaceId = 1;
pub const IFACE_HASH: IfaceId = 2;
pub const IFACE_SHOW: IfaceId = 3;
/// Pseudo-interface for the structural `debug()` method (quoted strings).
pub const IFACE_DEBUG: IfaceId = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Def {
    Fn(FnId),
    Adt(AdtId),
    Iface(IfaceId),
    Const(ConstId),
    Alias(u32),
    Variant(AdtId, u32),
    /// Several enums in scope share this variant name.
    AmbiguousVariant,
    Prim(Prim),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Prim {
    Int,
    Float,
    Bool,
    Str,
    List,
    Map,
    Set,
    Never,
}

pub struct ModuleInfo {
    pub name: String,
    pub file: u32,
    pub ast: ast::Module,
    pub ns: HashMap<String, Def>,
    pub imports: HashMap<String, ModId>,
    pub is_std: bool,
    pub is_prelude: bool,
}

#[derive(Clone, Debug)]
pub struct ParamInfo {
    pub name: String,
    pub bounds: Vec<IfaceId>,
}

#[derive(Clone, Debug)]
pub enum AdtKind {
    Struct { fields: Vec<(String, Ty, bool)> },
    Enum { variants: Vec<VariantInfo> },
}

#[derive(Clone, Debug)]
pub struct VariantInfo {
    pub name: String,
    pub fields: Vec<(Option<String>, Ty)>,
}

pub struct AdtDef {
    pub name: String,
    pub module: ModId,
    pub generics: Vec<ParamId>,
    pub kind: AdtKind,
    pub span: Span,
    pub is_pub: bool,
    /// Index into the module's items.
    pub item: usize,
}

#[derive(Clone, Debug)]
pub struct FnParam {
    pub name: String,
    pub ty: Ty,
    pub inout: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnOwner {
    Free,
    /// Method in an impl block (index into `impls`).
    Impl(u32),
    /// Interface method declaration (no body).
    Iface(IfaceId),
    Test,
}

pub struct FnDef {
    pub name: String,
    pub module: ModId,
    pub generics: Vec<ParamId>,
    pub self_kind: Option<SelfKind>,
    pub self_ty: Option<Ty>,
    pub params: Vec<FnParam>,
    pub ret: Ty,
    pub effects: Effects,
    pub declared_effects_span: Option<Span>,
    pub owner: FnOwner,
    pub extern_name: Option<String>,
    pub is_pub: bool,
    pub span: Span,
    pub sig_span: Span,
    /// Location of the AST: module, item index, method index within impl.
    pub loc: (ModId, usize, Option<usize>),
    pub body: Option<FnBody>,
}

#[derive(Clone, Debug, Default)]
pub struct FnBody {
    pub locals: Vec<LocalInfo>,
    pub param_locals: Vec<LocalId>,
    pub self_local: Option<LocalId>,
}

#[derive(Clone, Debug)]
pub struct LocalInfo {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    pub inout: bool,
    pub star: bool,
    pub span: Span,
}

pub struct IfaceDef {
    pub name: String,
    pub module: ModId,
    pub self_param: ParamId,
    /// Method name -> FnId (declaration, no body).
    pub methods: Vec<(String, FnId)>,
    pub span: Span,
}

pub struct ImplDef {
    pub module: ModId,
    pub generics: Vec<ParamId>,
    pub iface: Option<IfaceId>,
    pub target: Ty,
    pub methods: Vec<(String, FnId)>,
    pub span: Span,
}

pub struct ConstDef {
    pub name: String,
    pub module: ModId,
    pub ty: Ty,
    pub item: usize,
    pub is_pub: bool,
}

#[derive(Clone, Debug)]
pub enum Res {
    Local(LocalId),
    Fn(FnId, Vec<Ty>),
    Const(ConstId),
    /// Enum variant constructor or unit variant value.
    Variant(AdtId, u32, Vec<Ty>),
    Module(ModId),
    Type(Ty),
    /// Method call resolved to a concrete function; type args cover impl+method generics.
    Method(FnId, Vec<Ty>),
    /// Interface method resolved at monomorphization time.
    IfaceMethod(IfaceId, String, Ty),
    /// Built-in structural method (to_str, cmp, eq, hash) on any type.
    Structural(IfaceId, Ty),
    Field(u32),
    TupleField(u32),
    /// Calling a value of function type (closure, function-typed field).
    CallValue,
    /// Calling a struct-typed field of function type: `self.f(x)`.
    StructLitAdt(AdtId, Vec<Ty>),
}

#[derive(Clone, Debug)]
pub struct ClosureInfo {
    pub captures: Vec<LocalId>,
    pub params: Vec<LocalId>,
    pub fn_ty: FnTy,
    pub owner: FnId,
}

pub struct Checker<'a> {
    pub sm: &'a SourceMap,
    pub diags: &'a mut Diagnostics,
    pub modules: Vec<ModuleInfo>,
    pub adts: Vec<AdtDef>,
    pub fns: Vec<FnDef>,
    pub ifaces: Vec<IfaceDef>,
    pub impls: Vec<ImplDef>,
    pub consts: Vec<ConstDef>,
    pub aliases: Vec<(ModId, usize, Option<Ty>)>,
    pub params: Vec<ParamInfo>,
    pub tests: Vec<(String, FnId)>,
    // side tables
    pub expr_ty: Vec<Ty>,
    pub res: Vec<Option<Res>>,
    pub pat_local: HashMap<(u32, u32, u32), LocalId>,
    pub closures: HashMap<ExprId, ClosureInfo>,
    /// For `?` expressions: whether the operand is an Option (true) or Result.
    pub try_is_option: HashMap<ExprId, bool>,
    /// Method calls where the receiver is passed `inout` (mutating methods).
    pub inout_recv: HashMap<ExprId, bool>,
    pub option_adt: AdtId,
    pub result_adt: AdtId,
    pub range_adt: AdtId,
    pub prelude: ModId,
    // inference state
    pub(crate) vars: Vec<Option<Ty>>,
    /// Effect policy from vow.toml for user modules.
    pub effect_policy: Option<Effects>,
    pub main_fn: Option<FnId>,
}

impl TyNames for Checker<'_> {
    fn adt_name(&self, id: AdtId) -> String {
        self.adts[id as usize].name.clone()
    }
    fn param_name(&self, id: ParamId) -> String {
        self.params[id as usize].name.clone()
    }
}

impl<'a> Checker<'a> {
    pub fn new(sm: &'a SourceMap, diags: &'a mut Diagnostics, next_expr_id: u32) -> Checker<'a> {
        Checker {
            sm,
            diags,
            modules: vec![],
            adts: vec![],
            fns: vec![],
            ifaces: vec![],
            impls: vec![],
            consts: vec![],
            aliases: vec![],
            params: vec![],
            tests: vec![],
            expr_ty: vec![Ty::Error; next_expr_id as usize],
            res: vec![None; next_expr_id as usize],
            pat_local: HashMap::new(),
            closures: HashMap::new(),
            try_is_option: HashMap::new(),
            inout_recv: HashMap::new(),
            option_adt: 0,
            result_adt: 0,
            range_adt: 0,
            prelude: 0,
            vars: vec![],
            effect_policy: None,
            main_fn: None,
        }
    }

    pub fn show(&self, t: &Ty) -> String {
        let z = self.zonk(t);
        TyDisplay { ty: &z, names: self }.to_string()
    }

    pub fn err(&mut self, d: Diagnostic) {
        self.diags.push(d);
    }

    pub fn add_module(&mut self, name: String, file: u32, ast: ast::Module, is_std: bool, is_prelude: bool) -> ModId {
        self.modules.push(ModuleInfo { name, file, ast, ns: HashMap::new(), imports: HashMap::new(), is_std, is_prelude });
        (self.modules.len() - 1) as ModId
    }

    // ------------------------------------------------------------------ collection

    /// Register every item's name in its module namespace.
    pub fn collect(&mut self) {
        // builtin interfaces occupy ids 0..4 and are declared in the prelude source.
        for m in 0..self.modules.len() {
            let items = std::mem::take(&mut self.modules[m].ast.items);
            for (idx, item) in items.iter().enumerate() {
                let m = m as ModId;
                match item {
                    Item::Fn(f) => {
                        let id = self.fns.len() as FnId;
                        self.fns.push(self.placeholder_fn(f, m, idx, None, FnOwner::Free));
                        self.define(m, &f.name, Def::Fn(id));
                        if f.name.name == "main" && !self.modules[m as usize].is_std {
                            self.main_fn = Some(id);
                        }
                    }
                    Item::Struct(s) => {
                        let id = self.adts.len() as AdtId;
                        self.adts.push(AdtDef {
                            name: s.name.name.clone(),
                            module: m,
                            generics: vec![],
                            kind: AdtKind::Struct { fields: vec![] },
                            span: s.name.span,
                            is_pub: s.is_pub,
                            item: idx,
                        });
                        self.check_type_name(&s.name);
                        self.define(m, &s.name, Def::Adt(id));
                        if self.modules[m as usize].is_prelude && s.name.name == "Range" {
                            self.range_adt = id;
                        }
                    }
                    Item::Enum(e) => {
                        let id = self.adts.len() as AdtId;
                        self.adts.push(AdtDef {
                            name: e.name.name.clone(),
                            module: m,
                            generics: vec![],
                            kind: AdtKind::Enum { variants: vec![] },
                            span: e.name.span,
                            is_pub: e.is_pub,
                            item: idx,
                        });
                        self.check_type_name(&e.name);
                        self.define(m, &e.name, Def::Adt(id));
                        if self.modules[m as usize].is_prelude && e.name.name == "Option" {
                            self.option_adt = id;
                        }
                        if self.modules[m as usize].is_prelude && e.name.name == "Result" {
                            self.result_adt = id;
                        }
                        for (vi, v) in e.variants.iter().enumerate() {
                            let ns = &mut self.modules[m as usize].ns;
                            match ns.get(&v.name.name) {
                                None => {
                                    ns.insert(v.name.name.clone(), Def::Variant(id, vi as u32));
                                }
                                Some(Def::Variant(..)) | Some(Def::AmbiguousVariant) => {
                                    ns.insert(v.name.name.clone(), Def::AmbiguousVariant);
                                }
                                Some(_) => {}
                            }
                        }
                    }
                    Item::Interface(i) => {
                        let id = self.ifaces.len() as IfaceId;
                        let sp = self.params.len() as ParamId;
                        self.params.push(ParamInfo { name: "Self".into(), bounds: vec![id] });
                        self.ifaces.push(IfaceDef {
                            name: i.name.name.clone(),
                            module: m,
                            self_param: sp,
                            methods: vec![],
                            span: i.name.span,
                        });
                        self.define(m, &i.name, Def::Iface(id));
                    }
                    Item::Const(c) => {
                        let id = self.consts.len() as ConstId;
                        self.consts.push(ConstDef { name: c.name.name.clone(), module: m, ty: Ty::Error, item: idx, is_pub: c.is_pub });
                        self.define(m, &c.name, Def::Const(id));
                    }
                    Item::TypeAlias(a) => {
                        let id = self.aliases.len() as u32;
                        self.aliases.push((m, idx, None));
                        self.define(m, &a.name, Def::Alias(id));
                    }
                    Item::Impl(_) | Item::Import(_) | Item::Test(_) => {}
                }
            }
            self.modules[m].ast.items = items;
        }
    }

    fn check_type_name(&mut self, name: &Ident) {
        if !name.name.chars().next().is_some_and(|c| c.is_uppercase()) {
            let fixed: String = {
                let mut c = name.name.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => String::new(),
                }
            };
            self.err(
                Diagnostic::error("E0201", name.span, format!("type names start with an uppercase letter: `{}`", name.name))
                    .fix(format!("rename to `{fixed}`"), name.span, fixed),
            );
        }
    }

    fn define(&mut self, m: ModId, name: &Ident, def: Def) {
        let ns = &mut self.modules[m as usize].ns;
        if let Some(prev) = ns.get(&name.name) {
            if !matches!(prev, Def::Variant(..) | Def::AmbiguousVariant) {
                let d = Diagnostic::error("E0202", name.span, format!("`{}` is defined more than once in this module", name.name))
                    .help("rename one of the definitions");
                self.diags.push(d);
                return;
            }
        }
        ns.insert(name.name.clone(), def);
    }

    fn placeholder_fn(&self, f: &FnDecl, m: ModId, idx: usize, method: Option<usize>, owner: FnOwner) -> FnDef {
        FnDef {
            name: f.name.name.clone(),
            module: m,
            generics: vec![],
            self_kind: f.self_param.map(|s| s.0),
            self_ty: None,
            params: vec![],
            ret: Ty::Unit,
            effects: Effects::NONE,
            declared_effects_span: f.effects.as_ref().map(|e| e.span),
            owner,
            extern_name: f.extern_name.clone(),
            is_pub: f.is_pub,
            span: f.name.span,
            sig_span: f.sig_span,
            loc: (m, idx, method),
            body: None,
        }
    }

    // ------------------------------------------------------------------ type resolution

    pub fn new_param(&mut self, name: &str) -> ParamId {
        self.params.push(ParamInfo { name: name.to_string(), bounds: vec![] });
        (self.params.len() - 1) as ParamId
    }

    /// Look up a name visible in module `m` (module items, then prelude).
    pub fn lookup(&self, m: ModId, name: &str) -> Option<Def> {
        if let Some(d) = self.modules[m as usize].ns.get(name) {
            return Some(*d);
        }
        if let Some(d) = self.modules[self.prelude as usize].ns.get(name) {
            return Some(*d);
        }
        match name {
            "Int" => Some(Def::Prim(Prim::Int)),
            "Float" => Some(Def::Prim(Prim::Float)),
            "Bool" => Some(Def::Prim(Prim::Bool)),
            "Str" => Some(Def::Prim(Prim::Str)),
            "List" => Some(Def::Prim(Prim::List)),
            "Map" => Some(Def::Prim(Prim::Map)),
            "Set" => Some(Def::Prim(Prim::Set)),
            "Never" => Some(Def::Prim(Prim::Never)),
            _ => None,
        }
    }

    pub fn def_is_pub(&self, d: Def) -> bool {
        match d {
            Def::Fn(f) => self.fns[f as usize].is_pub,
            Def::Adt(a) => self.adts[a as usize].is_pub,
            Def::Variant(a, _) => self.adts[a as usize].is_pub,
            Def::Const(c) => self.consts[c as usize].is_pub,
            Def::Iface(_) => true,
            Def::Alias(_) => true,
            Def::AmbiguousVariant => true,
            Def::Prim(_) => true,
        }
    }

    /// Resolve `module.name` across an import.
    pub fn lookup_in_module(&mut self, from: ModId, target: ModId, name: &Ident) -> Option<Def> {
        let d = self.modules[target as usize].ns.get(&name.name).copied();
        match d {
            Some(d) => {
                if !self.def_is_pub(d) && target != from && !self.modules[target as usize].is_std {
                    let mname = self.modules[target as usize].name.clone();
                    self.err(
                        Diagnostic::error("E0203", name.span, format!("`{}` is private to module `{}`", name.name, mname))
                            .help(format!("mark it `pub` in `{mname}` to use it here")),
                    );
                }
                if !self.def_is_pub(d) && self.modules[target as usize].is_std {
                    return None;
                }
                Some(d)
            }
            None => None,
        }
    }

    pub fn resolve_type(&mut self, m: ModId, te: &TypeExpr, generics: &HashMap<String, ParamId>, self_ty: Option<&Ty>) -> Ty {
        match &te.kind {
            TypeExprKind::Unit => Ty::Unit,
            TypeExprKind::SelfType => match self_ty {
                Some(t) => t.clone(),
                None => {
                    self.err(Diagnostic::error("E0204", te.span, "`Self` is only valid inside `impl` and `interface` blocks"));
                    Ty::Error
                }
            },
            TypeExprKind::List(t) => Ty::list(self.resolve_type(m, t, generics, self_ty)),
            TypeExprKind::Option(t) => {
                let inner = self.resolve_type(m, t, generics, self_ty);
                Ty::Adt(self.option_adt, vec![inner])
            }
            TypeExprKind::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.resolve_type(m, t, generics, self_ty)).collect()),
            TypeExprKind::Fn { params, ret, effects } => {
                let params = params.iter().map(|t| self.resolve_type(m, t, generics, self_ty)).collect();
                let ret = ret.as_ref().map(|r| self.resolve_type(m, r, generics, self_ty)).unwrap_or(Ty::Unit);
                let (effects, star) = self.resolve_effects(effects.as_ref());
                Ty::Fn(Box::new(FnTy { params, ret, effects, star }))
            }
            TypeExprKind::Named { path, args } => {
                let targs: Vec<Ty> = args.iter().map(|t| self.resolve_type(m, t, generics, self_ty)).collect();
                if path.len() == 1 {
                    if let Some(p) = generics.get(&path[0].name) {
                        if !targs.is_empty() {
                            self.err(Diagnostic::error("E0205", te.span, "type parameters do not take arguments"));
                        }
                        return Ty::Param(*p);
                    }
                }
                let def = if path.len() == 1 {
                    self.lookup(m, &path[0].name)
                } else if path.len() == 2 {
                    match self.modules[m as usize].imports.get(&path[0].name).copied() {
                        Some(target) => self.lookup_in_module(m, target, &path[1]),
                        None => {
                            self.err(
                                Diagnostic::error("E0206", path[0].span, format!("unknown module `{}`", path[0].name))
                                    .help(format!("add `import {}` at the top of the file", path[0].name)),
                            );
                            return Ty::Error;
                        }
                    }
                } else {
                    None
                };
                let last = path.last().unwrap();
                match def {
                    Some(Def::Prim(p)) => {
                        let want = match p {
                            Prim::List | Prim::Set => 1,
                            Prim::Map => 2,
                            _ => 0,
                        };
                        if targs.len() != want {
                            self.err(Diagnostic::error(
                                "E0205",
                                te.span,
                                format!("`{}` takes {} type argument{}, found {}", last.name, want, if want == 1 { "" } else { "s" }, targs.len()),
                            ));
                            return Ty::Error;
                        }
                        let mut it = targs.into_iter();
                        match p {
                            Prim::Int => Ty::Int,
                            Prim::Float => Ty::Float,
                            Prim::Bool => Ty::Bool,
                            Prim::Str => Ty::Str,
                            Prim::Never => Ty::Never,
                            Prim::List => Ty::List(Box::new(it.next().unwrap())),
                            Prim::Set => Ty::Set(Box::new(it.next().unwrap())),
                            Prim::Map => {
                                let k = it.next().unwrap();
                                let v = it.next().unwrap();
                                Ty::Map(Box::new(k), Box::new(v))
                            }
                        }
                    }
                    Some(Def::Adt(id)) => {
                        let want = self.adts[id as usize].generics.len();
                        if targs.len() != want {
                            self.err(Diagnostic::error(
                                "E0205",
                                te.span,
                                format!(
                                    "`{}` takes {} type argument{}, found {}",
                                    last.name,
                                    want,
                                    if want == 1 { "" } else { "s" },
                                    targs.len()
                                ),
                            ));
                            return Ty::Error;
                        }
                        Ty::Adt(id, targs)
                    }
                    Some(Def::Alias(a)) => self.resolve_alias(a),
                    Some(Def::Iface(_)) => {
                        self.err(
                            Diagnostic::error("E0207", te.span, format!("`{}` is an interface, not a type", last.name))
                                .help(format!("use a generic parameter with a bound: `fn f[T: {}](x: T)`", last.name)),
                        );
                        Ty::Error
                    }
                    _ => {
                        let mut d = Diagnostic::error("E0208", last.span, format!("unknown type `{}`", last.name));
                        let suggestion = match last.name.as_str() {
                            "String" | "string" | "str" => Some("Str"),
                            "i32" | "i64" | "int" | "usize" | "u32" | "u64" | "isize" | "Integer" | "Long" => Some("Int"),
                            "f32" | "f64" | "float" | "double" | "Double" | "Number" => Some("Float"),
                            "bool" | "boolean" | "Boolean" => Some("Bool"),
                            "Vec" | "Array" | "list" => Some("List"),
                            "HashMap" | "Dict" | "dict" | "BTreeMap" => Some("Map"),
                            "HashSet" | "BTreeSet" => Some("Set"),
                            "void" => Some("()"),
                            _ => None,
                        };
                        if let Some(s) = suggestion {
                            if s == "List" {
                                d = d.help("lists are written `[T]`, for example `[Int]`");
                            } else {
                                d = d.fix(format!("use `{s}`"), last.span, s);
                            }
                        } else if let Some(s) = self.similar_type_name(m, &last.name) {
                            d = d.fix(format!("did you mean `{s}`?"), last.span, s);
                        }
                        self.err(d);
                        Ty::Error
                    }
                }
            }
        }
    }

    fn resolve_alias(&mut self, a: u32) -> Ty {
        let (m, idx, cached) = self.aliases[a as usize].clone();
        if let Some(t) = cached {
            return t;
        }
        // guard against cycles
        self.aliases[a as usize].2 = Some(Ty::Error);
        let te = match &self.modules[m as usize].ast.items[idx] {
            Item::TypeAlias(al) => al.ty.clone(),
            _ => unreachable!(),
        };
        let t = self.resolve_type(m, &te, &HashMap::new(), None);
        self.aliases[a as usize].2 = Some(t.clone());
        t
    }

    fn similar_type_name(&self, m: ModId, name: &str) -> Option<String> {
        let mut cands: Vec<String> = vec!["Int", "Float", "Bool", "Str", "Map", "Set"].into_iter().map(String::from).collect();
        for ns in [&self.modules[m as usize].ns, &self.modules[self.prelude as usize].ns] {
            for (k, d) in ns {
                if matches!(d, Def::Adt(_) | Def::Alias(_)) {
                    cands.push(k.clone());
                }
            }
        }
        best_match(name, &cands)
    }

    pub fn resolve_effects(&mut self, spec: Option<&EffectSpec>) -> (Effects, bool) {
        let mut eff = Effects::NONE;
        let mut star = false;
        if let Some(spec) = spec {
            star = spec.star;
            for n in &spec.names {
                match Effects::from_name(&n.name) {
                    Some(e) => eff = eff.union(e),
                    None => {
                        let mut d = Diagnostic::error("E0401", n.span, format!("unknown effect `{}`", n.name))
                            .help(format!("effects are: {}", EFFECT_NAMES.join(", ")));
                        if let Some(s) = best_match(&n.name, &EFFECT_NAMES.iter().map(|s| s.to_string()).collect::<Vec<_>>()) {
                            d = d.fix(format!("did you mean `{s}`?"), n.span, s);
                        }
                        self.err(d);
                    }
                }
            }
        }
        (eff, star)
    }

    fn resolve_generics(&mut self, m: ModId, gs: &[GenericParam], map: &mut HashMap<String, ParamId>) -> Vec<ParamId> {
        let mut ids = Vec::new();
        for g in gs {
            let id = self.new_param(&g.name.name);
            map.insert(g.name.name.clone(), id);
            ids.push(id);
        }
        for (g, id) in gs.iter().zip(&ids) {
            let mut bounds = Vec::new();
            for b in &g.bounds {
                if let TypeExprKind::Named { path, .. } = &b.kind {
                    let def = if path.len() == 1 {
                        self.lookup(m, &path[0].name)
                    } else {
                        self.modules[m as usize]
                            .imports
                            .get(&path[0].name)
                            .copied()
                            .and_then(|t| self.modules[t as usize].ns.get(&path[1].name).copied())
                    };
                    match def {
                        Some(Def::Iface(i)) => bounds.push(i),
                        _ => self.err(
                            Diagnostic::error("E0209", b.span, "a generic bound must be an interface")
                                .help("built-in interfaces: Eq, Ord, Hash, Show"),
                        ),
                    }
                } else {
                    self.err(Diagnostic::error("E0209", b.span, "a generic bound must be an interface"));
                }
            }
            self.params[*id as usize].bounds = bounds;
        }
        ids
    }

    // ------------------------------------------------------------------ signatures

    pub fn resolve_signatures(&mut self) {
        // ADT generics first (so types referencing them resolve arity correctly)
        for a in 0..self.adts.len() {
            let (m, idx) = (self.adts[a].module, self.adts[a].item);
            let gs = match &self.modules[m as usize].ast.items[idx] {
                Item::Struct(s) => s.generics.clone(),
                Item::Enum(e) => e.generics.clone(),
                _ => unreachable!(),
            };
            let mut map = HashMap::new();
            let ids = self.resolve_generics(m, &gs, &mut map);
            self.adts[a].generics = ids;
        }
        for a in 0..self.adts.len() {
            let (m, idx) = (self.adts[a].module, self.adts[a].item);
            let map: HashMap<String, ParamId> =
                self.adts[a].generics.iter().map(|p| (self.params[*p as usize].name.clone(), *p)).collect();
            let item = self.modules[m as usize].ast.items[idx].clone();
            match item {
                Item::Struct(s) => {
                    let mut fields = Vec::new();
                    let mut seen = HashMap::new();
                    for f in &s.fields {
                        if seen.insert(f.name.name.clone(), ()).is_some() {
                            self.err(Diagnostic::error("E0210", f.name.span, format!("duplicate field `{}`", f.name.name)));
                        }
                        let t = self.resolve_type(m, &f.ty, &map, None);
                        fields.push((f.name.name.clone(), t, f.is_pub || s.is_pub));
                    }
                    self.adts[a].kind = AdtKind::Struct { fields };
                }
                Item::Enum(e) => {
                    let mut variants = Vec::new();
                    for v in &e.variants {
                        let fields = v
                            .fields
                            .iter()
                            .map(|(n, t)| (n.as_ref().map(|n| n.name.clone()), self.resolve_type(m, t, &map, None)))
                            .collect();
                        variants.push(VariantInfo { name: v.name.name.clone(), fields });
                    }
                    if variants.is_empty() {
                        self.err(Diagnostic::error("E0211", e.name.span, "an enum needs at least one variant"));
                    }
                    self.adts[a].kind = AdtKind::Enum { variants };
                }
                _ => unreachable!(),
            }
        }
        self.check_recursive_structs();
        // interfaces
        for i in 0..self.ifaces.len() {
            let m = self.ifaces[i].module;
            let decl = self.modules[m as usize]
                .ast
                .items
                .iter()
                .find_map(|it| match it {
                    Item::Interface(d) if d.name.span == self.ifaces[i].span => Some(d.clone()),
                    _ => None,
                })
                .unwrap();
            let self_ty = Ty::Param(self.ifaces[i].self_param);
            let idx = self.modules[m as usize]
                .ast
                .items
                .iter()
                .position(|it| matches!(it, Item::Interface(d) if d.name.span == self.ifaces[i].span))
                .unwrap();
            let mut methods = Vec::new();
            for (mi, f) in decl.methods.iter().enumerate() {
                let id = self.fns.len() as FnId;
                let ph = self.placeholder_fn(f, m, idx, Some(mi), FnOwner::Iface(i as IfaceId));
                self.fns.push(ph);
                self.resolve_fn_sig(id, f, &HashMap::new(), Some(self_ty.clone()), vec![]);
                methods.push((f.name.name.clone(), id));
            }
            self.ifaces[i].methods = methods;
        }
        // free functions
        for f in 0..self.fns.len() {
            if self.fns[f].owner != FnOwner::Free {
                continue;
            }
            let (m, idx, _) = self.fns[f].loc;
            let decl = match &self.modules[m as usize].ast.items[idx] {
                Item::Fn(d) => d.clone(),
                _ => unreachable!(),
            };
            self.resolve_fn_sig(f as FnId, &decl, &HashMap::new(), None, vec![]);
        }
        // impls
        for m in 0..self.modules.len() {
            let n = self.modules[m].ast.items.len();
            for idx in 0..n {
                let item = self.modules[m].ast.items[idx].clone();
                if let Item::Impl(imp) = item {
                    self.collect_impl(m as ModId, idx, &imp);
                }
            }
        }
        // consts
        for c in 0..self.consts.len() {
            let (m, idx) = (self.consts[c].module, self.consts[c].item);
            if let Item::Const(cd) = &self.modules[m as usize].ast.items[idx] {
                if let Some(te) = cd.ty.clone() {
                    self.consts[c].ty = self.resolve_type(m, &te, &HashMap::new(), None);
                }
            }
        }
        // tests
        for m in 0..self.modules.len() {
            let n = self.modules[m].ast.items.len();
            for idx in 0..n {
                if let Item::Test(t) = &self.modules[m].ast.items[idx] {
                    let name = t.name.clone();
                    let span = t.span;
                    let id = self.fns.len() as FnId;
                    self.fns.push(FnDef {
                        name: format!("test:{name}"),
                        module: m as ModId,
                        generics: vec![],
                        self_kind: None,
                        self_ty: None,
                        params: vec![],
                        ret: Ty::Unit,
                        effects: Effects::ALL,
                        declared_effects_span: None,
                        owner: FnOwner::Test,
                        extern_name: None,
                        is_pub: false,
                        span,
                        sig_span: span,
                        loc: (m as ModId, idx, None),
                        body: None,
                    });
                    self.tests.push((name, id));
                }
            }
        }
    }

    fn check_recursive_structs(&mut self) {
        // A struct may not contain itself inline (directly or through other structs or tuples).
        for a in 0..self.adts.len() {
            if !matches!(self.adts[a].kind, AdtKind::Struct { .. }) {
                continue;
            }
            let mut stack = vec![];
            if self.struct_contains(a as AdtId, a as AdtId, &mut stack) {
                let name = self.adts[a].name.clone();
                let sp = self.adts[a].span;
                self.err(
                    Diagnostic::error("E0212", sp, format!("struct `{name}` contains itself, so it would have infinite size"))
                        .help(format!("store it in a list (`[{name}]`), an optional enum (`{name}?` is an enum and is fine), or make the recursive part an enum")),
                );
            }
        }
    }

    fn struct_contains(&self, target: AdtId, cur: AdtId, stack: &mut Vec<AdtId>) -> bool {
        if stack.contains(&cur) {
            return false;
        }
        stack.push(cur);
        let res = match &self.adts[cur as usize].kind {
            AdtKind::Struct { fields } => fields.iter().any(|(_, t, _)| self.ty_contains_struct(target, t, stack)),
            AdtKind::Enum { .. } => false,
        };
        stack.pop();
        res
    }

    fn ty_contains_struct(&self, target: AdtId, t: &Ty, stack: &mut Vec<AdtId>) -> bool {
        match t {
            Ty::Adt(id, _) => {
                if matches!(self.adts[*id as usize].kind, AdtKind::Struct { .. }) {
                    *id == target || self.struct_contains(target, *id, stack)
                } else {
                    false
                }
            }
            Ty::Tuple(ts) => ts.iter().any(|t| self.ty_contains_struct(target, t, stack)),
            _ => false,
        }
    }

    fn resolve_fn_sig(&mut self, id: FnId, f: &FnDecl, outer: &HashMap<String, ParamId>, self_ty: Option<Ty>, outer_ids: Vec<ParamId>) {
        let m = self.fns[id as usize].module;
        let mut map = outer.clone();
        let own = self.resolve_generics(m, &f.generics, &mut map);
        let mut generics = outer_ids;
        generics.extend(own);
        let mut params = Vec::new();
        let mut seen: HashMap<String, Span> = HashMap::new();
        for p in &f.params {
            if let Some(prev) = seen.insert(p.name.name.clone(), p.name.span) {
                self.err(
                    Diagnostic::error("E0213", p.name.span, format!("parameter `{}` is declared twice", p.name.name)).label(prev, "first declared here"),
                );
            }
            let ty = self.resolve_type(m, &p.ty, &map, self_ty.as_ref());
            params.push(FnParam { name: p.name.name.clone(), ty, inout: p.inout });
        }
        let ret = f.ret.as_ref().map(|r| self.resolve_type(m, r, &map, self_ty.as_ref())).unwrap_or(Ty::Unit);
        let (effects, star) = self.resolve_effects(f.effects.as_ref());
        if star {
            let sp = f.effects.as_ref().unwrap().span;
            self.err(
                Diagnostic::error("E0402", sp, "`uses *` is only valid on function-typed parameters")
                    .help("declare the effects this function needs, for example `uses io`"),
            );
        }
        if f.self_param.is_some() && self_ty.is_none() {
            let sp = f.self_param.unwrap().1;
            self.err(Diagnostic::error("E0214", sp, "`self` parameters are only allowed in `impl` and `interface` blocks"));
        }
        if f.extern_name.is_some() && !self.modules[m as usize].is_std && !effects.contains(Effects::from_name("ffi").unwrap()) {
            self.err(
                Diagnostic::error("E0403", f.name.span, "`extern` functions outside the standard library must declare the `ffi` effect")
                    .help("the compiler cannot verify what foreign code does; add `uses ffi` and list `ffi` in vow.toml"),
            );
        }
        let fd = &mut self.fns[id as usize];
        fd.generics = generics;
        fd.params = params;
        fd.ret = ret;
        fd.effects = effects;
        fd.self_ty = self_ty;
    }

    fn collect_impl(&mut self, m: ModId, idx: usize, imp: &ImplDecl) {
        let mut map = HashMap::new();
        let gids = self.resolve_generics(m, &imp.generics, &mut map);
        let target = self.resolve_type(m, &imp.target, &map, None);
        if target.is_error() {
            return;
        }
        let iface = match &imp.interface {
            None => None,
            Some(te) => {
                let def = match &te.kind {
                    TypeExprKind::Named { path, .. } if path.len() == 1 => self.lookup(m, &path[0].name),
                    TypeExprKind::Named { path, .. } if path.len() == 2 => self.modules[m as usize]
                        .imports
                        .get(&path[0].name)
                        .copied()
                        .and_then(|t| self.modules[t as usize].ns.get(&path[1].name).copied()),
                    _ => None,
                };
                match def {
                    Some(Def::Iface(i)) => Some(i),
                    _ => {
                        self.err(Diagnostic::error("E0215", te.span, "expected an interface name after `impl`"));
                        return;
                    }
                }
            }
        };
        let impl_id = self.impls.len() as u32;
        self.impls.push(ImplDef { module: m, generics: gids.clone(), iface, target: target.clone(), methods: vec![], span: imp.span });
        let mut methods = Vec::new();
        for (mi, f) in imp.methods.iter().enumerate() {
            let id = self.fns.len() as FnId;
            let mut ph = self.placeholder_fn(f, m, idx, Some(mi), FnOwner::Impl(impl_id));
            if iface.is_some() {
                ph.is_pub = true;
            }
            self.fns.push(ph);
            self.resolve_fn_sig(id, f, &map, Some(target.clone()), gids.clone());
            if methods.iter().any(|(n, _): &(String, FnId)| n == &f.name.name) {
                self.err(Diagnostic::error("E0216", f.name.span, format!("method `{}` is defined twice in this impl", f.name.name)));
            }
            methods.push((f.name.name.clone(), id));
        }
        // Interface conformance
        if let Some(i) = iface {
            let decl_methods = self.ifaces[i as usize].methods.clone();
            let iname = self.ifaces[i as usize].name.clone();
            for (name, decl_id) in &decl_methods {
                match methods.iter().find(|(n, _)| n == name) {
                    None => {
                        let stub = self.method_stub(*decl_id, &target);
                        let at = Span::new(imp.span.file, imp.span.hi - 1, imp.span.hi - 1);
                        self.err(
                            Diagnostic::error("E0217", imp.span.empty_at(), format!("`impl {iname}` is missing method `{name}`"))
                                .fix(format!("add `{name}`"), at, format!("    {stub}\n")),
                        );
                    }
                    Some((_, impl_fn)) => {
                        // compare signature with Self := target
                        let sp = self.ifaces[i as usize].self_param;
                        let d = &self.fns[*decl_id as usize];
                        let subst = |p: ParamId| if p == sp { Some(target.clone()) } else { None };
                        let want_params: Vec<Ty> = d.params.iter().map(|p| p.ty.subst(&subst)).collect();
                        let want_ret = d.ret.subst(&subst);
                        let got = &self.fns[*impl_fn as usize];
                        let got_params: Vec<Ty> = got.params.iter().map(|p| p.ty.clone()).collect();
                        if got_params != want_params || got.ret != want_ret || got.self_kind != d.self_kind {
                            let span = got.span;
                            let stub = self.method_stub(*decl_id, &target);
                            self.err(
                                Diagnostic::error("E0218", span, format!("method `{name}` does not match its declaration in `{iname}`"))
                                    .help(format!("expected: {stub}")),
                            );
                        }
                    }
                }
            }
            for (name, f) in &methods {
                if !decl_methods.iter().any(|(n, _)| n == name) {
                    let sp = self.fns[*f as usize].span;
                    self.err(Diagnostic::error("E0219", sp, format!("`{name}` is not a method of interface `{iname}`")));
                }
            }
        }
        self.impls[impl_id as usize].methods = methods;
    }

    fn method_stub(&self, decl: FnId, target: &Ty) -> String {
        let d = &self.fns[decl as usize];
        let mut parts = Vec::new();
        if let Some(k) = d.self_kind {
            parts.push(if k == SelfKind::Inout { "inout self".to_string() } else { "self".to_string() });
        }
        let sp = match d.owner {
            FnOwner::Iface(i) => Some(self.ifaces[i as usize].self_param),
            _ => None,
        };
        let subst = |p: ParamId| if Some(p) == sp { Some(target.clone()) } else { None };
        for p in &d.params {
            parts.push(format!("{}: {}", p.name, TyDisplay { ty: &p.ty.subst(&subst), names: self }));
        }
        let ret = d.ret.subst(&subst);
        let ret_s = if ret == Ty::Unit { String::new() } else { format!(" -> {}", TyDisplay { ty: &ret, names: self }) };
        format!("fn {}({}){} {{ }}", d.name, parts.join(", "), ret_s)
    }

    // ------------------------------------------------------------------ inference

    pub fn fresh(&mut self) -> Ty {
        self.vars.push(None);
        Ty::Var((self.vars.len() - 1) as u32)
    }

    pub fn resolve(&self, t: &Ty) -> Ty {
        let mut t = t.clone();
        while let Ty::Var(v) = t {
            match &self.vars[v as usize] {
                Some(inner) => t = inner.clone(),
                None => return t,
            }
        }
        t
    }

    pub fn zonk(&self, t: &Ty) -> Ty {
        let t = self.resolve(t);
        match t {
            Ty::List(x) => Ty::List(Box::new(self.zonk(&x))),
            Ty::Set(x) => Ty::Set(Box::new(self.zonk(&x))),
            Ty::Map(k, v) => Ty::Map(Box::new(self.zonk(&k)), Box::new(self.zonk(&v))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.zonk(t)).collect()),
            Ty::Adt(id, ts) => Ty::Adt(id, ts.iter().map(|t| self.zonk(t)).collect()),
            Ty::Fn(f) => Ty::Fn(Box::new(FnTy {
                params: f.params.iter().map(|t| self.zonk(t)).collect(),
                ret: self.zonk(&f.ret),
                effects: f.effects,
                star: f.star,
            })),
            other => other,
        }
    }

    fn occurs(&self, v: u32, t: &Ty) -> bool {
        match self.resolve(t) {
            Ty::Var(w) => v == w,
            Ty::List(x) | Ty::Set(x) => self.occurs(v, &x),
            Ty::Map(k, val) => self.occurs(v, &k) || self.occurs(v, &val),
            Ty::Tuple(ts) | Ty::Adt(_, ts) => ts.iter().any(|t| self.occurs(v, t)),
            Ty::Fn(f) => f.params.iter().any(|t| self.occurs(v, t)) || self.occurs(v, &f.ret),
            _ => false,
        }
    }

    /// Structural unification. Function effects must match exactly here;
    /// effect subsumption is handled in `coerce`.
    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let a = self.resolve(a);
        let b = self.resolve(b);
        match (&a, &b) {
            (Ty::Error, _) | (_, Ty::Error) => true,
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), t) | (t, Ty::Var(x)) => {
                if self.occurs(*x, t) {
                    return false;
                }
                self.vars[*x as usize] = Some(t.clone());
                true
            }
            (Ty::List(x), Ty::List(y)) | (Ty::Set(x), Ty::Set(y)) => self.unify(x, y),
            (Ty::Map(k1, v1), Ty::Map(k2, v2)) => self.unify(k1, k2) && self.unify(v1, v2),
            (Ty::Tuple(xs), Ty::Tuple(ys)) => xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.unify(x, y)),
            (Ty::Adt(i, xs), Ty::Adt(j, ys)) => i == j && xs.iter().zip(ys).all(|(x, y)| self.unify(x, y)),
            (Ty::Fn(f), Ty::Fn(g)) => {
                f.params.len() == g.params.len()
                    && f.params.iter().zip(&g.params).all(|(x, y)| self.unify(x, y))
                    && self.unify(&f.ret, &g.ret)
                    && (f.effects == g.effects || f.star || g.star)
            }
            _ => a == b,
        }
    }

    /// Unify `actual` into `expected`, allowing Never and function effect subsumption.
    pub fn coerce(&mut self, actual: &Ty, expected: &Ty) -> bool {
        let a = self.resolve(actual);
        let e = self.resolve(expected);
        if a == Ty::Never {
            return true;
        }
        if let (Ty::Fn(f), Ty::Fn(g)) = (&a, &e) {
            if f.params.len() != g.params.len() {
                return false;
            }
            let ok = f.params.iter().zip(&g.params).all(|(x, y)| self.unify(x, y)) && self.coerce(&f.ret, &g.ret);
            return ok && (g.star || g.effects.contains(f.effects));
        }
        self.unify(&a, &e)
    }
}

pub fn best_match(name: &str, cands: &[String]) -> Option<String> {
    let lname = name.to_lowercase();
    let mut best: Option<(usize, &String)> = None;
    for c in cands {
        if c == name {
            continue;
        }
        let lc = c.to_lowercase();
        let mut d = edit_distance(&lname, &lc);
        let limit = (name.len().max(c.len()) / 3).max(1);
        // `write_file` -> `write`, `read_to_string` -> `read`: a shared word prefix counts as close.
        let word = |a: &str, b: &str| b.len() >= 3 && a.starts_with(b) && a[b.len()..].starts_with('_');
        if d > limit && (word(&lname, &lc) || word(&lc, &lname)) {
            d = limit;
        }
        if d <= limit && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c.clone())
}

pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // Optimal string alignment distance: an adjacent swap (`cuont`) is one edit.
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[a.len()][b.len()]
}

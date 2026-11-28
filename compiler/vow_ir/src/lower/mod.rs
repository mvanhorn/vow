//! Lowering checked programs to the IR, one monomorphic instance at a time.

pub mod body;
mod builtin;
mod derive;
mod pat;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use vow_db::Db;
use vow_hir::items::{item_entry, ItemKind};
use vow_hir::ItemId;
use vow_types::builtins::Builtins;
use vow_types::interfaces::Env;
use vow_types::lower::{adt_def, fn_sig, info};
use vow_types::ty::Ty;

use crate::ir::*;

/// What a generic item's parameters stand for in one instance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Subst {
    /// (owner item, parameter index) to type.
    pub map: Vec<((ItemId, u32), Ty)>,
    pub self_ty: Option<Ty>,
}

impl Subst {
    pub fn with(mut self, owner: ItemId, args: &[Ty]) -> Subst {
        for (i, a) in args.iter().enumerate() {
            self.map.retain(|(k, _)| *k != (owner, i as u32));
            self.map.push(((owner, i as u32), a.clone()));
        }
        self.map.sort_by_key(|(k, _)| (k.0.as_id_u32(), k.1));
        self
    }

    pub fn apply(&self, t: &Ty) -> Ty {
        t.subst(&|o, i| {
            if i == u32::MAX {
                return self.self_ty.clone();
            }
            self.map
                .iter()
                .find(|(k, _)| *k == (o, i))
                .map(|(_, t)| t.clone())
        })
    }
}

trait AsIdU32 {
    fn as_id_u32(&self) -> u32;
}

impl AsIdU32 for ItemId {
    fn as_id_u32(&self) -> u32 {
        use salsa::plumbing::AsId;
        self.as_id().index()
    }
}

/// Synthesized functions: structural implementations and adapters.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Synth {
    /// Structural `eq`, `cmp`, `hash` or `write_to` for a type.
    Derived(&'static str, TyId),
    /// A function value for a function: ignores its environment.
    FnValue(FuncId),
    /// A function value that builds an enum variant.
    VariantValue(TyId, u32),
    /// The entry point around a `main` returning `Result`: an `Err(e)`
    /// prints `error: e` to standard error and exits with 1 (10.7).
    MainWrapper(FuncId, Ty),
    /// The method `name` of an `any` value holding a `T`:
    /// `fn(env: Box[(T,)], args...) -> R` calling `T`'s implementation.
    AnyThunk(Ty, String, TyId),
}

enum Job {
    Item(ItemId, Subst),
    Synth(Synth),
}

/// How a method call on a concrete type is carried out.
#[derive(Clone, Debug)]
pub enum Target {
    /// An item with a body, under this substitution.
    Item(ItemId, Subst),
    /// A structural implementation.
    Derived(&'static str),
    /// A method of `Int` or `Float` called on another integer or float type:
    /// arguments of the receiver's type are widened, the result narrowed.
    Family(ItemId, Subst, Ty),
}

/// A source file's text with the offsets where its lines start.
#[derive(Default)]
pub struct Src {
    pub text: String,
    pub lines: Vec<u32>,
}

impl Src {
    pub fn new(text: String) -> Src {
        let mut lines = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                lines.push(i as u32 + 1);
            }
        }
        Src { text, lines }
    }

    /// The 1-based line and column (in characters) of a byte offset.
    pub fn line_col(&self, off: u32) -> (u32, u32) {
        let line = match self.lines.binary_search(&off) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let start = self.lines[line] as usize;
        let end = (off as usize).min(self.text.len());
        let col = self.text.as_bytes()[start..end]
            .iter()
            .filter(|c| (**c & 0xC0) != 0x80)
            .count();
        (line as u32 + 1, col as u32 + 1)
    }
}

pub struct Lowerer<'a> {
    pub db: &'a dyn Db,
    pub b: Arc<Builtins>,
    pub p: Program,
    tys: HashMap<Ty, TyId>,
    funcs: HashMap<(ItemId, Subst), FuncId>,
    synths: HashMap<Synth, FuncId>,
    queue: VecDeque<(FuncId, Job)>,
    strings: HashMap<Vec<u8>, u32>,
    locs: HashMap<Loc, u32>,
    pub errors: Vec<String>,
    /// Shows a source file's path in traces.
    pub show_path: Box<dyn Fn(&str) -> String + 'a>,
    prelude_items: HashMap<String, ItemId>,
    /// The Vow type each IR type was made from, for structural derivation.
    pub rev: HashMap<TyId, Ty>,
    /// The item lowering started from.
    pub root: Option<ItemId>,
    /// Parameter modes and types of each function, known when it is created.
    sigs: HashMap<FuncId, (Vec<(TyId, ParamMode)>, TyId)>,
    srcs: HashMap<vow_db::SourceFile, (String, Arc<Src>)>,
}

impl<'a> Lowerer<'a> {
    pub fn new(db: &'a dyn Db, show_path: Box<dyn Fn(&str) -> String + 'a>) -> Lowerer<'a> {
        let b = vow_types::lower::b(db);
        let mut prelude_items = HashMap::new();
        if let Some(p) = b.prelude {
            let m = vow_hir::modules::module(db, p);
            let scope = vow_hir::modules::module_scope(db, m.file);
            for (name, id, ..) in scope.items.iter() {
                prelude_items.insert(name.clone(), *id);
            }
        }
        let mut p = Program::default();
        p.locs.push(Loc {
            file: String::new(),
            line: 0,
            col: 0,
            func: String::new(),
        });
        Lowerer {
            db,
            b,
            p,
            tys: HashMap::new(),
            funcs: HashMap::new(),
            synths: HashMap::new(),
            queue: VecDeque::new(),
            strings: HashMap::new(),
            locs: HashMap::new(),
            errors: Vec::new(),
            show_path,
            prelude_items,
            rev: HashMap::new(),
            root: None,
            sigs: HashMap::new(),
            srcs: HashMap::new(),
        }
    }

    pub fn env(&self) -> Env<'_> {
        Env {
            db: self.db,
            b: &self.b,
            params: &[],
            preds: &[],
        }
    }

    pub fn prelude_item(&self, name: &str) -> Option<ItemId> {
        self.prelude_items.get(name).copied()
    }

    pub fn error(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        if !self.errors.contains(&m) {
            self.errors.push(m);
        }
    }

    // ----- Interning -----

    pub fn string(&mut self, s: &[u8]) -> u32 {
        if let Some(i) = self.strings.get(s) {
            return *i;
        }
        let i = self.p.strings.len() as u32;
        self.p.strings.push(s.to_vec());
        self.strings.insert(s.to_vec(), i);
        i
    }

    pub fn loc(&mut self, l: Loc) -> u32 {
        if let Some(i) = self.locs.get(&l) {
            return *i;
        }
        let i = self.p.locs.len() as u32;
        self.p.locs.push(l.clone());
        self.locs.insert(l, i);
        i
    }

    pub fn intern(&mut self, t: Type) -> TyId {
        self.p.types.intern(t)
    }

    pub fn unit(&mut self) -> TyId {
        self.intern(Type::Unit)
    }

    pub fn bool_ty(&mut self) -> TyId {
        self.intern(Type::Bool)
    }

    pub fn int_ty(&mut self) -> TyId {
        self.intern(Type::Int {
            bits: 64,
            signed: true,
        })
    }

    pub fn u8_ty(&mut self) -> TyId {
        self.intern(Type::Int {
            bits: 8,
            signed: false,
        })
    }

    pub fn str_ty(&mut self) -> TyId {
        self.intern(Type::Str)
    }

    pub fn never(&mut self) -> TyId {
        self.intern(Type::Never)
    }

    // ----- Types -----

    pub fn named_ty(&self, name: &str) -> Option<ItemId> {
        self.prelude_item(name)
    }

    pub fn is_head(&self, t: &Ty, h: Option<ItemId>) -> bool {
        matches!(t, Ty::Named(x, _) if Some(*x) == h)
    }

    pub fn args(t: &Ty) -> Vec<Ty> {
        match t {
            Ty::Named(_, a) => a.to_vec(),
            _ => Vec::new(),
        }
    }

    pub fn option_of(&self, t: Ty) -> Ty {
        Ty::named(self.b.option.expect("prelude Option"), vec![t])
    }

    pub fn list_of(&self, t: Ty) -> Ty {
        Ty::named(self.b.list.expect("prelude List"), vec![t])
    }

    pub fn int_vty(&self) -> Ty {
        Ty::named(self.b.int.expect("prelude Int"), vec![])
    }

    pub fn str_vty(&self) -> Ty {
        Ty::named(self.b.str_.expect("prelude Str"), vec![])
    }

    pub fn bool_vty(&self) -> Ty {
        Ty::named(self.b.bool_.expect("prelude Bool"), vec![])
    }

    /// Resolves associated types whose base became concrete.
    pub fn normalize(&self, t: &Ty) -> Ty {
        match t {
            Ty::Assoc(base, iface, name) => {
                let b = self.normalize(base);
                match self.env().assoc(&b, *iface, name) {
                    Some(x) => self.normalize(&x),
                    None => Ty::Assoc(Arc::new(b), *iface, name.clone()),
                }
            }
            Ty::Named(h, a) => Ty::Named(*h, a.iter().map(|x| self.normalize(x)).collect()),
            Ty::Tuple(a) => Ty::Tuple(a.iter().map(|x| self.normalize(x)).collect()),
            Ty::Fn(f) => Ty::Fn(Arc::new(vow_types::ty::FnTy {
                params: f
                    .params
                    .iter()
                    .map(|p| vow_types::ty::ParamTy {
                        ty: self.normalize(&p.ty),
                        inout: p.inout,
                        label: p.label.clone(),
                    })
                    .collect(),
                ret: self.normalize(&f.ret),
                effects: f.effects,
                star: f.star,
            })),
            _ => t.clone(),
        }
    }

    fn any_name(&self, t: &Ty) -> String {
        match t {
            Ty::Any(i, _) => format!(
                "any {}",
                info(self.db, *i).map(|x| x.name).unwrap_or_default()
            ),
            _ => String::new(),
        }
    }

    /// The methods an `any I` value can be called with, in a fixed order:
    /// those of `I` and its super-interfaces that take `self` by value and
    /// mention `Self` nowhere else, with their function types.
    pub fn any_methods(&mut self, t: &Ty) -> Vec<(String, TyId)> {
        let Ty::Any(iface, _) = t else {
            return Vec::new();
        };
        let mut out: Vec<(String, TyId)> = Vec::new();
        for i in vow_types::lower::with_supers(self.db, *iface) {
            let def = vow_types::lower::interface_def(self.db, i);
            for (name, m) in def.methods.iter() {
                if out.iter().any(|(n, _)| n == name) {
                    continue;
                }
                let sig = fn_sig(self.db, *m).sig.clone();
                if sig.self_param != Some(false) || !sig.generics.params.is_empty() {
                    continue;
                }
                let mut mentions_self = false;
                let check = |ty: &Ty, flag: &mut bool| {
                    ty.walk(&mut |x| {
                        if matches!(x, Ty::Param(_, i, _) if *i == u32::MAX) {
                            *flag = true;
                        }
                    })
                };
                for p in &sig.params {
                    check(&p.ty, &mut mentions_self);
                }
                let sub = Subst {
                    self_ty: Some(t.clone()),
                    ..Default::default()
                };
                let ret = self.normalize(&sub.apply(&sig.ret));
                check(&ret, &mut mentions_self);
                if mentions_self {
                    continue;
                }
                let params = sig
                    .params
                    .iter()
                    .map(|p| {
                        let pt = self.normalize(&sub.apply(&p.ty));
                        (self.ty(&pt), p.inout)
                    })
                    .collect();
                let ret = self.ty(&ret);
                let ft = self.intern(Type::Fn { params, ret });
                out.push((name.clone(), ft));
            }
        }
        out
    }

    /// The IR type of a concrete Vow type.
    pub fn ty(&mut self, t: &Ty) -> TyId {
        if let Some(id) = self.tys.get(t) {
            return *id;
        }
        let id = self.ty_inner(t);
        self.tys.insert(t.clone(), id);
        self.rev.insert(id, t.clone());
        id
    }

    fn ty_inner(&mut self, t: &Ty) -> TyId {
        match t {
            Ty::Tuple(ts) if ts.is_empty() => self.unit(),
            Ty::Tuple(ts) => {
                let fields: Vec<(String, TyId)> = ts
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (i.to_string(), self.ty(t)))
                    .collect();
                self.intern(Type::Struct {
                    name: String::new(),
                    fields,
                })
            }
            Ty::Fn(f) => {
                let params = f.params.iter().map(|p| (self.ty(&p.ty), p.inout)).collect();
                let ret = self.ty(&f.ret);
                self.intern(Type::Fn { params, ret })
            }
            Ty::Named(h, args) => self.named(*h, args),
            Ty::Any(..) => {
                // One function value per method, each holding the value.
                let fields = self.any_methods(t);
                let name = self.any_name(t);
                self.intern(Type::Struct { name, fields })
            }
            other => {
                self.error(format!("cannot generate code for the type `{other:?}`"));
                self.unit()
            }
        }
    }

    fn named(&mut self, h: ItemId, args: &[Ty]) -> TyId {
        if let Some(storage) = self.collection_storage(h, args) {
            return self.ty(&storage);
        }
        let b = self.b.clone();
        if let Some(k) = b.int_kind(h) {
            return self.intern(Type::Int {
                bits: k.bits as u8,
                signed: k.signed,
            });
        }
        if b.is_float(h) {
            let name = info(self.db, h).map(|i| i.name).unwrap_or_default();
            let bits = if name == "Float32" { 32 } else { 64 };
            return self.intern(Type::Float { bits });
        }
        if Some(h) == b.bool_ {
            return self.bool_ty();
        }
        if Some(h) == b.str_ {
            return self.str_ty();
        }
        if Some(h) == b.never {
            return self.never();
        }
        if Some(h) == b.list {
            let e = self.ty(&args[0]);
            return self.intern(Type::List(e));
        }
        let name = info(self.db, h).map(|i| i.name).unwrap_or_default();
        let std = vow_hir::items::is_std_path(h.file(self.db).path(self.db));
        if std {
            match name.as_str() {
                "StrBuilder" => return self.intern(Type::StrBuilder),
                // Built-in types represented by private prelude structs.
                "Map" | "Set" | "Range" | "Hasher" | "Iter" | "Peekable" | "Gen" => {
                    let (repr, rargs) = match name.as_str() {
                        "Set" => ("__Map".to_string(), vec![args[0].clone(), Ty::unit()]),
                        _ => (format!("__{name}"), args.to_vec()),
                    };
                    if let Some(r) = self.prelude_item(&repr) {
                        return self.ty(&Ty::named(r, rargs));
                    }
                    self.error(format!("the prelude has no `{repr}`"));
                    return self.unit();
                }
                _ => {}
            }
        }
        match info(self.db, h).map(|i| i.kind) {
            Some(ItemKind::Struct | ItemKind::Enum) => self.adt(h, args, None),
            _ => {
                self.error(format!("cannot generate code for the type `{name}` yet"));
                self.unit()
            }
        }
    }

    /// Opaque collection types keep their representation and its derived
    /// interfaces private. Their inherent methods run on this same IR layout.
    fn collection_storage(&self, head: ItemId, args: &[Ty]) -> Option<Ty> {
        let file = head.file(self.db);
        if file.path(self.db) != "<std>/collections.vow" {
            return None;
        }
        let name = match head.path(self.db).as_str() {
            "Deque" => "__Deque",
            "Heap" => "__Heap",
            "SortedMap" => "__SortedMap",
            "SortedSet" => "__SortedSet",
            "Counter" => "__Counter",
            "BitSet" => "__BitSet",
            _ => return None,
        };
        let (storage, _, _) = vow_hir::modules::module_scope(self.db, file).item(name)?;
        Some(Ty::named(storage, args.to_vec()))
    }

    /// A struct or enum instance. Recursive enum fields are boxed.
    fn adt(&mut self, h: ItemId, args: &[Ty], shown: Option<&str>) -> TyId {
        let key = Ty::named(h, args.to_vec());
        let id = self.p.types.reserve();
        self.tys.insert(key.clone(), id);
        let def = adt_def(self.db, h);
        let name = shown
            .map(|s| s.to_string())
            .unwrap_or_else(|| info(self.db, h).map(|i| i.name).unwrap_or_default());
        let sub = Subst::default().with(h, args);
        let t = if def.is_enum {
            let mut variants = Vec::new();
            for v in &def.variants {
                let mut fs = Vec::new();
                for f in &v.fields {
                    let ft = self.normalize(&sub.apply(f));
                    let fid = self.ty(&ft);
                    if self.recursive(&ft, h) {
                        fs.push(self.intern(Type::Box(fid)));
                    } else {
                        fs.push(fid);
                    }
                }
                variants.push((v.name.clone(), fs));
            }
            Type::Enum { name, variants }
        } else {
            let mut fields = Vec::new();
            for f in &def.fields {
                let ft = self.normalize(&sub.apply(&f.ty));
                let fid = self.ty(&ft);
                if self.recursive(&ft, h) {
                    fields.push((f.name.clone(), self.intern(Type::Box(fid))));
                } else {
                    fields.push((f.name.clone(), fid));
                }
            }
            Type::Struct { name, fields }
        };
        self.p.types.fill(id, t);
        id
    }

    /// Whether `t` holds a value of `h` inline, so storing it in `h` needs
    /// a box. Lists, maps and the like already hold their contents in cells.
    fn recursive(&self, t: &Ty, h: ItemId) -> bool {
        match t {
            Ty::Named(x, _) if *x == h => true,
            Ty::Named(x, a) => {
                let b = &self.b;
                if [b.list, b.map, b.set].contains(&Some(*x)) {
                    return false;
                }
                if info(self.db, *x).map(|i| i.kind) == Some(ItemKind::Enum)
                    || info(self.db, *x).map(|i| i.kind) == Some(ItemKind::Struct)
                {
                    let def = adt_def(self.db, *x);
                    let sub = Subst::default().with(*x, a);
                    let inner: Vec<Ty> = def
                        .variants
                        .iter()
                        .flat_map(|v| v.fields.iter().map(|f| sub.apply(f)))
                        .chain(def.fields.iter().map(|f| sub.apply(&f.ty)))
                        .collect();
                    return inner.iter().any(|f| {
                        f != t && matches!(f, Ty::Named(y, _) if *y == h) || {
                            matches!(f, Ty::Tuple(ts) if ts.iter().any(|x| self.recursive(x, h)))
                        }
                    });
                }
                a.iter().any(|x| self.recursive(x, h)) && false
            }
            Ty::Tuple(ts) => ts.iter().any(|x| self.recursive(x, h)),
            _ => false,
        }
    }

    // ----- Functions -----

    fn new_func(&mut self, name: String) -> FuncId {
        let id = FuncId(self.p.funcs.len() as u32);
        let unit = self.unit();
        self.p.funcs.push(Func {
            name,
            user: false,
            locals: Vec::new(),
            params: Vec::new(),
            ret: unit,
            blocks: Vec::new(),
            env: false,
        });
        id
    }

    /// The IR function for an item instance, lowered later.
    pub fn func(&mut self, item: ItemId, sub: Subst) -> FuncId {
        let key = (item, sub.clone());
        if let Some(f) = self.funcs.get(&key) {
            return *f;
        }
        let name = self.display_name(item, &sub);
        let f = self.new_func(name);
        self.funcs.insert(key, f);
        let sig = fn_sig(self.db, item).sig.clone();
        let mut ps = Vec::new();
        if let Some(inout) = sig.self_param {
            let st = sub.self_ty.clone().unwrap_or(Ty::Error);
            let st = self.normalize(&st);
            let t = self.ty(&st);
            ps.push((
                t,
                if inout {
                    ParamMode::Inout
                } else {
                    ParamMode::Owned
                },
            ));
        }
        for p in &sig.params {
            let pt = self.normalize(&sub.apply(&p.ty));
            let t = self.ty(&pt);
            ps.push((
                t,
                if p.inout {
                    ParamMode::Inout
                } else {
                    ParamMode::Owned
                },
            ));
        }
        let rt = self.normalize(&sub.apply(&sig.ret));
        let rt = self.ty(&rt);
        self.sigs.insert(f, (ps, rt));
        self.queue.push_back((f, Job::Item(item, sub)));
        f
    }

    /// The parameter types and modes and the result type of a function.
    pub fn sig_of(&mut self, f: FuncId) -> (Vec<(TyId, ParamMode)>, TyId) {
        if let Some(s) = self.sigs.get(&f) {
            return s.clone();
        }
        let func = &self.p.funcs[f.0 as usize];
        let ps = func
            .params
            .iter()
            .skip(usize::from(func.env))
            .map(|(l, m)| (func.local_ty(*l), *m))
            .collect();
        (ps, func.ret)
    }

    /// A new function filled in by the caller.
    pub fn new_func_pub(&mut self, name: String) -> FuncId {
        self.new_func(name)
    }

    pub fn hasher_ty(&mut self) -> TyId {
        match self.prelude_item("Hasher") {
            Some(h) => self.ty(&Ty::named(h, Vec::new())),
            None => self.unit(),
        }
    }

    pub fn synth(&mut self, s: Synth) -> FuncId {
        if let Some(f) = self.synths.get(&s) {
            return *f;
        }
        let f = self.new_func(format!("{s:?}"));
        self.synths.insert(s.clone(), f);
        self.queue.push_back((f, Job::Synth(s)));
        f
    }

    /// `f`, `Type.method`, `<closure in f>` or `test "name"`, as traces show.
    pub fn display_name(&self, item: ItemId, sub: &Subst) -> String {
        let Some(i) = info(self.db, item) else {
            return "?".into();
        };
        if i.kind == ItemKind::Test {
            return format!("test \"{}\"", i.name);
        }
        let owner = i.parent.and_then(|p| info(self.db, p).map(|pi| (p, pi)));
        match owner {
            Some((p, pi)) if pi.kind == ItemKind::Impl => {
                let st = vow_types::lower::impl_def(self.db, p).self_ty.clone();
                let st = sub.self_ty.clone().unwrap_or(st);
                let tn = match &st {
                    Ty::Named(h, _) => info(self.db, *h).map(|x| x.name).unwrap_or_default(),
                    _ => "?".into(),
                };
                format!("{tn}.{}", i.name)
            }
            Some((_, pi)) if pi.kind == ItemKind::Interface => {
                let tn = match &sub.self_ty {
                    Some(Ty::Named(h, _)) => info(self.db, *h).map(|x| x.name).unwrap_or_default(),
                    _ => pi.name.clone(),
                };
                format!("{tn}.{}", i.name)
            }
            _ => i.name.clone(),
        }
    }

    /// Lowers everything reachable from `main`.
    pub fn program(mut self, main: ItemId) -> Result<Program, Vec<String>> {
        self.root = Some(main);
        let ret = fn_sig(self.db, main).sig.ret.clone();
        self.p.main_result = self.is_head(&ret, self.b.result);
        let f = self.func(main, Subst::default());
        self.p.main = Some(f);
        if self.p.main_result {
            let err = Self::args(&ret).get(1).cloned().unwrap_or(Ty::Error);
            let w = self.synth(Synth::MainWrapper(f, err));
            self.p.funcs[w.0 as usize].name = "main".into();
            self.p.main = Some(w);
        }
        self.drain();
        if self.errors.is_empty() {
            Ok(self.p)
        } else {
            Err(self.errors)
        }
    }

    /// Lowers the tests of a program for `vow test`. A test returning
    /// `Result` is wrapped so that `Err(e)` fails it like `main` would.
    pub fn tests(mut self, tests: &[ItemId]) -> Result<Program, Vec<String>> {
        self.root = tests.first().copied();
        for &t in tests {
            let name = info(self.db, t).map(|i| i.name).unwrap_or_default();
            let ret = fn_sig(self.db, t).sig.ret.clone();
            let mut f = self.func(t, Subst::default());
            if self.is_head(&ret, self.b.result) {
                let err = Self::args(&ret).get(1).cloned().unwrap_or(Ty::Error);
                let w = self.synth(Synth::MainWrapper(f, err));
                self.p.funcs[w.0 as usize].name = format!("test \"{name}\"");
                f = w;
            }
            self.p.tests.push((name, f));
        }
        self.drain();
        if self.errors.is_empty() {
            Ok(self.p)
        } else {
            Err(self.errors)
        }
    }

    pub fn drain(&mut self) {
        while let Some((f, job)) = self.queue.pop_front() {
            let func = match job {
                Job::Item(item, sub) => body::lower_item(self, f, item, sub),
                Job::Synth(s) => derive::synth(self, f, s),
            };
            let name = self.p.funcs[f.0 as usize].name.clone();
            let mut func = func;
            if func.name.is_empty() {
                func.name = name;
            }
            self.p.funcs[f.0 as usize] = func;
        }
    }

    /// The source file and offset of an item, for locations.
    pub fn item_pos(&mut self, item: ItemId) -> (String, u32, Arc<Src>) {
        let file = item.file(self.db);
        let off = item_entry(self.db, item).map(|e| e.offset).unwrap_or(0);
        let (shown, src) = self.srcs.entry(file).or_insert_with(|| {
            let path = file.path(self.db);
            let shown = if vow_hir::items::is_std_path(path) {
                let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
                format!("std/{base}")
            } else {
                (self.show_path)(path)
            };
            (shown, Arc::new(Src::new(file.text(self.db).clone())))
        });
        (shown.clone(), off, Arc::clone(src))
    }

    // ----- Method resolution on concrete types -----

    /// Finds how `name` on the concrete type `t` is implemented.
    pub fn method(&mut self, t: &Ty, name: &str) -> Option<Target> {
        let m = self.env().method(t, name)?;
        self.target(m.item, m.owner, &m.owner_args, t, name)
    }

    pub fn target(
        &mut self,
        item: ItemId,
        owner: ItemId,
        owner_args: &[Ty],
        self_ty: &Ty,
        name: &str,
    ) -> Option<Target> {
        let owner_kind = info(self.db, owner).map(|i| i.kind);
        let sig = fn_sig(self.db, item).sig.clone();
        let mut sub = Subst {
            self_ty: Some(self_ty.clone()),
            ..Default::default()
        };
        sub = sub.with(owner, owner_args);
        if !sig.has_body && owner_kind == Some(ItemKind::Impl) {
            if let Ty::Named(head, args) = self_ty {
                if let Some(storage) = self.collection_storage(*head, args) {
                    return self.method(&storage, name);
                }
            }
        }
        if owner_kind == Some(ItemKind::Interface) {
            // A default method with a body, or a structural implementation.
            if sig.has_body {
                return Some(Target::Item(item, sub));
            }
            return match name {
                "eq" | "cmp" | "hash" | "write_to" | "show" | "to_str" => {
                    Some(Target::Derived(match name {
                        "eq" => "eq",
                        "cmp" => "cmp",
                        "hash" => "hash",
                        "write_to" => "write_to",
                        "show" => "show",
                        _ => "to_str",
                    }))
                }
                _ => {
                    self.error(format!("no implementation of `{name}` for `{self_ty:?}`"));
                    None
                }
            };
        }
        // A method of `Int` or `Float` reached from another numeric type.
        let imp_self = vow_types::lower::impl_def(self.db, owner).self_ty.clone();
        if let (Ty::Named(ih, _), Ty::Named(th, _)) = (&imp_self, self_ty) {
            if ih != th && (Some(*ih) == self.b.int || Some(*ih) == self.b.float) {
                let mut s2 = sub.clone();
                s2.self_ty = Some(imp_self.clone());
                return Some(Target::Family(item, s2, imp_self));
            }
        }
        // Methods of the built-in types without a body are the derived
        // ones of `Show`.
        if !sig.has_body && matches!(name, "show" | "to_str") {
            return Some(Target::Derived(if name == "show" {
                "show"
            } else {
                "to_str"
            }));
        }
        Some(Target::Item(item, sub))
    }
}

//! C code generation.
//!
//! Every Vow expression becomes a C expression (using statement expressions
//! for control flow) that yields an owned value. Heap values are reference
//! counted; locals and temporaries are released when their scope ends,
//! including on early exits.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::ast::*;
use crate::check::*;
use crate::types::*;

pub const RUNTIME: &str = include_str!("../runtime/vow_rt.c");

pub struct Options {
    pub tests: bool,
    pub unchecked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Fn,
    Loop,
    Block,
}

struct Scope {
    kind: ScopeKind,
    owned: Vec<(String, Ty)>,
}

impl Default for FnState {
    fn default() -> Self {
        FnState { subst: HashMap::new(), locals: vec![], captured: HashMap::new(), scopes: vec![], ret: Ty::Unit, module: 0, user: false }
    }
}

struct FnState {
    subst: HashMap<ParamId, Ty>,
    locals: Vec<LocalInfo>,
    captured: HashMap<LocalId, String>,
    scopes: Vec<Scope>,
    ret: Ty,
    module: ModId,
    user: bool,
}

enum Work {
    Fn(FnId, Vec<Ty>, String),
    Const(ConstId, String),
}

struct Operand {
    pre: String,
    val: String,
    tmp: Option<String>,
    ty: Ty,
}

pub struct Cg<'c, 'a> {
    ck: &'c mut Checker<'a>,
    opts: &'c Options,
    fwd: String,
    types: String,
    protos: String,
    statics: String,
    funcs: String,
    ty_names: HashMap<Ty, String>,
    enum_info: HashMap<Ty, (String, bool)>,
    helpers: HashMap<Ty, String>,
    insts: HashMap<(FnId, Vec<Ty>), String>,
    consts: HashMap<ConstId, String>,
    fnvals: HashMap<(FnId, Vec<Ty>), String>,
    variant_vals: HashMap<(AdtId, u32, Vec<Ty>), String>,
    strs: HashMap<String, String>,
    work: Vec<Work>,
    n: u32,
    pub errors: Vec<String>,
    f: FnState,
}

fn c_escape(s: &str) -> String {
    let mut out = String::from("\"");
    for b in s.bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'?' => out.push_str("\\?"),
            b'\n' => out.push_str("\\n"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(b as char),
            _ => {
                let _ = write!(out, "\\{:03o}", b);
            }
        }
    }
    out.push('"');
    out
}

fn ident_safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

impl<'c, 'a> Cg<'c, 'a> {
    pub fn new(ck: &'c mut Checker<'a>, opts: &'c Options) -> Self {
        Cg {
            ck,
            opts,
            fwd: String::new(),
            types: String::new(),
            protos: String::new(),
            statics: String::new(),
            funcs: String::new(),
            ty_names: HashMap::new(),
            enum_info: HashMap::new(),
            helpers: HashMap::new(),
            insts: HashMap::new(),
            consts: HashMap::new(),
            fnvals: HashMap::new(),
            variant_vals: HashMap::new(),
            strs: HashMap::new(),
            work: vec![],
            n: 0,
            errors: vec![],
            f: FnState::default(),
        }
    }

    fn next(&mut self) -> u32 {
        self.n += 1;
        self.n
    }

    fn tmp(&mut self) -> String {
        format!("_t{}", self.next())
    }

    // ------------------------------------------------------------------ driver

    pub fn generate(mut self) -> Result<String, Vec<String>> {
        let main_name = if self.opts.tests {
            None
        } else {
            match self.ck.main_fn {
                Some(m) => Some(self.inst(m, vec![])),
                None => {
                    return Err(vec!["no `main` function found; add `fn main() uses io { ... }`".into()]);
                }
            }
        };
        let mut tests = Vec::new();
        if self.opts.tests {
            let ts = self.ck.tests.clone();
            for (name, f) in ts {
                let m = self.ck.fns[f as usize].module;
                if self.ck.modules[m as usize].is_std {
                    continue;
                }
                let n = self.inst(f, vec![]);
                tests.push((name, n));
            }
        }
        while let Some(w) = self.work.pop() {
            match w {
                Work::Fn(f, targs, name) => self.gen_fn(f, targs, &name),
                Work::Const(c, name) => self.gen_const(c, &name),
            }
        }
        if !self.errors.is_empty() {
            return Err(self.errors);
        }
        let mut out = String::new();
        out.push_str(RUNTIME);
        out.push_str("\n/* ---- generated ---- */\n");
        out.push_str(&self.fwd);
        out.push_str(&self.types);
        out.push_str(&self.protos);
        out.push_str(&self.statics);
        out.push_str(&self.funcs);
        if let Some(m) = main_name {
            let ret = self.ck.fns[self.ck.main_fn.unwrap() as usize].ret.clone();
            let _ = writeln!(out, "int main(int argc, char **argv) {{\n    vow_argc = argc;\n    vow_argv = argv;");
            if ret == Ty::Unit {
                let _ = writeln!(out, "    {m}();\n    fflush(stdout);\n    return 0;\n}}");
            } else {
                // Result[(), E]
                let ct = self.ty_names.get(&ret).cloned().unwrap_or_default();
                let _ = ct;
                let errt = match &ret {
                    Ty::Adt(_, a) => a[1].clone(),
                    _ => Ty::Str,
                };
                let acc = self.acc(&ret, "r");
                let show = self.to_str_code(&errt, &format!("{acc}u.v1.f0"));
                let _ = writeln!(
                    out,
                    "    __auto_type r = {m}();\n    if ({acc}tag == 1) {{\n        VowStr *s = {show};\n        fflush(stdout);\n        fprintf(stderr, \"error: %.*s\\n\", (int)s->len, s->data);\n        return 1;\n    }}\n    fflush(stdout);\n    return 0;\n}}"
                );
            }
        } else {
            let _ = writeln!(out, "int main(int argc, char **argv) {{\n    vow_argc = argc;\n    vow_argv = argv;");
            let mut names = Vec::new();
            let mut fns = Vec::new();
            for (i, (name, f)) in tests.iter().enumerate() {
                let _ = writeln!(out, "    (void)0;");
                names.push(c_escape(name));
                fns.push(format!("_tw{i}"));
                let _ = f;
            }
            // wrappers must be defined before main; emit them via a prefix
            let mut wr = String::new();
            for (i, (_, f)) in tests.iter().enumerate() {
                let _ = writeln!(wr, "static void _tw{i}(void) {{ {f}(); }}");
            }
            out = out.replacen("int main(int argc", &format!("{wr}int main(int argc"), 1);
            if tests.is_empty() {
                let _ = writeln!(out, "    printf(\"no tests found\\n\");\n    return 0;\n}}");
            } else {
                let _ = writeln!(
                    out,
                    "    const char *names[] = {{{}}};\n    VowTestFn fns[] = {{{}}};\n    return vow_run_tests({}, names, fns, argc > 1 ? argv[1] : 0);\n}}",
                    names.join(", "),
                    fns.join(", "),
                    tests.len()
                );
            }
        }
        Ok(out)
    }

    fn err(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        if !self.errors.contains(&m) {
            self.errors.push(m);
        }
    }

    // ------------------------------------------------------------------ types

    fn norm(&self, t: &Ty) -> Ty {
        let z = self.ck.zonk(t);
        let s = z.subst(&|p| self.f.subst.get(&p).cloned());
        fn fix(t: Ty) -> Ty {
            match t {
                Ty::Var(_) | Ty::Error => Ty::Unit,
                Ty::List(x) => Ty::List(Box::new(fix(*x))),
                Ty::Set(x) => Ty::Set(Box::new(fix(*x))),
                Ty::Map(k, v) => Ty::Map(Box::new(fix(*k)), Box::new(fix(*v))),
                Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(fix).collect()),
                Ty::Adt(i, ts) => Ty::Adt(i, ts.into_iter().map(fix).collect()),
                Ty::Fn(f) => Ty::Fn(Box::new(FnTy { params: f.params.into_iter().map(fix).collect(), ret: fix(f.ret), effects: f.effects, star: f.star })),
                o => o,
            }
        }
        fix(s)
    }

    fn ty(&self, e: &Expr) -> Ty {
        self.norm(&self.ck.expr_ty[e.id as usize])
    }

    fn is_unitish(t: &Ty) -> bool {
        matches!(t, Ty::Unit | Ty::Never)
    }

    fn cty(&mut self, t: &Ty) -> String {
        match t {
            Ty::Int => "int64_t".into(),
            Ty::Float => "double".into(),
            Ty::Bool => "bool".into(),
            Ty::Unit | Ty::Never | Ty::Var(_) | Ty::Error => "VowUnit".into(),
            Ty::Str => "VowStr*".into(),
            Ty::List(_) => "VowList*".into(),
            Ty::Map(..) | Ty::Set(_) => "VowMap*".into(),
            Ty::Fn(_) => "VowClosure*".into(),
            Ty::Param(p) => {
                let n = self.ck.params[*p as usize].name.clone();
                self.err(format!("internal: unresolved generic parameter `{n}` in code generation"));
                "VowUnit".into()
            }
            Ty::Tuple(_) | Ty::Adt(..) => self.ensure_type(t),
        }
    }

    fn adt_field_tys(&self, id: AdtId, args: &[Ty]) -> Vec<Vec<Ty>> {
        let adt = &self.ck.adts[id as usize];
        let gens = adt.generics.clone();
        let subst = |p: ParamId| gens.iter().position(|g| *g == p).map(|i| args[i].clone());
        match &adt.kind {
            AdtKind::Struct { fields } => vec![fields.iter().map(|(_, t, _)| t.subst(&subst)).collect()],
            AdtKind::Enum { variants } => variants.iter().map(|v| v.fields.iter().map(|(_, t)| t.subst(&subst)).collect()).collect(),
        }
    }

    fn reaches(&self, t: &Ty, target: AdtId, seen: &mut HashSet<Ty>) -> bool {
        match t {
            Ty::Adt(i, a) => {
                if *i == target {
                    return true;
                }
                if !seen.insert(t.clone()) {
                    return false;
                }
                self.adt_field_tys(*i, a).iter().flatten().any(|x| self.reaches(x, target, seen))
            }
            Ty::Tuple(ts) => ts.iter().any(|x| self.reaches(x, target, seen)),
            _ => false,
        }
    }

    fn is_boxed(&self, t: &Ty) -> bool {
        if let Ty::Adt(id, args) = t {
            if matches!(self.ck.adts[*id as usize].kind, AdtKind::Enum { .. }) {
                let mut seen = HashSet::new();
                return self.adt_field_tys(*id, args).iter().flatten().any(|x| self.reaches(x, *id, &mut seen));
            }
        }
        false
    }

    /// Accessor prefix for an enum value: `(v).` or `(v)->`.
    fn acc(&mut self, t: &Ty, v: &str) -> String {
        if self.is_boxed(t) {
            format!("({v})->")
        } else {
            format!("({v}).")
        }
    }

    fn ensure_type(&mut self, t: &Ty) -> String {
        if let Some(n) = self.ty_names.get(t) {
            return n.clone();
        }
        let k = self.next();
        match t {
            Ty::Tuple(ts) => {
                let name = format!("Tup{k}");
                self.ty_names.insert(t.clone(), name.clone());
                let _ = writeln!(self.fwd, "typedef struct {name} {name};");
                let mut body = String::new();
                for (i, x) in ts.iter().enumerate() {
                    let c = self.cty(x);
                    let _ = write!(body, " {c} f{i};");
                }
                let _ = writeln!(self.types, "struct {name} {{{body} }};");
                name
            }
            Ty::Adt(id, args) => {
                let adt_name = ident_safe(&self.ck.adts[*id as usize].name);
                let is_enum = matches!(self.ck.adts[*id as usize].kind, AdtKind::Enum { .. });
                let fields = self.adt_field_tys(*id, args);
                if !is_enum {
                    let name = format!("S{k}_{adt_name}");
                    self.ty_names.insert(t.clone(), name.clone());
                    let _ = writeln!(self.fwd, "typedef struct {name} {name};");
                    let names: Vec<String> = match &self.ck.adts[*id as usize].kind {
                        AdtKind::Struct { fields } => fields.iter().map(|(n, _, _)| n.clone()).collect(),
                        _ => vec![],
                    };
                    let mut body = String::new();
                    for (n, x) in names.iter().zip(&fields[0]) {
                        let c = self.cty(x);
                        let _ = write!(body, " {c} f_{n};");
                    }
                    if names.is_empty() {
                        body.push_str(" char _empty;");
                    }
                    let _ = writeln!(self.types, "struct {name} {{{body} }};");
                    name
                } else {
                    let boxed = self.is_boxed(t);
                    let base = format!("E{k}_{adt_name}");
                    let cname = if boxed { format!("{base}*") } else { base.clone() };
                    self.ty_names.insert(t.clone(), cname.clone());
                    self.enum_info.insert(t.clone(), (base.clone(), boxed));
                    let _ = writeln!(self.fwd, "typedef struct {base} {base};");
                    let mut body = String::new();
                    if boxed {
                        body.push_str(" int64_t rc;");
                    }
                    body.push_str(" int32_t tag; union { char _none;");
                    for (vi, fs) in fields.iter().enumerate() {
                        if fs.is_empty() {
                            continue;
                        }
                        let _ = write!(body, " struct {{");
                        for (fi, x) in fs.iter().enumerate() {
                            let c = self.cty(x);
                            let _ = write!(body, " {c} f{fi};");
                        }
                        let _ = write!(body, " }} v{vi};");
                    }
                    body.push_str(" } u;");
                    let _ = writeln!(self.types, "struct {base} {{{body} }};");
                    cname
                }
            }
            _ => unreachable!(),
        }
    }

    fn enum_base(&mut self, t: &Ty) -> (String, bool) {
        self.cty(t);
        self.enum_info.get(t).cloned().unwrap_or_default()
    }

    // ------------------------------------------------------------------ value helpers

    fn retain_code(&mut self, t: &Ty, lv: &str) -> String {
        match t {
            Ty::Int | Ty::Float | Ty::Bool | Ty::Unit | Ty::Never | Ty::Var(_) | Ty::Error | Ty::Param(_) => String::new(),
            Ty::Str => format!("vow_str_retain({lv});"),
            Ty::List(_) => format!("vow_list_retain({lv});"),
            Ty::Map(..) | Ty::Set(_) => format!("vow_map_retain({lv});"),
            Ty::Fn(_) => format!("vow_clo_retain({lv});"),
            _ => {
                if !self.needs_rc(t) {
                    return String::new();
                }
                let h = self.helper(t);
                format!("{h}_retain(&({lv}));")
            }
        }
    }

    fn release_code(&mut self, t: &Ty, lv: &str) -> String {
        match t {
            Ty::Int | Ty::Float | Ty::Bool | Ty::Unit | Ty::Never | Ty::Var(_) | Ty::Error | Ty::Param(_) => String::new(),
            Ty::Str => format!("vow_str_release({lv});"),
            Ty::List(_) => format!("vow_list_release({lv});"),
            Ty::Map(..) | Ty::Set(_) => format!("vow_map_release({lv});"),
            Ty::Fn(_) => format!("vow_clo_release({lv});"),
            _ => {
                if !self.needs_rc(t) {
                    return String::new();
                }
                let h = self.helper(t);
                format!("{h}_release(&({lv}));")
            }
        }
    }

    /// Does a value of this type own any heap memory?
    fn needs_rc(&self, t: &Ty) -> bool {
        let mut seen = HashSet::new();
        self.needs_rc_inner(t, &mut seen)
    }

    fn needs_rc_inner(&self, t: &Ty, seen: &mut HashSet<Ty>) -> bool {
        match t {
            Ty::Int | Ty::Float | Ty::Bool | Ty::Unit | Ty::Never | Ty::Var(_) | Ty::Error | Ty::Param(_) => false,
            Ty::Str | Ty::List(_) | Ty::Map(..) | Ty::Set(_) | Ty::Fn(_) => true,
            Ty::Tuple(ts) => ts.iter().any(|x| self.needs_rc_inner(x, seen)),
            Ty::Adt(id, args) => {
                if self.is_boxed(t) {
                    return true;
                }
                if !seen.insert(t.clone()) {
                    return false;
                }
                self.adt_field_tys(*id, args).iter().flatten().any(|x| self.needs_rc_inner(x, seen))
            }
        }
    }

    fn copy_of(&mut self, t: &Ty, lv: &str) -> String {
        let r = self.retain_code(t, "_c");
        if r.is_empty() {
            return format!("({lv})");
        }
        let ct = self.cty(t);
        format!("({{ {ct} _c = {lv}; {r} _c; }})")
    }

    fn ti(&mut self, t: &Ty) -> String {
        match t {
            Ty::Int => "&vow_ti_Int".into(),
            Ty::Float => "&vow_ti_Float".into(),
            Ty::Bool => "&vow_ti_Bool".into(),
            Ty::Str => "&vow_ti_Str".into(),
            Ty::Unit | Ty::Never | Ty::Var(_) | Ty::Error | Ty::Param(_) => "&vow_ti_Unit".into(),
            Ty::List(_) => "&vow_ti_List".into(),
            Ty::Map(..) => "&vow_ti_Map".into(),
            Ty::Set(_) => "&vow_ti_Set".into(),
            Ty::Fn(_) => "&vow_ti_Fn".into(),
            _ => {
                let h = self.helper(t);
                format!("&ti_{h}")
            }
        }
    }

    fn eq_code(&mut self, t: &Ty, a: &str, b: &str) -> String {
        match t {
            Ty::Int | Ty::Float | Ty::Bool => format!("({a} == {b})"),
            Ty::Unit | Ty::Never => "true".into(),
            Ty::Str => format!("vow_str_eq({a}, {b})"),
            Ty::List(_) => format!("vow_list_eq({a}, {b})"),
            Ty::Map(..) | Ty::Set(_) => format!("vow_map_eq({a}, {b})"),
            Ty::Fn(_) => "false".into(),
            _ => {
                let h = self.helper(t);
                format!("{h}_eq(&({a}), &({b}))")
            }
        }
    }

    fn cmp_code(&mut self, t: &Ty, a: &str, b: &str) -> String {
        match t {
            Ty::Int | Ty::Bool => format!("vow_cmp_int({a}, {b})"),
            Ty::Float => format!("vow_cmp_float({a}, {b})"),
            Ty::Unit | Ty::Never => "INT64_C(0)".into(),
            Ty::Str => format!("vow_str_cmp({a}, {b})"),
            Ty::List(_) => format!("vow_list_cmp({a}, {b})"),
            Ty::Map(..) | Ty::Set(_) | Ty::Fn(_) => "INT64_C(0)".into(),
            _ => {
                let h = self.helper(t);
                format!("{h}_cmp(&({a}), &({b}))")
            }
        }
    }

    fn hash_code(&mut self, t: &Ty, a: &str) -> String {
        match t {
            Ty::Int => format!("vow_hash_int({a})"),
            Ty::Bool => format!("(({a}) ? INT64_C(1231) : INT64_C(1237))"),
            Ty::Float => format!("vow_float_hash({a})"),
            Ty::Unit | Ty::Never => "INT64_C(0)".into(),
            Ty::Str => format!("vow_str_hash({a})"),
            Ty::List(_) => format!("vow_list_hash({a})"),
            Ty::Map(..) | Ty::Set(_) => format!("vow_map_hash({a})"),
            Ty::Fn(_) => "INT64_C(0)".into(),
            _ => {
                let h = self.helper(t);
                format!("{h}_hash(&({a}))")
            }
        }
    }

    /// Debug representation (strings quoted). Returns an owned VowStr*.
    fn show_code(&mut self, t: &Ty, a: &str) -> String {
        match t {
            Ty::Int => format!("vow_int_to_str({a})"),
            Ty::Float => format!("vow_float_to_str({a})"),
            Ty::Bool => format!("vow_bool_to_str({a})"),
            Ty::Unit | Ty::Never => "vow_str_cstr(\"()\")".into(),
            Ty::Str => format!("vow_str_quote({a})"),
            Ty::List(_) => format!("vow_list_show({a})"),
            Ty::Map(..) => format!("vow_map_show({a}, false)"),
            Ty::Set(_) => format!("vow_map_show({a}, true)"),
            Ty::Fn(_) => "vow_str_cstr(\"<fn>\")".into(),
            _ => {
                let h = self.helper(t);
                format!("{h}_show(&({a}))")
            }
        }
    }

    /// Display representation: strings as-is, everything else as `show`.
    fn to_str_code(&mut self, t: &Ty, a: &str) -> String {
        match t {
            Ty::Str => format!("({{ VowStr *_s = {a}; vow_str_retain(_s); _s; }})"),
            _ => self.show_code(t, a),
        }
    }

    /// User implementation of a builtin interface method for type t, if any.
    fn user_impl(&mut self, t: &Ty, iface: IfaceId, name: &str) -> Option<String> {
        if !matches!(t, Ty::Adt(..)) || !self.ck.has_impl(t, iface) {
            return None;
        }
        let (f, targs) = self.ck.lookup_method(t, name)?;
        let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
        Some(self.inst(f, targs))
    }

    /// Generate retain/release/eq/cmp/hash/show and a type info for a tuple or ADT.
    fn helper(&mut self, t: &Ty) -> String {
        if let Some(h) = self.helpers.get(t) {
            return h.clone();
        }
        let ct = self.cty(t);
        let h = format!("h{}", self.next());
        self.helpers.insert(t.clone(), h.clone());
        for (ret, name, args) in [
            ("void", "retain", "void *p"),
            ("void", "release", "void *p"),
            ("bool", "eq", "const void *a, const void *b"),
            ("int64_t", "cmp", "const void *a, const void *b"),
            ("int64_t", "hash", "const void *a"),
            ("VowStr*", "show", "const void *a"),
        ] {
            let _ = writeln!(self.protos, "static {ret} {h}_{name}({args});");
        }
        let display_name = {
            let z = t.clone();
            self.ck.show(&z)
        };
        let _ = writeln!(
            self.statics,
            "static const VowTI ti_{h} = {{sizeof({ct}), {h}_retain, {h}_release, {h}_eq, {h}_cmp, {h}_hash, {h}_show, {}}};",
            c_escape(&display_name)
        );
        let mut body = String::new();
        match t {
            Ty::Tuple(ts) => {
                let ts = ts.clone();
                // retain / release
                let mut r = String::new();
                let mut rl = String::new();
                let mut eq = String::from("true");
                let mut cmp = String::new();
                let mut hash = String::from("INT64_C(17)");
                let mut show = String::from("VowSB b = {0}; vow_sb_push(&b, \"(\", 1);");
                for (i, x) in ts.iter().enumerate() {
                    let f = format!("x->f{i}");
                    r.push_str(&self.retain_code(x, &f));
                    rl.push_str(&self.release_code(x, &f));
                    let e = self.eq_code(x, &format!("x->f{i}"), &format!("y->f{i}"));
                    eq = format!("{eq} && {e}");
                    let c = self.cmp_code(x, &format!("x->f{i}"), &format!("y->f{i}"));
                    let _ = write!(cmp, "{{ int64_t c = {c}; if (c) return c; }}");
                    let hc = self.hash_code(x, &f);
                    hash = format!("vow_hash_int({hash} * 31 + {hc})");
                    if i > 0 {
                        show.push_str("vow_sb_push(&b, \", \", 2);");
                    }
                    let s = self.show_code(x, &f);
                    let _ = write!(show, "vow_sb_push_str_owned(&b, {s});");
                }
                show.push_str("vow_sb_push(&b, \")\", 1); return vow_sb_finish(&b);");
                let _ = writeln!(body, "static void {h}_retain(void *p) {{ {ct} *x = p; {r} (void)x; }}");
                let _ = writeln!(body, "static void {h}_release(void *p) {{ {ct} *x = p; {rl} (void)x; }}");
                let _ = writeln!(body, "static bool {h}_eq(const void *a, const void *b) {{ const {ct} *x = a; const {ct} *y = b; (void)x; (void)y; return {eq}; }}");
                let _ = writeln!(body, "static int64_t {h}_cmp(const void *a, const void *b) {{ const {ct} *x = a; const {ct} *y = b; (void)x; (void)y; {cmp} return 0; }}");
                let _ = writeln!(body, "static int64_t {h}_hash(const void *a) {{ const {ct} *x = a; (void)x; return {hash}; }}");
                let _ = writeln!(body, "static VowStr *{h}_show(const void *a) {{ const {ct} *x = a; (void)x; {show} }}");
            }
            Ty::Adt(id, args) => {
                let id = *id;
                let args = args.clone();
                let adt_name = self.ck.adts[id as usize].name.clone();
                let fields = self.adt_field_tys(id, &args);
                let user_eq = self.user_impl(t, IFACE_EQ, "eq");
                let user_cmp = self.user_impl(t, IFACE_ORD, "cmp");
                let user_hash = self.user_impl(t, IFACE_HASH, "hash");
                let user_show = self.user_impl(t, IFACE_SHOW, "to_str");
                match self.ck.adts[id as usize].kind.clone() {
                    AdtKind::Struct { fields: sf } => {
                        let mut r = String::new();
                        let mut rl = String::new();
                        let mut eq = String::from("true");
                        let mut cmp = String::new();
                        let mut hash = String::from("INT64_C(17)");
                        let mut show = format!("VowSB b = {{0}}; vow_sb_push(&b, {}, {});", c_escape(&adt_name), adt_name.len());
                        if !sf.is_empty() {
                            show.push_str("vow_sb_push(&b, \" { \", 3);");
                        } else {
                            show.push_str("vow_sb_push(&b, \" {}\", 3);");
                        }
                        for (i, ((n, _, _), x)) in sf.iter().zip(&fields[0]).enumerate() {
                            let f = format!("x->f_{n}");
                            let g = format!("y->f_{n}");
                            r.push_str(&self.retain_code(x, &f));
                            rl.push_str(&self.release_code(x, &f));
                            let e = self.eq_code(x, &f, &g);
                            eq = format!("{eq} && {e}");
                            let c = self.cmp_code(x, &f, &g);
                            let _ = write!(cmp, "{{ int64_t c = {c}; if (c) return c; }}");
                            let hc = self.hash_code(x, &f);
                            hash = format!("vow_hash_int({hash} * 31 + {hc})");
                            if i > 0 {
                                show.push_str("vow_sb_push(&b, \", \", 2);");
                            }
                            let label = format!("{n}: ");
                            let _ = write!(show, "vow_sb_push(&b, {}, {});", c_escape(&label), label.len());
                            let s = self.show_code(x, &f);
                            let _ = write!(show, "vow_sb_push_str_owned(&b, {s});");
                        }
                        if !sf.is_empty() {
                            show.push_str("vow_sb_push(&b, \" }\", 2);");
                        }
                        show.push_str("return vow_sb_finish(&b);");
                        let _ = writeln!(body, "static void {h}_retain(void *p) {{ {ct} *x = p; {r} (void)x; }}");
                        let _ = writeln!(body, "static void {h}_release(void *p) {{ {ct} *x = p; {rl} (void)x; }}");
                        self.emit_cmp_like(&mut body, &h, &ct, eq, cmp, hash, show, user_eq, user_cmp, user_hash, user_show);
                    }
                    AdtKind::Enum { variants } => {
                        let boxed = self.is_boxed(t);
                        let (base, _) = self.enum_base(t);
                        let a = if boxed { "(*x)->" } else { "x->" };
                        let bb = if boxed { "(*y)->" } else { "y->" };
                        let mut rl_fields = String::new();
                        let mut r_fields = String::new();
                        let mut eq = format!("{a}tag == {bb}tag && ({{ bool r = true; switch ({a}tag) {{");
                        let mut cmp = format!("if ({a}tag != {bb}tag) return {a}tag < {bb}tag ? -1 : 1; switch ({a}tag) {{");
                        let mut hash = format!("int64_t h = vow_hash_int({a}tag); switch ({a}tag) {{");
                        let mut show = String::from("VowSB b = {0}; switch (");
                        let _ = write!(show, "{a}tag) {{");
                        for (vi, (v, fs)) in variants.iter().zip(&fields).enumerate() {
                            let _ = write!(rl_fields, "case {vi}: ");
                            let _ = write!(r_fields, "case {vi}: ");
                            let _ = write!(eq, "case {vi}: ");
                            let _ = write!(cmp, "case {vi}: ");
                            let _ = write!(hash, "case {vi}: ");
                            let _ = write!(show, "case {vi}: vow_sb_push(&b, {}, {});", c_escape(&v.name), v.name.len());
                            if !fs.is_empty() {
                                show.push_str("vow_sb_push(&b, \"(\", 1);");
                            }
                            for (fi, x) in fs.iter().enumerate() {
                                let f = format!("{a}u.v{vi}.f{fi}");
                                let g = format!("{bb}u.v{vi}.f{fi}");
                                rl_fields.push_str(&self.release_code(x, &f));
                                r_fields.push_str(&self.retain_code(x, &f));
                                let e = self.eq_code(x, &f, &g);
                                let _ = write!(eq, "r = r && {e};");
                                let c = self.cmp_code(x, &f, &g);
                                let _ = write!(cmp, "{{ int64_t c = {c}; if (c) return c; }}");
                                let hc = self.hash_code(x, &f);
                                let _ = write!(hash, "h = vow_hash_int(h * 31 + {hc});");
                                if fi > 0 {
                                    show.push_str("vow_sb_push(&b, \", \", 2);");
                                }
                                let s = self.show_code(x, &f);
                                let _ = write!(show, "vow_sb_push_str_owned(&b, {s});");
                            }
                            if !fs.is_empty() {
                                show.push_str("vow_sb_push(&b, \")\", 1);");
                            }
                            rl_fields.push_str("break; ");
                            r_fields.push_str("break; ");
                            eq.push_str("break; ");
                            cmp.push_str("break; ");
                            hash.push_str("break; ");
                            show.push_str("break; ");
                        }
                        eq.push_str("} r; })");
                        cmp.push_str("}");
                        hash.push_str("} return h;");
                        show.push_str("} return vow_sb_finish(&b);");
                        let hash = format!("({{ {hash} }})").replace("return h;", "h;");
                        if boxed {
                            let _ = writeln!(body, "static void {h}_retain(void *p) {{ {ct} *x = p; (*x)->rc++; }}");
                            let _ = writeln!(
                                body,
                                "static void {h}_release(void *p) {{ {ct} *x = p; if (--(*x)->rc == 0) {{ switch ((*x)->tag) {{ {rl_fields} }} free(*x); }} }}"
                            );
                            let _ = base;
                        } else {
                            let _ = writeln!(body, "static void {h}_retain(void *p) {{ {ct} *x = p; switch (x->tag) {{ {r_fields} }} }}");
                            let _ = writeln!(body, "static void {h}_release(void *p) {{ {ct} *x = p; switch (x->tag) {{ {rl_fields} }} }}");
                        }
                        self.emit_cmp_like(&mut body, &h, &ct, eq, cmp, hash, show, user_eq, user_cmp, user_hash, user_show);
                    }
                }
            }
            _ => unreachable!("helper for non-aggregate"),
        }
        self.funcs.push_str(&body);
        h
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_cmp_like(
        &mut self,
        body: &mut String,
        h: &str,
        ct: &str,
        eq: String,
        cmp: String,
        hash: String,
        show: String,
        user_eq: Option<String>,
        user_cmp: Option<String>,
        user_hash: Option<String>,
        user_show: Option<String>,
    ) {
        match user_eq {
            Some(u) => {
                let _ = writeln!(body, "static bool {h}_eq(const void *a, const void *b) {{ return {u}(*(const {ct} *)a, *(const {ct} *)b); }}");
            }
            None => {
                let _ = writeln!(body, "static bool {h}_eq(const void *a, const void *b) {{ const {ct} *x = a; const {ct} *y = b; (void)x; (void)y; return {eq}; }}");
            }
        }
        match user_cmp {
            Some(u) => {
                let _ = writeln!(body, "static int64_t {h}_cmp(const void *a, const void *b) {{ return {u}(*(const {ct} *)a, *(const {ct} *)b); }}");
            }
            None => {
                let _ = writeln!(body, "static int64_t {h}_cmp(const void *a, const void *b) {{ const {ct} *x = a; const {ct} *y = b; (void)x; (void)y; {cmp} return 0; }}");
            }
        }
        match user_hash {
            Some(u) => {
                let _ = writeln!(body, "static int64_t {h}_hash(const void *a) {{ return {u}(*(const {ct} *)a); }}");
            }
            None => {
                let _ = writeln!(body, "static int64_t {h}_hash(const void *a) {{ const {ct} *x = a; (void)x; return {hash}; }}");
            }
        }
        match user_show {
            Some(u) => {
                let _ = writeln!(body, "static VowStr *{h}_show(const void *a) {{ return {u}(*(const {ct} *)a); }}");
            }
            None => {
                let _ = writeln!(body, "static VowStr *{h}_show(const void *a) {{ const {ct} *x = a; (void)x; {show} }}");
            }
        }
    }

    // ------------------------------------------------------------------ functions

    fn fn_decl(&self, f: FnId) -> Option<FnDecl> {
        let (m, idx, mi) = self.ck.fns[f as usize].loc;
        match (&self.ck.modules[m as usize].ast.items[idx], mi) {
            (Item::Fn(d), None) => Some(d.clone()),
            (Item::Impl(imp), Some(i)) => Some(imp.methods[i].clone()),
            _ => None,
        }
    }

    fn inst(&mut self, f: FnId, targs: Vec<Ty>) -> String {
        let key = (f, targs.clone());
        if let Some(n) = self.insts.get(&key) {
            return n.clone();
        }
        let def = &self.ck.fns[f as usize];
        let base = match def.owner {
            FnOwner::Impl(i) => {
                let t = self.ck.impls[i as usize].target.clone();
                let tn = match &t {
                    Ty::Adt(id, _) => self.ck.adts[*id as usize].name.clone(),
                    Ty::List(_) => "List".into(),
                    Ty::Map(..) => "Map".into(),
                    Ty::Set(_) => "Set".into(),
                    other => format!("{other:?}"),
                };
                format!("{}_{}", tn, def.name)
            }
            FnOwner::Test => "test".into(),
            _ => def.name.clone(),
        };
        let name = format!("v{}_{}", self.next(), ident_safe(&base));
        self.insts.insert(key, name.clone());
        let sig = self.signature(f, &targs, &name, None);
        let _ = writeln!(self.protos, "static {sig};");
        self.work.push(Work::Fn(f, targs, name.clone()));
        name
    }

    fn with_subst<R>(&mut self, f: FnId, targs: &[Ty], k: impl FnOnce(&mut Self) -> R) -> R {
        let gens = self.ck.fns[f as usize].generics.clone();
        let saved = std::mem::take(&mut self.f.subst);
        self.f.subst = gens.iter().copied().zip(targs.iter().cloned()).collect();
        let r = k(self);
        self.f.subst = saved;
        r
    }

    /// C signature. `names` gives parameter names (self first) when defining.
    fn signature(&mut self, f: FnId, targs: &[Ty], name: &str, names: Option<&[String]>) -> String {
        self.with_subst(f, targs, |cg| {
            let def = &cg.ck.fns[f as usize];
            let self_kind = def.self_kind;
            let self_ty = def.self_ty.clone();
            let params = def.params.clone();
            let ret = def.ret.clone();
            let mut ps = Vec::new();
            let mut i = 0;
            if let Some(k) = self_kind {
                let st = cg.norm(&self_ty.unwrap_or(Ty::Unit));
                let c = cg.cty(&st);
                let nm = names.map(|n| n[i].clone()).unwrap_or_default();
                ps.push(if k == SelfKind::Inout { format!("{c} *{nm}") } else { format!("{c} {nm}") });
                i += 1;
            }
            for p in &params {
                let t = cg.norm(&p.ty);
                let c = cg.cty(&t);
                let nm = names.map(|n| n[i].clone()).unwrap_or_default();
                ps.push(if p.inout { format!("{c} *{nm}") } else { format!("{c} {nm}") });
                i += 1;
            }
            if ps.is_empty() {
                ps.push("void".into());
            }
            let r = cg.norm(&ret);
            let rc = cg.cty(&r);
            format!("{rc} {name}({})", ps.join(", "))
        })
    }

    fn loc(&self, span: crate::source::Span) -> String {
        let file = self.ck.sm.file(span.file);
        let (l, c) = file.line_col(span.lo);
        c_escape(&format!("{}:{}:{}", file.display, l, c))
    }

    fn set_caller(&self, span: crate::source::Span) -> String {
        if self.f.user {
            format!("vow_caller = {}, ", self.loc(span))
        } else {
            String::new()
        }
    }

    fn gen_fn(&mut self, f: FnId, targs: Vec<Ty>, name: &str) {
        let def_owner = self.ck.fns[f as usize].owner;
        let module = self.ck.fns[f as usize].module;
        let gens = self.ck.fns[f as usize].generics.clone();
        let body = self.ck.fns[f as usize].body.clone().unwrap_or_default();
        let ret = self.ck.fns[f as usize].ret.clone();
        let fn_name = self.ck.fns[f as usize].name.clone();
        let span = self.ck.fns[f as usize].span;
        let (block, requires, ensures) = if def_owner == FnOwner::Test {
            let (_, idx, _) = self.ck.fns[f as usize].loc;
            match &self.ck.modules[module as usize].ast.items[idx] {
                Item::Test(t) => (t.body.clone(), vec![], vec![]),
                _ => return,
            }
        } else {
            match self.fn_decl(f) {
                Some(d) => match d.body {
                    Some(b) => (b, d.requires, d.ensures),
                    None => {
                        self.err(format!("internal: function `{fn_name}` has no body"));
                        return;
                    }
                },
                None => return,
            }
        };
        self.f = FnState {
            subst: gens.iter().copied().zip(targs.iter().cloned()).collect(),
            locals: body.locals.clone(),
            captured: HashMap::new(),
            scopes: vec![Scope { kind: ScopeKind::Fn, owned: vec![] }],
            ret: Ty::Unit,
            module,
            user: !self.ck.modules[module as usize].is_std,
        };
        self.f.ret = self.norm(&ret);
        let mut pnames = Vec::new();
        if let Some(s) = body.self_local {
            pnames.push(format!("l{s}"));
        }
        for p in &body.param_locals {
            pnames.push(format!("l{p}"));
        }
        let checked = !self.opts.unchecked && (!requires.is_empty() || !ensures.is_empty());
        let body_name = if checked { format!("{name}__body") } else { name.to_string() };
        let sig = self.signature(f, &targs, &body_name, Some(&pnames));
        let ret_n = self.f.ret.clone();
        let rc = self.cty(&ret_n);
        let (code, bt) = self.block_expr(&block);
        let mut out = String::new();
        let _ = writeln!(out, "static {sig} {{");
        if Self::is_unitish(&bt) || bt == Ty::Unit {
            let _ = writeln!(out, "    {code};");
            if bt == Ty::Never {
                let _ = writeln!(out, "    __builtin_unreachable();");
            } else {
                let _ = writeln!(out, "    return ({rc}){{0}};");
            }
        } else if ret_n == Ty::Unit {
            // the last expression's value is discarded
            let ct = self.cty(&bt);
            let rel = self.release_code(&bt, "_discard");
            let _ = writeln!(out, "    {{ {ct} _discard = {code}; {rel} }}");
            let _ = writeln!(out, "    return ({rc}){{0}};");
        } else {
            let _ = writeln!(out, "    return {code};");
        }
        let _ = writeln!(out, "}}");
        if checked {
            let _ = writeln!(self.protos, "static {};", sig.replace(&format!("{body_name}("), &format!("{body_name}(")));
            // wrapper
            let wsig = self.signature(f, &targs, name, Some(&pnames));
            let mut w = String::new();
            let _ = writeln!(w, "static {wsig} {{");
            for r in &requires {
                let c = self.expr(r);
                let text = self.ck.sm.snippet(r.span).to_string();
                let msg = c_escape(&format!("contract violated: `{fn_name}` requires `{text}`"));
                let _ = writeln!(w, "    if (!({c})) vow_panic_at({msg}, vow_caller);");
            }
            let args = pnames.join(", ");
            let _ = writeln!(w, "    {rc} _result = {body_name}({args});");
            if !ensures.is_empty() {
                // find the `result` local
                let rid = self.f.locals.iter().position(|l| l.name == "result" && l.span == self.ck.fns[f as usize].span);
                let _ = span;
                if let Some(rid) = rid {
                    let _ = writeln!(w, "    {rc} l{rid} = _result;");
                }
                for e in &ensures {
                    let c = self.expr(e);
                    let text = self.ck.sm.snippet(e.span).to_string();
                    let msg = c_escape(&format!("contract violated: `{fn_name}` ensures `{text}`"));
                    let l = self.loc(e.span);
                    let _ = writeln!(w, "    if (!({c})) vow_panic_at({msg}, {l});");
                }
            }
            let _ = writeln!(w, "    return _result;\n}}");
            out.push_str(&w);
        }
        self.funcs.push_str(&out);
    }

    fn gen_const(&mut self, c: ConstId, name: &str) {
        let (m, idx) = (self.ck.consts[c as usize].module, self.ck.consts[c as usize].item);
        let value = match &self.ck.modules[m as usize].ast.items[idx] {
            Item::Const(cd) => cd.value.clone(),
            _ => return,
        };
        self.f = FnState {
            subst: HashMap::new(),
            locals: vec![],
            captured: HashMap::new(),
            scopes: vec![Scope { kind: ScopeKind::Fn, owned: vec![] }],
            ret: Ty::Unit,
            module: m,
            user: false,
        };
        let t = self.norm(&self.ck.consts[c as usize].ty.clone());
        let ct = self.cty(&t);
        let code = self.expr(&value);
        let _ = writeln!(self.funcs, "static {ct} {name}(void) {{ return {code}; }}");
    }

    fn const_ref(&mut self, c: ConstId) -> String {
        if let Some(n) = self.consts.get(&c) {
            return format!("{n}()");
        }
        let name = format!("vc{}_{}", self.next(), ident_safe(&self.ck.consts[c as usize].name));
        let t = self.ck.consts[c as usize].ty.clone();
        let saved = std::mem::take(&mut self.f.subst);
        let ct = self.cty(&t);
        self.f.subst = saved;
        let _ = writeln!(self.protos, "static {ct} {name}(void);");
        self.consts.insert(c, name.clone());
        self.work.push(Work::Const(c, name.clone()));
        format!("{name}()")
    }

    // ------------------------------------------------------------------ scopes

    fn push_scope(&mut self, kind: ScopeKind) {
        self.f.scopes.push(Scope { kind, owned: vec![] });
    }

    fn pop_scope_code(&mut self) -> String {
        let s = self.f.scopes.pop().unwrap();
        let mut out = String::new();
        for (n, t) in s.owned.iter().rev() {
            out.push_str(&self.release_code(t, n));
        }
        out
    }

    fn own(&mut self, name: &str, t: &Ty) {
        if self.needs_rc(t) {
            self.f.scopes.last_mut().unwrap().owned.push((name.to_string(), t.clone()));
        }
    }

    fn disown(&mut self, name: &str) {
        for s in self.f.scopes.iter_mut().rev() {
            if let Some(i) = s.owned.iter().position(|(n, _)| n == name) {
                s.owned.remove(i);
                return;
            }
        }
    }

    /// Release code for every owned value up to and including the innermost scope of `kind`.
    fn exit_code(&mut self, until: ScopeKind) -> String {
        let mut out = String::new();
        let scopes: Vec<(ScopeKind, Vec<(String, Ty)>)> = self.f.scopes.iter().rev().map(|s| (s.kind, s.owned.clone())).collect();
        for (kind, owned) in scopes {
            for (n, t) in owned.iter().rev() {
                out.push_str(&self.release_code(t, n));
            }
            if kind == until || kind == ScopeKind::Fn {
                break;
            }
        }
        out
    }

    fn local_expr(&self, id: LocalId) -> String {
        if let Some(c) = self.f.captured.get(&id) {
            return c.clone();
        }
        if self.f.locals.get(id as usize).is_some_and(|l| l.inout) {
            format!("(*l{id})")
        } else {
            format!("l{id}")
        }
    }

    // ------------------------------------------------------------------ blocks & statements

    fn block_expr(&mut self, b: &Block) -> (String, Ty) {
        self.push_scope(ScopeKind::Block);
        let mut s = String::from("({ ");
        let n = b.stmts.len();
        let mut val = String::from("(VowUnit)0");
        let mut rt = Ty::Unit;
        for (i, st) in b.stmts.iter().enumerate() {
            if i + 1 == n {
                match &st.kind {
                    StmtKind::Expr(e) => {
                        let t = self.ty(e);
                        if Self::is_unitish(&t) {
                            let c = self.expr(e);
                            let _ = write!(s, "{c}; ");
                            rt = t;
                        } else {
                            let c = self.expr(e);
                            let ct = self.cty(&t);
                            let v = self.tmp();
                            let _ = write!(s, "{ct} {v} = {c}; ");
                            val = v;
                            rt = t;
                        }
                    }
                    StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue => {
                        let c = self.stmt(st);
                        s.push_str(&c);
                        rt = Ty::Never;
                    }
                    _ => {
                        let c = self.stmt(st);
                        s.push_str(&c);
                    }
                }
            } else {
                let c = self.stmt(st);
                s.push_str(&c);
            }
        }
        let rel = self.pop_scope_code();
        s.push_str(&rel);
        let _ = write!(s, "{val}; }})");
        (s, rt)
    }

    /// Evaluate an expression for its effects, releasing the value.
    fn discard(&mut self, e: &Expr) -> String {
        let t = self.ty(e);
        let c = self.expr(e);
        let rel = self.release_code(&t, "_d");
        if rel.is_empty() {
            format!("(void)({c}); ")
        } else {
            let ct = self.cty(&t);
            format!("{{ {ct} _d = {c}; {rel} }} ")
        }
    }

    fn assign_to(&mut self, dst: &str, e: &Expr) -> String {
        let t = self.ty(e);
        let c = self.expr(e);
        if t == Ty::Never {
            format!("{c}; ")
        } else {
            format!("{dst} = {c}; ")
        }
    }

    fn block_assign(&mut self, dst: Option<&str>, b: &Block) -> String {
        let (code, bt) = self.block_expr(b);
        match dst {
            Some(d) if bt != Ty::Never && bt != Ty::Unit => format!("{d} = {code}; "),
            Some(d) if bt == Ty::Unit => format!("{d} = (VowUnit){code}; "),
            _ => {
                let rel = self.release_code(&bt, "_d");
                if rel.is_empty() || bt == Ty::Never {
                    format!("(void){code}; ")
                } else {
                    let ct = self.cty(&bt);
                    format!("{{ {ct} _d = {code}; {rel} }} ")
                }
            }
        }
    }

    fn pat_local(&self, p: &Pattern) -> Option<LocalId> {
        self.ck.pat_local.get(&(p.span.file, p.span.lo, p.span.hi)).copied()
    }

    fn stmt(&mut self, st: &Stmt) -> String {
        match &st.kind {
            StmtKind::Let { pat, value, .. } => {
                let Some(v) = value else { return String::new() };
                let t = self.ty(v);
                if t == Ty::Never {
                    let c = self.expr(v);
                    return format!("{c}; ");
                }
                match &pat.kind {
                    PatternKind::Bind { .. } => {
                        let Some(id) = self.pat_local(pat) else { return self.discard(v) };
                        let lt = self.norm(&self.f.locals[id as usize].ty.clone());
                        let ct = self.cty(&lt);
                        let c = self.expr(v);
                        let s = format!("{ct} l{id} = {c}; ");
                        self.own(&format!("l{id}"), &lt);
                        s
                    }
                    PatternKind::Wildcard => self.discard(v),
                    _ => {
                        let ct = self.cty(&t);
                        let c = self.expr(v);
                        let tmp = self.tmp();
                        let mut s = format!("{ct} {tmp} = {c}; ");
                        let b = self.pat_bind(pat, &tmp, &t, true);
                        s.push_str(&b);
                        let rel = self.release_code(&t, &tmp);
                        s.push_str(&rel);
                        s
                    }
                }
            }
            StmtKind::Assign { target, op, value } => self.assign(target, *op, value),
            StmtKind::Expr(e) => self.discard(e),
            StmtKind::Return(v) => {
                let ret = self.f.ret.clone();
                let rc = self.cty(&ret);
                match v {
                    Some(v) => {
                        let vt = self.ty(v);
                        let c = self.expr(v);
                        if vt == Ty::Never {
                            return format!("{c}; ");
                        }
                        let ex = self.exit_code(ScopeKind::Fn);
                        format!("{{ {rc} _r = {c}; {ex} return _r; }} ")
                    }
                    None => {
                        let ex = self.exit_code(ScopeKind::Fn);
                        format!("{{ {ex} return ({rc}){{0}}; }} ")
                    }
                }
            }
            StmtKind::Break => {
                let ex = self.exit_code(ScopeKind::Loop);
                format!("{{ {ex} break; }} ")
            }
            StmtKind::Continue => {
                let ex = self.exit_code(ScopeKind::Loop);
                format!("{{ {ex} continue; }} ")
            }
            StmtKind::While { cond, body } => {
                let c = self.expr(cond);
                let b = self.loop_body(body, "");
                format!("while ({c}) {b} ")
            }
            StmtKind::Loop(body) => {
                let b = self.loop_body(body, "");
                format!("for (;;) {b} ")
            }
            StmtKind::For { pat, iter, body } => self.for_loop(pat, iter, body),
        }
    }

    /// `{ prelude; stmts; releases }` inside a Loop scope.
    fn loop_body(&mut self, body: &Block, prelude: &str) -> String {
        self.push_scope(ScopeKind::Loop);
        let mut s = String::from("{ ");
        s.push_str(prelude);
        for st in &body.stmts {
            let c = self.stmt(st);
            s.push_str(&c);
        }
        let rel = self.pop_scope_code();
        s.push_str(&rel);
        s.push('}');
        s
    }

    fn loop_body_with_bind(&mut self, body: &Block, bind: impl FnOnce(&mut Self) -> String) -> String {
        self.push_scope(ScopeKind::Loop);
        let mut s = String::from("{ ");
        let b = bind(self);
        s.push_str(&b);
        for st in &body.stmts {
            let c = self.stmt(st);
            s.push_str(&c);
        }
        let rel = self.pop_scope_code();
        s.push_str(&rel);
        s.push('}');
        s
    }

    fn for_loop(&mut self, pat: &Pattern, iter: &Expr, body: &Block) -> String {
        let it = self.ty(iter);
        let i = self.tmp();
        if let ExprKind::Range { lo, hi, inclusive } = &iter.kind {
            let lo_c = self.expr(lo);
            let hi_c = self.expr(hi);
            let hv = self.tmp();
            let cmp = if *inclusive { "<=" } else { "<" };
            let b = self.loop_body_with_bind(body, |cg| cg.pat_bind(pat, &i, &Ty::Int, false));
            return format!("{{ int64_t {hv} = {hi_c}; for (int64_t {i} = {lo_c}; {i} {cmp} {hv}; {i}++) {b} }} ");
        }
        match &it {
            Ty::Adt(id, _) if *id == self.ck.range_adt => {
                let r = self.tmp();
                let c = self.expr(iter);
                let ct = self.cty(&it);
                let b = self.loop_body_with_bind(body, |cg| cg.pat_bind(pat, &i, &Ty::Int, false));
                format!("{{ {ct} {r} = {c}; for (int64_t {i} = {r}.f_start; {i} < {r}.f_end; {i}++) {b} }} ")
            }
            Ty::List(el) | Ty::Set(el) => {
                let el = (**el).clone();
                let is_set = matches!(it, Ty::Set(_));
                let coll = self.tmp();
                let c = self.expr(iter);
                let ct = self.cty(&it);
                let ect = self.cty(&el);
                let mut s = format!("{{ {ct} {coll} = {c}; ");
                self.own(&coll, &it);
                let elem = if is_set { format!("(*({ect} *)({coll}->entries + {i} * {coll}->esz))") } else { format!("((({ect} *){coll}->data)[{i}])") };
                let b = self.loop_body_with_bind(body, |cg| cg.pat_bind(pat, &elem, &el, false));
                let _ = write!(s, "for (int64_t {i} = 0; {i} < {coll}->len; {i}++) {b} ");
                self.disown(&coll);
                let rel = self.release_code(&it, &coll);
                let _ = write!(s, "{rel} }} ");
                s
            }
            Ty::Map(k, v) => {
                let (k, v) = ((**k).clone(), (**v).clone());
                let coll = self.tmp();
                let c = self.expr(iter);
                let kct = self.cty(&k);
                let vct = self.cty(&v);
                let mut s = format!("{{ VowMap *{coll} = {c}; ");
                self.own(&coll, &it);
                let kexpr = format!("(*({kct} *)({coll}->entries + {i} * {coll}->esz))");
                let vexpr = format!("(*({vct} *)({coll}->entries + {i} * {coll}->esz + {coll}->voff))");
                let tup = Ty::Tuple(vec![k.clone(), v.clone()]);
                let b = self.loop_body_with_bind(body, |cg| match &pat.kind {
                    PatternKind::Tuple(ps) if ps.len() == 2 => {
                        let mut s = cg.pat_bind(&ps[0], &kexpr, &k, false);
                        s.push_str(&cg.pat_bind(&ps[1], &vexpr, &v, false));
                        s
                    }
                    _ => {
                        let tct = cg.cty(&tup);
                        let tv = cg.tmp();
                        let mut s = format!("{tct} {tv}; {tv}.f0 = {kexpr}; {tv}.f1 = {vexpr}; ");
                        s.push_str(&cg.pat_bind(pat, &tv, &tup, false));
                        s
                    }
                });
                let _ = write!(s, "for (int64_t {i} = 0; {i} < {coll}->len; {i}++) {b} ");
                self.disown(&coll);
                let rel = self.release_code(&it, &coll);
                let _ = write!(s, "{rel} }} ");
                s
            }
            Ty::Str => {
                let coll = self.tmp();
                let c = self.expr(iter);
                let mut s = format!("{{ VowStr *_src{coll} = {c}; VowList *{coll} = vow_str_chars(_src{coll}); vow_str_release(_src{coll}); ");
                let lt = Ty::List(Box::new(Ty::Str));
                self.own(&coll, &lt);
                let elem = format!("(((VowStr **){coll}->data)[{i}])");
                let b = self.loop_body_with_bind(body, |cg| cg.pat_bind(pat, &elem, &Ty::Str, false));
                let _ = write!(s, "for (int64_t {i} = 0; {i} < {coll}->len; {i}++) {b} ");
                self.disown(&coll);
                let _ = write!(s, "vow_list_release({coll}); }} ");
                s
            }
            _ => {
                self.err("internal: cannot iterate this type");
                String::new()
            }
        }
    }

    // ------------------------------------------------------------------ patterns

    fn pat_test(&mut self, p: &Pattern, v: &str, t: &Ty) -> String {
        match &p.kind {
            PatternKind::Wildcard | PatternKind::Bind { .. } => "1".into(),
            PatternKind::Int(n) => format!("({v} == INT64_C({n}))"),
            PatternKind::Bool(b) => format!("({v} == {b})"),
            PatternKind::Str(s) => {
                let lit = self.str_lit(s);
                format!("vow_str_eq({v}, {lit})")
            }
            PatternKind::Range { lo, hi, inclusive } => {
                let op = if *inclusive { "<=" } else { "<" };
                format!("({v} >= INT64_C({lo}) && {v} {op} INT64_C({hi}))")
            }
            PatternKind::Or(alts) => {
                let parts: Vec<String> = alts.iter().map(|a| self.pat_test(a, v, t)).collect();
                format!("({})", parts.join(" || "))
            }
            PatternKind::Tuple(ps) => {
                let ts = match t {
                    Ty::Tuple(ts) => ts.clone(),
                    _ => return "1".into(),
                };
                let parts: Vec<String> = ps.iter().zip(&ts).enumerate().map(|(i, (q, qt))| self.pat_test(q, &format!("({v}).f{i}"), qt)).collect();
                if parts.is_empty() {
                    "1".into()
                } else {
                    format!("({})", parts.join(" && "))
                }
            }
            PatternKind::Variant { path, fields, .. } => {
                let Ty::Adt(id, args) = t else { return "1".into() };
                let vi = match &self.ck.adts[*id as usize].kind {
                    AdtKind::Enum { variants } => variants.iter().position(|x| x.name == path.last().unwrap().name).unwrap_or(0),
                    _ => 0,
                };
                let ftys = self.adt_field_tys(*id, args)[vi].clone();
                let a = self.acc(t, v);
                let mut parts = vec![format!("{a}tag == {vi}")];
                for (fi, (q, qt)) in fields.iter().zip(&ftys).enumerate() {
                    let qt = self.norm(qt);
                    let sub = self.pat_test(q, &format!("{a}u.v{vi}.f{fi}"), &qt);
                    if sub != "1" {
                        parts.push(sub);
                    }
                }
                format!("({})", parts.join(" && "))
            }
            PatternKind::Struct { fields, .. } => {
                let Ty::Adt(id, args) = t else { return "1".into() };
                let ftys = self.adt_field_tys(*id, args)[0].clone();
                let names: Vec<String> = match &self.ck.adts[*id as usize].kind {
                    AdtKind::Struct { fields } => fields.iter().map(|(n, _, _)| n.clone()).collect(),
                    _ => vec![],
                };
                let mut parts = vec![];
                for (fname, q) in fields {
                    if let Some(i) = names.iter().position(|n| n == &fname.name) {
                        let qt = self.norm(&ftys[i]);
                        let sub = self.pat_test(q, &format!("({v}).f_{}", fname.name), &qt);
                        if sub != "1" {
                            parts.push(sub);
                        }
                    }
                }
                if parts.is_empty() {
                    "1".into()
                } else {
                    format!("({})", parts.join(" && "))
                }
            }
        }
    }

    /// Bind pattern variables from the value at lvalue `v`. Owned bindings retain and
    /// register for release; borrowed bindings alias the value.
    fn pat_bind(&mut self, p: &Pattern, v: &str, t: &Ty, owned: bool) -> String {
        match &p.kind {
            PatternKind::Bind { .. } => {
                let Some(id) = self.pat_local(p) else { return String::new() };
                let ct = self.cty(t);
                let mut s = format!("{ct} l{id} = {v}; ");
                if owned {
                    s.push_str(&self.retain_code(t, &format!("l{id}")));
                    self.own(&format!("l{id}"), t);
                }
                s
            }
            PatternKind::Tuple(ps) => {
                let ts = match t {
                    Ty::Tuple(ts) => ts.clone(),
                    _ => return String::new(),
                };
                let mut s = String::new();
                for (i, (q, qt)) in ps.iter().zip(&ts).enumerate() {
                    s.push_str(&self.pat_bind(q, &format!("({v}).f{i}"), qt, owned));
                }
                s
            }
            PatternKind::Variant { path, fields, .. } => {
                let Ty::Adt(id, args) = t else { return String::new() };
                let vi = match &self.ck.adts[*id as usize].kind {
                    AdtKind::Enum { variants } => variants.iter().position(|x| x.name == path.last().unwrap().name).unwrap_or(0),
                    _ => 0,
                };
                let ftys = self.adt_field_tys(*id, args)[vi].clone();
                let a = self.acc(t, v);
                let mut s = String::new();
                for (fi, (q, qt)) in fields.iter().zip(&ftys).enumerate() {
                    let qt = self.norm(qt);
                    s.push_str(&self.pat_bind(q, &format!("{a}u.v{vi}.f{fi}"), &qt, owned));
                }
                s
            }
            PatternKind::Struct { fields, .. } => {
                let Ty::Adt(id, args) = t else { return String::new() };
                let ftys = self.adt_field_tys(*id, args)[0].clone();
                let names: Vec<String> = match &self.ck.adts[*id as usize].kind {
                    AdtKind::Struct { fields } => fields.iter().map(|(n, _, _)| n.clone()).collect(),
                    _ => vec![],
                };
                let mut s = String::new();
                for (fname, q) in fields {
                    if let Some(i) = names.iter().position(|n| n == &fname.name) {
                        let qt = self.norm(&ftys[i]);
                        s.push_str(&self.pat_bind(q, &format!("({v}).f_{}", fname.name), &qt, owned));
                    }
                }
                s
            }
            _ => String::new(),
        }
    }

    // ------------------------------------------------------------------ places

    /// A side-effect-free lvalue for reading `e` without copying, if possible.
    fn place_borrow(&mut self, e: &Expr) -> Option<String> {
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::SelfValue => match self.ck.res[e.id as usize] {
                Some(Res::Local(id)) => Some(self.local_expr(id)),
                _ => None,
            },
            ExprKind::Field { obj, name } => match self.ck.res[e.id as usize] {
                Some(Res::Field(_)) => {
                    let ot = self.ty(obj);
                    if !matches!(ot, Ty::Adt(..)) {
                        return None;
                    }
                    let p = self.place_borrow(obj)?;
                    Some(format!("({p}).f_{}", name.name))
                }
                Some(Res::TupleField(i)) => {
                    let p = self.place_borrow(obj)?;
                    Some(format!("({p}).f{i}"))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// An lvalue for mutation. Returns (setup, lvalue, cleanup).
    fn place_mut(&mut self, e: &Expr) -> (String, String, String) {
        match &e.kind {
            ExprKind::Ident(_) | ExprKind::SelfValue => match self.ck.res[e.id as usize] {
                Some(Res::Local(id)) => (String::new(), self.local_expr(id), String::new()),
                _ => {
                    self.err("internal: assignment to a non-local");
                    (String::new(), "_bad".into(), String::new())
                }
            },
            ExprKind::Field { obj, name } => {
                let (pre, lv, post) = self.place_mut(obj);
                match self.ck.res[e.id as usize] {
                    Some(Res::TupleField(i)) => (pre, format!("({lv}).f{i}"), post),
                    _ => (pre, format!("({lv}).f_{}", name.name), post),
                }
            }
            ExprKind::Index { obj, indices } => {
                let ot = self.ty(obj);
                let (mut pre, lv, mut post) = self.place_mut(obj);
                let ix = &indices[0];
                match &ot {
                    Ty::List(el) => {
                        let ect = self.cty(el);
                        let iv = self.tmp();
                        let c = self.expr(ix);
                        let _ = write!(pre, "int64_t {iv} = {c}; ");
                        let sc = self.set_caller(e.span);
                        (pre, format!("(*({ect} *)({sc}vow_list_at_mut(&({lv}), {iv})))"), post)
                    }
                    Ty::Map(k, v) => {
                        let (k, v) = ((**k).clone(), (**v).clone());
                        let vct = self.cty(&v);
                        let op = self.operand(ix, true);
                        let kct = self.cty(&k);
                        let kv = self.tmp();
                        let _ = write!(pre, "{}{kct} {kv} = {}; ", op.pre, op.val);
                        let fin = self.finish(op);
                        post = format!("{fin}{post}");
                        let sc = self.set_caller(e.span);
                        (pre, format!("(*({vct} *)({sc}vow_map_at_mut(&({lv}), &{kv})))"), post)
                    }
                    _ => {
                        self.err("internal: cannot index-assign this type");
                        (pre, "_bad".into(), post)
                    }
                }
            }
            _ => {
                self.err("internal: not assignable");
                (String::new(), "_bad".into(), String::new())
            }
        }
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr) -> String {
        let tt = self.ty(target);
        let ct = self.cty(&tt);
        // m[k] = v inserts
        if op == AssignOp::Set {
            if let ExprKind::Index { obj, indices } = &target.kind {
                if let Ty::Map(k, _) = self.ty(obj) {
                    let k = (*k).clone();
                    let nv = self.tmp();
                    let vc = self.expr(value);
                    let mut s = format!("{{ {ct} {nv} = {vc}; ");
                    let (pre, lv, post) = self.place_mut(obj);
                    let kop = self.operand(&indices[0], true);
                    let kct = self.cty(&k);
                    let kv = self.tmp();
                    let _ = write!(s, "{pre}{}{kct} {kv} = {}; vow_map_insert(&({lv}), &{kv}, &{nv}, 0, 0); ", kop.pre, kop.val);
                    let fin = self.finish(kop);
                    s.push_str(&fin);
                    s.push_str(&self.release_code(&tt, &nv));
                    let _ = write!(s, "{post}}} ");
                    return s;
                }
            }
        }
        let nv = self.tmp();
        let vt = self.ty(value);
        let vc = self.expr(value);
        let vct = self.cty(&vt);
        let mut s = format!("{{ {vct} {nv} = {vc}; ");
        let (pre, lv, post) = self.place_mut(target);
        let p = self.tmp();
        let _ = write!(s, "{pre}{ct} *{p} = &({lv}); ");
        match op {
            AssignOp::Set => {
                let rel = self.release_code(&tt, &format!("*{p}"));
                let _ = write!(s, "{rel} *{p} = {nv}; ");
            }
            _ => {
                let bop = match op {
                    AssignOp::Add => BinOp::Add,
                    AssignOp::Sub => BinOp::Sub,
                    AssignOp::Mul => BinOp::Mul,
                    AssignOp::Div => BinOp::Div,
                    _ => BinOp::Rem,
                };
                let r = self.arith(bop, &tt, &format!("*{p}"), &nv, target.span);
                match &tt {
                    Ty::Str | Ty::List(_) => {
                        let rel = self.release_code(&tt, &format!("*{p}"));
                        let rel2 = self.release_code(&vt, &nv);
                        let _ = write!(s, "{{ {ct} _n = {r}; {rel} *{p} = _n; }} {rel2}");
                    }
                    _ => {
                        let _ = write!(s, "*{p} = {r}; ");
                    }
                }
            }
        }
        let _ = write!(s, "{post}}} ");
        s
    }

    // ------------------------------------------------------------------ operands

    /// Evaluate `e` for borrowed use. With `force_own`, never alias a place.
    fn operand(&mut self, e: &Expr, force_own: bool) -> Operand {
        let t = self.ty(e);
        if !force_own {
            if let Some(p) = self.place_borrow(e) {
                return Operand { pre: String::new(), val: p, tmp: None, ty: t };
            }
        }
        let c = self.expr(e);
        if !self.needs_rc(&t) {
            let ct = self.cty(&t);
            let v = self.tmp();
            return Operand { pre: format!("{ct} {v} = {c}; "), val: v, tmp: None, ty: t };
        }
        let ct = self.cty(&t);
        let v = self.tmp();
        self.own(&v, &t);
        Operand { pre: format!("{ct} {v} = {c}; "), val: v.clone(), tmp: Some(v), ty: t }
    }

    fn finish(&mut self, op: Operand) -> String {
        match op.tmp {
            Some(v) => {
                self.disown(&v);
                self.release_code(&op.ty, &v)
            }
            None => String::new(),
        }
    }

    // ------------------------------------------------------------------ expressions

    fn str_lit(&mut self, s: &str) -> String {
        if let Some(n) = self.strs.get(s) {
            return format!("((VowStr *)&{n})");
        }
        let n = format!("_s{}", self.next());
        let _ = writeln!(self.statics, "VOW_STR_LIT({n}, {});", c_escape(s));
        self.strs.insert(s.to_string(), n.clone());
        format!("((VowStr *)&{n})")
    }

    fn expr(&mut self, e: &Expr) -> String {
        let t = self.ty(e);
        match &e.kind {
            ExprKind::Int(n) => {
                if *n == i64::MIN {
                    "INT64_MIN".into()
                } else {
                    format!("INT64_C({n})")
                }
            }
            ExprKind::Float(x) => {
                let s = format!("{x:?}");
                if s.contains("inf") || s.contains("NaN") {
                    "(0.0/0.0)".into()
                } else {
                    s
                }
            }
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Unit | ExprKind::Error => "(VowUnit)0".into(),
            ExprKind::Str(pieces) => self.str_expr(pieces),
            ExprKind::Ident(_) | ExprKind::SelfValue => self.path_value(e, &t),
            ExprKind::Field { obj, .. } => match self.ck.res[e.id as usize].clone() {
                Some(Res::Field(_)) | Some(Res::TupleField(_)) => {
                    if let Some(p) = self.place_borrow(e) {
                        return self.copy_of(&t, &p);
                    }
                    let op = self.operand(obj, false);
                    let acc = match &e.kind {
                        ExprKind::Field { name, .. } => match self.ck.res[e.id as usize] {
                            Some(Res::TupleField(i)) => format!("({}).f{i}", op.val),
                            _ => format!("({}).f_{}", op.val, name.name),
                        },
                        _ => unreachable!(),
                    };
                    let ct = self.cty(&t);
                    let r = self.retain_code(&t, "_f");
                    let pre = op.pre.clone();
                    let fin = self.finish(op);
                    format!("({{ {pre}{ct} _f = {acc}; {r} {fin} _f; }})")
                }
                _ => self.path_value(e, &t),
            },
            ExprKind::Call { callee, args } => self.call(e, callee, args),
            ExprKind::Index { obj, indices } => {
                if matches!(self.ck.res[e.id as usize], Some(Res::Fn(..))) {
                    return self.path_value(e, &t);
                }
                self.index_expr(e, obj, &indices[0], &t)
            }
            ExprKind::Unary { op, expr } => {
                let c = self.expr(expr);
                match op {
                    UnOp::Not => format!("(!{c})"),
                    UnOp::Neg => {
                        if t == Ty::Float {
                            format!("(-{c})")
                        } else {
                            let sc = self.set_caller(e.span);
                            format!("({sc}vow_neg({c}))")
                        }
                    }
                }
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(e, *op, lhs, rhs),
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond);
                if Self::is_unitish(&t) {
                    let th = self.block_assign(None, then);
                    let el = match els {
                        Some(x) => self.discard(x),
                        None => String::new(),
                    };
                    format!("({{ if ({c}) {{ {th} }} else {{ {el} }} (VowUnit)0; }})")
                } else {
                    let ct = self.cty(&t);
                    let r = self.tmp();
                    let th = self.block_assign(Some(&r), then);
                    let el = match els {
                        Some(x) => self.assign_to(&r, x),
                        None => String::new(),
                    };
                    format!("({{ {ct} {r}; if ({c}) {{ {th} }} else {{ {el} }} {r}; }})")
                }
            }
            ExprKind::IfLet { pat, value, then, els } => {
                let vt = self.ty(value);
                let op = self.operand(value, false);
                let mut s = format!("({{ {}", op.pre);
                let r = self.tmp();
                let unit = Self::is_unitish(&t);
                if !unit {
                    let ct = self.cty(&t);
                    let _ = write!(s, "{ct} {r}; ");
                }
                let test = self.pat_test(pat, &op.val, &vt);
                self.push_scope(ScopeKind::Block);
                let binds = self.pat_bind(pat, &op.val, &vt, true);
                let th = self.block_assign(if unit { None } else { Some(&r) }, then);
                let rel = self.pop_scope_code();
                let el = match els {
                    Some(x) => {
                        if unit {
                            self.discard(x)
                        } else {
                            self.assign_to(&r, x)
                        }
                    }
                    None => String::new(),
                };
                let _ = write!(s, "if ({test}) {{ {binds}{th}{rel} }} else {{ {el} }} ");
                let fin = self.finish(op);
                s.push_str(&fin);
                if unit {
                    s.push_str("(VowUnit)0; })");
                } else {
                    let _ = write!(s, "{r}; }})");
                }
                s
            }
            ExprKind::Match { scrut, arms } => self.match_expr(&t, scrut, arms),
            ExprKind::Block(b) => self.block_expr(b).0,
            ExprKind::List(elems) => {
                let el = match &t {
                    Ty::List(x) => (**x).clone(),
                    _ => Ty::Unit,
                };
                let ti = self.ti(&el);
                let ect = self.cty(&el);
                let l = self.tmp();
                let mut s = format!("({{ VowList *{l} = vow_list_new({ti}, {}); ", elems.len());
                self.own(&l, &t);
                for x in elems {
                    let c = self.expr(x);
                    let _ = write!(s, "{{ {ect} _e = {c}; vow_list_push_move(&{l}, &_e); }} ");
                }
                self.disown(&l);
                let _ = write!(s, "{l}; }})");
                s
            }
            ExprKind::Map(entries) => {
                let (k, v) = match &t {
                    Ty::Map(k, v) => ((**k).clone(), (**v).clone()),
                    _ => (Ty::Unit, Ty::Unit),
                };
                let (kti, vti) = (self.ti(&k), self.ti(&v));
                let (kct, vct) = (self.cty(&k), self.cty(&v));
                let m = self.tmp();
                let mut s = format!("({{ VowMap *{m} = vow_map_new({kti}, {vti}); ");
                self.own(&m, &t);
                for (kx, vx) in entries {
                    let kc = self.expr(kx);
                    let vc = self.expr(vx);
                    let _ = write!(s, "{{ {kct} _k = {kc}; {vct} _v = {vc}; vow_map_insert_move(&{m}, &_k, &_v); }} ");
                }
                self.disown(&m);
                let _ = write!(s, "{m}; }})");
                s
            }
            ExprKind::Tuple(elems) => {
                let ct = self.cty(&t);
                let v = self.tmp();
                let mut s = format!("({{ {ct} {v}; ");
                let ts = match &t {
                    Ty::Tuple(ts) => ts.clone(),
                    _ => vec![],
                };
                let mut done = Vec::new();
                for (i, x) in elems.iter().enumerate() {
                    let c = self.expr(x);
                    let _ = write!(s, "{v}.f{i} = {c}; ");
                    let fname = format!("{v}.f{i}");
                    if let Some(ft) = ts.get(i) {
                        self.own(&fname, ft);
                        done.push(fname);
                    }
                }
                for d in done {
                    self.disown(&d);
                }
                let _ = write!(s, "{v}; }})");
                s
            }
            ExprKind::StructLit { fields, spread, .. } => {
                let ct = self.cty(&t);
                let v = self.tmp();
                let mut s = format!("({{ {ct} {v}; ");
                let (id, args) = match &t {
                    Ty::Adt(id, args) => (*id, args.clone()),
                    _ => return "0".into(),
                };
                let ftys = self.adt_field_tys(id, &args)[0].clone();
                let names: Vec<String> = match &self.ck.adts[id as usize].kind {
                    AdtKind::Struct { fields } => fields.iter().map(|(n, _, _)| n.clone()).collect(),
                    _ => vec![],
                };
                if let Some(sp) = spread {
                    let c = self.expr(sp);
                    let _ = write!(s, "{v} = {c}; ");
                    self.own(&v, &t);
                    for (fname, val) in fields {
                        let i = names.iter().position(|n| n == &fname.name).unwrap_or(0);
                        let ft = self.norm(&ftys[i]);
                        let fct = self.cty(&ft);
                        let c = self.expr(val);
                        let rel = self.release_code(&ft, &format!("{v}.f_{}", fname.name));
                        let _ = write!(s, "{{ {fct} _n = {c}; {rel} {v}.f_{} = _n; }} ", fname.name);
                    }
                    self.disown(&v);
                } else {
                    let mut done = Vec::new();
                    for (fname, val) in fields {
                        let i = names.iter().position(|n| n == &fname.name).unwrap_or(0);
                        let ft = self.norm(&ftys[i]);
                        let c = self.expr(val);
                        let lv = format!("{v}.f_{}", fname.name);
                        let _ = write!(s, "{lv} = {c}; ");
                        self.own(&lv, &ft);
                        done.push(lv);
                    }
                    for d in done {
                        self.disown(&d);
                    }
                    if names.is_empty() {
                        let _ = write!(s, "{v}._empty = 0; ");
                    }
                }
                let _ = write!(s, "{v}; }})");
                s
            }
            ExprKind::Closure { body, .. } => self.closure(e, body),
            ExprKind::Range { lo, hi, inclusive } => {
                let ct = self.cty(&t);
                let a = self.expr(lo);
                let b = self.expr(hi);
                let v = self.tmp();
                if *inclusive {
                    let sc = self.set_caller(e.span);
                    format!("({{ {ct} {v}; {v}.f_start = {a}; {v}.f_end = ({sc}vow_add({b}, 1)); {v}; }})")
                } else {
                    format!("({{ {ct} {v}; {v}.f_start = {a}; {v}.f_end = {b}; {v}; }})")
                }
            }
            ExprKind::Try(inner) => self.try_expr(e, inner, &t),
        }
    }

    fn path_value(&mut self, e: &Expr, t: &Ty) -> String {
        match self.ck.res[e.id as usize].clone() {
            Some(Res::Local(id)) => {
                let l = self.local_expr(id);
                self.copy_of(t, &l)
            }
            Some(Res::Fn(f, targs)) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
                self.fn_value(f, targs)
            }
            Some(Res::Method(f, targs)) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
                self.fn_value(f, targs)
            }
            Some(Res::Const(c)) => self.const_ref(c),
            Some(Res::Variant(a, v, targs)) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
                let adt_t = Ty::Adt(a, targs.clone());
                let nf = self.adt_field_tys(a, &targs)[v as usize].len();
                if nf == 0 {
                    self.construct_variant(&adt_t, v, &[])
                } else {
                    self.variant_fn_value(a, v, targs)
                }
            }
            _ => {
                self.err(format!("internal: unresolved name at {}", self.loc(e.span)));
                "0".into()
            }
        }
    }

    fn construct_variant(&mut self, t: &Ty, vi: u32, vals: &[String]) -> String {
        let (base, boxed) = self.enum_base(t);
        let v = self.tmp();
        if boxed {
            let mut s = format!("({{ {base} *{v} = vow_alloc(sizeof({base})); {v}->rc = 1; {v}->tag = {vi}; ");
            for (i, x) in vals.iter().enumerate() {
                let _ = write!(s, "{v}->u.v{vi}.f{i} = {x}; ");
            }
            let _ = write!(s, "{v}; }})");
            s
        } else {
            let mut s = format!("({{ {base} {v}; {v}.tag = {vi}; ");
            for (i, x) in vals.iter().enumerate() {
                let _ = write!(s, "{v}.u.v{vi}.f{i} = {x}; ");
            }
            let _ = write!(s, "{v}; }})");
            s
        }
    }

    fn str_expr(&mut self, pieces: &[StrPiece]) -> String {
        if pieces.is_empty() {
            return self.str_lit("");
        }
        if let [StrPiece::Lit(s)] = pieces {
            return self.str_lit(s);
        }
        let b = self.tmp();
        let mut s = format!("({{ VowSB {b} = {{0}}; ");
        for p in pieces {
            match p {
                StrPiece::Lit(l) => {
                    if !l.is_empty() {
                        let _ = write!(s, "vow_sb_push(&{b}, {}, {}); ", c_escape(l), l.len());
                    }
                }
                StrPiece::Expr(x) => {
                    let t = self.ty(x);
                    match &t {
                        Ty::Int => {
                            let c = self.expr(x);
                            let _ = write!(s, "vow_sb_push_int(&{b}, {c}); ");
                        }
                        Ty::Float => {
                            let c = self.expr(x);
                            let _ = write!(s, "vow_sb_push_float(&{b}, {c}); ");
                        }
                        Ty::Str => {
                            let op = self.operand(x, false);
                            let _ = write!(s, "{}vow_sb_push_str(&{b}, {}); ", op.pre, op.val);
                            let fin = self.finish(op);
                            s.push_str(&fin);
                        }
                        _ => {
                            let op = self.operand(x, false);
                            let shown = self.to_str_code(&t, &op.val);
                            let _ = write!(s, "{}vow_sb_push_str_owned(&{b}, {shown}); ", op.pre);
                            let fin = self.finish(op);
                            s.push_str(&fin);
                        }
                    }
                }
            }
        }
        let _ = write!(s, "vow_sb_finish(&{b}); }})");
        s
    }

    fn index_expr(&mut self, e: &Expr, obj: &Expr, ix: &Expr, t: &Ty) -> String {
        let ot = self.ty(obj);
        let it = self.ty(ix);
        let sc = self.set_caller(e.span);
        let op = self.operand(obj, false);
        let ct = self.cty(t);
        let mut s = format!("({{ {}", op.pre);
        let is_range = matches!(it, Ty::Adt(id, _) if id == self.ck.range_adt);
        match &ot {
            Ty::List(el) if is_range => {
                let ti = self.ti(el);
                let r = self.expr(ix);
                let rct = self.cty(&it);
                let _ = write!(s, "{rct} _r = {r}; {ct} _v = ({sc}vow_list_slice({}, _r.f_start, _r.f_end, {ti})); ", op.val);
            }
            Ty::Str if is_range => {
                let r = self.expr(ix);
                let rct = self.cty(&it);
                let _ = write!(s, "{rct} _r = {r}; {ct} _v = ({sc}vow_str_slice({}, _r.f_start, _r.f_end)); ", op.val);
            }
            Ty::List(_) => {
                let i = self.expr(ix);
                let r = self.retain_code(t, "_v");
                let _ = write!(s, "int64_t _i = {i}; {ct} _v = *({ct} *)({sc}vow_list_at({}, _i)); {r} ", op.val);
            }
            Ty::Map(k, _) => {
                let k = (**k).clone();
                let kop = self.operand(ix, false);
                let kct = self.cty(&k);
                let r = self.retain_code(t, "_v");
                let _ = write!(s, "{}{kct} _k = {}; {ct} _v = *({ct} *)({sc}vow_map_at({}, &_k)); {r} ", kop.pre, kop.val, op.val);
                let fin = self.finish(kop);
                s.push_str(&fin);
            }
            _ => {
                self.err("internal: bad index");
            }
        }
        let fin = self.finish(op);
        let _ = write!(s, "{fin}_v; }})");
        s
    }

    fn arith(&mut self, op: BinOp, t: &Ty, a: &str, b: &str, span: crate::source::Span) -> String {
        let sc = self.set_caller(span);
        match t {
            Ty::Int => {
                let f = match op {
                    BinOp::Add => "vow_add",
                    BinOp::Sub => "vow_sub",
                    BinOp::Mul => "vow_mul",
                    BinOp::Div => "vow_div",
                    BinOp::Rem => "vow_rem",
                    BinOp::Shl => "vow_shl",
                    BinOp::Shr => "vow_shr",
                    BinOp::BitAnd => return format!("({a} & {b})"),
                    BinOp::BitOr => return format!("({a} | {b})"),
                    BinOp::BitXor => return format!("({a} ^ {b})"),
                    _ => "vow_add",
                };
                format!("({sc}{f}({a}, {b}))")
            }
            Ty::Float => match op {
                BinOp::Rem => format!("fmod({a}, {b})"),
                _ => format!("({a} {} {b})", op.text()),
            },
            Ty::Str => format!("vow_str_concat({a}, {b})"),
            Ty::List(_) => format!("vow_list_concat({a}, {b})"),
            _ => {
                self.err("internal: arithmetic on unsupported type");
                "0".into()
            }
        }
    }

    fn binary(&mut self, e: &Expr, op: BinOp, lhs: &Expr, rhs: &Expr) -> String {
        match op {
            BinOp::And | BinOp::Or => {
                let a = self.expr(lhs);
                let b = self.expr(rhs);
                return format!("({a} {} {b})", op.text());
            }
            _ => {}
        }
        let lt = self.ty(lhs);
        let scalar = matches!(lt, Ty::Int | Ty::Float | Ty::Bool | Ty::Unit);
        if scalar {
            let a = self.expr(lhs);
            let b = self.expr(rhs);
            return match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => format!("({a} {} {b})", op.text()),
                _ => self.arith(op, &lt, &a, &b, e.span),
            };
        }
        let oa = self.operand(lhs, false);
        let ob = self.operand(rhs, false);
        let rt = self.ty(e);
        let rct = self.cty(&rt);
        let body = match op {
            BinOp::Eq => self.eq_code(&lt, &oa.val, &ob.val),
            BinOp::Ne => format!("!{}", self.eq_code(&lt, &oa.val, &ob.val)),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => format!("({} {} 0)", self.cmp_code(&lt, &oa.val, &ob.val), op.text()),
            _ => self.arith(op, &lt, &oa.val, &ob.val, e.span),
        };
        let pre = format!("{}{}", oa.pre, ob.pre);
        let f2 = self.finish(ob);
        let f1 = self.finish(oa);
        format!("({{ {pre}{rct} _b = {body}; {f2}{f1} _b; }})")
    }

    fn match_expr(&mut self, t: &Ty, scrut: &Expr, arms: &[MatchArm]) -> String {
        let st = self.ty(scrut);
        let op = self.operand(scrut, false);
        let unit = Self::is_unitish(t);
        let r = self.tmp();
        let end = format!("_m{}", self.next());
        let mut s = format!("({{ {}", op.pre);
        if !unit {
            let ct = self.cty(t);
            let _ = write!(s, "{ct} {r}; ");
        }
        for arm in arms {
            let test = self.pat_test(&arm.pat, &op.val, &st);
            self.push_scope(ScopeKind::Block);
            let binds = self.pat_bind(&arm.pat, &op.val, &st, true);
            let guard = arm.guard.as_ref().map(|g| self.expr(g));
            let body = if unit { self.discard(&arm.body) } else { self.assign_to(&r, &arm.body) };
            let rel = self.pop_scope_code();
            match guard {
                Some(g) => {
                    let _ = write!(s, "if ({test}) {{ {binds}if ({g}) {{ {body}{rel} goto {end}; }} {rel} }} ");
                }
                None => {
                    let _ = write!(s, "if ({test}) {{ {binds}{body}{rel} goto {end}; }} ");
                }
            }
        }
        s.push_str("vow_panic_c(\"no match arm matched\"); ");
        let fin = self.finish(op);
        let _ = write!(s, "{end}: ; {fin}");
        if unit {
            s.push_str("(VowUnit)0; })");
        } else {
            let _ = write!(s, "{r}; }})");
        }
        s
    }

    fn try_expr(&mut self, e: &Expr, inner: &Expr, t: &Ty) -> String {
        let it = self.ty(inner);
        let is_opt = self.ck.try_is_option.get(&e.id).copied().unwrap_or(false);
        let ict = self.cty(&it);
        let a = self.acc(&it, "_q");
        let ret = self.f.ret.clone();
        let rct = self.cty(&ret);
        let ex = self.exit_code(ScopeKind::Fn);
        let c = self.expr(inner);
        let ct = self.cty(t);
        // A boxed (recursive) Option/Result may be shared: copy the payload
        // out with a retain, then release the box normally.
        let boxed = self.is_boxed(&it);
        let drop_q = if boxed { self.release_code(&it, "_q") } else { String::new() };
        if is_opt {
            let none = self.construct_variant(&ret, 0, &[]);
            let keep = if boxed { self.retain_code(t, "_x") } else { String::new() };
            format!("({{ {ict} _q = {c}; if ({a}tag == 0) {{ {drop_q}{ex} {rct} _o = {none}; return _o; }} {ct} _x = {a}u.v1.f0; {keep}{drop_q} _x; }})")
        } else {
            let et = match &it {
                Ty::Adt(_, args) if args.len() == 2 => args[1].clone(),
                _ => Ty::Unit,
            };
            let ect = self.cty(&et);
            let keep_e = if boxed { self.retain_code(&et, "_e") } else { String::new() };
            let err = self.construct_variant(&ret, 1, &["_e".to_string()]);
            let keep = if boxed { self.retain_code(t, "_x") } else { String::new() };
            format!("({{ {ict} _q = {c}; if ({a}tag == 1) {{ {ect} _e = {a}u.v1.f0; {keep_e}{drop_q} {rct} _o = {err}; {ex} return _o; }} {ct} _x = {a}u.v0.f0; {keep}{drop_q} _x; }})")
        }
    }

    // ------------------------------------------------------------------ calls

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Arg]) -> String {
        let res = self.ck.res[callee.id as usize].clone();
        match res {
            Some(Res::Fn(f, targs)) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
                self.direct_call(e, f, targs, None, args)
            }
            Some(Res::Method(f, targs)) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
                let recv = if self.ck.fns[f as usize].self_kind.is_some() {
                    match &callee.kind {
                        ExprKind::Field { obj, .. } => Some(&**obj),
                        _ => None,
                    }
                } else {
                    None
                };
                self.direct_call(e, f, targs, recv, args)
            }
            Some(Res::IfaceMethod(_, name, rt)) => {
                let rt = self.norm(&rt);
                let obj = match &callee.kind {
                    ExprKind::Field { obj, .. } => &**obj,
                    _ => return "0".into(),
                };
                match self.ck.lookup_method(&rt, &name) {
                    Some((f, targs)) => {
                        let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
                        self.direct_call(e, f, targs, Some(obj), args)
                    }
                    None => self.structural(&name, &rt, obj, args),
                }
            }
            Some(Res::Structural(iface, rt)) => {
                let rt = self.norm(&rt);
                let obj = match &callee.kind {
                    ExprKind::Field { obj, .. } => &**obj,
                    _ => return "0".into(),
                };
                let name = match iface {
                    IFACE_EQ => "eq",
                    IFACE_ORD => "cmp",
                    IFACE_HASH => "hash",
                    IFACE_SHOW => "to_str",
                    _ => "debug",
                };
                self.structural(name, &rt, obj, args)
            }
            Some(Res::Variant(a, v, targs)) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.norm(x)).collect();
                let t = Ty::Adt(a, targs);
                let mut vals = Vec::new();
                let mut pre = String::new();
                let ftys = {
                    let (id, ta) = match &t {
                        Ty::Adt(i, ta) => (*i, ta.clone()),
                        _ => unreachable!(),
                    };
                    self.adt_field_tys(id, &ta)[v as usize].clone()
                };
                let mut owned = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    let ft = ftys.get(i).map(|x| self.norm(x)).unwrap_or(Ty::Unit);
                    let fct = self.cty(&ft);
                    let c = self.expr(&a.expr);
                    let tv = self.tmp();
                    let _ = write!(pre, "{fct} {tv} = {c}; ");
                    self.own(&tv, &ft);
                    owned.push(tv.clone());
                    vals.push(tv);
                }
                for o in owned {
                    self.disown(&o);
                }
                let cons = self.construct_variant(&t, v, &vals);
                format!("({{ {pre}{cons}; }})")
            }
            _ => self.value_call(e, callee, args),
        }
    }

    fn structural(&mut self, name: &str, rt: &Ty, obj: &Expr, args: &[Arg]) -> String {
        let oa = self.operand(obj, false);
        let mut pre = oa.pre.clone();
        let ob = args.first().map(|a| self.operand(&a.expr, false));
        if let Some(b) = &ob {
            pre.push_str(&b.pre);
        }
        let (ct, body) = match name {
            "eq" => ("bool", self.eq_code(rt, &oa.val, &ob.as_ref().unwrap().val)),
            "cmp" => ("int64_t", self.cmp_code(rt, &oa.val, &ob.as_ref().unwrap().val)),
            "hash" => ("int64_t", self.hash_code(rt, &oa.val)),
            "to_str" => ("VowStr*", self.to_str_code(rt, &oa.val)),
            _ => ("VowStr*", self.show_code(rt, &oa.val)),
        };
        let fb = ob.map(|b| self.finish(b)).unwrap_or_default();
        let fa = self.finish(oa);
        format!("({{ {pre}{ct} _s = {body}; {fb}{fa} _s; }})")
    }

    fn direct_call(&mut self, e: &Expr, f: FnId, targs: Vec<Ty>, recv: Option<&Expr>, args: &[Arg]) -> String {
        let def_self = self.ck.fns[f as usize].self_kind;
        let params = self.ck.fns[f as usize].params.clone();
        let any_inout = def_self == Some(SelfKind::Inout) || params.iter().any(|p| p.inout);
        let mut pre = String::new();
        let mut post = String::new();
        let mut vals = Vec::new();
        let mut ops = Vec::new();
        if let Some(r) = recv {
            if def_self == Some(SelfKind::Inout) {
                let (p, lv, q) = self.place_mut(r);
                pre.push_str(&p);
                vals.push(format!("&({lv})"));
                post = format!("{q}{post}");
            } else {
                let op = self.operand(r, any_inout);
                pre.push_str(&op.pre);
                vals.push(op.val.clone());
                ops.push(op);
            }
        }
        for (i, a) in args.iter().enumerate() {
            if params.get(i).is_some_and(|p| p.inout) {
                let (p, lv, q) = self.place_mut(&a.expr);
                pre.push_str(&p);
                vals.push(format!("&({lv})"));
                post = format!("{q}{post}");
            } else {
                let op = self.operand(&a.expr, any_inout);
                pre.push_str(&op.pre);
                vals.push(op.val.clone());
                ops.push(op);
            }
        }
        let sc = self.set_caller(e.span);
        let call = self.emit_call(f, &targs, &vals);
        let rt = self.with_subst(f, &targs, |cg| {
            let r = cg.ck.fns[f as usize].ret.clone();
            cg.norm(&r)
        });
        let rct = self.cty(&rt);
        let mut fins = String::new();
        for op in ops.into_iter().rev() {
            fins.push_str(&self.finish(op));
        }
        if rt == Ty::Never {
            return format!("({{ {pre}{sc}{call}; __builtin_unreachable(); (VowUnit)0; }})");
        }
        format!("({{ {pre}{sc}(void)0; {rct} _rv = {call}; {post}{fins} _rv; }})")
    }

    /// Emit a call with already-evaluated borrowed argument values (receiver first).
    fn emit_call(&mut self, f: FnId, targs: &[Ty], vals: &[String]) -> String {
        let ext = self.ck.fns[f as usize].extern_name.clone();
        match ext {
            None => {
                let name = self.inst(f, targs.to_vec());
                format!("{name}({})", vals.join(", "))
            }
            Some(cname) => {
                let def = &self.ck.fns[f as usize];
                let has_self = def.self_kind.is_some();
                let declared: Vec<Ty> = def.params.iter().map(|p| p.ty.clone()).collect();
                let gens = def.generics.clone();
                let ret_decl = def.ret.clone();
                let mut s = String::from("({ ");
                let mut cargs = Vec::new();
                for (i, v) in vals.iter().enumerate() {
                    let pi = if has_self { i.checked_sub(1) } else { Some(i) };
                    let bare = pi.and_then(|k| declared.get(k)).is_some_and(|t| matches!(t, Ty::Param(_)));
                    if bare {
                        let t = self.with_subst(f, targs, |cg| cg.norm(&declared[pi.unwrap()]));
                        let ct = self.cty(&t);
                        let a = self.tmp();
                        let _ = write!(s, "{ct} {a} = {v}; ");
                        cargs.push(format!("&{a}"));
                    } else {
                        cargs.push(v.clone());
                    }
                }
                for (g, t) in gens.iter().zip(targs) {
                    let _ = g;
                    cargs.push(self.ti(t));
                }
                let rt = self.with_subst(f, targs, |cg| cg.norm(&ret_decl));
                if matches!(ret_decl, Ty::Param(_)) {
                    let ct = self.cty(&rt);
                    let _ = write!(s, "{ct} _out; ");
                    cargs.push("&_out".into());
                    let _ = write!(s, "{cname}({}); _out; }})", cargs.join(", "));
                } else if rt == Ty::Unit {
                    let _ = write!(s, "{cname}({}); (VowUnit)0; }})", cargs.join(", "));
                } else if rt == Ty::Never {
                    let _ = write!(s, "{cname}({}); (VowUnit)0; }})", cargs.join(", "));
                } else {
                    let _ = write!(s, "{cname}({}); }})", cargs.join(", "));
                }
                s
            }
        }
    }

    fn value_call(&mut self, e: &Expr, callee: &Expr, args: &[Arg]) -> String {
        let ft = match self.ty(callee) {
            Ty::Fn(f) => *f,
            _ => {
                self.err("internal: calling a non-function");
                return "0".into();
            }
        };
        let fop = self.operand(callee, false);
        let mut pre = fop.pre.clone();
        let mut vals = Vec::new();
        let mut ops = Vec::new();
        for a in args {
            let op = self.operand(&a.expr, false);
            pre.push_str(&op.pre);
            vals.push(op.val.clone());
            ops.push(op);
        }
        let rct = self.cty(&ft.ret);
        let mut ptys = vec!["VowClosure*".to_string()];
        for p in &ft.params {
            ptys.push(self.cty(p));
        }
        let sc = self.set_caller(e.span);
        let c = fop.val.clone();
        let mut fins = String::new();
        for op in ops.into_iter().rev() {
            fins.push_str(&self.finish(op));
        }
        let ff = self.finish(fop);
        let mut all = vec!["_cl".to_string()];
        all.extend(vals);
        if ft.ret == Ty::Never {
            return format!(
                "({{ {pre}{sc}(void)0; VowClosure *_cl = {c}; (({rct} (*)({}))_cl->fn)({}); __builtin_unreachable(); (VowUnit)0; }})",
                ptys.join(", "),
                all.join(", ")
            );
        }
        format!("({{ {pre}{sc}(void)0; VowClosure *_cl = {c}; {rct} _rv = (({rct} (*)({}))_cl->fn)({}); {fins}{ff} _rv; }})", ptys.join(", "), all.join(", "))
    }

    fn fn_value(&mut self, f: FnId, targs: Vec<Ty>) -> String {
        let key = (f, targs.clone());
        if let Some(n) = self.fnvals.get(&key) {
            return format!("(&{n})");
        }
        let k = self.next();
        let tr = format!("_tr{k}");
        let clo = format!("_clo{k}");
        self.fnvals.insert(key, clo.clone());
        let (ptys, rt, has_self, self_ty) = self.with_subst(f, &targs, |cg| {
            let d = &cg.ck.fns[f as usize];
            let ps: Vec<Ty> = d.params.iter().map(|p| p.ty.clone()).collect();
            let r = d.ret.clone();
            let st = d.self_ty.clone();
            let hs = d.self_kind.is_some();
            (ps.iter().map(|p| cg.norm(p)).collect::<Vec<_>>(), cg.norm(&r), hs, st.map(|x| cg.norm(&x)))
        });
        let mut params = vec!["VowClosure *_self".to_string()];
        let mut names = Vec::new();
        if has_self {
            let st = self_ty.unwrap_or(Ty::Unit);
            let c = self.cty(&st);
            params.push(format!("{c} a_self"));
            names.push("a_self".to_string());
        }
        for (i, p) in ptys.iter().enumerate() {
            let c = self.cty(p);
            params.push(format!("{c} a{i}"));
            names.push(format!("a{i}"));
        }
        let rct = self.cty(&rt);
        let call = self.emit_call(f, &targs, &names);
        let _ = writeln!(self.protos, "static {rct} {tr}({});", params.join(", "));
        let _ = writeln!(self.statics, "static VowClosure {clo} = {{VOW_IMMORTAL, (void *){tr}, 0}};");
        let _ = writeln!(self.funcs, "static {rct} {tr}({}) {{ (void)_self; return {call}; }}", params.join(", "));
        format!("(&{clo})")
    }

    fn variant_fn_value(&mut self, a: AdtId, v: u32, targs: Vec<Ty>) -> String {
        let key = (a, v, targs.clone());
        if let Some(n) = self.variant_vals.get(&key) {
            return format!("(&{n})");
        }
        let k = self.next();
        let tr = format!("_vtr{k}");
        let clo = format!("_vclo{k}");
        self.variant_vals.insert(key, clo.clone());
        let t = Ty::Adt(a, targs.clone());
        let ftys = self.adt_field_tys(a, &targs)[v as usize].clone();
        let mut params = vec!["VowClosure *_self".to_string()];
        let mut vals = Vec::new();
        for (i, ft) in ftys.iter().enumerate() {
            let ft = self.norm(ft);
            let c = self.cty(&ft);
            params.push(format!("{c} a{i}"));
            vals.push(self.copy_of(&ft, &format!("a{i}")));
        }
        let rct = self.cty(&t);
        let body = self.construct_variant(&t, v, &vals);
        let _ = writeln!(self.protos, "static {rct} {tr}({});", params.join(", "));
        let _ = writeln!(self.statics, "static VowClosure {clo} = {{VOW_IMMORTAL, (void *){tr}, 0}};");
        let _ = writeln!(self.funcs, "static {rct} {tr}({}) {{ (void)_self; return {body}; }}", params.join(", "));
        format!("(&{clo})")
    }

    fn closure(&mut self, e: &Expr, body: &Expr) -> String {
        let info = match self.ck.closures.get(&e.id) {
            Some(i) => i.clone(),
            None => {
                self.err("internal: closure info missing");
                return "0".into();
            }
        };
        let k = self.next();
        let env = format!("Env{k}");
        let fname = format!("_cl{k}");
        let drop = format!("_drop{k}");
        // capture types
        let caps: Vec<(LocalId, Ty)> = info.captures.iter().map(|id| (*id, self.norm(&self.f.locals[*id as usize].ty.clone()))).collect();
        let mut fields = String::from("VowClosure base;");
        for (id, t) in &caps {
            let c = self.cty(t);
            let _ = write!(fields, " {c} c{id};");
        }
        let _ = writeln!(self.fwd, "typedef struct {env} {env};");
        let _ = writeln!(self.types, "struct {env} {{ {fields} }};");
        // drop
        let mut rel = String::new();
        for (id, t) in &caps {
            rel.push_str(&self.release_code(t, &format!("x->c{id}")));
        }
        let _ = writeln!(self.protos, "static void {drop}(VowClosure *c);");
        let _ = writeln!(self.funcs, "static void {drop}(VowClosure *c) {{ {env} *x = ({env} *)c; {rel} (void)x; }}");
        // body function
        let ptys: Vec<Ty> = info.fn_ty.params.iter().map(|t| self.norm(t)).collect();
        let rt = self.norm(&info.fn_ty.ret);
        let rct = self.cty(&rt);
        let mut params = vec!["VowClosure *_self".to_string()];
        for (pid, pt) in info.params.iter().zip(&ptys) {
            let c = self.cty(pt);
            params.push(format!("{c} l{pid}"));
        }
        let _ = writeln!(self.protos, "static {rct} {fname}({});", params.join(", "));
        // generate body with a fresh scope stack and capture mapping
        let saved_scopes = std::mem::replace(&mut self.f.scopes, vec![Scope { kind: ScopeKind::Fn, owned: vec![] }]);
        let saved_caps = std::mem::take(&mut self.f.captured);
        let saved_ret = std::mem::replace(&mut self.f.ret, rt.clone());
        for (id, _) in &caps {
            self.f.captured.insert(*id, format!("(_env->c{id})"));
        }
        // closure params are plain (non-inout) locals even if shadowing
        let bt = self.ty(body);
        let code = self.expr(body);
        let mut fb = format!("static {rct} {fname}({}) {{ {env} *_env = ({env} *)_self; (void)_env; ", params.join(", "));
        if bt == Ty::Never {
            let _ = write!(fb, "{code}; __builtin_unreachable(); }}");
        } else if rt == Ty::Unit {
            let rel = self.release_code(&bt, "_d");
            let bct = self.cty(&bt);
            let _ = write!(fb, "{{ {bct} _d = {code}; {rel} }} return 0; }}");
        } else {
            let _ = write!(fb, "return {code}; }}");
        }
        self.f.scopes = saved_scopes;
        self.f.captured = saved_caps;
        self.f.ret = saved_ret;
        let _ = writeln!(self.funcs, "{fb}");
        // construction
        let v = self.tmp();
        let mut s = format!("({{ {env} *{v} = vow_alloc(sizeof({env})); {v}->base.rc = 1; {v}->base.fn = (void *){fname}; {v}->base.drop = {drop}; ");
        for (id, t) in &caps {
            let l = self.local_expr(*id);
            let c = self.copy_of(t, &l);
            let _ = write!(s, "{v}->c{id} = {c}; ");
        }
        let _ = write!(s, "(VowClosure *){v}; }})");
        s
    }
}

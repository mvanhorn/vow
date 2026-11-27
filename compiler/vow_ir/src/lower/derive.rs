//! Synthesized functions: structural `Eq`, `Ord`, `Hash` and `Show` (spec
//! 7.8), and the wrappers that turn functions and variants into values.

use std::sync::Arc;

use vow_types::lower::adt_def;
use vow_types::record::TypedBody;
use vow_types::ty::Ty;

use super::body::FnCx;
use super::{Lowerer, Subst, Synth, Target};
use crate::ir::*;

pub fn synth(l: &mut Lowerer, fid: FuncId, s: Synth) -> Func {
    let name = l.p.funcs[fid.0 as usize].name.clone();
    let root = l.root.expect("a root item");
    let mut cx = FnCx::new(
        l,
        root,
        Arc::new(TypedBody::default()),
        Subst::default(),
        String::new(),
        0,
        Arc::new(super::Src::default()),
        name,
    );
    match s {
        Synth::Derived(what, t) => cx.derived(what, t),
        Synth::FnValue(f) => cx.fn_value(f),
        Synth::VariantValue(t, vi) => cx.variant_value(t, vi),
        Synth::MainWrapper(f, e) => cx.main_wrapper(f, &e),
        Synth::AnyThunk(t, name, ft) => cx.any_thunk(&t, &name, ft),
    }
    cx.finish()
}

impl FnCx<'_, '_> {
    fn start(&mut self, ret: TyId) {
        self.f.ret = ret;
        self.ret_local = self.local(ret, "result");
    }

    fn entry(&mut self) {
        let e = self.new_block();
        self.cur = e;
        self.ret_block = self.new_block();
    }

    fn param(&mut self, t: TyId, mode: ParamMode, name: &str) -> LocalId {
        let l = self.local(t, name);
        self.f.params.push((l, mode));
        l
    }

    fn ret_with(&mut self, v: Operand) {
        let rl = self.ret_local;
        self.assign(rl, Rvalue::Use(v), 0);
        let rb = self.ret_block;
        self.goto_(rb);
        self.cur = rb;
        self.terminate(Terminator::Return(Operand::Copy(rl)));
    }

    /// `fn(env, args...) -> R`: the method `name` of the `T` in the env.
    fn any_thunk(&mut self, t: &Ty, name: &str, ft: TyId) {
        let (params, ret) = match self.l.p.types.get(ft).clone() {
            Type::Fn { params, ret } => (params, ret),
            _ => (Vec::new(), self.l.unit()),
        };
        self.f.env = true;
        self.start(ret);
        let tid = self.l.ty(t);
        let env_t = self.l.intern(Type::Struct {
            name: String::new(),
            fields: vec![("0".into(), tid)],
        });
        let env_box = self.l.intern(Type::Box(env_t));
        let env = self.param(env_box, ParamMode::Borrowed, "env");
        let mut args = Vec::new();
        for (pt, inout) in params {
            let mode = if inout {
                ParamMode::Inout
            } else {
                ParamMode::Owned
            };
            let p = self.param(pt, mode, "arg");
            args.push(if inout {
                Arg::Inout(Place::local(p))
            } else {
                Arg::Val(Operand::Move(p))
            });
        }
        self.entry();
        let x = self.tmp(
            tid,
            Rvalue::Read(Place {
                local: env,
                proj: vec![Proj::Deref, Proj::Field(0)],
            }),
            0,
        );
        let mut all = vec![Arg::Val(x)];
        all.extend(args);
        let r = match self.method_func(t, name) {
            Some(f) => self.call_fn(f, all, ret, 0),
            None => self.unit_const(),
        };
        self.ret_with(r);
    }

    /// Calls `main`; on `Err(e)` prints `error: e` and exits with 1.
    fn main_wrapper(&mut self, main: FuncId, err: &Ty) {
        let unit = self.l.unit();
        self.start(unit);
        self.entry();
        let rt = self.l.sig_of(main).1;
        let r0 = self.call_fn(main, Vec::new(), rt, 0);
        let r = self.into_local(r0, rt);
        let it = self.l.int_ty();
        let tag = self.tmp(it, Rvalue::Tag(Place::local(r)), 0);
        let bad = self.new_block();
        let ok = self.new_block();
        self.terminate(Terminator::Switch(tag, vec![(1, bad)], ok));
        self.cur = bad;
        let et = self.l.ty(err);
        let e = self.tmp(
            et,
            Rvalue::Read(Place {
                local: r,
                proj: vec![Proj::VariantField(1, 0)],
            }),
            0,
        );
        let sbt = self.l.intern(Type::StrBuilder);
        let sb0 = self.call_intr(
            Intrinsic::SbNew,
            vec![Arg::Val(Operand::Const(Const::Int(64), it))],
            sbt,
            0,
        );
        let sb = self.into_local(sb0, sbt);
        let pre = self.str_const("error: ");
        self.call_intr(
            Intrinsic::SbPushStr,
            vec![Arg::Inout(Place::local(sb)), Arg::Borrow(pre)],
            unit,
            0,
        );
        self.write_value(err, e, sb, true, 0);
        let nl = self.str_const("\n");
        self.call_intr(
            Intrinsic::SbPushStr,
            vec![Arg::Inout(Place::local(sb)), Arg::Borrow(nl)],
            unit,
            0,
        );
        let st = self.l.str_ty();
        let msg = self.call_intr(
            Intrinsic::SbFinish,
            vec![Arg::Val(Operand::Move(sb))],
            st,
            0,
        );
        self.call_intr(
            Intrinsic::Write,
            vec![
                Arg::Val(Operand::Const(Const::Int(2), it)),
                Arg::Borrow(msg),
            ],
            unit,
            0,
        );
        self.emit(
            StmtKind::Eval(Rvalue::Call(
                Callee::Intrinsic(Intrinsic::Exit),
                vec![Arg::Val(Operand::Const(Const::Int(1), it))],
            )),
            0,
        );
        self.terminate(Terminator::Unreachable);
        self.cur = ok;
        let u = Operand::Const(Const::Unit, unit);
        self.ret_with(u);
    }

    /// `fn(env, args...) -> R` calling `f(args...)`.
    fn fn_value(&mut self, f: FuncId) {
        let target = self.l.p.funcs[f.0 as usize].clone();
        // The target may not be lowered yet: take its signature from the
        // function type it was created for instead when that happens.
        let sig = self.l.sig_of(f);
        self.f.env = true;
        self.f.user = target.user;
        self.start(sig.1);
        let any = self.l.intern(Type::AnyBox);
        self.param(any, ParamMode::Borrowed, "env");
        let mut args = Vec::new();
        for (t, mode) in sig.0 {
            let p = self.param(t, mode, "arg");
            args.push(match mode {
                ParamMode::Inout => Arg::Inout(Place::local(p)),
                _ => Arg::Val(Operand::Move(p)),
            });
        }
        self.entry();
        let r = self.call_fn(f, args, sig.1, 0);
        self.ret_with(r);
    }

    /// `fn(env, fields...) -> E` building variant `vi`.
    fn variant_value(&mut self, t: TyId, vi: u32) {
        let fields = match self.l.p.types.get(t) {
            Type::Enum { variants, .. } => variants[vi as usize].1.clone(),
            _ => Vec::new(),
        };
        self.f.env = true;
        self.start(t);
        let any = self.l.intern(Type::AnyBox);
        self.param(any, ParamMode::Borrowed, "env");
        let mut vals = Vec::new();
        for ft in fields {
            // Boxed fields take the unboxed value.
            let pt = match self.l.p.types.get(ft) {
                Type::Box(inner) => *inner,
                _ => ft,
            };
            let p = self.param(pt, ParamMode::Owned, "field");
            vals.push(Operand::Move(p));
        }
        self.entry();
        let v = self.make_variant(t, vi, vals, 0);
        self.ret_with(v);
    }

    fn derived(&mut self, what: &'static str, t: TyId) {
        let vt = self.l.rev.get(&t).cloned().unwrap_or(Ty::Error);
        let bt = self.l.bool_ty();
        let int = self.l.int_ty();
        let unit = self.l.unit();
        let st = self.l.str_ty();
        match what {
            "eq" | "cmp" => {
                let ret = if what == "eq" { bt } else { int };
                self.start(ret);
                let a = self.param(t, ParamMode::Owned, "self");
                let b = self.param(t, ParamMode::Owned, "other");
                self.entry();
                let r = self.local(ret, "r");
                let done = self.new_block();
                if what == "eq" {
                    self.struct_eq(&vt, t, a, b, r, done);
                } else {
                    self.struct_cmp(&vt, t, a, b, r, done);
                }
                self.cur = done;
                self.ret_with(Operand::Copy(r));
            }
            "hash" => {
                self.start(unit);
                let a = self.param(t, ParamMode::Owned, "self");
                let ht = self.l.hasher_ty();
                let h = self.param(ht, ParamMode::Inout, "h");
                self.entry();
                self.struct_hash(&vt, t, a, h);
                let u = self.unit_const();
                self.ret_with(u);
            }
            "write_to" => {
                self.start(unit);
                let a = self.param(t, ParamMode::Owned, "self");
                let sbt = self.l.intern(Type::StrBuilder);
                let sb = self.param(sbt, ParamMode::Inout, "out");
                self.entry();
                // A user `show` without `write_to`: push its text.
                let user_show = match self.l.method(&vt, "show") {
                    Some(Target::Item(i, s))
                        if vow_types::lower::fn_sig(self.l.db, i).sig.has_body =>
                    {
                        Some(self.l.func(i, s))
                    }
                    _ => None,
                };
                match user_show {
                    Some(f) => {
                        let s = self.call_fn(f, vec![Arg::Val(Operand::Move(a))], st, 0);
                        self.call_intr(
                            Intrinsic::SbPushStr,
                            vec![Arg::Inout(Place::local(sb)), Arg::Borrow(s)],
                            unit,
                            0,
                        );
                    }
                    None => self.struct_write(&vt, t, a, sb),
                }
                let u = self.unit_const();
                self.ret_with(u);
            }
            _ => {
                // `show` and `to_str`: the text `write_to` produces.
                self.start(st);
                let a = self.param(t, ParamMode::Owned, "self");
                self.entry();
                let sbt = self.l.intern(Type::StrBuilder);
                let cap = self.int_const(16);
                let sb = self.temp(sbt);
                self.assign(
                    sb,
                    Rvalue::Call(Callee::Intrinsic(Intrinsic::SbNew), vec![Arg::Val(cap)]),
                    0,
                );
                if let Some(f) = self.write_to_func(&vt) {
                    self.call_fn(
                        f,
                        vec![Arg::Val(Operand::Move(a)), Arg::Inout(Place::local(sb))],
                        unit,
                        0,
                    );
                }
                let s = self.call_intr(
                    Intrinsic::SbFinish,
                    vec![Arg::Val(Operand::Move(sb))],
                    st,
                    0,
                );
                self.ret_with(s);
            }
        }
    }

    pub fn write_to_func(&mut self, vt: &Ty) -> Option<FuncId> {
        self.method_func(vt, "write_to")
    }

    /// The parts of a value: (Vow type, IR type) of each field of a struct or
    /// tuple, or of each variant's fields for an enum.
    fn parts(&mut self, vt: &Ty, t: TyId) -> Vec<(String, Vec<(Ty, TyId)>)> {
        let ir = self.l.p.types.get(t).clone();
        let vow_fields: Vec<Vec<Ty>> = match vt {
            Ty::Tuple(ts) => vec![ts.to_vec()],
            Ty::Named(h, args) => {
                let def = adt_def(self.l.db, *h);
                let sub = Subst::default().with(*h, args);
                if def.is_enum {
                    def.variants
                        .iter()
                        .map(|v| {
                            v.fields
                                .iter()
                                .map(|f| self.l.normalize(&sub.apply(f)))
                                .collect()
                        })
                        .collect()
                } else {
                    vec![def
                        .fields
                        .iter()
                        .map(|f| self.l.normalize(&sub.apply(&f.ty)))
                        .collect()]
                }
            }
            _ => Vec::new(),
        };
        match ir {
            Type::Struct { name, fields } => {
                let vf = vow_fields.first().cloned().unwrap_or_default();
                vec![(
                    name,
                    fields
                        .iter()
                        .enumerate()
                        .map(|(i, f)| {
                            (
                                vf.get(i).cloned().unwrap_or(Ty::Error),
                                unbox(&self.l.p.types, f.1),
                            )
                        })
                        .collect(),
                )]
            }
            Type::Enum { variants, .. } => variants
                .iter()
                .enumerate()
                .map(|(vi, (n, fs))| {
                    let vf = vow_fields.get(vi).cloned().unwrap_or_default();
                    (
                        n.clone(),
                        fs.iter()
                            .enumerate()
                            .map(|(i, f)| {
                                (
                                    vf.get(i).cloned().unwrap_or(Ty::Error),
                                    unbox(&self.l.p.types, *f),
                                )
                            })
                            .collect(),
                    )
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn field_place(&mut self, base: LocalId, enum_variant: Option<u32>, i: u32) -> Place {
        let proj = match enum_variant {
            Some(v) => Proj::VariantField(v, i),
            None => Proj::Field(i),
        };
        let mut p = Place {
            local: base,
            proj: vec![proj],
        };
        if matches!(self.l.p.types.get(self.place_ty(&p)), Type::Box(_)) {
            p.proj.push(Proj::Deref);
        }
        p
    }

    fn read_field(&mut self, base: LocalId, ev: Option<u32>, i: u32, ty: TyId) -> Operand {
        let p = self.field_place(base, ev, i);
        self.tmp(ty, Rvalue::Read(p), 0)
    }

    fn is_enum(&self, t: TyId) -> bool {
        matches!(self.l.p.types.get(t), Type::Enum { .. })
    }

    fn struct_eq(&mut self, vt: &Ty, t: TyId, a: LocalId, b: LocalId, r: LocalId, done: BlockId) {
        let bt = self.l.bool_ty();
        let int = self.l.int_ty();
        let ff = self.new_block();
        // False exit.
        let save = self.cur;
        self.cur = ff;
        let f = self.bool_const(false);
        self.assign(r, Rvalue::Use(f), 0);
        self.goto_(done);
        self.cur = save;
        match self.l.p.types.get(t).clone() {
            Type::Unit => {}
            Type::Bool | Type::Int { .. } | Type::Float { .. } => {
                let c = self.tmp(
                    bt,
                    Rvalue::BinOp(BinOp::Eq, Operand::Copy(a), Operand::Copy(b)),
                    0,
                );
                let ok = self.new_block();
                self.terminate(Terminator::If(c, ok, ff));
                self.cur = ok;
            }
            Type::Str => {
                let c = self.call_intr(
                    Intrinsic::StrEq,
                    vec![Arg::Borrow(Operand::Copy(a)), Arg::Borrow(Operand::Copy(b))],
                    bt,
                    0,
                );
                let ok = self.new_block();
                self.terminate(Terminator::If(c, ok, ff));
                self.cur = ok;
            }
            Type::Fn { .. } => {}
            _ => {
                let parts = self.parts(vt, t);
                if self.is_enum(t) {
                    let ta = self.tmp(int, Rvalue::Tag(Place::local(a)), 0);
                    let tb = self.tmp(int, Rvalue::Tag(Place::local(b)), 0);
                    let same = self.tmp(bt, Rvalue::BinOp(BinOp::Eq, ta.clone(), tb), 0);
                    let ok = self.new_block();
                    self.terminate(Terminator::If(same, ok, ff));
                    self.cur = ok;
                    let join = self.new_block();
                    let mut cases = Vec::new();
                    for (vi, (_, fields)) in parts.iter().enumerate() {
                        let blk = self.new_block();
                        cases.push((vi as i128, blk));
                        let save = self.cur;
                        self.cur = blk;
                        for (i, (fv, ft)) in fields.iter().enumerate() {
                            let x = self.read_field(a, Some(vi as u32), i as u32, *ft);
                            let y = self.read_field(b, Some(vi as u32), i as u32, *ft);
                            let c = self.binary_values(vow_syntax::SyntaxKind::EQ2, fv, x, y, 0);
                            let ok = self.new_block();
                            self.terminate(Terminator::If(c, ok, ff));
                            self.cur = ok;
                        }
                        self.goto_(join);
                        self.cur = save;
                    }
                    self.terminate(Terminator::Switch(ta, cases, join));
                    self.cur = join;
                } else if let Some((_, fields)) = parts.first() {
                    for (i, (fv, ft)) in fields.clone().iter().enumerate() {
                        let x = self.read_field(a, None, i as u32, *ft);
                        let y = self.read_field(b, None, i as u32, *ft);
                        let c = self.binary_values(vow_syntax::SyntaxKind::EQ2, fv, x, y, 0);
                        let ok = self.new_block();
                        self.terminate(Terminator::If(c, ok, ff));
                        self.cur = ok;
                    }
                }
            }
        }
        let tt = self.bool_const(true);
        self.assign(r, Rvalue::Use(tt), 0);
        self.goto_(done);
    }

    fn struct_cmp(&mut self, vt: &Ty, t: TyId, a: LocalId, b: LocalId, r: LocalId, done: BlockId) {
        let bt = self.l.bool_ty();
        let int = self.l.int_ty();
        let zero = Operand::Const(Const::Int(0), int);
        // Stores a nonzero comparison and exits.
        let check = |cx: &mut Self, c: Operand| {
            let cl = cx.into_local(c, int);
            let nz = cx.tmp(
                bt,
                Rvalue::BinOp(BinOp::Ne, Operand::Copy(cl), zero.clone()),
                0,
            );
            let out = cx.new_block();
            let ok = cx.new_block();
            cx.terminate(Terminator::If(nz, out, ok));
            cx.cur = out;
            cx.assign(r, Rvalue::Use(Operand::Copy(cl)), 0);
            cx.goto_(done);
            cx.cur = ok;
        };
        let three_way = |cx: &mut Self, x: Operand, y: Operand| -> Operand {
            let lt = cx.tmp(bt, Rvalue::BinOp(BinOp::Lt, x.clone(), y.clone()), 0);
            let gt = cx.tmp(bt, Rvalue::BinOp(BinOp::Gt, x, y), 0);
            let li = cx.call_intr(Intrinsic::Convert, vec![Arg::Val(lt)], int, 0);
            let gi = cx.call_intr(Intrinsic::Convert, vec![Arg::Val(gt)], int, 0);
            cx.tmp(int, Rvalue::BinOp(BinOp::Sub, gi, li), 0)
        };
        match self.l.p.types.get(t).clone() {
            Type::Unit | Type::Fn { .. } => {}
            Type::Bool | Type::Int { .. } | Type::Float { .. } => {
                let c = three_way(self, Operand::Copy(a), Operand::Copy(b));
                check(self, c);
            }
            Type::Str => {
                let c = self.call_intr(
                    Intrinsic::StrCmp,
                    vec![Arg::Borrow(Operand::Copy(a)), Arg::Borrow(Operand::Copy(b))],
                    int,
                    0,
                );
                check(self, c);
            }
            _ => {
                let parts = self.parts(vt, t);
                if self.is_enum(t) {
                    let ta = self.tmp(int, Rvalue::Tag(Place::local(a)), 0);
                    let tb = self.tmp(int, Rvalue::Tag(Place::local(b)), 0);
                    let c = three_way(self, ta.clone(), tb);
                    check(self, c);
                    let join = self.new_block();
                    let mut cases = Vec::new();
                    for (vi, (_, fields)) in parts.iter().enumerate() {
                        let blk = self.new_block();
                        cases.push((vi as i128, blk));
                        let save = self.cur;
                        self.cur = blk;
                        for (i, (fv, ft)) in fields.iter().enumerate() {
                            let x = self.read_field(a, Some(vi as u32), i as u32, *ft);
                            let y = self.read_field(b, Some(vi as u32), i as u32, *ft);
                            let c = self.call_method_named(
                                fv,
                                "cmp",
                                vec![Arg::Val(x), Arg::Val(y)],
                                0,
                            );
                            check(self, c);
                        }
                        self.goto_(join);
                        self.cur = save;
                    }
                    self.terminate(Terminator::Switch(ta, cases, join));
                    self.cur = join;
                } else if let Some((_, fields)) = parts.first() {
                    for (i, (fv, ft)) in fields.clone().iter().enumerate() {
                        let x = self.read_field(a, None, i as u32, *ft);
                        let y = self.read_field(b, None, i as u32, *ft);
                        let c =
                            self.call_method_named(fv, "cmp", vec![Arg::Val(x), Arg::Val(y)], 0);
                        check(self, c);
                    }
                }
            }
        }
        self.assign(r, Rvalue::Use(zero.clone()), 0);
        self.goto_(done);
    }

    fn struct_hash(&mut self, vt: &Ty, t: TyId, a: LocalId, h: LocalId) {
        let int = self.l.int_ty();
        let unit = self.l.unit();
        let int_vty = self.l.int_vty();
        let hash_one = |cx: &mut Self, fv: &Ty, x: Operand| {
            if let Some(f) = cx.method_func(fv, "hash") {
                cx.call_fn(f, vec![Arg::Val(x), Arg::Inout(Place::local(h))], unit, 0);
            }
        };
        match self.l.p.types.get(t).clone() {
            Type::Unit | Type::Fn { .. } => {}
            Type::Bool | Type::Int { .. } | Type::Float { .. } | Type::Str => {
                hash_one(self, vt, Operand::Copy(a));
            }
            _ => {
                let parts = self.parts(vt, t);
                if self.is_enum(t) {
                    let ta = self.tmp(int, Rvalue::Tag(Place::local(a)), 0);
                    hash_one(self, &int_vty, ta.clone());
                    let join = self.new_block();
                    let mut cases = Vec::new();
                    for (vi, (_, fields)) in parts.iter().enumerate() {
                        let blk = self.new_block();
                        cases.push((vi as i128, blk));
                        let save = self.cur;
                        self.cur = blk;
                        for (i, (fv, ft)) in fields.iter().enumerate() {
                            let x = self.read_field(a, Some(vi as u32), i as u32, *ft);
                            hash_one(self, fv, x);
                        }
                        self.goto_(join);
                        self.cur = save;
                    }
                    self.terminate(Terminator::Switch(ta, cases, join));
                    self.cur = join;
                } else if let Some((_, fields)) = parts.first() {
                    for (i, (fv, ft)) in fields.clone().iter().enumerate() {
                        let x = self.read_field(a, None, i as u32, *ft);
                        hash_one(self, fv, x);
                    }
                }
            }
        }
    }

    fn push_text(&mut self, sb: LocalId, s: &str) {
        let unit = self.l.unit();
        let c = self.str_const(s);
        self.call_intr(
            Intrinsic::SbPushStr,
            vec![Arg::Inout(Place::local(sb)), Arg::Borrow(c)],
            unit,
            0,
        );
    }

    fn write_field(&mut self, fv: &Ty, x: Operand, sb: LocalId) {
        self.write_value(fv, x, sb, false, 0);
    }

    fn struct_write(&mut self, vt: &Ty, t: TyId, a: LocalId, sb: LocalId) {
        let int = self.l.int_ty();
        match self.l.p.types.get(t).clone() {
            Type::Unit => self.push_text(sb, "()"),
            Type::Fn { .. } => self.push_text(sb, "<fn>"),
            Type::Struct { name, fields } => {
                let parts = self.parts(vt, t);
                let tys = parts.first().map(|p| p.1.clone()).unwrap_or_default();
                if name.is_empty() {
                    self.push_text(sb, "(");
                    for (i, (fv, ft)) in tys.iter().enumerate() {
                        if i > 0 {
                            self.push_text(sb, ", ");
                        }
                        let x = self.read_field(a, None, i as u32, *ft);
                        self.write_field(fv, x, sb);
                    }
                    if tys.len() == 1 {
                        self.push_text(sb, ",");
                    }
                    self.push_text(sb, ")");
                } else if fields.is_empty() {
                    self.push_text(sb, &format!("{name} {{}}"));
                } else {
                    self.push_text(sb, &format!("{name} {{ "));
                    for (i, (fv, ft)) in tys.iter().enumerate() {
                        let sep = if i > 0 { ", " } else { "" };
                        self.push_text(sb, &format!("{sep}{}: ", fields[i].0));
                        let x = self.read_field(a, None, i as u32, *ft);
                        self.write_field(fv, x, sb);
                    }
                    self.push_text(sb, " }");
                }
            }
            Type::Enum { .. } => {
                let parts = self.parts(vt, t);
                let ta = self.tmp(int, Rvalue::Tag(Place::local(a)), 0);
                let join = self.new_block();
                let mut cases = Vec::new();
                for (vi, (vname, fields)) in parts.iter().enumerate() {
                    let blk = self.new_block();
                    cases.push((vi as i128, blk));
                    let save = self.cur;
                    self.cur = blk;
                    if fields.is_empty() {
                        self.push_text(sb, vname);
                    } else {
                        self.push_text(sb, &format!("{vname}("));
                        for (i, (fv, ft)) in fields.iter().enumerate() {
                            if i > 0 {
                                self.push_text(sb, ", ");
                            }
                            let x = self.read_field(a, Some(vi as u32), i as u32, *ft);
                            self.write_field(fv, x, sb);
                        }
                        self.push_text(sb, ")");
                    }
                    self.goto_(join);
                    self.cur = save;
                }
                self.terminate(Terminator::Switch(ta, cases, join));
                self.cur = join;
            }
            other => {
                self.l
                    .error(format!("no structural `write_to` for {other:?}"));
            }
        }
    }
}

fn unbox(types: &Types, t: TyId) -> TyId {
    match types.get(t) {
        Type::Box(x) => *x,
        _ => t,
    }
}

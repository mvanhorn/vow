//! Translation of one IR function to Cranelift IR.
//!
//! Locals of scalar types live in Cranelift variables, except those whose
//! address an `inout` argument takes; those and all values kept in memory
//! live in stack slots. Parameters kept in memory and `inout` parameters
//! arrive as pointers and are used in place.

use crate::glue::Fx;
use crate::layout::{Layout, Repr, PTR};
use crate::Backend;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, Function, InstBuilder, SourceLoc, StackSlot, StackSlotData, StackSlotKind, Value,
};
use cranelift_frontend::{FunctionBuilderContext, Switch, Variable};
use std::collections::HashMap;
use vow_ir::ir::*;

/// Where a local lives.
#[derive(Clone, Copy)]
enum St {
    /// No bytes.
    None,
    Var(Variable),
    /// In a stack slot.
    Slot(StackSlot),
    /// In memory at this address (a parameter).
    Ptr(Value),
}

/// A value being worked on.
#[derive(Clone, Copy, Debug)]
enum Val {
    Zst,
    Scalar(Value),
    /// The address of a value kept in memory.
    Mem(Value),
}

impl Val {
    fn v(self) -> Value {
        match self {
            Val::Scalar(v) | Val::Mem(v) => v,
            Val::Zst => panic!("value of a zero-sized type"),
        }
    }
}

struct Tx<'a, 'b, 'p> {
    be: &'a mut Backend<'p>,
    fx: Fx<'b>,
    f: &'p Func,
    locals: Vec<St>,
    blocks: Vec<cranelift_codegen::ir::Block>,
    ret_ptr: Option<Value>,
    /// Stack temporaries by (size, align): all of them, and how many the
    /// current statement uses.
    temps: HashMap<(u32, u32), (Vec<StackSlot>, usize)>,
}

pub(crate) fn translate(
    be: &mut Backend,
    fid: FuncId,
    func: &mut Function,
    fbc: &mut FunctionBuilderContext,
) -> Result<(), String> {
    let p = be.p;
    let f = p.func(fid);
    let fx = Fx::new(be, func, fbc);
    let mut tx = Tx {
        be,
        fx,
        f,
        locals: Vec::new(),
        blocks: Vec::new(),
        ret_ptr: None,
        temps: HashMap::new(),
    };
    tx.run()?;
    tx.fx.finish();
    Ok(())
}

/// Scalar locals whose address an `inout` argument takes.
fn address_taken(f: &Func) -> Vec<bool> {
    let mut out = vec![false; f.locals.len()];
    for b in &f.blocks {
        for s in &b.stmts {
            let rv = match &s.kind {
                StmtKind::Assign(_, rv) | StmtKind::Eval(rv) => rv,
                _ => continue,
            };
            if let Rvalue::Call(_, args) = rv {
                for a in args {
                    if let Arg::Inout(p) = a {
                        if p.proj.is_empty() {
                            out[p.local.0 as usize] = true;
                        }
                    }
                }
            }
        }
    }
    out
}

impl<'a, 'b, 'p> Tx<'a, 'b, 'p> {
    fn layout(&mut self, t: TyId) -> Layout {
        self.be.layouts.get(&self.be.p.types, t)
    }

    fn ty(&self, t: TyId) -> &'p Type {
        self.be.p.types.get(t)
    }

    fn slot(&mut self, l: &Layout) -> StackSlot {
        self.fx.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            l.size.max(1),
            l.align.max(1).trailing_zeros() as u8,
        ))
    }

    /// The address of a local kept in memory.
    fn local_addr(&mut self, li: usize) -> Option<Value> {
        match self.locals[li] {
            St::Slot(s) => Some(self.fx.b.ins().stack_addr(PTR, s, 0)),
            St::Ptr(a) => Some(a),
            _ => None,
        }
    }

    /// A stack temporary for the current statement.
    fn temp(&mut self, t: TyId) -> Value {
        let l = self.layout(t);
        self.temp_of(&l)
    }

    fn temp_of(&mut self, l: &Layout) -> Value {
        let key = (l.size.max(1), l.align.max(1));
        let (have, used) = self
            .temps
            .get(&key)
            .map(|x| (x.0.len(), x.1))
            .unwrap_or((0, 0));
        let s = if used < have {
            let e = self.temps.get_mut(&key).unwrap();
            e.1 += 1;
            e.0[used]
        } else {
            let s = self.slot(l);
            let e = self.temps.entry(key).or_insert((Vec::new(), 0));
            e.0.push(s);
            e.1 += 1;
            s
        };
        self.fx.b.ins().stack_addr(PTR, s, 0)
    }

    fn run(&mut self) -> Result<(), String> {
        let f = self.f;
        // The entry block holds parameters and stack addresses; it jumps to
        // the IR's first block.
        let entry = self.fx.b.create_block();
        self.fx.b.append_block_params_for_function_params(entry);
        for _ in &f.blocks {
            let blk = self.fx.b.create_block();
            self.blocks.push(blk);
        }
        self.fx.b.switch_to_block(entry);
        let params = self.fx.b.block_params(entry).to_vec();
        let mut pi = 0;
        if self.layout(f.ret).repr == Repr::Mem {
            self.ret_ptr = Some(params[0]);
            pi = 1;
        }
        let taken = address_taken(f);
        let mut locals = Vec::with_capacity(f.locals.len());
        for (i, d) in f.locals.iter().enumerate() {
            let l = self.layout(d.ty);
            locals.push(match l.repr {
                Repr::Zst => St::None,
                Repr::Scalar(ct) if !taken[i] => St::Var(self.fx.b.declare_var(ct)),
                _ => St::None,
            });
        }
        // Parameters.
        let mut is_param = vec![false; f.locals.len()];
        for (l, m) in &f.params {
            let li = l.0 as usize;
            is_param[li] = true;
            let t = f.local_ty(*l);
            let lay = self.layout(t);
            if *m == ParamMode::Inout {
                locals[li] = St::Ptr(params[pi]);
                pi += 1;
                continue;
            }
            match lay.repr {
                Repr::Zst => {}
                Repr::Mem => {
                    locals[li] = St::Ptr(params[pi]);
                    pi += 1;
                }
                Repr::Scalar(_) => {
                    let v = params[pi];
                    pi += 1;
                    match locals[li] {
                        St::Var(var) => self.fx.b.def_var(var, v),
                        _ => {
                            let s = self.slot(&lay);
                            let a = self.fx.b.ins().stack_addr(PTR, s, 0);
                            self.fx.store(v, a, 0);
                            locals[li] = St::Slot(s);
                        }
                    }
                }
            }
        }
        for (i, d) in f.locals.iter().enumerate() {
            if is_param[i] {
                continue;
            }
            let l = self.layout(d.ty);
            let in_mem = match l.repr {
                Repr::Zst => false,
                Repr::Scalar(_) => taken[i],
                Repr::Mem => true,
            };
            if in_mem {
                locals[i] = St::Slot(self.slot(&l));
            }
        }
        self.locals = locals;
        if self.blocks.is_empty() {
            self.fx.b.ins().return_(&[]);
            self.fx.b.seal_all_blocks();
            return Ok(());
        }
        // Stack overflow check: below the runtime's limit, panic (spec 10.4).
        // Location 0 leaves this frame out of the trace; the caller's frame
        // shows the call.
        self.fx.b.set_srcloc(SourceLoc::new(0));
        let sp = self.fx.b.ins().get_stack_pointer(PTR);
        let ld = self.be.stack_limit();
        let la = self.fx.data_addr(self.be, ld);
        let lim = self.fx.load(PTR, la, 0);
        let low = self.fx.b.ins().icmp(IntCC::UnsignedLessThan, sp, lim);
        let z = self.fx.zero64();
        self.fx.trap_if(self.be, low, 9, [z, z, z], None);
        self.fx.b.ins().jump(self.blocks[0], &[]);
        let mut loc = 0u32;
        for (bi, block) in f.blocks.iter().enumerate() {
            self.fx.b.switch_to_block(self.blocks[bi]);
            for s in &block.stmts {
                if s.loc != 0 {
                    loc = s.loc;
                }
                self.fx.b.set_srcloc(SourceLoc::new(loc));
                for e in self.temps.values_mut() {
                    e.1 = 0;
                }
                self.stmt(&s.kind)?;
            }
            for e in self.temps.values_mut() {
                e.1 = 0;
            }
            self.term(&block.term)?;
        }
        self.fx.b.seal_all_blocks();
        Ok(())
    }

    // ----- Operands and places -----

    fn op_ty(&self, o: &Operand) -> TyId {
        match o {
            Operand::Copy(l) | Operand::Move(l) => self.f.local_ty(*l),
            Operand::Const(_, t) => *t,
        }
    }

    fn read_local(&mut self, l: LocalId) -> Val {
        let t = self.f.local_ty(l);
        match self.locals[l.0 as usize] {
            St::None => Val::Zst,
            St::Var(v) => Val::Scalar(self.fx.b.use_var(v)),
            St::Slot(_) | St::Ptr(_) => {
                let a = self.local_addr(l.0 as usize).unwrap();
                match self.layout(t).repr {
                    Repr::Scalar(ct) => Val::Scalar(self.fx.load(ct, a, 0)),
                    Repr::Mem => Val::Mem(a),
                    Repr::Zst => Val::Zst,
                }
            }
        }
    }

    fn operand(&mut self, o: &Operand) -> Val {
        match o {
            Operand::Copy(l) | Operand::Move(l) => self.read_local(*l),
            Operand::Const(c, t) => self.constant(c, *t),
        }
    }

    fn constant(&mut self, c: &Const, t: TyId) -> Val {
        let repr = self.layout(t).repr;
        match c {
            Const::Unit => Val::Zst,
            Const::Bool(b) => Val::Scalar(self.fx.iconst(types::I8, *b as i64)),
            Const::Int(i) => match repr {
                Repr::Scalar(ct) if ct.is_float() => Val::Scalar(self.fconst(ct, *i as f64)),
                Repr::Scalar(ct) => Val::Scalar(self.fx.iconst(ct, *i as i64)),
                _ => Val::Zst,
            },
            Const::Float(x) => match repr {
                Repr::Scalar(ct) => Val::Scalar(self.fconst(ct, *x)),
                _ => Val::Zst,
            },
            Const::Str(i) => {
                let d = self.be.string(*i);
                let p = self.fx.data_addr(self.be, d);
                let len = self.be.p.strings[*i as usize].len() as i64;
                let a = self.temp(t);
                let z = self.fx.iconst(PTR, 0);
                self.fx.store(z, a, 0);
                self.fx.store(p, a, 8);
                let n = self.fx.iconst(types::I64, len);
                self.fx.store(n, a, 16);
                Val::Mem(a)
            }
            Const::Code(f) => {
                let id = self
                    .be
                    .ir_func(*f)
                    .unwrap_or_else(|_| panic!("code of a bodiless function"));
                Val::Scalar(self.fx.func_addr(self.be, id))
            }
        }
    }

    fn fconst(&mut self, ct: types::Type, x: f64) -> Value {
        if ct == types::F32 {
            self.fx.b.ins().f32const(x as f32)
        } else {
            self.fx.b.ins().f64const(x)
        }
    }

    /// Loads a value of type `t` from `addr` (values kept in memory stay
    /// there).
    fn load_val(&mut self, t: TyId, addr: Value) -> Val {
        match self.layout(t).repr {
            Repr::Zst => Val::Zst,
            Repr::Scalar(ct) => Val::Scalar(self.fx.load(ct, addr, 0)),
            Repr::Mem => Val::Mem(addr),
        }
    }

    fn store_val(&mut self, t: TyId, addr: Value, v: Val) {
        let l = self.layout(t);
        match (l.repr, v) {
            (Repr::Zst, _) | (_, Val::Zst) => {}
            (Repr::Scalar(_), Val::Scalar(x)) => self.fx.store(x, addr, 0),
            (Repr::Mem, Val::Mem(src)) => self.fx.copy(addr, src, &l),
            (r, v) => panic!("store of {v:?} as {r:?}"),
        }
    }

    /// The value as one in memory: its address.
    fn spill(&mut self, t: TyId, v: Val) -> Value {
        match v {
            Val::Mem(a) => a,
            _ => {
                let a = self.temp(t);
                self.store_val(t, a, v);
                a
            }
        }
    }

    /// The address of a place, and its type. With `unique`, boxes on the
    /// way are made unique first, as a write needs.
    fn place_addr(&mut self, p: &Place, unique: bool) -> (Value, TyId) {
        let mut t = self.f.local_ty(p.local);
        let li = p.local.0 as usize;
        // The address of the value so far; `None` while it is still the
        // local held in a variable.
        let mut addr: Option<Value> = self.local_addr(li);
        for pr in &p.proj {
            match *pr {
                Proj::Field(i) => {
                    let l = self.layout(t);
                    let a = addr.expect("field of a value in memory");
                    addr = Some(self.fx.offset(a, l.fields[i as usize]));
                    t = match self.ty(t) {
                        Type::Struct { fields, .. } => fields[i as usize].1,
                        _ => t,
                    };
                }
                Proj::VariantField(v, i) => {
                    let l = self.layout(t);
                    let a = addr.expect("variant field of a value in memory");
                    addr = Some(self.fx.offset(a, l.variants[v as usize][i as usize]));
                    t = match self.ty(t) {
                        Type::Enum { variants, .. } => variants[v as usize].1[i as usize],
                        _ => t,
                    };
                }
                Proj::Deref => {
                    let inner = match self.ty(t) {
                        Type::Box(x) => *x,
                        _ => t,
                    };
                    let mut cell = match addr {
                        Some(a) => self.fx.load(PTR, a, 0),
                        None => match self.locals[li] {
                            St::Var(v) => self.fx.b.use_var(v),
                            _ => unreachable!(),
                        },
                    };
                    if unique {
                        let g = self.be.unique_glue(inner);
                        cell = self.fx.call(self.be, g, &[cell])[0];
                        match addr {
                            Some(a) => self.fx.store(cell, a, 0),
                            None => {
                                if let St::Var(v) = self.locals[li] {
                                    self.fx.b.def_var(v, cell);
                                }
                            }
                        }
                    }
                    addr = Some(self.fx.offset(cell, 16));
                    t = inner;
                }
            }
        }
        match addr {
            Some(a) => (a, t),
            None => panic!("address of a local held in a variable"),
        }
    }

    fn place_ty(&self, p: &Place) -> TyId {
        let mut t = self.f.local_ty(p.local);
        for pr in &p.proj {
            t = match (pr, self.ty(t)) {
                (Proj::Field(i), Type::Struct { fields, .. }) => fields[*i as usize].1,
                (Proj::VariantField(v, i), Type::Enum { variants, .. }) => {
                    variants[*v as usize].1[*i as usize]
                }
                (Proj::Deref, Type::Box(x)) => *x,
                _ => t,
            };
        }
        t
    }

    fn read_place(&mut self, p: &Place) -> Val {
        if p.proj.is_empty() {
            return self.read_local(p.local);
        }
        let (a, t) = self.place_addr(p, false);
        self.load_val(t, a)
    }

    fn write_place(&mut self, p: &Place, v: Val) {
        if p.proj.is_empty() {
            let li = p.local.0 as usize;
            let t = self.f.local_ty(p.local);
            match self.locals[li] {
                St::None => {}
                St::Var(var) => self.fx.b.def_var(var, v.v()),
                St::Slot(_) | St::Ptr(_) => {
                    let a = self.local_addr(li).unwrap();
                    self.store_val(t, a, v)
                }
            }
            return;
        }
        let (a, t) = self.place_addr(p, true);
        self.store_val(t, a, v);
    }

    /// Duplicates or drops the cells a value holds.
    fn rc_val(&mut self, t: TyId, v: Val, dup: bool) {
        if !self.be.managed(t) {
            return;
        }
        match v {
            Val::Zst => {}
            Val::Scalar(c) => self.fx.rc_cell(self.be, t, c, dup),
            Val::Mem(a) => self.fx.rc_at(self.be, t, a, dup),
        }
    }

    // ----- Statements -----

    fn stmt(&mut self, s: &StmtKind) -> Result<(), String> {
        match s {
            StmtKind::Assign(p, rv) => {
                let t = self.place_ty(p);
                let v = self.rvalue(rv, t)?;
                self.write_place(p, v);
            }
            StmtKind::Eval(rv) => {
                let t = self.rvalue_ty(rv);
                let v = self.rvalue(rv, t)?;
                self.rc_val(t, v, false);
            }
            StmtKind::Dup(l) | StmtKind::Drop(l) => {
                let t = self.f.local_ty(*l);
                if self.be.managed(t) {
                    let v = self.read_local(*l);
                    self.rc_val(t, v, matches!(s, StmtKind::Dup(_)));
                }
            }
            StmtKind::DropPlace(p) => {
                let t = self.place_ty(p);
                if self.be.managed(t) {
                    let v = self.read_place(p);
                    self.rc_val(t, v, false);
                }
            }
            StmtKind::Forget(_) => {}
        }
        Ok(())
    }

    /// The type an rvalue produces, for one whose result is dropped.
    fn rvalue_ty(&self, rv: &Rvalue) -> TyId {
        match rv {
            Rvalue::Use(o) => self.op_ty(o),
            Rvalue::Read(p) => self.place_ty(p),
            Rvalue::Call(Callee::Func(f), _) => self.be.p.func(*f).ret,
            Rvalue::Call(Callee::Value(o), _) => match self.ty(self.op_ty(o)) {
                Type::Fn { ret, .. } => *ret,
                _ => self.unit_ty(),
            },
            Rvalue::Call(Callee::Intrinsic(i), args) => self.intrinsic_ty(*i, args),
            _ => self.unit_ty(),
        }
    }

    fn unit_ty(&self) -> TyId {
        self.be
            .p
            .types
            .list
            .iter()
            .position(|t| *t == Type::Unit)
            .map(|i| TyId(i as u32))
            .unwrap_or(TyId(0))
    }

    fn find_ty(&self, t: &Type) -> Option<TyId> {
        self.be
            .p
            .types
            .list
            .iter()
            .position(|x| x == t)
            .map(|i| TyId(i as u32))
    }

    /// The result type of an intrinsic whose result is dropped. Only those
    /// with managed results matter.
    fn intrinsic_ty(&self, i: Intrinsic, args: &[Arg]) -> TyId {
        use Intrinsic::*;
        let arg_ty = |k: usize| -> TyId {
            match &args[k] {
                Arg::Val(o) | Arg::Borrow(o) => self.op_ty(o),
                Arg::Inout(p) => self.place_ty(p),
            }
        };
        let str_ty = || self.find_ty(&Type::Str).unwrap_or(TyId(0));
        match i {
            StrSlice | StrFromBytes | StrCase | SbFinish | IntToStr | StrAppendInt | FloatToStr
            | FloatFixed | ReadStdin | ReadStdinLine | EnvArg => str_ty(),
            FsText | FsBytes => self
                .find_ty(&Type::Struct {
                    name: String::new(),
                    fields: vec![("0".into(), arg_ty(0)), ("1".into(), arg_ty(2))],
                })
                .expect("filesystem result type is interned"),
            ListSlice | Cast => arg_ty(0),
            ListGet | ListPop | ListRemove => match self.ty(arg_ty(0)) {
                Type::List(e) => *e,
                _ => self.unit_ty(),
            },
            BoxGet => match self.ty(arg_ty(0)) {
                Type::Box(e) => *e,
                _ => self.unit_ty(),
            },
            BoxNew => {
                let inner = arg_ty(0);
                self.find_ty(&Type::Box(inner)).unwrap_or(TyId(0))
            }
            StrBytes => self
                .find_ty(&Type::Int {
                    bits: 8,
                    signed: false,
                })
                .and_then(|u8t| self.find_ty(&Type::List(u8t)))
                .unwrap_or(TyId(0)),
            _ => self.unit_ty(),
        }
    }

    fn term(&mut self, t: &Terminator) -> Result<(), String> {
        match t {
            Terminator::Goto(b) => {
                self.fx.b.ins().jump(self.blocks[b.0 as usize], &[]);
            }
            Terminator::If(c, t, e) => {
                let v = self.operand(c).v();
                let (t, e) = (self.blocks[t.0 as usize], self.blocks[e.0 as usize]);
                self.fx.b.ins().brif(v, t, &[], e, &[]);
            }
            Terminator::Switch(o, cases, d) => {
                let v = self.operand(o).v();
                let ty = self.fx.b.func.dfg.value_type(v);
                let mask: u128 = if ty.bits() >= 128 {
                    u128::MAX
                } else {
                    (1u128 << ty.bits()) - 1
                };
                let mut sw = Switch::new();
                for (k, b) in cases {
                    sw.set_entry((*k as u128) & mask, self.blocks[b.0 as usize]);
                }
                sw.emit(&mut self.fx.b, v, self.blocks[d.0 as usize]);
            }
            Terminator::Return(o) => {
                let rt = self.f.ret;
                let v = self.operand(o);
                match (self.ret_ptr, v) {
                    (Some(rp), v) => {
                        self.store_val(rt, rp, v);
                        self.fx.b.ins().return_(&[]);
                    }
                    (None, Val::Scalar(x)) => {
                        self.fx.b.ins().return_(&[x]);
                    }
                    _ => {
                        self.fx.b.ins().return_(&[]);
                    }
                }
            }
            Terminator::Unreachable => {
                self.fx
                    .b
                    .ins()
                    .trap(cranelift_codegen::ir::TrapCode::unwrap_user(2));
            }
        }
        Ok(())
    }

    // ----- Rvalues -----

    fn rvalue(&mut self, rv: &Rvalue, t: TyId) -> Result<Val, String> {
        Ok(match rv {
            Rvalue::Use(o) => self.operand(o),
            Rvalue::Read(p) => self.read_place(p),
            Rvalue::BinOp(op, a, b) => {
                let at = self.op_ty(a);
                let x = self.operand(a);
                let y = self.operand(b);
                self.binop(*op, at, x, y)
            }
            Rvalue::UnOp(op, a) => {
                let at = self.op_ty(a);
                let x = self.operand(a);
                self.unop(*op, at, x)
            }
            Rvalue::Struct(os) => {
                let l = self.layout(t);
                if l.repr == Repr::Zst {
                    for o in os {
                        self.operand(o);
                    }
                    return Ok(Val::Zst);
                }
                let fts: Vec<TyId> = match self.ty(t) {
                    Type::Struct { fields, .. } => fields.iter().map(|f| f.1).collect(),
                    _ => Vec::new(),
                };
                let a = self.temp_of(&l);
                for (i, o) in os.iter().enumerate() {
                    let v = self.operand(o);
                    let fa = self.fx.offset(a, l.fields[i]);
                    self.store_val(fts[i], fa, v);
                }
                Val::Mem(a)
            }
            Rvalue::Variant(vi, os) => {
                let l = self.layout(t);
                let fts: Vec<TyId> = match self.ty(t) {
                    Type::Enum { variants, .. } => variants[*vi as usize].1.clone(),
                    _ => Vec::new(),
                };
                let a = self.temp_of(&l);
                let tag = self.fx.iconst(types::I32, *vi as i64);
                self.fx.store(tag, a, 0);
                for (i, o) in os.iter().enumerate() {
                    let v = self.operand(o);
                    let fa = self.fx.offset(a, l.variants[*vi as usize][i]);
                    self.store_val(fts[i], fa, v);
                }
                Val::Mem(a)
            }
            Rvalue::Tag(p) => {
                let (a, _) = self.place_addr(p, false);
                let tag = self.fx.load(types::I32, a, 0);
                Val::Scalar(self.int_to(tag, t))
            }
            Rvalue::Closure(fid, os) => self.closure(*fid, os, t)?,
            Rvalue::Call(c, args) => self.call(c, args, t)?,
        })
    }

    /// Resizes an unsigned 32-bit value to the scalar type `t`.
    fn int_to(&mut self, v: Value, t: TyId) -> Value {
        let ct = match self.layout(t).repr {
            Repr::Scalar(ct) => ct,
            _ => types::I64,
        };
        let vt = self.fx.b.func.dfg.value_type(v);
        if ct.bits() > vt.bits() {
            self.fx.b.ins().uextend(ct, v)
        } else if ct.bits() < vt.bits() {
            self.fx.b.ins().ireduce(ct, v)
        } else {
            v
        }
    }

    fn closure(&mut self, fid: FuncId, os: &[Operand], t: TyId) -> Result<Val, String> {
        let l = self.layout(t);
        let a = self.temp_of(&l);
        let id = self.be.ir_func(fid)?;
        let code = self.fx.func_addr(self.be, id);
        self.fx.store(code, a, 0);
        if os.is_empty() {
            let z = self.fx.iconst(PTR, 0);
            self.fx.store(z, a, 8);
            return Ok(Val::Mem(a));
        }
        let f = self.be.p.func(fid);
        let env_t = match self.ty(f.local_ty(f.params[0].0)) {
            Type::Box(x) => *x,
            _ => return Err(format!("closure `{}` without a boxed environment", f.name)),
        };
        let el = self.layout(env_t);
        let fts: Vec<TyId> = match self.ty(env_t) {
            Type::Struct { fields, .. } => fields.iter().map(|f| f.1).collect(),
            _ => Vec::new(),
        };
        let desc = self.be.descriptor(env_t);
        let d = self.fx.data_addr(self.be, desc);
        let size = self.fx.iconst(types::I64, el.size as i64);
        let cell = self.fx.rt(self.be, "vow_rt_alloc", &[d, size])[0];
        for (i, o) in os.iter().enumerate() {
            let v = self.operand(o);
            let fa = self.fx.offset(cell, 16 + el.fields[i]);
            self.store_val(fts[i], fa, v);
        }
        self.fx.store(cell, a, 8);
        Ok(Val::Mem(a))
    }

    // ----- Arithmetic -----

    fn int_info(&self, t: TyId) -> (u8, bool) {
        match self.ty(t) {
            Type::Int { bits, signed } => (*bits, *signed),
            _ => (8, false),
        }
    }

    fn overflow(&mut self, cond: Value) {
        let z = self.fx.zero64();
        self.fx.trap_if(self.be, cond, 1, [z, z, z], None);
    }

    fn binop(&mut self, op: BinOp, t: TyId, x: Val, y: Val) -> Val {
        use BinOp::*;
        let ty = self.ty(t).clone();
        match ty {
            Type::Unit | Type::Never => {
                let r = matches!(op, Eq | Le | Ge);
                Val::Scalar(self.fx.iconst(types::I8, r as i64))
            }
            Type::Float { .. } => {
                let (x, y) = (x.v(), y.v());
                let i = self.fx.b.ins();
                let r = match op {
                    Add | WAdd => i.fadd(x, y),
                    Sub | WSub => i.fsub(x, y),
                    Mul | WMul => i.fmul(x, y),
                    Div => i.fdiv(x, y),
                    Rem => return Val::Scalar(self.frem(x, y)),
                    Eq => i.fcmp(FloatCC::Equal, x, y),
                    Ne => i.fcmp(FloatCC::NotEqual, x, y),
                    Lt => i.fcmp(FloatCC::LessThan, x, y),
                    Le => i.fcmp(FloatCC::LessThanOrEqual, x, y),
                    Gt => i.fcmp(FloatCC::GreaterThan, x, y),
                    Ge => i.fcmp(FloatCC::GreaterThanOrEqual, x, y),
                    _ => i.fadd(x, y),
                };
                Val::Scalar(r)
            }
            Type::Bool => {
                let (x, y) = (x.v(), y.v());
                let i = self.fx.b.ins();
                let r = match op {
                    Eq => i.icmp(IntCC::Equal, x, y),
                    Ne => i.icmp(IntCC::NotEqual, x, y),
                    And => i.band(x, y),
                    Or => i.bor(x, y),
                    Xor => i.bxor(x, y),
                    Lt => i.icmp(IntCC::UnsignedLessThan, x, y),
                    Le => i.icmp(IntCC::UnsignedLessThanOrEqual, x, y),
                    Gt => i.icmp(IntCC::UnsignedGreaterThan, x, y),
                    Ge => i.icmp(IntCC::UnsignedGreaterThanOrEqual, x, y),
                    _ => i.band(x, y),
                };
                Val::Scalar(r)
            }
            _ => {
                let (bits, signed) = self.int_info(t);
                let (x, y) = (x.v(), y.v());
                let r = self.int_binop(op, bits, signed, x, y);
                Val::Scalar(r)
            }
        }
    }

    fn frem(&mut self, x: Value, y: Value) -> Value {
        let ty = self.fx.b.func.dfg.value_type(x);
        let (x, y) = if ty == types::F32 {
            (
                self.fx.b.ins().fpromote(types::F64, x),
                self.fx.b.ins().fpromote(types::F64, y),
            )
        } else {
            (x, y)
        };
        let op = self.fx.iconst(types::I32, 18);
        let r = self.fx.rt(self.be, "vow_float_math", &[op, x, y])[0];
        if ty == types::F32 {
            self.fx.b.ins().fdemote(types::F32, r)
        } else {
            r
        }
    }

    fn int_binop(&mut self, op: BinOp, bits: u8, signed: bool, x: Value, y: Value) -> Value {
        use BinOp::*;
        let cc = |s: IntCC, u: IntCC| if signed { s } else { u };
        match op {
            Add | Sub | Mul => {
                if bits >= 32 {
                    let i = self.fx.b.ins();
                    let (r, o) = match (op, signed) {
                        (Add, true) => i.sadd_overflow(x, y),
                        (Add, false) => i.uadd_overflow(x, y),
                        (Sub, true) => i.ssub_overflow(x, y),
                        (Sub, false) => i.usub_overflow(x, y),
                        (Mul, true) => i.smul_overflow(x, y),
                        _ => i.umul_overflow(x, y),
                    };
                    self.overflow(o);
                    r
                } else {
                    // Narrow types: compute in 32 bits and check the range.
                    let w = types::I32;
                    let (xw, yw) = if signed {
                        (self.fx.b.ins().sextend(w, x), self.fx.b.ins().sextend(w, y))
                    } else {
                        (self.fx.b.ins().uextend(w, x), self.fx.b.ins().uextend(w, y))
                    };
                    let i = self.fx.b.ins();
                    let r = match op {
                        Add => i.iadd(xw, yw),
                        Sub => i.isub(xw, yw),
                        _ => i.imul(xw, yw),
                    };
                    let ty = self.fx.b.func.dfg.value_type(x);
                    let n = self.fx.b.ins().ireduce(ty, r);
                    let back = if signed {
                        self.fx.b.ins().sextend(w, n)
                    } else {
                        self.fx.b.ins().uextend(w, n)
                    };
                    let bad = self.fx.b.ins().icmp(IntCC::NotEqual, back, r);
                    self.overflow(bad);
                    n
                }
            }
            Div | Rem => {
                let ty = self.fx.b.func.dfg.value_type(x);
                let zero = self.fx.b.ins().icmp_imm_s(IntCC::Equal, y, 0);
                let z = self.fx.zero64();
                self.fx.trap_if(self.be, zero, 2, [z, z, z], None);
                if signed {
                    let min = if bits >= 64 {
                        i64::MIN
                    } else {
                        -(1i64 << (bits - 1))
                    };
                    let min = self.fx.iconst(ty, min);
                    let a = self.fx.b.ins().icmp(IntCC::Equal, x, min);
                    let b = self.fx.b.ins().icmp_imm_s(IntCC::Equal, y, -1);
                    let bad = self.fx.b.ins().band(a, b);
                    self.overflow(bad);
                }
                let i = self.fx.b.ins();
                match (op, signed) {
                    (Div, true) => i.sdiv(x, y),
                    (Div, false) => i.udiv(x, y),
                    (_, true) => i.srem(x, y),
                    _ => i.urem(x, y),
                }
            }
            WAdd => self.fx.b.ins().iadd(x, y),
            WSub => self.fx.b.ins().isub(x, y),
            WMul => self.fx.b.ins().imul(x, y),
            Shl | Shr => {
                let bad =
                    self.fx
                        .b
                        .ins()
                        .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, y, bits as i64);
                let z = self.fx.zero64();
                self.fx.trap_if(self.be, bad, 6, [z, z, z], None);
                let i = self.fx.b.ins();
                match (op, signed) {
                    (Shl, _) => i.ishl(x, y),
                    (_, true) => i.sshr(x, y),
                    _ => i.ushr(x, y),
                }
            }
            And => self.fx.b.ins().band(x, y),
            Or => self.fx.b.ins().bor(x, y),
            Xor => self.fx.b.ins().bxor(x, y),
            Eq => self.fx.b.ins().icmp(IntCC::Equal, x, y),
            Ne => self.fx.b.ins().icmp(IntCC::NotEqual, x, y),
            Lt => self
                .fx
                .b
                .ins()
                .icmp(cc(IntCC::SignedLessThan, IntCC::UnsignedLessThan), x, y),
            Le => self.fx.b.ins().icmp(
                cc(IntCC::SignedLessThanOrEqual, IntCC::UnsignedLessThanOrEqual),
                x,
                y,
            ),
            Gt => self.fx.b.ins().icmp(
                cc(IntCC::SignedGreaterThan, IntCC::UnsignedGreaterThan),
                x,
                y,
            ),
            Ge => self.fx.b.ins().icmp(
                cc(
                    IntCC::SignedGreaterThanOrEqual,
                    IntCC::UnsignedGreaterThanOrEqual,
                ),
                x,
                y,
            ),
        }
    }

    fn unop(&mut self, op: UnOp, t: TyId, x: Val) -> Val {
        let x = x.v();
        match (op, self.ty(t).clone()) {
            (UnOp::Not, Type::Bool) => Val::Scalar(self.fx.b.ins().bxor_imm_u(x, 1)),
            (UnOp::Not, _) => Val::Scalar(self.fx.b.ins().bnot(x)),
            (UnOp::Neg, Type::Float { .. }) => Val::Scalar(self.fx.b.ins().fneg(x)),
            (UnOp::Neg, _) => {
                let (bits, signed) = self.int_info(t);
                let bad = if signed {
                    let ty = self.fx.b.func.dfg.value_type(x);
                    let min = if bits >= 64 {
                        i64::MIN
                    } else {
                        -(1i64 << (bits - 1))
                    };
                    let m = self.fx.iconst(ty, min);
                    self.fx.b.ins().icmp(IntCC::Equal, x, m)
                } else {
                    self.fx.b.ins().icmp_imm_s(IntCC::NotEqual, x, 0)
                };
                self.overflow(bad);
                Val::Scalar(self.fx.b.ins().ineg(x))
            }
        }
    }

    // ----- Calls -----

    /// Arguments for a call: values kept in memory pass by address, copied
    /// first when the caller keeps using them.
    fn call_args(&mut self, args: &[Arg], out: &mut Vec<Value>) {
        for a in args {
            match a {
                Arg::Val(o) | Arg::Borrow(o) => {
                    let t = self.op_ty(o);
                    let v = self.operand(o);
                    match v {
                        Val::Zst => {}
                        Val::Scalar(x) => out.push(x),
                        Val::Mem(addr) => {
                            let fresh = matches!(o, Operand::Const(..));
                            if matches!(a, Arg::Val(Operand::Copy(_))) && !fresh {
                                let tmp = self.temp(t);
                                let l = self.layout(t);
                                self.fx.copy(tmp, addr, &l);
                                out.push(tmp);
                            } else {
                                out.push(addr);
                            }
                        }
                    }
                }
                Arg::Inout(p) => {
                    let (addr, _) = self.place_addr(p, true);
                    out.push(addr);
                }
            }
        }
    }

    fn call(&mut self, c: &Callee, args: &[Arg], t: TyId) -> Result<Val, String> {
        let (code, env, ret_t) = match c {
            Callee::Intrinsic(i) => return self.intrinsic(*i, args, t),
            Callee::Func(f) => (None, None, self.be.p.func(*f).ret),
            Callee::Value(o) => {
                let ft = self.op_ty(o);
                let ret = match self.ty(ft) {
                    Type::Fn { ret, .. } => *ret,
                    _ => t,
                };
                match self.operand(o) {
                    Val::Mem(a) => {
                        let code = self.fx.load(PTR, a, 0);
                        let env = self.fx.load(PTR, a, 8);
                        (Some(code), Some(env), ret)
                    }
                    Val::Scalar(code) => {
                        let z = self.fx.iconst(PTR, 0);
                        (Some(code), Some(z), ret)
                    }
                    Val::Zst => {
                        return Err(format!(
                            "call of a zero-sized function value {o:?} in `{}`",
                            self.f.name
                        ))
                    }
                }
            }
        };
        let rl = self.layout(ret_t);
        let mut vals = Vec::new();
        let ret_slot = if rl.repr == Repr::Mem {
            let a = self.temp_of(&rl);
            vals.push(a);
            Some(a)
        } else {
            None
        };
        if let Some(e) = env {
            vals.push(e);
        }
        self.call_args(args, &mut vals);
        let results = match (c, code) {
            (Callee::Func(f), _) => {
                let id = self.be.ir_func(*f)?;
                self.fx.call(self.be, id, &vals)
            }
            (Callee::Value(o), Some(code)) => {
                let ft = self.op_ty(o);
                let sig = self.be.fn_value_sig(ft);
                let sr = self.fx.b.import_signature(sig);
                let inst = self.fx.b.ins().call_indirect(sr, code, &vals);
                self.fx.b.inst_results(inst).to_vec()
            }
            _ => unreachable!(),
        };
        Ok(match (ret_slot, rl.repr) {
            (Some(a), _) => Val::Mem(a),
            (None, Repr::Scalar(_)) => Val::Scalar(results[0]),
            _ => Val::Zst,
        })
    }

    // ----- Intrinsics -----

    fn arg_ty(&self, a: &Arg) -> TyId {
        match a {
            Arg::Val(o) | Arg::Borrow(o) => self.op_ty(o),
            Arg::Inout(p) => self.place_ty(p),
        }
    }

    fn arg_val(&mut self, a: &Arg) -> Val {
        match a {
            Arg::Val(o) | Arg::Borrow(o) => self.operand(o),
            Arg::Inout(p) => self.read_place(p),
        }
    }

    fn arg_addr(&mut self, a: &Arg) -> Value {
        match a {
            Arg::Inout(p) => self.place_addr(p, true).0,
            _ => {
                let t = self.arg_ty(a);
                let v = self.arg_val(a);
                self.spill(t, v)
            }
        }
    }

    /// An integer argument as a 64-bit value.
    fn arg_i64(&mut self, a: &Arg) -> Value {
        let t = self.arg_ty(a);
        let v = self.arg_val(a).v();
        let vt = self.fx.b.func.dfg.value_type(v);
        if vt.bits() >= 64 {
            return v;
        }
        let (_, signed) = self.int_info(t);
        if signed && matches!(self.ty(t), Type::Int { .. }) {
            self.fx.b.ins().sextend(types::I64, v)
        } else {
            self.fx.b.ins().uextend(types::I64, v)
        }
    }

    /// A string argument: (pointer, length).
    fn str_parts(&mut self, a: &Arg) -> (Value, Value) {
        let addr = match self.arg_val(a) {
            Val::Mem(x) => x,
            v => panic!("string held as {v:?}"),
        };
        let p = self.fx.load(PTR, addr, 8);
        let n = self.fx.load(types::I64, addr, 16);
        (p, n)
    }

    fn list_len(&mut self, cell: Value) -> Value {
        self.fx.load(types::I64, cell, 16)
    }

    fn list_data(&mut self, cell: Value) -> Value {
        self.fx.load(PTR, cell, 32)
    }

    /// Panics with "index i out of bounds for length n" unless `i < n`.
    fn check_index(&mut self, i: Value, n: Value) {
        let bad = self
            .fx
            .b
            .ins()
            .icmp(IntCC::UnsignedGreaterThanOrEqual, i, n);
        let z = self.fx.zero64();
        self.fx.trap_if(self.be, bad, 3, [i, n, z], None);
    }

    /// Panics with "slice s..e out of bounds for length n" unless
    /// `0 <= s <= e <= n`.
    fn check_slice(&mut self, s: Value, e: Value, n: Value) {
        let a = self.fx.b.ins().icmp_imm_s(IntCC::SignedLessThan, s, 0);
        let b = self.fx.b.ins().icmp(IntCC::SignedLessThan, e, s);
        let c = self.fx.b.ins().icmp(IntCC::SignedGreaterThan, e, n);
        let ab = self.fx.b.ins().bor(a, b);
        let bad = self.fx.b.ins().bor(ab, c);
        self.fx.trap_if(self.be, bad, 4, [s, e, n], None);
    }

    /// A string value written by a runtime function through a pointer.
    fn str_out(&mut self, name: &'static str, mut args: Vec<Value>, t: TyId) -> Val {
        let a = self.temp(t);
        args.push(a);
        self.fx.rt(self.be, name, &args);
        Val::Mem(a)
    }

    fn elem_ty(&self, list_t: TyId) -> TyId {
        match self.ty(list_t) {
            Type::List(e) => *e,
            _ => list_t,
        }
    }

    /// The `elem_visit` argument for lists of `e`: null when elements hold
    /// no cells.
    fn elem_visit(&mut self, e: TyId) -> Value {
        if self.be.managed(e) {
            let g = self.be.visit_glue(e);
            self.fx.func_addr(self.be, g)
        } else {
            self.fx.iconst(PTR, 0)
        }
    }

    fn type_name(&self, t: TyId) -> String {
        match self.ty(t) {
            Type::Int {
                bits: 64,
                signed: true,
            } => "Int".into(),
            Type::Int { bits, signed: true } => format!("Int{bits}"),
            Type::Int {
                bits: 8,
                signed: false,
            } => "UInt8".into(),
            Type::Int {
                bits,
                signed: false,
            } => format!("UInt{bits}"),
            Type::Float { bits: 32 } => "Float32".into(),
            _ => "Float".into(),
        }
    }

    fn name_msg(&mut self, t: TyId) -> (Value, Value) {
        let name = self.type_name(t);
        let len = name.len() as i64;
        let d = self.be.data(name.into_bytes(), 1);
        let p = self.fx.data_addr(self.be, d);
        let n = self.fx.iconst(types::I64, len);
        (p, n)
    }

    fn intrinsic(&mut self, i: Intrinsic, args: &[Arg], t: TyId) -> Result<Val, String> {
        use Intrinsic::*;
        let i64t = types::I64;
        Ok(match i {
            StrLen => {
                let (_, n) = self.str_parts(&args[0]);
                Val::Scalar(self.int_to(n, t))
            }
            StrHash => {
                let (p, n) = self.str_parts(&args[0]);
                let seed = self.arg_i64(&args[1]);
                Val::Scalar(self.fx.rt(self.be, "vow_str_hash", &[p, n, seed])[0])
            }
            StrByte => {
                let (p, n) = self.str_parts(&args[0]);
                let k = self.arg_i64(&args[1]);
                self.check_index(k, n);
                let a = self.fx.b.ins().iadd(p, k);
                let byte = self.fx.load(types::I8, a, 0);
                Val::Scalar(self.int_to(byte, t))
            }
            StrSlice => {
                let addr = self.arg_val(&args[0]).v();
                let (p, n) = self.str_parts(&args[0]);
                let s = self.arg_i64(&args[1]);
                let e = self.arg_i64(&args[2]);
                self.check_slice(s, e, n);
                // Character boundaries: a byte at s or e (when inside the
                // string) must not be a continuation byte. When the index is
                // not inside, load from a static zero byte instead: the data
                // pointer of an empty runtime string may be null, and with a
                // real pointer p + n is one past the end.
                let zd = self.be.zero_byte();
                let zero = self.fx.data_addr(self.be, zd);
                for k in [s, e] {
                    let inside = self.fx.b.ins().icmp(IntCC::UnsignedLessThan, k, n);
                    let pk = self.fx.b.ins().iadd(p, k);
                    let at = self.fx.b.ins().select(inside, pk, zero);
                    let byte = self.fx.load(types::I8, at, 0);
                    let hi = self.fx.b.ins().band_imm_u(byte, 0xC0);
                    let cont = self.fx.b.ins().icmp_imm_s(IntCC::Equal, hi, 0x80);
                    let bad = self.fx.b.ins().band(inside, cont);
                    let z = self.fx.zero64();
                    self.fx.trap_if(self.be, bad, 5, [s, e, z], None);
                }
                let cell = self.fx.load(PTR, addr, 0);
                let a = self.temp(t);
                self.fx.store(cell, a, 0);
                let np = self.fx.b.ins().iadd(p, s);
                self.fx.store(np, a, 8);
                let nl = self.fx.b.ins().isub(e, s);
                self.fx.store(nl, a, 16);
                self.fx.rc_at(self.be, t, a, true);
                Val::Mem(a)
            }
            StrEq | StrCmp => {
                let (p1, n1) = self.str_parts(&args[0]);
                let (p2, n2) = self.str_parts(&args[1]);
                let symbol = if i == StrEq {
                    "vow_str_eq"
                } else {
                    "vow_str_cmp"
                };
                let r = self.fx.rt(self.be, symbol, &[p1, n1, p2, n2])[0];
                Val::Scalar(self.int_to(r, t))
            }
            StrFromBytes | SbFinish => {
                let cell = self.arg_val(&args[0]).v();
                let a = self.temp(t);
                self.fx.store(cell, a, 0);
                let d = self.list_data(cell);
                self.fx.store(d, a, 8);
                let n = self.list_len(cell);
                self.fx.store(n, a, 16);
                Val::Mem(a)
            }
            StrBytes => {
                let value = self.arg_val(&args[0]).v();
                Val::Scalar(self.fx.rt(self.be, "vow_str_value_bytes", &[value])[0])
            }
            StrCase => {
                let (p, n) = self.str_parts(&args[0]);
                let up = self.arg_val(&args[1]).v();
                self.str_out("vow_str_case", vec![p, n, up], t)
            }
            StrClass => {
                let (p, n) = self.str_parts(&args[0]);
                let k = self.arg_i64(&args[1]);
                Val::Scalar(self.fx.rt(self.be, "vow_str_class", &[p, n, k])[0])
            }
            SbNew | ListNew => {
                let cap = self.arg_i64(&args[0]);
                let zero = self.fx.zero64();
                let neg = self.fx.b.ins().icmp_imm_s(IntCC::SignedLessThan, cap, 0);
                let cap = self.fx.b.ins().select(neg, zero, cap);
                let (size, align, visit) = if i == SbNew {
                    let z = self.fx.iconst(PTR, 0);
                    (1, 1, z)
                } else {
                    let e = self.elem_ty(t);
                    let l = self.layout(e);
                    let v = self.elem_visit(e);
                    (l.size, l.align, v)
                };
                let s = self.fx.iconst(types::I32, size as i64);
                let al = self.fx.iconst(types::I32, align as i64);
                Val::Scalar(self.fx.rt(self.be, "vow_list_new", &[cap, s, al, visit])[0])
            }
            SbPushStr => {
                let sb = self.arg_addr(&args[0]);
                let (p, n) = self.str_parts(&args[1]);
                self.fx.rt(self.be, "vow_bytes_push", &[sb, p, n]);
                Val::Zst
            }
            SbPushInt => {
                let sb = self.arg_addr(&args[0]);
                let x = self.arg_val(&args[1]).v();
                let unsigned = self.arg_val(&args[2]).v();
                self.fx
                    .rt(self.be, "vow_builder_push_int", &[sb, x, unsigned]);
                Val::Zst
            }
            SbPushByte => {
                let sb = self.arg_addr(&args[0]);
                let b = self.arg_val(&args[1]).v();
                let b = {
                    let vt = self.fx.b.func.dfg.value_type(b);
                    if vt.bits() > 8 {
                        self.fx.b.ins().ireduce(types::I8, b)
                    } else {
                        b
                    }
                };
                let tmp = self.temp_of(&Layout {
                    size: 1,
                    align: 1,
                    repr: Repr::Scalar(types::I8),
                    fields: Vec::new(),
                    variants: Vec::new(),
                });
                self.fx.store(b, tmp, 0);
                let one = self.fx.iconst(i64t, 1);
                self.fx.rt(self.be, "vow_bytes_push", &[sb, tmp, one]);
                Val::Zst
            }
            SbLen | ListLen => {
                let c = self.arg_val(&args[0]).v();
                let n = self.list_len(c);
                Val::Scalar(self.int_to(n, t))
            }
            ListGet => {
                let lt = self.arg_ty(&args[0]);
                let e = self.elem_ty(lt);
                let el = self.layout(e);
                let c = self.arg_val(&args[0]).v();
                let k = self.arg_i64(&args[1]);
                let n = self.list_len(c);
                self.check_index(k, n);
                let d = self.list_data(c);
                let off = self.fx.b.ins().imul_imm_s(k, el.size as i64);
                let at = self.fx.b.ins().iadd(d, off);
                let v = match el.repr {
                    Repr::Mem => {
                        let tmp = self.temp_of(&el);
                        self.fx.copy(tmp, at, &el);
                        Val::Mem(tmp)
                    }
                    _ => self.load_val(e, at),
                };
                self.rc_val(e, v, true);
                v
            }
            ListSet | ListInsert => {
                let lt = self.arg_ty(&args[0]);
                let e = self.elem_ty(lt);
                let cur = self.arg_val(&args[0]).v();
                let n = self.list_len(cur);
                let k = self.arg_i64(&args[1]);
                if i == ListSet {
                    self.check_index(k, n);
                } else {
                    let bad = self.fx.b.ins().icmp(IntCC::UnsignedGreaterThan, k, n);
                    let z = self.fx.zero64();
                    self.fx.trap_if(self.be, bad, 3, [k, n, z], None);
                }
                let v = self.arg_val(&args[2]);
                let src = self.spill(e, v);
                let xs = self.arg_addr(&args[0]);
                let name = if i == ListSet {
                    "vow_list_set"
                } else {
                    "vow_list_insert"
                };
                self.fx.rt(self.be, name, &[xs, k, src]);
                Val::Zst
            }
            ListPush => {
                let lt = self.arg_ty(&args[0]);
                let e = self.elem_ty(lt);
                let v = self.arg_val(&args[1]);
                let src = self.spill(e, v);
                let xs = self.arg_addr(&args[0]);
                self.fx.rt(self.be, "vow_list_push", &[xs, src]);
                Val::Zst
            }
            ListPop | ListRemove => {
                let lt = self.arg_ty(&args[0]);
                let e = self.elem_ty(lt);
                let el = self.layout(e);
                let cur = self.arg_val(&args[0]).v();
                let n = self.list_len(cur);
                let dst = self.temp_of(&el);
                if i == ListPop {
                    let empty = self.fx.b.ins().icmp_imm_s(IntCC::Equal, n, 0);
                    let z = self.fx.zero64();
                    self.fx.trap_if(self.be, empty, 3, [z, z, z], None);
                    let xs = self.arg_addr(&args[0]);
                    self.fx.rt(self.be, "vow_list_pop", &[xs, dst]);
                } else {
                    let k = self.arg_i64(&args[1]);
                    self.check_index(k, n);
                    let xs = self.arg_addr(&args[0]);
                    self.fx.rt(self.be, "vow_list_remove", &[xs, k, dst]);
                }
                self.load_val(e, dst)
            }
            ListSlice => {
                let c = self.arg_val(&args[0]).v();
                let n = self.list_len(c);
                let s = self.arg_i64(&args[1]);
                let e = self.arg_i64(&args[2]);
                self.check_slice(s, e, n);
                Val::Scalar(self.fx.rt(self.be, "vow_list_slice", &[c, s, e])[0])
            }
            ListTruncate => {
                let k = self.arg_i64(&args[1]);
                let zero = self.fx.zero64();
                let neg = self.fx.b.ins().icmp_imm_s(IntCC::SignedLessThan, k, 0);
                let k = self.fx.b.ins().select(neg, zero, k);
                let xs = self.arg_addr(&args[0]);
                self.fx.rt(self.be, "vow_list_truncate", &[xs, k]);
                Val::Zst
            }
            TryListSum => Val::Scalar(self.fx.iconst(types::I8, 0)),
            ListSortInteger(kind) => {
                let xs = self.arg_addr(&args[0]);
                self.fx
                    .rt(self.be, vow_ir::ir::integer_sort_symbol(kind), &[xs]);
                Val::Zst
            }
            ListSwap => {
                let cur = self.arg_val(&args[0]).v();
                let n = self.list_len(cur);
                let x = self.arg_i64(&args[1]);
                let y = self.arg_i64(&args[2]);
                self.check_index(x, n);
                self.check_index(y, n);
                let xs = self.arg_addr(&args[0]);
                self.fx.rt(self.be, "vow_list_swap", &[xs, x, y]);
                Val::Zst
            }
            BoxUnique => {
                let bt = self.arg_ty(&args[0]);
                let inner = match self.ty(bt) {
                    Type::Box(x) => *x,
                    _ => return Ok(Val::Zst),
                };
                let a = self.arg_addr(&args[0]);
                let c = self.fx.load(PTR, a, 0);
                let g = self.be.unique_glue(inner);
                let n = self.fx.call(self.be, g, &[c])[0];
                self.fx.store(n, a, 0);
                Val::Zst
            }
            BoxNew => {
                let inner = self.arg_ty(&args[0]);
                let l = self.layout(inner);
                let desc = self.be.descriptor(inner);
                let d = self.fx.data_addr(self.be, desc);
                let size = self.fx.iconst(i64t, l.size as i64);
                let v = self.arg_val(&args[0]);
                let cell = self.fx.rt(self.be, "vow_rt_alloc", &[d, size])[0];
                let at = self.fx.offset(cell, 16);
                self.store_val(inner, at, v);
                Val::Scalar(cell)
            }
            BoxGet => {
                let bt = self.arg_ty(&args[0]);
                let inner = match self.ty(bt) {
                    Type::Box(x) => *x,
                    _ => bt,
                };
                let c = self.arg_val(&args[0]).v();
                let at = self.fx.offset(c, 16);
                let el = self.layout(inner);
                let v = match el.repr {
                    Repr::Mem => {
                        let tmp = self.temp_of(&el);
                        self.fx.copy(tmp, at, &el);
                        Val::Mem(tmp)
                    }
                    _ => self.load_val(inner, at),
                };
                self.rc_val(inner, v, true);
                v
            }
            Cast => self.arg_val(&args[0]),
            StrAppendInt => {
                let (p, len) = self.str_parts(&args[0]);
                let x = self.arg_val(&args[1]).v();
                let unsigned = self.arg_val(&args[2]).v();
                self.str_out("vow_str_append_int", vec![p, len, x, unsigned], t)
            }
            IntToStr => {
                let x = self.arg_val(&args[0]).v();
                let unsigned = self.arg_val(&args[1]).v();
                self.str_out("vow_int_to_str", vec![x, unsigned], t)
            }
            FloatBits => {
                let ft = self.arg_ty(&args[0]);
                let x = self.arg_val(&args[0]).v();
                let narrow = matches!(self.ty(ft), Type::Float { bits: 32 });
                let ty = if narrow { types::I32 } else { types::I64 };
                let bits =
                    self.fx
                        .b
                        .ins()
                        .bitcast(ty, cranelift_codegen::ir::MemFlagsData::new(), x);
                Val::Scalar(if narrow {
                    self.fx.b.ins().sextend(types::I64, bits)
                } else {
                    bits
                })
            }
            FloatToStr => {
                let ft = self.arg_ty(&args[0]);
                let x = self.arg_val(&args[0]).v();
                let is32 = matches!(self.ty(ft), Type::Float { bits: 32 });
                let x = if is32 {
                    self.fx.b.ins().fpromote(types::F64, x)
                } else {
                    x
                };
                let k = self.fx.iconst(types::I8, is32 as i64);
                self.str_out("vow_float_to_str", vec![x, k], t)
            }
            FloatFixed => {
                let x = self.float_arg(&args[0]);
                let d = self.arg_i64(&args[1]);
                self.str_out("vow_float_fixed", vec![x, d], t)
            }
            StrToFloat | StrIsFloat => {
                let (p, n) = self.str_parts(&args[0]);
                let ok = self.temp_of(&Layout {
                    size: 1,
                    align: 1,
                    repr: Repr::Scalar(types::I8),
                    fields: Vec::new(),
                    variants: Vec::new(),
                });
                let r = self.fx.rt(self.be, "vow_str_to_float", &[p, n, ok])[0];
                if i == StrIsFloat {
                    Val::Scalar(self.fx.load(types::I8, ok, 0))
                } else {
                    Val::Scalar(self.float_to(r, t))
                }
            }
            Convert | Wrap => {
                let from = self.arg_ty(&args[0]);
                let v = self.arg_val(&args[0]).v();
                Val::Scalar(self.convert(i == Wrap, from, t, v))
            }
            FloatMath(op) => {
                let x = self.float_arg(&args[0]);
                let y = if args.len() > 1 {
                    self.float_arg(&args[1])
                } else {
                    self.fx.b.ins().f64const(0.0)
                };
                use FloatFn::*;
                let ins = self.fx.b.ins();
                let r = match op {
                    Sqrt => ins.sqrt(x),
                    Floor => ins.floor(x),
                    Ceil => ins.ceil(x),
                    Trunc => ins.trunc(x),
                    Abs => ins.fabs(x),
                    _ => {
                        let k = self.fx.iconst(types::I32, op.runtime_index() as i64);
                        self.fx.rt(self.be, "vow_float_math", &[k, x, y])[0]
                    }
                };
                Val::Scalar(self.float_to(r, t))
            }
            Write | WriteBytes => {
                let fd = self.arg_i64(&args[0]);
                let fd = self.fx.b.ins().ireduce(types::I32, fd);
                let (p, n) = if i == WriteBytes {
                    let cell = self.arg_val(&args[1]).v();
                    (self.list_data(cell), self.list_len(cell))
                } else {
                    self.str_parts(&args[1])
                };
                self.fx.rt(self.be, "vow_io_write", &[fd, p, n]);
                Val::Zst
            }
            ReadStdinLine => self.str_out("vow_read_stdin_line", vec![], t),
            ReadStdin => self.str_out("vow_read_stdin_all", vec![], t),
            EnvArgCount => Val::Scalar(self.fx.rt(self.be, "vow_program_arg_count", &[])[0]),
            FsBytes => {
                let op = self.arg_i64(&args[0]);
                let (p, n) = self.str_parts(&args[1]);
                let input = self.arg_val(&args[2]).v();
                let out = self.temp(t);
                self.fx.rt(self.be, "vow_fs_bytes", &[op, p, n, input, out]);
                Val::Mem(out)
            }
            FsText => {
                let op = self.arg_i64(&args[0]);
                let (p, n) = self.str_parts(&args[1]);
                let (data, len) = self.str_parts(&args[2]);
                let out = self.temp(t);
                self.fx
                    .rt(self.be, "vow_fs_text", &[op, p, n, data, len, out]);
                Val::Mem(out)
            }
            EnvArg => {
                let i = self.arg_i64(&args[0]);
                self.str_out("vow_program_arg", vec![i], t)
            }
            Panic => {
                let (p, n) = self.str_parts(&args[0]);
                let z = self.fx.zero64();
                self.fx.trap(self.be, 0, z, z, z, (p, n));
                Val::Zst
            }
            Exit => {
                let c = self.arg_i64(&args[0]);
                let c = self.fx.b.ins().ireduce(types::I32, c);
                let code = self.fx.rt(self.be, "vow_rt_finish", &[c])[0];
                self.fx.rt(self.be, "vow_proc_exit", &[code]);
                self.fx
                    .b
                    .ins()
                    .trap(cranelift_codegen::ir::TrapCode::unwrap_user(2));
                let next = self.fx.b.create_block();
                self.fx.b.switch_to_block(next);
                Val::Zst
            }
            LiveCells => {
                let n = self.fx.rt(self.be, "vow_rt_live_cells", &[])[0];
                Val::Scalar(self.int_to(n, t))
            }
        })
    }

    /// A numeric argument as an f64.
    fn float_arg(&mut self, a: &Arg) -> Value {
        let t = self.arg_ty(a);
        let v = self.arg_val(a).v();
        match self.ty(t).clone() {
            Type::Float { bits: 32 } => self.fx.b.ins().fpromote(types::F64, v),
            Type::Float { .. } => v,
            Type::Int { bits, signed } => {
                let v = if bits < 64 {
                    if signed {
                        self.fx.b.ins().sextend(types::I64, v)
                    } else {
                        self.fx.b.ins().uextend(types::I64, v)
                    }
                } else {
                    v
                };
                if signed {
                    self.fx.b.ins().fcvt_from_sint(types::F64, v)
                } else {
                    self.fx.b.ins().fcvt_from_uint(types::F64, v)
                }
            }
            _ => v,
        }
    }

    /// An f64 result as a value of float type `t`.
    fn float_to(&mut self, r: Value, t: TyId) -> Value {
        match self.ty(t) {
            Type::Float { bits: 32 } => self.fx.b.ins().fdemote(types::F32, r),
            _ => r,
        }
    }

    fn convert(&mut self, wrap: bool, from: TyId, to: TyId, v: Value) -> Value {
        let ft = self.ty(from).clone();
        let tt = self.ty(to).clone();
        let to_ct = match self.layout(to).repr {
            Repr::Scalar(ct) => ct,
            _ => return v,
        };
        match (ft, tt) {
            (
                Type::Int {
                    bits: fb,
                    signed: fs,
                },
                Type::Int {
                    bits: tb,
                    signed: ts,
                },
            ) => {
                if !wrap {
                    self.check_int_range(v, fb, fs, tb, ts, to);
                }
                self.resize(v, fs, to_ct)
            }
            (Type::Bool, Type::Int { .. }) => self.resize(v, false, to_ct),
            (Type::Int { signed, .. }, Type::Float { .. }) => {
                let v = self.resize(v, signed, types::I64);
                if signed {
                    self.fx.b.ins().fcvt_from_sint(to_ct, v)
                } else {
                    self.fx.b.ins().fcvt_from_uint(to_ct, v)
                }
            }
            (Type::Float { bits: fb }, Type::Float { bits: tb }) => {
                if fb == tb {
                    v
                } else if tb == 32 {
                    self.fx.b.ins().fdemote(types::F32, v)
                } else {
                    self.fx.b.ins().fpromote(types::F64, v)
                }
            }
            (
                Type::Float { bits: fb },
                Type::Int {
                    bits: tb,
                    signed: ts,
                },
            ) => {
                let x = if fb == 32 {
                    self.fx.b.ins().fpromote(types::F64, v)
                } else {
                    v
                };
                let t = self.fx.b.ins().trunc(x);
                let (lo, hi_excl) = if ts {
                    (-(2f64.powi(tb as i32 - 1)), 2f64.powi(tb as i32 - 1))
                } else {
                    (0.0, 2f64.powi(tb as i32))
                };
                let lo = self.fx.b.ins().f64const(lo);
                let hi = self.fx.b.ins().f64const(hi_excl);
                // Fails on NaN as well: both comparisons are ordered.
                let ge = self.fx.b.ins().fcmp(FloatCC::GreaterThanOrEqual, t, lo);
                let lt = self.fx.b.ins().fcmp(FloatCC::LessThan, t, hi);
                let ok = self.fx.b.ins().band(ge, lt);
                let bad = self.fx.b.ins().icmp_imm_s(IntCC::Equal, ok, 0);
                let z = self.fx.zero64();
                let msg = self.name_msg(to);
                self.fx.trap_if(self.be, bad, 8, [z, z, z], Some(msg));
                let wide = if ts {
                    self.fx.b.ins().fcvt_to_sint_sat(types::I64, t)
                } else {
                    self.fx.b.ins().fcvt_to_uint_sat(types::I64, t)
                };
                self.resize(wide, ts, to_ct)
            }
            _ => v,
        }
    }

    /// Changes an integer's width, extending by the source's signedness.
    fn resize(&mut self, v: Value, signed: bool, to: types::Type) -> Value {
        let vt = self.fx.b.func.dfg.value_type(v);
        if to.bits() > vt.bits() {
            if signed {
                self.fx.b.ins().sextend(to, v)
            } else {
                self.fx.b.ins().uextend(to, v)
            }
        } else if to.bits() < vt.bits() {
            self.fx.b.ins().ireduce(to, v)
        } else {
            v
        }
    }

    /// Panics with "value out of range for T" unless the integer fits.
    fn check_int_range(&mut self, v: Value, fb: u8, fs: bool, tb: u8, ts: bool, to: TyId) {
        let mut bad: Option<Value> = None;
        let mut or = |s: &mut Self, c: Value| {
            bad = Some(match bad {
                Some(b) => s.fx.b.ins().bor(b, c),
                None => c,
            });
        };
        let max_u = |bits: u8| -> i64 {
            if bits >= 64 {
                -1
            } else {
                ((1u64 << bits) - 1) as i64
            }
        };
        if fs {
            if ts {
                if tb < fb {
                    let lo = -(1i64 << (tb - 1));
                    let hi = (1i64 << (tb - 1)) - 1;
                    let a = self.fx.b.ins().icmp_imm_s(IntCC::SignedLessThan, v, lo);
                    let b = self.fx.b.ins().icmp_imm_s(IntCC::SignedGreaterThan, v, hi);
                    or(self, a);
                    or(self, b);
                }
            } else {
                let a = self.fx.b.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                or(self, a);
                if tb < fb - 1 {
                    let b = self
                        .fx
                        .b
                        .ins()
                        .icmp_imm_u(IntCC::UnsignedGreaterThan, v, max_u(tb));
                    or(self, b);
                }
            }
        } else {
            let limit = if ts { tb - 1 } else { tb };
            if limit < fb {
                let b = self
                    .fx
                    .b
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedGreaterThan, v, max_u(limit));
                or(self, b);
            }
        }
        if let Some(bad) = bad {
            let z = self.fx.zero64();
            let msg = self.name_msg(to);
            self.fx.trap_if(self.be, bad, 7, [z, z, z], Some(msg));
        }
    }
}

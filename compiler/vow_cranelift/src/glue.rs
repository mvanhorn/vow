//! Generated helper functions and the code-building helpers shared with
//! [`crate::func`]: reference-count visitors, box uniquing, the trap
//! wrapper and the C `main`.

use crate::layout::{Layout, Repr, PTR};
use crate::Backend;
use cranelift_codegen::ir::{
    types, AbiParam, FuncRef, Function, GlobalValue, InstBuilder, MemFlagsData, Signature,
    TrapCode, Value,
};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch};
use cranelift_module::{DataId, FuncId as ClifFunc, Module};
use std::collections::HashMap;
use vow_ir::ir::{TyId, Type};

pub(crate) fn flags() -> MemFlagsData {
    MemFlagsData::trusted()
}

/// Adapt the scheduler callback ABI to the monomorphized Vow closure ABI.
pub(crate) fn scope_body(
    be: &mut Backend,
    ft: TyId,
    func: &mut Function,
    fbc: &mut FunctionBuilderContext,
) {
    let Type::Fn { ret, params } = be.p.types.get(ft) else {
        unreachable!()
    };
    let takes_scope = !params.is_empty();
    let repr = be.repr(*ret);
    let sig = be.fn_value_sig(ft);
    let mut fx = Fx::new(be, func, fbc);
    let entry = fx.b.create_block();
    fx.b.append_block_params_for_function_params(entry);
    fx.b.switch_to_block(entry);
    let scope = fx.b.block_params(entry)[0];
    let closure = fx.b.block_params(entry)[1];
    let out = fx.b.block_params(entry)[2];
    let code = fx.load(PTR, closure, 0);
    let env = fx.load(PTR, closure, 8);
    let sr = fx.b.import_signature(sig);
    let args = [out, env, scope];
    let start = usize::from(repr != Repr::Mem);
    let args = &args[start..2 + usize::from(takes_scope)];
    let call = fx.b.ins().call_indirect(sr, code, args);
    if let Repr::Scalar(_) = repr {
        let value = fx.b.inst_results(call)[0];
        fx.store(value, out, 0);
    }
    fx.b.ins().return_(&[]);
    fx.b.seal_all_blocks();
    fx.finish();
}

/// A function under construction, with caches of imported references.
pub(crate) struct Fx<'a> {
    pub b: FunctionBuilder<'a>,
    refs: HashMap<ClifFunc, FuncRef>,
    datas: HashMap<DataId, GlobalValue>,
    pub config: TargetFrontendConfig,
}

impl<'a> Fx<'a> {
    pub fn new(be: &Backend, func: &'a mut Function, fbc: &'a mut FunctionBuilderContext) -> Self {
        // Source locations are stored relative to the function's first one;
        // a base of 0 keeps every location index representable (one below
        // a higher base would wrap to "no location").
        func.params
            .ensure_base_srcloc(cranelift_codegen::ir::SourceLoc::new(0));
        Fx {
            b: FunctionBuilder::new(func, fbc),
            refs: HashMap::new(),
            datas: HashMap::new(),
            config: be.module.isa().frontend_config(),
        }
    }

    pub fn finish(self) {
        let config = self.config;
        self.b.finalize(config);
    }

    pub fn fref(&mut self, be: &mut Backend, id: ClifFunc) -> FuncRef {
        if let Some(r) = self.refs.get(&id) {
            return *r;
        }
        let r = be.module.declare_func_in_func(id, self.b.func);
        self.refs.insert(id, r);
        r
    }

    pub fn call(&mut self, be: &mut Backend, id: ClifFunc, args: &[Value]) -> Vec<Value> {
        let r = self.fref(be, id);
        let inst = self.b.ins().call(r, args);
        self.b.inst_results(inst).to_vec()
    }

    pub fn rt(&mut self, be: &mut Backend, name: &'static str, args: &[Value]) -> Vec<Value> {
        let id = be.rt(name);
        self.call(be, id, args)
    }

    pub fn func_addr(&mut self, be: &mut Backend, id: ClifFunc) -> Value {
        let r = self.fref(be, id);
        self.b.ins().func_addr(PTR, r)
    }

    pub fn data_addr(&mut self, be: &mut Backend, id: DataId) -> Value {
        let gv = match self.datas.get(&id) {
            Some(g) => *g,
            None => {
                let g = be.module.declare_data_in_func(id, self.b.func);
                self.datas.insert(id, g);
                g
            }
        };
        self.b.ins().symbol_value(PTR, gv)
    }

    pub fn iconst(&mut self, ty: types::Type, v: i64) -> Value {
        let v = if ty.bits() < 64 {
            v & ((1i64 << ty.bits()) - 1)
        } else {
            v
        };
        self.b.ins().iconst(ty, v)
    }

    pub fn load(&mut self, ty: types::Type, addr: Value, off: u32) -> Value {
        self.b.ins().load(ty, flags(), addr, off as i32)
    }

    pub fn store(&mut self, v: Value, addr: Value, off: u32) {
        self.b.ins().store(flags(), v, addr, off as i32);
    }

    pub fn offset(&mut self, addr: Value, off: u32) -> Value {
        if off == 0 {
            addr
        } else {
            self.b.ins().iadd_imm_s(addr, off as i64)
        }
    }

    /// Copies `l.size` bytes; the ranges may overlap.
    pub fn copy(&mut self, dst: Value, src: Value, l: &Layout) {
        if l.size == 0 {
            return;
        }
        let a = l.align.min(8) as u8;
        self.b
            .emit_small_memory_copy(self.config, dst, src, l.size as u64, a, a, false, flags());
    }

    /// Runs `then` only when `v` is not null.
    pub fn if_nonnull(&mut self, v: Value, then: impl FnOnce(&mut Self)) {
        let yes = self.b.create_block();
        let done = self.b.create_block();
        self.b.ins().brif(v, yes, &[], done, &[]);
        self.b.switch_to_block(yes);
        then(self);
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
    }

    /// Calls `visit` (a function address) on each cell held by the value of
    /// type `t` at `addr`.
    pub fn visit_at(&mut self, be: &mut Backend, t: TyId, addr: Value, visit: Value) {
        if !be.managed(t) {
            return;
        }
        let sig = self.visit_sig();
        match be.p.types.get(t).clone() {
            Type::Str
            | Type::List(_)
            | Type::StrBuilder
            | Type::Task(_)
            | Type::Box(_)
            | Type::AnyBox => {
                let c = self.load(PTR, addr, 0);
                self.if_nonnull(c, |fx| {
                    fx.b.ins().call_indirect(sig, visit, &[c]);
                });
            }
            Type::Fn { .. } => {
                let c = self.load(PTR, addr, 8);
                self.if_nonnull(c, |fx| {
                    fx.b.ins().call_indirect(sig, visit, &[c]);
                });
            }
            _ => {
                let g = be.visit_glue(t);
                self.call(be, g, &[addr, visit]);
            }
        }
    }

    fn visit_sig(&mut self) -> cranelift_codegen::ir::SigRef {
        let mut s = Signature::new(self.config.default_call_conv);
        s.params.push(AbiParam::new(PTR));
        self.b.import_signature(s)
    }

    /// Duplicates or drops the cells held by the value at `addr`.
    pub fn rc_at(&mut self, be: &mut Backend, t: TyId, addr: Value, dup: bool) {
        if !be.managed(t) {
            return;
        }
        match be.p.types.get(t).clone() {
            Type::Str
            | Type::List(_)
            | Type::StrBuilder
            | Type::Task(_)
            | Type::Box(_)
            | Type::AnyBox => {
                let c = self.load(PTR, addr, 0);
                self.rc_cell(be, t, c, dup);
            }
            Type::Fn { .. } => {
                let c = self.load(PTR, addr, 8);
                self.rc_cell_nullable(be, c, dup);
            }
            _ => {
                let name = if dup { "vow_rt_dup" } else { "vow_rt_drop" };
                let id = be.rt(name);
                let f = self.func_addr(be, id);
                let g = be.visit_glue(t);
                self.call(be, g, &[addr, f]);
            }
        }
    }

    /// Duplicates or drops a scalar value of a managed type: one cell
    /// pointer.
    pub fn rc_cell(&mut self, be: &mut Backend, t: TyId, c: Value, dup: bool) {
        match be.p.types.get(t) {
            Type::List(_) | Type::StrBuilder => {
                let name = if dup { "vow_rt_dup" } else { "vow_rt_drop" };
                self.rt(be, name, &[c]);
            }
            _ => self.rc_cell_nullable(be, c, dup),
        }
    }

    fn rc_cell_nullable(&mut self, be: &mut Backend, c: Value, dup: bool) {
        let name = if dup { "vow_rt_dup" } else { "vow_rt_drop" };
        let id = be.rt(name);
        let r = self.fref(be, id);
        self.if_nonnull(c, |fx| {
            fx.b.ins().call(r, &[c]);
        });
    }

    /// Panics through the trap wrapper: `kind` and its operands (see
    /// `vow_rt_trap`). Leaves the builder in a fresh unreachable block.
    pub fn trap(
        &mut self,
        be: &mut Backend,
        kind: u32,
        a: Value,
        b: Value,
        c: Value,
        msg: (Value, Value),
    ) {
        let k = self.iconst(types::I32, kind as i64);
        let t = be.trap_func();
        self.call(be, t, &[k, a, b, c, msg.0, msg.1]);
        self.b.ins().trap(TrapCode::unwrap_user(1));
        let next = self.b.create_block();
        self.b.switch_to_block(next);
    }

    /// Panics with `kind` when `cond` is nonzero.
    pub fn trap_if(
        &mut self,
        be: &mut Backend,
        cond: Value,
        kind: u32,
        ops: [Value; 3],
        msg: Option<(Value, Value)>,
    ) {
        let fail = self.b.create_block();
        let ok = self.b.create_block();
        self.b.set_cold_block(fail);
        self.b.ins().brif(cond, fail, &[], ok, &[]);
        self.b.switch_to_block(fail);
        let msg = match msg {
            Some(m) => m,
            None => {
                let z = self.iconst(PTR, 0);
                (z, z)
            }
        };
        self.trap(be, kind, ops[0], ops[1], ops[2], msg);
        // The block `trap` left open is unreachable.
        self.b.ins().trap(TrapCode::unwrap_user(1));
        self.b.switch_to_block(ok);
    }

    pub fn zero64(&mut self) -> Value {
        self.iconst(types::I64, 0)
    }
}

fn layout(be: &mut Backend, t: TyId) -> Layout {
    be.layouts.get(&be.p.types, t)
}

/// `vow_visit_T(ptr, visit)`.
pub(crate) fn visit(
    be: &mut Backend,
    t: TyId,
    func: &mut Function,
    fbc: &mut FunctionBuilderContext,
) {
    let mut fx = Fx::new(be, func, fbc);
    let entry = fx.b.create_block();
    fx.b.append_block_params_for_function_params(entry);
    fx.b.switch_to_block(entry);
    let ps = fx.b.block_params(entry).to_vec();
    let (addr, v) = (ps[0], ps[1]);
    let l = layout(be, t);
    match be.p.types.get(t).clone() {
        Type::Struct { fields, .. } => {
            for (i, (_, ft)) in fields.iter().enumerate() {
                if be.managed(*ft) {
                    let a = fx.offset(addr, l.fields[i]);
                    fx.visit_at(be, *ft, a, v);
                }
            }
        }
        Type::Enum { variants, .. } => {
            let tag = fx.load(types::I32, addr, 0);
            let done = fx.b.create_block();
            let mut sw = Switch::new();
            let mut arms = Vec::new();
            for (vi, (_, fs)) in variants.iter().enumerate() {
                if fs.iter().any(|f| be.managed(*f)) {
                    let blk = fx.b.create_block();
                    sw.set_entry(vi as u128, blk);
                    arms.push((vi, blk));
                }
            }
            sw.emit(&mut fx.b, tag, done);
            for (vi, blk) in arms {
                fx.b.switch_to_block(blk);
                for (i, ft) in variants[vi].1.iter().enumerate() {
                    if be.managed(*ft) {
                        let a = fx.offset(addr, l.variants[vi][i]);
                        fx.visit_at(be, *ft, a, v);
                    }
                }
                fx.b.ins().jump(done, &[]);
            }
            fx.b.switch_to_block(done);
        }
        _ => fx.visit_at(be, t, addr, v),
    }
    fx.b.ins().return_(&[]);
    fx.b.seal_all_blocks();
    fx.finish();
}

/// `vow_unique_T(cell) -> cell`: the cell itself when it is unique (or
/// null), otherwise a copy holding new references, with the old one
/// released.
pub(crate) fn box_unique(
    be: &mut Backend,
    t: TyId,
    func: &mut Function,
    fbc: &mut FunctionBuilderContext,
) {
    let mut fx = Fx::new(be, func, fbc);
    let entry = fx.b.create_block();
    fx.b.append_block_params_for_function_params(entry);
    fx.b.switch_to_block(entry);
    let c = fx.b.block_params(entry)[0];
    let ret = fx.b.create_block();
    let check = fx.b.create_block();
    let copy = fx.b.create_block();
    fx.b.ins().brif(c, check, &[], ret, &[]);
    fx.b.switch_to_block(check);
    let u = fx.rt(be, "vow_rt_is_unique", &[c])[0];
    // A projected box can be passed to inout code that writes a new child.
    // Detach shared managed payloads before exposing that writable address.
    let u = if be.managed(t) {
        let shared = fx.rt(be, "vow_rt_is_shared", &[c])[0];
        fx.b.ins().band_not(u, shared)
    } else {
        u
    };
    fx.b.ins().brif(u, ret, &[], copy, &[]);
    fx.b.switch_to_block(copy);
    let l = layout(be, t);
    let desc = be.descriptor(t);
    let d = fx.data_addr(be, desc);
    let size = fx.iconst(types::I64, l.size as i64);
    let n = fx.rt(be, "vow_rt_alloc", &[d, size])[0];
    let dst = fx.offset(n, 16);
    let src = fx.offset(c, 16);
    fx.copy(dst, src, &l);
    fx.rc_at(be, t, dst, true);
    fx.rt(be, "vow_rt_drop", &[c]);
    fx.b.ins().return_(&[n]);
    fx.b.switch_to_block(ret);
    fx.b.ins().return_(&[c]);
    fx.b.seal_all_blocks();
    fx.finish();
}

/// `vow_trap(kind, a, b, c, msg, len)`: calls the runtime with this
/// function's frame pointer, so the walk starts at the panicking code.
pub(crate) fn trap_wrapper(
    be: &mut Backend,
    func: &mut Function,
    fbc: &mut FunctionBuilderContext,
) {
    let mut fx = Fx::new(be, func, fbc);
    let entry = fx.b.create_block();
    fx.b.append_block_params_for_function_params(entry);
    fx.b.switch_to_block(entry);
    let mut ps = fx.b.block_params(entry).to_vec();
    let fp = fx.b.ins().get_frame_pointer(PTR);
    ps.push(fp);
    fx.rt(be, "vow_rt_trap", &ps);
    fx.b.ins().trap(TrapCode::unwrap_user(1));
    fx.b.seal_all_blocks();
    fx.finish();
}

/// The C `main`: starts the runtime, runs `main` or the test the command
/// line names, releases the result and finishes.
pub(crate) fn main(
    be: &mut Backend,
    func: &mut Function,
    fbc: &mut FunctionBuilderContext,
) -> Result<(), String> {
    let mut fx = Fx::new(be, func, fbc);
    let entry = fx.b.create_block();
    fx.b.append_block_params_for_function_params(entry);
    fx.b.switch_to_block(entry);
    let ps = fx.b.block_params(entry).to_vec();
    fx.rt(be, "vow_rt_init", &[]);
    let table = be.table_id();
    let ta = fx.data_addr(be, table);
    fx.rt(be, "vow_rt_set_trace_table", &[ta]);
    let done = fx.b.create_block();
    let mut entries: Vec<(Option<u128>, vow_ir::ir::FuncId)> = Vec::new();
    for (i, (_, f)) in be.p.tests.iter().enumerate() {
        entries.push((Some(i as u128), *f));
    }
    if let Some(m) = be.p.main {
        entries.push((None, m));
    }
    let mut sw = Switch::new();
    let mut default = done;
    let mut arms = Vec::new();
    for (k, f) in &entries {
        let blk = fx.b.create_block();
        match k {
            Some(i) => sw.set_entry(*i, blk),
            None => default = blk,
        }
        arms.push((blk, *f));
    }
    if !be.p.tests.is_empty() {
        let idx = fx.rt(be, "vow_rt_test_index", &ps)[0];
        sw.emit(&mut fx.b, idx, default);
    } else {
        fx.b.ins().jump(default, &[]);
    }
    for (blk, f) in arms {
        fx.b.switch_to_block(blk);
        let id = be.ir_func(f)?;
        let ret = be.p.func(f).ret;
        let l = layout(be, ret);
        match l.repr {
            Repr::Mem => {
                let slot =
                    fx.b.create_sized_stack_slot(cranelift_codegen::ir::StackSlotData::new(
                        cranelift_codegen::ir::StackSlotKind::ExplicitSlot,
                        l.size,
                        l.align.trailing_zeros() as u8,
                    ));
                let a = fx.b.ins().stack_addr(PTR, slot, 0);
                fx.call(be, id, &[a]);
                fx.rc_at(be, ret, a, false);
            }
            Repr::Scalar(_) => {
                let r = fx.call(be, id, &[])[0];
                if be.managed(ret) {
                    fx.rc_cell(be, ret, r, false);
                }
            }
            Repr::Zst => {
                fx.call(be, id, &[]);
            }
        }
        fx.b.ins().jump(done, &[]);
    }
    fx.b.switch_to_block(done);
    let z = fx.iconst(types::I32, 0);
    let code = fx.rt(be, "vow_rt_finish", &[z])[0];
    fx.b.ins().return_(&[code]);
    fx.b.seal_all_blocks();
    fx.finish();
    Ok(())
}

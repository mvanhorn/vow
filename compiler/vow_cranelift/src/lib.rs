//! The Vow development backend: translates the IR to native code with
//! Cranelift and writes an object file (plan U14).
//!
//! Each IR function becomes one Cranelift function. Locals of scalar types
//! live in Cranelift variables; the rest live in stack slots and move by
//! copying bytes. Reference counting is explicit in the IR, so the backend
//! only turns `Dup` and `Drop` into calls on the cells a value holds, through
//! one generated visitor per type.
//!
//! Panics carry a Vow stack trace: every function keeps a frame pointer, and
//! the object embeds a table from code ranges to source locations that the
//! runtime reads while walking the frame chain (plan KTD5).

mod func;
mod glue;
pub mod layout;

use cranelift_codegen::ir::{types, AbiParam, Signature};
use cranelift_codegen::isa::{self, CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::FunctionBuilderContext;
use cranelift_module::{DataDescription, DataId, FuncId as ClifFunc, Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};
use layout::{Layouts, Repr, PTR};
use std::collections::HashMap;
use std::str::FromStr;
use vow_ir::ir::{FuncId, ParamMode, Program, TyId, Type};

/// What to build.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Target triple; the host when `None`.
    pub target: Option<String>,
    /// Optimize (a release build); otherwise compile fast.
    pub optimize: bool,
}

/// The triples the backend accepts for `--target` (plan KTD7).
pub const TARGETS: [&str; 8] = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-gnullvm",
    "aarch64-pc-windows-gnullvm",
];

/// The host's triple in the form `--target` takes.
pub fn host_triple() -> &'static str {
    match (std::env::consts::ARCH, std::env::consts::OS) {
        ("x86_64", "macos") => "x86_64-apple-darwin",
        ("aarch64", "macos") => "aarch64-apple-darwin",
        ("x86_64", "windows") => "x86_64-pc-windows-gnullvm",
        ("aarch64", "windows") => "aarch64-pc-windows-gnullvm",
        // Linux programs link statically against musl unless they bind a
        // system C library (spec 18.8).
        ("aarch64", _) => "aarch64-unknown-linux-musl",
        _ => "x86_64-unknown-linux-musl",
    }
}

fn make_isa(o: &Options) -> Result<OwnedTargetIsa, String> {
    let mut flags = settings::builder();
    let set = |f: &mut settings::Builder, k: &str, v: &str| {
        f.set(k, v)
            .map_err(|e| format!("cranelift setting {k}: {e}"))
    };
    set(
        &mut flags,
        "opt_level",
        if o.optimize { "speed" } else { "none" },
    )?;
    set(&mut flags, "preserve_frame_pointers", "true")?;
    set(&mut flags, "enable_probestack", "true")?;
    set(&mut flags, "probestack_strategy", "inline")?;
    let triple = o
        .target
        .clone()
        .unwrap_or_else(|| host_triple().to_string());
    // ELF and Mach-O executables are position independent; COFF has no GOT
    // and relocates absolute addresses instead.
    let pic = !triple.contains("windows");
    set(&mut flags, "is_pic", if pic { "true" } else { "false" })?;
    set(
        &mut flags,
        "enable_verifier",
        if cfg!(debug_assertions) {
            "true"
        } else {
            "false"
        },
    )?;
    let flags = settings::Flags::new(flags);
    // Cranelift knows the gnullvm environment as plain windows-gnu.
    let clif_triple = triple.replace("windows-gnullvm", "windows-gnu");
    let t = target_lexicon::Triple::from_str(&clif_triple)
        .map_err(|e| format!("unknown target `{triple}`: {e}"))?;
    let b = isa::lookup(t).map_err(|e| format!("unsupported target `{triple}`: {e}"))?;
    b.finish(flags)
        .map_err(|e| format!("target `{triple}`: {e}"))
}

/// Compiles a program to an object file.
pub fn compile(p: &Program, o: &Options) -> Result<Vec<u8>, String> {
    let isa = make_isa(o)?;
    let builder = ObjectBuilder::new(isa, "vow", cranelift_module::default_libcall_names())
        .map_err(|e| e.to_string())?;
    let module = ObjectModule::new(builder);
    let mut be = Backend::new(p, module);
    be.declare_funcs()?;
    let mut ctx = be.module.make_context();
    let mut fbc = FunctionBuilderContext::new();
    for (i, f) in p.funcs.iter().enumerate() {
        if f.blocks.is_empty() {
            continue;
        }
        be.define_ir_func(FuncId(i as u32), &mut ctx, &mut fbc)?;
        be.define_pending(&mut ctx, &mut fbc)?;
    }
    be.define_trap_wrapper(&mut ctx, &mut fbc)?;
    be.define_main(&mut ctx, &mut fbc)?;
    be.define_pending(&mut ctx, &mut fbc)?;
    be.define_trace_table()?;
    let product = be.module.finish();
    product.emit().map_err(|e| e.to_string())
}

/// Glue functions generated on demand.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Glue {
    /// `visit_T(ptr, visit)`: calls `visit` on each cell a value holds.
    Visit(TyId),
    /// `unique_T(cell) -> cell`: a box of `T` made unique.
    BoxUnique(TyId),
}

pub(crate) struct Backend<'p> {
    pub p: &'p Program,
    pub module: ObjectModule,
    pub layouts: Layouts,
    pub call_conv: CallConv,
    funcs: Vec<Option<ClifFunc>>,
    runtime: HashMap<&'static str, ClifFunc>,
    glue: HashMap<Glue, ClifFunc>,
    pending: Vec<Glue>,
    descriptors: HashMap<TyId, DataId>,
    strings: HashMap<u32, DataId>,
    zero_byte: Option<DataId>,
    stack_limit: Option<DataId>,
    trap: Option<ClifFunc>,
    /// Code ranges and their location indexes, per function.
    ranges: Vec<(ClifFunc, u32, u32, u32)>,
    data_count: usize,
}

impl<'p> Backend<'p> {
    fn new(p: &'p Program, module: ObjectModule) -> Self {
        let call_conv = module.isa().default_call_conv();
        Backend {
            p,
            module,
            layouts: Layouts::default(),
            call_conv,
            funcs: Vec::new(),
            runtime: HashMap::new(),
            glue: HashMap::new(),
            pending: Vec::new(),
            descriptors: HashMap::new(),
            strings: HashMap::new(),
            zero_byte: None,
            stack_limit: None,
            trap: None,
            ranges: Vec::new(),
            data_count: 0,
        }
    }

    pub fn repr(&mut self, t: TyId) -> Repr {
        self.layouts.get(&self.p.types, t).repr
    }

    pub fn managed(&self, t: TyId) -> bool {
        self.p.types.managed(t)
    }

    /// The signature of an IR function: inout parameters and values kept
    /// in memory pass by address; a result kept in memory is written
    /// through a pointer passed first.
    pub fn ir_sig(&mut self, params: &[(TyId, bool)], ret: TyId) -> Signature {
        let mut s = Signature::new(self.call_conv);
        if self.repr(ret) == Repr::Mem {
            s.params.push(AbiParam::new(PTR));
        }
        for (t, inout) in params {
            if *inout {
                s.params.push(AbiParam::new(PTR));
                continue;
            }
            match self.repr(*t) {
                Repr::Zst => {}
                Repr::Scalar(ct) => s.params.push(AbiParam::new(ct)),
                Repr::Mem => s.params.push(AbiParam::new(PTR)),
            }
        }
        if let Repr::Scalar(ct) = self.repr(ret) {
            s.returns.push(AbiParam::new(ct));
        }
        s
    }

    pub fn func_params(&self, f: FuncId) -> Vec<(TyId, bool)> {
        let func = self.p.func(f);
        func.params
            .iter()
            .map(|(l, m)| (func.local_ty(*l), *m == ParamMode::Inout))
            .collect()
    }

    /// The signature for calling a function value of type `t`: the
    /// environment comes first.
    pub fn fn_value_sig(&mut self, t: TyId) -> Signature {
        let Type::Fn { params, ret } = self.p.types.get(t).clone() else {
            return Signature::new(self.call_conv);
        };
        let mut ps = vec![(TyId(u32::MAX), false)];
        ps.extend(params);
        self.ir_sig_env(&ps, ret)
    }

    /// Like [`Self::ir_sig`], with a pointer-sized first parameter standing
    /// for the environment (marked by an invalid type id).
    fn ir_sig_env(&mut self, params: &[(TyId, bool)], ret: TyId) -> Signature {
        let mut s = Signature::new(self.call_conv);
        if self.repr(ret) == Repr::Mem {
            s.params.push(AbiParam::new(PTR));
        }
        for (t, inout) in params {
            if t.0 == u32::MAX || *inout {
                s.params.push(AbiParam::new(PTR));
                continue;
            }
            match self.repr(*t) {
                Repr::Zst => {}
                Repr::Scalar(ct) => s.params.push(AbiParam::new(ct)),
                Repr::Mem => s.params.push(AbiParam::new(PTR)),
            }
        }
        if let Repr::Scalar(ct) = self.repr(ret) {
            s.returns.push(AbiParam::new(ct));
        }
        s
    }

    fn declare_funcs(&mut self) -> Result<(), String> {
        for i in 0..self.p.funcs.len() {
            let f = &self.p.funcs[i];
            if f.blocks.is_empty() {
                self.funcs.push(None);
                continue;
            }
            let params = self.func_params(FuncId(i as u32));
            let sig = self.ir_sig(&params, f.ret);
            let id = self
                .module
                .declare_function(&format!("vow_f{i}"), Linkage::Local, &sig)
                .map_err(|e| e.to_string())?;
            self.funcs.push(Some(id));
        }
        Ok(())
    }

    pub fn ir_func(&self, f: FuncId) -> Result<ClifFunc, String> {
        self.funcs
            .get(f.0 as usize)
            .copied()
            .flatten()
            .ok_or_else(|| format!("call of `{}`, which has no body", self.p.func(f).name))
    }

    /// A runtime function by name, declared on first use.
    pub fn rt(&mut self, name: &'static str) -> ClifFunc {
        if let Some(id) = self.runtime.get(name) {
            return *id;
        }
        let (ps, rs) = runtime_sig(name);
        let mut s = Signature::new(self.call_conv);
        for p in ps {
            s.params.push(abi(*p));
        }
        for r in rs {
            s.returns.push(abi(*r));
        }
        let id = self
            .module
            .declare_function(name, Linkage::Import, &s)
            .expect("runtime function declaration");
        self.runtime.insert(name, id);
        id
    }

    /// The visitor of a managed type.
    fn glue_func(&mut self, g: Glue) -> ClifFunc {
        if let Some(id) = self.glue.get(&g) {
            return *id;
        }
        let mut s = Signature::new(self.call_conv);
        let name = match g {
            Glue::Visit(t) => {
                s.params.push(AbiParam::new(PTR));
                s.params.push(AbiParam::new(PTR));
                format!("vow_visit_{}", t.0)
            }
            Glue::BoxUnique(t) => {
                s.params.push(AbiParam::new(PTR));
                s.returns.push(AbiParam::new(PTR));
                format!("vow_unique_{}", t.0)
            }
        };
        let id = self
            .module
            .declare_function(&name, Linkage::Local, &s)
            .expect("glue declaration");
        self.glue.insert(g, id);
        self.pending.push(g);
        id
    }

    pub fn visit_glue(&mut self, t: TyId) -> ClifFunc {
        self.glue_func(Glue::Visit(t))
    }

    pub fn unique_glue(&mut self, t: TyId) -> ClifFunc {
        self.glue_func(Glue::BoxUnique(t))
    }

    /// The cell descriptor for boxes of `t`.
    pub fn descriptor(&mut self, t: TyId) -> DataId {
        if let Some(d) = self.descriptors.get(&t) {
            return *d;
        }
        let id = self
            .module
            .declare_data(&format!("vow_desc_{}", t.0), Linkage::Local, false, false)
            .expect("descriptor declaration");
        let mut d = DataDescription::new();
        // Explicit bytes: a relocation in zero-filled data crashes ld64.
        d.define(vec![0u8; 16].into_boxed_slice());
        d.set_align(8);
        if self.managed(t) {
            let v = self.visit_glue(t);
            let fr = self.module.declare_func_in_data(v, &mut d);
            d.write_function_addr(0, fr);
        }
        self.module
            .define_data(id, &d)
            .expect("descriptor definition");
        self.descriptors.insert(t, id);
        id
    }

    /// A single read-only zero byte, a safe load target when no real
    /// byte is in range (an empty string's data pointer may be null).
    pub fn zero_byte(&mut self) -> DataId {
        if let Some(d) = self.zero_byte {
            return d;
        }
        let id = self.data(vec![0], 1);
        self.zero_byte = Some(id);
        id
    }

    /// The runtime's `vow_rt_stack_limit`, the lowest stack address a
    /// function may start at.
    pub fn stack_limit(&mut self) -> DataId {
        if let Some(d) = self.stack_limit {
            return d;
        }
        let id = self
            .module
            .declare_data("vow_rt_stack_limit", Linkage::Import, true, false)
            .expect("stack limit declaration");
        self.stack_limit = Some(id);
        id
    }

    /// The bytes of string constant `i`.
    pub fn string(&mut self, i: u32) -> DataId {
        if let Some(d) = self.strings.get(&i) {
            return *d;
        }
        let bytes = self.p.strings[i as usize].clone();
        let id = self.data(bytes, 1);
        self.strings.insert(i, id);
        id
    }

    /// A new read-only data object.
    pub fn data(&mut self, bytes: Vec<u8>, align: u64) -> DataId {
        self.data_count += 1;
        let id = self
            .module
            .declare_data(
                &format!("vow_d{}", self.data_count),
                Linkage::Local,
                false,
                false,
            )
            .expect("data declaration");
        let mut d = DataDescription::new();
        let mut b = bytes;
        if b.is_empty() {
            b.push(0);
        }
        d.define(b.into_boxed_slice());
        d.set_align(align);
        self.module.define_data(id, &d).expect("data definition");
        id
    }

    fn define_ir_func(
        &mut self,
        f: FuncId,
        ctx: &mut Context,
        fbc: &mut FunctionBuilderContext,
    ) -> Result<(), String> {
        let id = self.ir_func(f)?;
        ctx.clear();
        ctx.func.signature = self
            .module
            .declarations()
            .get_function_decl(id)
            .signature
            .clone();
        func::translate(self, f, &mut ctx.func, fbc)?;
        if std::env::var_os("VOW_DUMP_CLIF").is_some() {
            eprintln!("; {}\n{}", self.p.func(f).name, ctx.func.display());
        }
        self.define(id, ctx)
    }

    /// Compiles `ctx` as `id` and records its source ranges.
    pub fn define(&mut self, id: ClifFunc, ctx: &mut Context) -> Result<(), String> {
        self.module.define_function(id, ctx).map_err(|e| {
            let name = self
                .module
                .declarations()
                .get_function_decl(id)
                .name
                .clone();
            format!("cranelift: {name:?}: {e:?}")
        })?;
        let base = ctx.func.params.base_srcloc();
        let code = ctx.compiled_code().expect("compiled");
        let len = code.buffer.data().len() as u32;
        for s in code.buffer.get_srclocs_sorted() {
            let loc = if s.loc.is_rel() {
                s.loc.as_rel().expand(base)
            } else {
                s.loc.as_abs()
            };
            if !loc.is_default() && loc.bits() != 0 {
                self.ranges.push((id, s.start, s.end, loc.bits()));
            }
        }
        // Everything else in the function maps to "no location", so the
        // walk goes on through frames without a user location.
        self.ranges.push((id, 0, len, 0));
        Ok(())
    }

    fn define_pending(
        &mut self,
        ctx: &mut Context,
        fbc: &mut FunctionBuilderContext,
    ) -> Result<(), String> {
        while let Some(g) = self.pending.pop() {
            let id = self.glue[&g];
            ctx.clear();
            ctx.func.signature = self
                .module
                .declarations()
                .get_function_decl(id)
                .signature
                .clone();
            match g {
                Glue::Visit(t) => glue::visit(self, t, &mut ctx.func, fbc),
                Glue::BoxUnique(t) => glue::box_unique(self, t, &mut ctx.func, fbc),
            }
            self.define(id, ctx)?;
        }
        Ok(())
    }

    /// The function generated code calls to panic: it passes its own frame
    /// pointer, whose saved return address points into the panicking code.
    pub fn trap_func(&mut self) -> ClifFunc {
        if let Some(t) = self.trap {
            return t;
        }
        let mut s = Signature::new(self.call_conv);
        s.params.push(AbiParam::new(types::I32));
        for _ in 0..3 {
            s.params.push(AbiParam::new(types::I64));
        }
        s.params.push(AbiParam::new(PTR));
        s.params.push(AbiParam::new(types::I64));
        let id = self
            .module
            .declare_function("vow_trap", Linkage::Local, &s)
            .expect("trap declaration");
        self.trap = Some(id);
        id
    }

    fn define_trap_wrapper(
        &mut self,
        ctx: &mut Context,
        fbc: &mut FunctionBuilderContext,
    ) -> Result<(), String> {
        let id = self.trap_func();
        ctx.clear();
        ctx.func.signature = self
            .module
            .declarations()
            .get_function_decl(id)
            .signature
            .clone();
        glue::trap_wrapper(self, &mut ctx.func, fbc);
        self.define(id, ctx)
    }

    fn define_main(
        &mut self,
        ctx: &mut Context,
        fbc: &mut FunctionBuilderContext,
    ) -> Result<(), String> {
        let mut s = Signature::new(self.call_conv);
        s.params.push(AbiParam::new(types::I32));
        s.params.push(AbiParam::new(PTR));
        s.returns.push(AbiParam::new(types::I32));
        let id = self
            .module
            .declare_function("main", Linkage::Export, &s)
            .map_err(|e| e.to_string())?;
        ctx.clear();
        ctx.func.signature = s;
        glue::main(self, &mut ctx.func, fbc)?;
        self.define(id, ctx)
    }

    /// The table of code ranges and source locations for traces.
    fn define_trace_table(&mut self) -> Result<(), String> {
        let locs = &self.p.locs;
        let locs_id = self.locs_data(locs)?;
        // Ranges: function address and offsets.
        let ranges = std::mem::take(&mut self.ranges);
        let mut rbytes = vec![0u8; ranges.len().max(1) * 24];
        for (i, (_, s, e, l)) in ranges.iter().enumerate() {
            let b = i * 24;
            rbytes[b + 8..b + 12].copy_from_slice(&s.to_le_bytes());
            rbytes[b + 12..b + 16].copy_from_slice(&e.to_le_bytes());
            rbytes[b + 16..b + 20].copy_from_slice(&l.to_le_bytes());
        }
        let mut rd = DataDescription::new();
        rd.define(rbytes.into_boxed_slice());
        rd.set_align(8);
        for (i, (f, ..)) in ranges.iter().enumerate() {
            let fr = self.module.declare_func_in_data(*f, &mut rd);
            rd.write_function_addr((i * 24) as u32, fr);
        }
        let ranges_id = self
            .module
            .declare_data("vow_trace_ranges", Linkage::Local, false, false)
            .map_err(|e| e.to_string())?;
        self.module
            .define_data(ranges_id, &rd)
            .map_err(|e| e.to_string())?;
        // The table itself.
        let mut tbytes = vec![0u8; 32];
        tbytes[0..8].copy_from_slice(&(ranges.len() as u64).to_le_bytes());
        tbytes[16..24].copy_from_slice(&(locs.len() as u64).to_le_bytes());
        let mut td = DataDescription::new();
        td.define(tbytes.into_boxed_slice());
        td.set_align(8);
        let gr = self.module.declare_data_in_data(ranges_id, &mut td);
        let gl = self.module.declare_data_in_data(locs_id, &mut td);
        td.write_data_addr(8, gr, 0);
        td.write_data_addr(24, gl, 0);
        let table = self.table_id();
        self.module
            .define_data(table, &td)
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn locs_data(&mut self, locs: &[vow_ir::ir::Loc]) -> Result<DataId, String> {
        let n = locs.len().max(1);
        let mut bytes = vec![0u8; n * 32];
        for (i, l) in locs.iter().enumerate() {
            let b = i * 32;
            bytes[b + 8..b + 12].copy_from_slice(&(l.func.len() as u32).to_le_bytes());
            bytes[b + 12..b + 16].copy_from_slice(&l.line.to_le_bytes());
            bytes[b + 24..b + 28].copy_from_slice(&(l.file.len() as u32).to_le_bytes());
            bytes[b + 28..b + 32].copy_from_slice(&l.col.to_le_bytes());
        }
        // Locations carry byte lengths, so their names can share one string
        // table. Reserve byte zero for empty names in the unknown location.
        let mut pool = vec![0];
        let mut offsets = HashMap::from([("", 0i64)]);
        for name in locs.iter().flat_map(|l| [l.func.as_str(), l.file.as_str()]) {
            offsets.entry(name).or_insert_with(|| {
                let offset = pool.len() as i64;
                pool.extend_from_slice(name.as_bytes());
                offset
            });
        }
        let names = self.data(pool, 1);
        let mut d = DataDescription::new();
        d.define(bytes.into_boxed_slice());
        d.set_align(8);
        let base = self.module.declare_data_in_data(names, &mut d);
        for (i, l) in locs.iter().enumerate() {
            d.write_data_addr((i * 32) as u32, base, offsets[l.func.as_str()]);
            d.write_data_addr((i * 32 + 16) as u32, base, offsets[l.file.as_str()]);
        }
        let id = self
            .module
            .declare_data("vow_trace_locs", Linkage::Local, false, false)
            .map_err(|e| e.to_string())?;
        self.module.define_data(id, &d).map_err(|e| e.to_string())?;
        Ok(id)
    }

    /// The trace table's data object, declared on first use.
    pub fn table_id(&mut self) -> DataId {
        self.module
            .declare_data("vow_trace_table", Linkage::Local, false, false)
            .expect("trace table declaration")
    }
}

/// Runtime function parameter kinds.
#[derive(Clone, Copy)]
enum K {
    P,
    I8,
    I32,
    I64,
    F64,
}

fn abi(k: K) -> AbiParam {
    match k {
        K::P => AbiParam::new(PTR),
        K::I8 => AbiParam::new(types::I8).uext(),
        K::I32 => AbiParam::new(types::I32),
        K::I64 => AbiParam::new(types::I64),
        K::F64 => AbiParam::new(types::F64),
    }
}

fn runtime_sig(name: &str) -> (&'static [K], &'static [K]) {
    use K::*;
    match name {
        "vow_rt_init" => (&[], &[]),
        "vow_rt_set_args" => (&[I32, P], &[]),
        "vow_program_arg_count" => (&[], &[I64]),
        "vow_program_arg" => (&[I64, P], &[]),
        "vow_fs_text" => (&[I64, P, I64, P, I64, P], &[]),
        "vow_fs_bytes" => (&[I64, P, I64, P, P], &[]),
        "vow_rt_alloc" => (&[P, I64], &[P]),
        "vow_rt_dup" | "vow_rt_drop" => (&[P], &[]),
        "vow_rt_is_unique" => (&[P], &[I32]),
        "vow_rt_live_cells" => (&[], &[I64]),
        "vow_list_new" => (&[I64, I32, I32, P], &[P]),
        "vow_list_unique" => (&[P], &[]),
        name if name.starts_with("vow_list_sort_") => (&[P], &[]),
        "vow_list_push" | "vow_list_pop" => (&[P, P], &[]),
        "vow_list_set" | "vow_list_insert" | "vow_list_remove" => (&[P, I64, P], &[]),
        "vow_list_truncate" => (&[P, I64], &[]),
        "vow_list_swap" => (&[P, I64, I64], &[]),
        "vow_list_slice" => (&[P, I64, I64], &[P]),
        "vow_bytes_push" => (&[P, P, I64], &[]),
        "vow_str_cmp" => (&[P, I64, P, I64], &[I64]),
        "vow_str_eq" => (&[P, I64, P, I64], &[I8]),
        "vow_str_hash" => (&[P, I64, I64], &[I64]),
        "vow_str_value_bytes" => (&[P], &[P]),
        "vow_str_case" => (&[P, I64, I8, P], &[]),
        "vow_str_class" => (&[P, I64, I64], &[I8]),
        "vow_str_append_int" => (&[P, I64, I64, I8, P], &[]),
        "vow_int_to_str" => (&[I64, I8, P], &[]),
        "vow_builder_push_int" => (&[P, I64, I8], &[]),
        "vow_float_to_str" => (&[F64, I8, P], &[]),
        "vow_float_fixed" => (&[F64, I64, P], &[]),
        "vow_str_to_float" => (&[P, I64, P], &[F64]),
        "vow_float_math" => (&[I32, F64, F64], &[F64]),
        "vow_read_stdin_all" | "vow_read_stdin_line" => (&[P], &[]),
        "vow_rt_set_trace_table" => (&[P], &[]),
        "vow_rt_trap" => (&[I32, I64, I64, I64, P, I64, P], &[]),
        "vow_rt_finish" => (&[I32], &[I32]),
        "vow_rt_test_index" => (&[I32, P], &[I64]),
        "vow_io_write" => (&[I32, P, I64], &[I32]),
        "vow_proc_exit" => (&[I32], &[]),
        _ => panic!("unknown runtime function {name}"),
    }
}

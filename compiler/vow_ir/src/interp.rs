//! The reference interpreter: runs IR directly, with reference-counted cells
//! modeled explicitly so that the leak checker and copy counter work the same
//! way as in compiled code. It is the oracle the backends are tested against.

use std::io::{Cursor, Write as _};

use crate::ir::*;

/// A runtime value.
#[derive(Clone, Debug)]
pub enum V {
    Unit,
    Bool(bool),
    Int(i128),
    Float(f64),
    /// A string: a cell holding bytes, and a window into it.
    Str(usize, usize, usize),
    /// A list or string builder: a cell.
    List(usize),
    /// A box, or a closure environment (`None` when empty).
    Box(Option<usize>),
    /// A function value: code and environment.
    Fn(FuncId, Option<usize>),
    Code(FuncId),
    Struct(Vec<V>),
    Enum(u32, Vec<V>),
    /// An uninitialized local.
    Undef,
}

#[derive(Debug)]
enum CellData {
    Bytes(Vec<u8>),
    List(Vec<V>),
    Box(V),
}

#[derive(Debug)]
struct Cell {
    rc: i64,
    immortal: bool,
    data: CellData,
}

/// Why execution stopped early.
#[derive(Debug)]
pub enum Trap {
    Panic {
        msg: String,
        trace: Vec<u32>,
    },
    Exit(i32),
    /// An interpreter limitation or an IR invariant that does not hold.
    Internal(String),
}

pub struct Outcome {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub code: i32,
    /// Cells still allocated at exit.
    pub live_cells: usize,
    /// Copies made by copy on write.
    pub copies: usize,
}

/// Frames kept at each end of a long panic trace (spec 10.5).
const TRACE_KEEP: usize = 16;

/// Calls nested deeper than this panic with `stack overflow` (spec 10.4).
/// [`run_on_big_stack`] gives the interpreter the host stack it needs.
pub const MAX_DEPTH: usize = 100_000;

/// Host stack for running the interpreter at [`MAX_DEPTH`].
pub const STACK_BYTES: usize = 1 << 30;

/// Runs `f` on a thread with a stack deep enough for [`MAX_DEPTH`] calls.
pub fn run_on_big_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(STACK_BYTES)
            .spawn_scoped(s, f)
            .expect("spawning the interpreter thread")
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

pub struct Interp<'p> {
    p: &'p Program,
    heap: Vec<Option<Cell>>,
    free: Vec<usize>,
    statics: Vec<Option<usize>>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    stdin: Option<Cursor<Vec<u8>>>,
    argv: Vec<String>,
    /// Location of the current statement in each active frame.
    stack: Vec<u32>,
    pub copies: usize,
    live: usize,
    depth: usize,
    /// Write output straight through instead of buffering it.
    pub passthrough: bool,
    /// The type of the value the current statement produces.
    dest: TyId,
}

type R<T> = Result<T, Trap>;

fn panic<T>(msg: impl Into<String>) -> R<T> {
    Err(Trap::Panic {
        msg: msg.into(),
        trace: Vec::new(),
    })
}

fn internal<T>(msg: impl Into<String>) -> R<T> {
    Err(Trap::Internal(msg.into()))
}

impl<'p> Interp<'p> {
    pub fn new(p: &'p Program) -> Interp<'p> {
        Interp {
            p,
            heap: Vec::new(),
            free: Vec::new(),
            statics: vec![None; p.strings.len()],
            stdout: Vec::new(),
            stderr: Vec::new(),
            stdin: None,
            argv: Vec::new(),
            stack: Vec::new(),
            copies: 0,
            live: 0,
            depth: 0,
            passthrough: false,
            dest: TyId(0),
        }
    }

    pub fn with_stdin(mut self, input: Vec<u8>) -> Self {
        self.stdin = Some(Cursor::new(input));
        self
    }

    pub fn with_argv(mut self, argv: Vec<String>) -> Self {
        self.argv = argv;
        self
    }

    // ----- Cells -----

    fn alloc(&mut self, data: CellData) -> usize {
        self.live += 1;
        let c = Cell {
            rc: 1,
            immortal: false,
            data,
        };
        match self.free.pop() {
            Some(i) => {
                self.heap[i] = Some(c);
                i
            }
            None => {
                self.heap.push(Some(c));
                self.heap.len() - 1
            }
        }
    }

    fn cell(&self, c: usize) -> R<&Cell> {
        match self.heap.get(c).and_then(|x| x.as_ref()) {
            Some(x) => Ok(x),
            None => internal(format!("use of freed cell {c}")),
        }
    }

    fn cell_mut(&mut self, c: usize) -> R<&mut Cell> {
        match self.heap.get_mut(c).and_then(|x| x.as_mut()) {
            Some(x) => Ok(x),
            None => internal(format!("use of freed cell {c}")),
        }
    }

    fn inc(&mut self, c: usize) -> R<()> {
        let cell = self.cell_mut(c)?;
        if !cell.immortal {
            cell.rc += 1;
        }
        Ok(())
    }

    fn dec(&mut self, c: usize) -> R<()> {
        let cell = self.cell_mut(c)?;
        if cell.immortal {
            return Ok(());
        }
        cell.rc -= 1;
        if cell.rc > 0 {
            return Ok(());
        }
        if cell.rc < 0 {
            return internal(format!("cell {c} released twice"));
        }
        let cell = self.heap[c].take().expect("live cell");
        self.free.push(c);
        self.live -= 1;
        match cell.data {
            CellData::Bytes(_) => {}
            CellData::List(vs) => {
                for v in vs {
                    self.drop_value(v)?;
                }
            }
            CellData::Box(v) => self.drop_value(v)?,
        }
        Ok(())
    }

    fn rc(&self, c: usize) -> R<i64> {
        Ok(self.cell(c)?.rc)
    }

    pub fn dup_value(&mut self, v: &V) -> R<()> {
        match v {
            V::Str(c, ..) | V::List(c) | V::Box(Some(c)) | V::Fn(_, Some(c)) => self.inc(*c),
            V::Struct(vs) | V::Enum(_, vs) => {
                for x in vs {
                    self.dup_value(x)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn drop_value(&mut self, v: V) -> R<()> {
        match v {
            V::Str(c, ..) | V::List(c) | V::Box(Some(c)) | V::Fn(_, Some(c)) => self.dec(c),
            V::Struct(vs) | V::Enum(_, vs) => {
                for x in vs {
                    self.drop_value(x)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn static_str(&mut self, id: u32) -> V {
        let i = id as usize;
        let c = match self.statics[i] {
            Some(c) => c,
            None => {
                let bytes = self.p.strings[i].clone();
                let c = self.alloc(CellData::Bytes(bytes));
                self.live -= 1;
                let cell = self.heap[c].as_mut().expect("cell");
                cell.immortal = true;
                cell.rc = 0;
                self.statics[i] = Some(c);
                c
            }
        };
        let len = self.p.strings[i].len();
        V::Str(c, 0, len)
    }

    fn new_str(&mut self, bytes: Vec<u8>) -> V {
        let len = bytes.len();
        let c = self.alloc(CellData::Bytes(bytes));
        V::Str(c, 0, len)
    }

    fn str_bytes(&self, v: &V) -> R<&[u8]> {
        match v {
            V::Str(c, off, len) => match &self.cell(*c)?.data {
                CellData::Bytes(b) => Ok(&b[*off..*off + *len]),
                _ => internal("string cell without bytes"),
            },
            _ => internal(format!("not a string: {v:?}")),
        }
    }

    fn list_items(&self, c: usize) -> R<&Vec<V>> {
        match &self.cell(c)?.data {
            CellData::List(v) => Ok(v),
            _ => internal("not a list cell"),
        }
    }

    fn sb_bytes(&mut self, c: usize) -> R<&mut Vec<u8>> {
        match &mut self.cell_mut(c)?.data {
            CellData::Bytes(b) => Ok(b),
            _ => internal("not a builder cell"),
        }
    }

    /// Makes the list cell in `v` unique, copying it when shared.
    fn unique_list(&mut self, v: &mut V) -> R<usize> {
        let V::List(c) = v else {
            return internal(format!("not a list: {v:?}"));
        };
        let c = *c;
        if self.rc(c)? == 1 {
            return Ok(c);
        }
        self.copies += 1;
        let data = match &self.cell(c)?.data {
            CellData::List(items) => CellData::List(items.clone()),
            CellData::Bytes(b) => CellData::Bytes(b.clone()),
            CellData::Box(x) => CellData::Box(x.clone()),
        };
        // The copy holds new references to the elements.
        match &data {
            CellData::List(items) => {
                for x in items.clone() {
                    self.dup_value(&x)?;
                }
            }
            CellData::Box(x) => {
                let x = x.clone();
                self.dup_value(&x)?;
            }
            CellData::Bytes(_) => {}
        }
        let n = self.alloc(data);
        self.dec(c)?;
        *v = V::List(n);
        Ok(n)
    }

    fn list_mut(&mut self, c: usize) -> R<&mut Vec<V>> {
        match &mut self.cell_mut(c)?.data {
            CellData::List(v) => Ok(v),
            _ => internal("not a list cell"),
        }
    }

    // ----- Running -----

    /// Runs `main` and reports what happened.
    pub fn run_main(self) -> Result<Outcome, String> {
        let Some(main) = self.p.main else {
            return Err("the program has no main".into());
        };
        self.run_entry(main)
    }

    /// Runs a function taking no arguments as a whole program would run.
    pub fn run_entry(mut self, entry: FuncId) -> Result<Outcome, String> {
        let r = self.call(entry, Vec::new());
        let code = match r {
            Ok(v) => {
                self.drop_value(v).map_err(|e| format!("{e:?}"))?;
                0
            }
            Err(Trap::Exit(c)) => c,
            Err(Trap::Panic { msg, trace }) => {
                self.report_panic(&msg, &trace);
                101
            }
            Err(Trap::Internal(m)) => return Err(m),
        };
        self.flush();
        Ok(Outcome {
            stdout: self.stdout,
            stderr: self.stderr,
            code,
            live_cells: self.live,
            copies: self.copies,
        })
    }

    fn flush(&mut self) {
        if self.passthrough {
            let _ = std::io::stdout().write_all(&self.stdout);
            let _ = std::io::stdout().flush();
            let _ = std::io::stderr().write_all(&self.stderr);
            self.stdout.clear();
            self.stderr.clear();
        }
    }

    fn report_panic(&mut self, msg: &str, trace: &[u32]) {
        self.flush();
        let mut frames = Vec::new();
        for (i, l) in trace.iter().enumerate() {
            let loc = &self.p.locs[*l as usize];
            if loc.file == "<caller>" && i == 0 {
                // A precondition: blame the call site.
                continue;
            }
            if loc.line == 0 {
                continue;
            }
            frames.push(loc);
        }
        // A long trace keeps its innermost and outermost frames (spec 10.5).
        let n = frames.len();
        let mut s = format!("panic: {msg}\n");
        for (i, loc) in frames.iter().enumerate() {
            if n <= 2 * TRACE_KEEP || i < TRACE_KEEP || i >= n - TRACE_KEEP {
                s.push_str(&format!(
                    "  at {} ({}:{}:{})\n",
                    loc.func, loc.file, loc.line, loc.col
                ));
            } else if i == TRACE_KEEP {
                s.push_str("  ...\n");
            }
        }
        self.stderr.extend_from_slice(s.as_bytes());
        self.flush();
    }

    fn with_trace(&self, e: Trap) -> Trap {
        match e {
            Trap::Panic { msg, trace } if trace.is_empty() => Trap::Panic {
                msg,
                trace: self.stack.iter().rev().copied().collect(),
            },
            e => e,
        }
    }

    pub fn call(&mut self, f: FuncId, args: Vec<V>) -> R<V> {
        let (r, _) = self.call_inout(f, args)?;
        Ok(r)
    }

    /// Calls a function; returns the result and the final values of the
    /// `inout` parameters, in order.
    fn call_inout(&mut self, fid: FuncId, args: Vec<V>) -> R<(V, Vec<V>)> {
        let f = self.p.func(fid);
        if f.blocks.is_empty() {
            return internal(format!("call of `{}`, which has no body", f.name));
        }
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return panic("stack overflow");
        }
        let mut locals: Vec<V> = vec![V::Undef; f.locals.len()];
        if args.len() != f.params.len() {
            self.depth -= 1;
            return internal(format!(
                "`{}` takes {} arguments, given {}",
                f.name,
                f.params.len(),
                args.len()
            ));
        }
        for ((l, _), a) in f.params.iter().zip(args) {
            locals[l.0 as usize] = a;
        }
        self.stack.push(0);
        let r = self.exec(f, &mut locals);
        self.stack.pop();
        self.depth -= 1;
        let r = r?;
        let outs = f
            .params
            .iter()
            .filter(|(_, m)| *m != ParamMode::Owned)
            .map(|(l, _)| std::mem::replace(&mut locals[l.0 as usize], V::Undef))
            .collect();
        Ok((r, outs))
    }

    fn exec(&mut self, f: &'p Func, locals: &mut [V]) -> R<V> {
        let mut b = 0usize;
        loop {
            let block = &f.blocks[b];
            for s in &block.stmts {
                if let Some(top) = self.stack.last_mut() {
                    if s.loc != 0 {
                        *top = s.loc;
                    }
                }
                if let Err(e) = self.stmt(f, locals, &s.kind) {
                    return Err(self.with_trace(e));
                }
            }
            match &block.term {
                Terminator::Goto(t) => b = t.0 as usize,
                Terminator::If(c, t, e) => {
                    let v = self.operand(f, locals, c)?;
                    b = match v {
                        V::Bool(true) => t.0 as usize,
                        V::Bool(false) => e.0 as usize,
                        other => return internal(format!("if on {other:?}")),
                    };
                }
                Terminator::Switch(o, cases, d) => {
                    let v = self.operand(f, locals, o)?;
                    let k = match v {
                        V::Int(i) => i,
                        V::Bool(x) => x as i128,
                        other => return internal(format!("switch on {other:?}")),
                    };
                    b = cases.iter().find(|c| c.0 == k).map(|c| c.1).unwrap_or(*d).0 as usize;
                }
                Terminator::Return(o) => return self.operand(f, locals, o),
                Terminator::Unreachable => {
                    return internal(format!("reached unreachable code in `{}`", f.name))
                }
            }
        }
    }

    fn operand(&mut self, _f: &Func, locals: &mut [V], o: &Operand) -> R<V> {
        match o {
            Operand::Copy(l) => {
                let v = locals[l.0 as usize].clone();
                if matches!(v, V::Undef) {
                    return internal(format!("read of uninitialized _{}", l.0));
                }
                Ok(v)
            }
            Operand::Move(l) => {
                let v = std::mem::replace(&mut locals[l.0 as usize], V::Undef);
                if matches!(v, V::Undef) {
                    return internal(format!("move of uninitialized _{}", l.0));
                }
                Ok(v)
            }
            Operand::Const(c, _) => Ok(match c {
                Const::Unit => V::Unit,
                Const::Bool(b) => V::Bool(*b),
                Const::Int(i) => V::Int(*i),
                Const::Float(x) => V::Float(*x),
                Const::Str(id) => self.static_str(*id),
                Const::Code(f) => V::Code(*f),
            }),
        }
    }

    fn op_ty(&self, f: &Func, o: &Operand) -> TyId {
        match o {
            Operand::Copy(l) | Operand::Move(l) => f.local_ty(*l),
            Operand::Const(_, t) => *t,
        }
    }

    fn read_place(&self, locals: &[V], p: &Place) -> R<V> {
        let mut v = &locals[p.local.0 as usize];
        let boxed;
        for pr in &p.proj {
            match (pr, v) {
                (Proj::Field(i), V::Struct(fs)) => v = &fs[*i as usize],
                (Proj::VariantField(vi, i), V::Enum(t, fs)) if t == vi => v = &fs[*i as usize],
                (Proj::Deref, V::Box(Some(c))) => match &self.cell(*c)?.data {
                    CellData::Box(x) => {
                        boxed = x.clone();
                        v = &boxed;
                        // Continue from a copy of the payload.
                        let rest = p
                            .proj
                            .iter()
                            .skip_while(|x| !std::ptr::eq(*x, pr))
                            .skip(1)
                            .copied()
                            .collect::<Vec<_>>();
                        return self.read_from(v, &rest);
                    }
                    _ => return internal("deref of a non-box cell"),
                },
                (pr, v) => return internal(format!("bad projection {pr:?} of {v:?}")),
            }
        }
        Ok(v.clone())
    }

    fn read_from(&self, v: &V, proj: &[Proj]) -> R<V> {
        let tmp = [v.clone()];
        self.read_place(
            &tmp,
            &Place {
                local: LocalId(0),
                proj: proj.to_vec(),
            },
        )
    }

    fn place_mut<'v>(&mut self, root: &'v mut V, proj: &[Proj]) -> R<&'v mut V> {
        let mut v = root;
        for pr in proj {
            v = match (pr, v) {
                (Proj::Field(i), V::Struct(fs)) => &mut fs[*i as usize],
                (Proj::VariantField(_, i), V::Enum(_, fs)) => &mut fs[*i as usize],
                (pr, v) => return internal(format!("bad write projection {pr:?} of {v:?}")),
            };
        }
        Ok(v)
    }

    fn write_place(&mut self, locals: &mut [V], p: &Place, val: V) -> R<()> {
        // A write through a box needs the box to be unique.
        if let Some(pos) = p.proj.iter().position(|x| *x == Proj::Deref) {
            let (outer, inner) = p.proj.split_at(pos);
            let inner = &inner[1..];
            let mut root = std::mem::replace(&mut locals[p.local.0 as usize], V::Undef);
            let r = (|| {
                let slot = self.place_mut(&mut root, outer)?;
                let V::Box(Some(c)) = slot.clone() else {
                    return internal("deref write of a non-box");
                };
                let mut bv = V::List(c);
                let n = self.unique_list(&mut bv)?;
                let slot = self.place_mut(&mut root, outer)?;
                *slot = V::Box(Some(n));
                let mut payload = match &mut self.cell_mut(n)?.data {
                    CellData::Box(x) => std::mem::replace(x, V::Undef),
                    _ => return internal("deref write of a non-box cell"),
                };
                let target = self.place_mut(&mut payload, inner)?;
                *target = val;
                if let CellData::Box(x) = &mut self.cell_mut(n)?.data {
                    *x = payload;
                }
                Ok(())
            })();
            locals[p.local.0 as usize] = root;
            return r;
        }
        let slot = self.place_mut(&mut locals[p.local.0 as usize], &p.proj)?;
        *slot = val;
        Ok(())
    }

    fn take_place(&mut self, locals: &mut [V], p: &Place) -> R<V> {
        if p.proj.contains(&Proj::Deref) {
            let v = self.read_place(locals, p)?;
            return Ok(v);
        }
        let slot = self.place_mut(&mut locals[p.local.0 as usize], &p.proj)?;
        Ok(std::mem::replace(slot, V::Undef))
    }

    fn stmt(&mut self, f: &'p Func, locals: &mut [V], s: &StmtKind) -> R<()> {
        match s {
            StmtKind::Assign(p, rv) => {
                self.dest = place_ty(&self.p.types, f, p);
                let v = self.rvalue(f, locals, rv)?;
                if p.proj.is_empty() {
                    locals[p.local.0 as usize] = v;
                    Ok(())
                } else {
                    self.write_place(locals, p, v)
                }
            }
            StmtKind::Eval(rv) => {
                let v = self.rvalue(f, locals, rv)?;
                self.drop_value(v)
            }
            StmtKind::Dup(l) => {
                let v = locals[l.0 as usize].clone();
                self.dup_value(&v)
            }
            StmtKind::Drop(l) => {
                let v = std::mem::replace(&mut locals[l.0 as usize], V::Undef);
                self.drop_value(v)
            }
            StmtKind::DropPlace(p) => {
                if p.proj.contains(&Proj::Deref) {
                    // The old payload is released when the box is made
                    // unique and rewritten.
                    let v = self.read_place(locals, p)?;
                    return self.drop_value(v);
                }
                let v = self.take_place(locals, p)?;
                self.drop_value(v)
            }
            StmtKind::Forget(l) => {
                locals[l.0 as usize] = V::Undef;
                Ok(())
            }
        }
    }

    fn rvalue(&mut self, f: &'p Func, locals: &mut [V], rv: &Rvalue) -> R<V> {
        match rv {
            Rvalue::Use(o) => self.operand(f, locals, o),
            Rvalue::Read(p) => self.read_place(locals, p),
            Rvalue::BinOp(op, a, b) => {
                let t = self.op_ty(f, a);
                let x = self.operand(f, locals, a)?;
                let y = self.operand(f, locals, b)?;
                self.binop(*op, t, x, y)
            }
            Rvalue::UnOp(op, a) => {
                let t = self.op_ty(f, a);
                let x = self.operand(f, locals, a)?;
                match (op, x) {
                    (UnOp::Not, V::Bool(b)) => Ok(V::Bool(!b)),
                    (UnOp::Not, V::Int(i)) => self.fit(t, !i, true),
                    (UnOp::Neg, V::Int(i)) => self.fit(t, -i, false),
                    (UnOp::Neg, V::Float(x)) => Ok(V::Float(-x)),
                    (op, x) => internal(format!("{op:?} on {x:?}")),
                }
            }
            Rvalue::Struct(os) => {
                let mut vs = Vec::with_capacity(os.len());
                for o in os {
                    vs.push(self.operand(f, locals, o)?);
                }
                Ok(V::Struct(vs))
            }
            Rvalue::Variant(i, os) => {
                let mut vs = Vec::with_capacity(os.len());
                for o in os {
                    vs.push(self.operand(f, locals, o)?);
                }
                Ok(V::Enum(*i, vs))
            }
            Rvalue::Tag(p) => match self.read_place(locals, p)? {
                V::Enum(t, _) => Ok(V::Int(t as i128)),
                other => internal(format!("tag of {other:?}")),
            },
            Rvalue::Closure(fid, os) => {
                let mut vs = Vec::with_capacity(os.len());
                for o in os {
                    vs.push(self.operand(f, locals, o)?);
                }
                if vs.is_empty() {
                    Ok(V::Fn(*fid, None))
                } else {
                    let c = self.alloc(CellData::Box(V::Struct(vs)));
                    Ok(V::Fn(*fid, Some(c)))
                }
            }
            Rvalue::Call(callee, args) => self.call_rv(f, locals, callee, args),
        }
    }

    fn call_rv(&mut self, f: &'p Func, locals: &mut [V], callee: &Callee, args: &[Arg]) -> R<V> {
        let mut vals = Vec::with_capacity(args.len() + 1);
        if let Callee::Value(o) = callee {
            let fv = self.operand(f, locals, o)?;
            match fv {
                V::Fn(_, env) => vals.push(V::Box(env)),
                other => return internal(format!("call of {other:?}")),
            }
        }
        let mut inouts = Vec::new();
        for a in args {
            match a {
                Arg::Val(o) | Arg::Borrow(o) => vals.push(self.operand(f, locals, o)?),
                Arg::Inout(p) => {
                    inouts.push(p.clone());
                    vals.push(self.take_place(locals, p)?);
                }
            }
        }
        let (r, outs) = match callee {
            Callee::Func(fid) => self.call_inout(*fid, vals)?,
            Callee::Value(o) => {
                let fv = self.operand(f, locals, o)?;
                let V::Fn(fid, _) = fv else {
                    return internal("call of a non-function");
                };
                self.call_inout(fid, vals)?
            }
            Callee::Intrinsic(i) => {
                let tys: Vec<TyId> = args
                    .iter()
                    .map(|a| match a {
                        Arg::Val(o) | Arg::Borrow(o) => self.op_ty(f, o),
                        Arg::Inout(p) => place_ty(&self.p.types, f, p),
                    })
                    .collect();
                let mut vals = vals;
                let r = self.intrinsic(*i, &tys, &mut vals)?;
                let n_in = args.iter().filter(|a| matches!(a, Arg::Inout(_))).count();
                let outs: Vec<V> = args
                    .iter()
                    .zip(vals)
                    .filter(|(a, _)| matches!(a, Arg::Inout(_)))
                    .map(|(_, v)| v)
                    .collect();
                debug_assert_eq!(outs.len(), n_in);
                (r, outs)
            }
        };
        // Borrowed parameters of a callee function come back as well; only
        // the `inout` ones are written to places.
        let mut outs = outs.into_iter();
        if let Callee::Func(fid) | Callee::Value(Operand::Const(Const::Code(fid), _)) = callee {
            let func = self.p.func(*fid);
            let mut k = 0;
            for (_, m) in func.params.iter() {
                match m {
                    ParamMode::Owned => {}
                    ParamMode::Borrowed => {
                        // A borrowed environment: the caller still owns it.
                        let _ = outs.next();
                    }
                    ParamMode::Inout => {
                        let v = outs.next().unwrap_or(V::Undef);
                        self.write_place(locals, &inouts[k], v)?;
                        k += 1;
                    }
                }
            }
            return Ok(r);
        }
        if let Callee::Value(_) = callee {
            // The environment came first.
            let _ = outs.next();
            for p in inouts {
                let v = outs.next().unwrap_or(V::Undef);
                self.write_place(locals, &p, v)?;
            }
            return Ok(r);
        }
        for p in inouts {
            let v = outs.next().unwrap_or(V::Undef);
            self.write_place(locals, &p, v)?;
        }
        Ok(r)
    }

    fn int_info(&self, t: TyId) -> (u8, bool) {
        match self.p.types.get(t) {
            Type::Int { bits, signed } => (*bits, *signed),
            _ => (64, true),
        }
    }

    fn range(&self, t: TyId) -> (i128, i128) {
        let (bits, signed) = self.int_info(t);
        if signed {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        }
    }

    /// Checks that `v` fits `t`, or wraps it when `wrap`.
    fn fit(&self, t: TyId, v: i128, wrap: bool) -> R<V> {
        let (lo, hi) = self.range(t);
        if v >= lo && v <= hi {
            return Ok(V::Int(v));
        }
        if !wrap {
            return panic("integer overflow");
        }
        let (bits, signed) = self.int_info(t);
        let m = 1i128 << bits;
        let mut w = v.rem_euclid(m);
        if signed && w > hi {
            w -= m;
        }
        Ok(V::Int(w))
    }

    fn binop(&self, op: BinOp, t: TyId, x: V, y: V) -> R<V> {
        use BinOp::*;
        match (x, y) {
            (V::Int(a), V::Int(b)) => match op {
                Add => self.fit(t, a + b, false),
                Sub => self.fit(t, a - b, false),
                Mul => match a.checked_mul(b) {
                    Some(v) => self.fit(t, v, false),
                    None => panic("integer overflow"),
                },
                Div | Rem => {
                    if b == 0 {
                        return panic("division by zero");
                    }
                    let v = if op == Div { a / b } else { a % b };
                    if op == Div {
                        self.fit(t, v, false)
                    } else {
                        // MIN % -1 overflows in the native backends too.
                        if self.fit(t, a / b, false).is_err() {
                            return panic("integer overflow");
                        }
                        Ok(V::Int(v))
                    }
                }
                WAdd => self.fit(t, a.wrapping_add(b), true),
                WSub => self.fit(t, a.wrapping_sub(b), true),
                WMul => self.fit(t, a.wrapping_mul(b), true),
                Shl | Shr => {
                    let (bits, _) = self.int_info(t);
                    if b < 0 || b >= bits as i128 {
                        return panic("shift out of range");
                    }
                    if op == Shl {
                        self.fit(t, a << b, true)
                    } else {
                        Ok(V::Int(a >> b))
                    }
                }
                And => Ok(V::Int(a & b)),
                Or => Ok(V::Int(a | b)),
                Xor => Ok(V::Int(a ^ b)),
                Eq => Ok(V::Bool(a == b)),
                Ne => Ok(V::Bool(a != b)),
                Lt => Ok(V::Bool(a < b)),
                Le => Ok(V::Bool(a <= b)),
                Gt => Ok(V::Bool(a > b)),
                Ge => Ok(V::Bool(a >= b)),
            },
            (V::Float(a), V::Float(b)) => {
                let a32 = matches!(self.p.types.get(t), Type::Float { bits: 32 });
                let r = |v: f64| {
                    if a32 {
                        V::Float(v as f32 as f64)
                    } else {
                        V::Float(v)
                    }
                };
                Ok(match op {
                    Add | WAdd => r(a + b),
                    Sub | WSub => r(a - b),
                    Mul | WMul => r(a * b),
                    Div => r(a / b),
                    Rem => r(a % b),
                    Eq => V::Bool(a == b),
                    Ne => V::Bool(a != b),
                    Lt => V::Bool(a < b),
                    Le => V::Bool(a <= b),
                    Gt => V::Bool(a > b),
                    Ge => V::Bool(a >= b),
                    _ => return internal(format!("{op:?} on floats")),
                })
            }
            (V::Bool(a), V::Bool(b)) => Ok(V::Bool(match op {
                Eq => a == b,
                Ne => a != b,
                And => a & b,
                Or => a | b,
                Xor => a ^ b,
                Lt => !a & b,
                Le => a <= b,
                Gt => a & !b,
                Ge => a >= b,
                _ => return internal(format!("{op:?} on Bool")),
            })),
            (V::Unit, V::Unit) => Ok(V::Bool(matches!(op, Eq | Le | Ge))),
            (x, y) => internal(format!("{op:?} on {x:?} and {y:?}")),
        }
    }

    fn int(v: &V) -> R<i128> {
        match v {
            V::Int(i) => Ok(*i),
            V::Bool(b) => Ok(*b as i128),
            other => internal(format!("not an integer: {other:?}")),
        }
    }

    fn index(len: usize, i: i128) -> R<usize> {
        if i < 0 || i >= len as i128 {
            return panic(format!("index {i} out of bounds for length {len}"));
        }
        Ok(i as usize)
    }

    fn intrinsic(&mut self, i: Intrinsic, tys: &[TyId], a: &mut [V]) -> R<V> {
        use Intrinsic::*;
        match i {
            StrLen => {
                let V::Str(_, _, n) = a[0] else {
                    return internal("StrLen of a non-string");
                };
                Ok(V::Int(n as i128))
            }
            StrHash => {
                let seed = Self::int(&a[1])? as i64;
                Ok(V::Int(
                    crate::hash::string(self.str_bytes(&a[0])?, seed).into(),
                ))
            }
            StrByte => {
                let b = self.str_bytes(&a[0])?;
                let k = Self::index(b.len(), Self::int(&a[1])?)?;
                Ok(V::Int(b[k] as i128))
            }
            StrSlice => {
                let V::Str(c, off, len) = a[0] else {
                    return internal("StrSlice of a non-string");
                };
                let (s, e) = (Self::int(&a[1])?, Self::int(&a[2])?);
                if s < 0 || e < s || e > len as i128 {
                    return panic(format!("slice {s}..{e} out of bounds for length {len}"));
                }
                let bytes = self.str_bytes(&a[0])?;
                let boundary = |k: usize| k == bytes.len() || (bytes[k] & 0xC0) != 0x80;
                if !boundary(s as usize) || !boundary(e as usize) {
                    return panic(format!("slice {s}..{e} is not on a character boundary"));
                }
                self.inc(c)?;
                Ok(V::Str(c, off + s as usize, (e - s) as usize))
            }
            StrEq => Ok(V::Bool(self.str_bytes(&a[0])? == self.str_bytes(&a[1])?)),
            StrCmp => {
                let o = self.str_bytes(&a[0])?.cmp(self.str_bytes(&a[1])?);
                Ok(V::Int(o as i8 as i128))
            }
            StrFromBytes => {
                let V::List(c) = a[0] else {
                    return internal("StrFromBytes of a non-list");
                };
                let bytes: Vec<u8> = self
                    .list_items(c)?
                    .iter()
                    .map(|v| Self::int(v).map(|x| x as u8))
                    .collect::<R<_>>()?;
                let v = std::mem::replace(&mut a[0], V::Unit);
                self.drop_value(v)?;
                Ok(self.new_str(bytes))
            }
            StrCase => {
                let t = std::str::from_utf8(self.str_bytes(&a[0])?).unwrap_or_default();
                let up = matches!(a[1], V::Bool(true));
                let r = if up {
                    t.to_uppercase()
                } else {
                    t.to_lowercase()
                };
                Ok(self.new_str(r.into_bytes()))
            }
            StrClass => {
                let t = std::str::from_utf8(self.str_bytes(&a[0])?).unwrap_or_default();
                let k = Self::int(&a[1])?;
                Ok(V::Bool(crate::fmt::all_in_class(t, k as i64)))
            }
            StrBytes => {
                let b = self.str_bytes(&a[0])?;
                let items = b.iter().map(|&x| V::Int(x.into())).collect();
                Ok(V::List(self.alloc(CellData::List(items))))
            }
            SbNew => {
                let cap = Self::int(&a[0])?.max(0) as usize;
                Ok(V::List(
                    self.alloc(CellData::Bytes(Vec::with_capacity(cap))),
                ))
            }
            SbPushStr => {
                let s = self.str_bytes(&a[1])?.to_vec();
                let c = self.unique_list(&mut a[0])?;
                self.sb_bytes(c)?.extend_from_slice(&s);
                Ok(V::Unit)
            }
            SbPushInt => {
                let x = Self::int(&a[1])? as i64;
                let V::Bool(unsigned) = a[2] else {
                    return internal("SbPushInt flag");
                };
                let c = self.unique_list(&mut a[0])?;
                self.sb_bytes(c)?
                    .extend_from_slice(crate::fmt::integer(x, unsigned, &mut [0; 20]));
                Ok(V::Unit)
            }
            SbPushByte => {
                let b = Self::int(&a[1])? as u8;
                let c = self.unique_list(&mut a[0])?;
                self.sb_bytes(c)?.push(b);
                Ok(V::Unit)
            }
            SbLen => {
                let V::List(c) = a[0] else {
                    return internal("SbLen of a non-builder");
                };
                let n = self.sb_bytes(c)?.len();
                Ok(V::Int(n as i128))
            }
            SbFinish => {
                let V::List(c) = a[0] else {
                    return internal("SbFinish of a non-builder");
                };
                // Transfer the argument's reference to the string. A live
                // builder sharing these bytes detaches on its next append.
                let len = self.sb_bytes(c)?.len();
                Ok(V::Str(c, 0, len))
            }
            ListNew => Ok(V::List(self.alloc(CellData::List(Vec::new())))),
            ListLen => {
                let V::List(c) = a[0] else {
                    return internal("ListLen of a non-list");
                };
                Ok(V::Int(self.list_items(c)?.len() as i128))
            }
            ListGet => {
                let V::List(c) = a[0] else {
                    return internal("ListGet of a non-list");
                };
                let items = self.list_items(c)?;
                let k = Self::index(items.len(), Self::int(&a[1])?)?;
                let v = items[k].clone();
                self.dup_value(&v)?;
                Ok(v)
            }
            ListSet => {
                let V::List(c0) = a[0] else {
                    return internal("ListSet of a non-list");
                };
                let len = self.list_items(c0)?.len();
                let k = Self::index(len, Self::int(&a[1])?)?;
                let v = std::mem::replace(&mut a[2], V::Undef);
                let c = self.unique_list(&mut a[0])?;
                let old = std::mem::replace(&mut self.list_mut(c)?[k], v);
                self.drop_value(old)?;
                Ok(V::Unit)
            }
            ListPush => {
                let v = std::mem::replace(&mut a[1], V::Undef);
                let c = self.unique_list(&mut a[0])?;
                self.list_mut(c)?.push(v);
                Ok(V::Unit)
            }
            ListPop => {
                let c = self.unique_list(&mut a[0])?;
                match self.list_mut(c)?.pop() {
                    Some(v) => Ok(v),
                    None => panic("index 0 out of bounds for length 0"),
                }
            }
            ListSlice => {
                let V::List(c) = a[0] else {
                    return internal("ListSlice of a non-list");
                };
                let items = self.list_items(c)?;
                let len = items.len();
                let (s, e) = (Self::int(&a[1])?, Self::int(&a[2])?);
                if s < 0 || e < s || e > len as i128 {
                    return panic(format!("slice {s}..{e} out of bounds for length {len}"));
                }
                let part: Vec<V> = items[s as usize..e as usize].to_vec();
                for v in &part {
                    self.dup_value(v)?;
                }
                Ok(V::List(self.alloc(CellData::List(part))))
            }
            ListInsert => {
                let V::List(c0) = a[0] else {
                    return internal("ListInsert of a non-list");
                };
                let len = self.list_items(c0)?.len();
                let k = Self::int(&a[1])?;
                if k < 0 || k > len as i128 {
                    return panic(format!("index {k} out of bounds for length {len}"));
                }
                let v = std::mem::replace(&mut a[2], V::Undef);
                let c = self.unique_list(&mut a[0])?;
                self.list_mut(c)?.insert(k as usize, v);
                Ok(V::Unit)
            }
            ListRemove => {
                let V::List(c0) = a[0] else {
                    return internal("ListRemove of a non-list");
                };
                let len = self.list_items(c0)?.len();
                let k = Self::index(len, Self::int(&a[1])?)?;
                let c = self.unique_list(&mut a[0])?;
                Ok(self.list_mut(c)?.remove(k))
            }
            ListTruncate => {
                let n = Self::int(&a[1])?.max(0) as usize;
                let c = self.unique_list(&mut a[0])?;
                let items = self.list_mut(c)?;
                let rest: Vec<V> = if n < items.len() {
                    items.split_off(n)
                } else {
                    Vec::new()
                };
                for v in rest {
                    self.drop_value(v)?;
                }
                Ok(V::Unit)
            }
            TryListSum => Ok(V::Bool(false)),
            ListSortInteger(_) => {
                let c = self.unique_list(&mut a[0])?;
                self.list_mut(c)?.sort_unstable_by_key(|v| match v {
                    V::Int(n) => *n,
                    _ => unreachable!("integer sort on a non-integer element"),
                });
                Ok(V::Unit)
            }
            ListSwap => {
                let V::List(c0) = a[0] else {
                    return internal("ListSwap of a non-list");
                };
                let len = self.list_items(c0)?.len();
                let x = Self::index(len, Self::int(&a[1])?)?;
                let y = Self::index(len, Self::int(&a[2])?)?;
                let c = self.unique_list(&mut a[0])?;
                self.list_mut(c)?.swap(x, y);
                Ok(V::Unit)
            }
            BoxUnique => {
                let V::Box(Some(c)) = a[0] else {
                    return Ok(V::Unit);
                };
                let mut v = V::List(c);
                let n = self.unique_list(&mut v)?;
                a[0] = V::Box(Some(n));
                Ok(V::Unit)
            }
            BoxNew => {
                let v = std::mem::replace(&mut a[0], V::Undef);
                Ok(V::Box(Some(self.alloc(CellData::Box(v)))))
            }
            BoxGet => {
                let V::Box(Some(c)) = a[0] else {
                    return internal("BoxGet of an empty box");
                };
                let v = match &self.cell(c)?.data {
                    CellData::Box(x) => x.clone(),
                    _ => return internal("BoxGet of a non-box cell"),
                };
                self.dup_value(&v)?;
                Ok(v)
            }
            Cast => Ok(std::mem::replace(&mut a[0], V::Undef)),
            IntToStr => {
                let (V::Int(x), V::Bool(unsigned)) = (&a[0], &a[1]) else {
                    return internal("IntToStr operands");
                };
                Ok(self.new_str(crate::fmt::integer(*x as i64, *unsigned, &mut [0; 20]).to_vec()))
            }
            StrAppendInt => {
                let (V::Int(x), V::Bool(unsigned)) = (&a[1], &a[2]) else {
                    return internal("StrAppendInt operands");
                };
                let mut result = self.str_bytes(&a[0])?.to_vec();
                result.extend_from_slice(crate::fmt::integer(*x as i64, *unsigned, &mut [0; 20]));
                Ok(self.new_str(result))
            }
            FloatBits => {
                let V::Float(x) = a[0] else {
                    return internal("FloatBits of a non-float");
                };
                let bits = if matches!(self.p.types.get(tys[0]), Type::Float { bits: 32 }) {
                    i64::from((x as f32).to_bits() as i32)
                } else {
                    x.to_bits() as i64
                };
                Ok(V::Int(i128::from(bits)))
            }
            FloatToStr => {
                let x = match a[0] {
                    V::Float(x) => x,
                    _ => return internal("FloatToStr of a non-float"),
                };
                let is32 = matches!(self.p.types.get(tys[0]), Type::Float { bits: 32 });
                Ok(self.new_str(crate::fmt::float(x, is32).into_bytes()))
            }
            FloatFixed => {
                let (V::Float(x), V::Int(d)) = (&a[0], &a[1]) else {
                    return internal("FloatFixed operands");
                };
                let d = (*d).clamp(0, 64) as usize;
                Ok(self.new_str(crate::fmt::fixed(*x, d).into_bytes()))
            }
            StrToFloat | StrIsFloat => {
                let s = std::str::from_utf8(self.str_bytes(&a[0])?).unwrap_or_default();
                let r = crate::fmt::parse_float(s);
                Ok(if i == StrIsFloat {
                    V::Bool(r.is_some())
                } else {
                    V::Float(r.unwrap_or(f64::NAN))
                })
            }
            Convert | Wrap => self.convert(i == Wrap, tys[0], &a[0]),
            FloatMath(op) => {
                let f = |v: &V| match v {
                    V::Float(x) => Ok(*x),
                    V::Int(i) => Ok(*i as f64),
                    _ => internal("float math on a non-float"),
                };
                let x = f(&a[0])?;
                let y = if a.len() > 1 { f(&a[1])? } else { 0.0 };
                use FloatFn::*;
                Ok(V::Float(match op {
                    Sqrt => x.sqrt(),
                    Floor => x.floor(),
                    Ceil => x.ceil(),
                    Round => x.round(),
                    Trunc => x.trunc(),
                    Abs => x.abs(),
                    Exp => x.exp(),
                    Ln => x.ln(),
                    Log10 => x.log10(),
                    Log2 => x.log2(),
                    Sin => x.sin(),
                    Cos => x.cos(),
                    Tan => x.tan(),
                    Asin => x.asin(),
                    Acos => x.acos(),
                    Atan => x.atan(),
                    Pow => x.powf(y),
                    Atan2 => x.atan2(y),
                }))
            }
            Write | WriteBytes => {
                let fd = Self::int(&a[0])?;
                let b = if i == WriteBytes {
                    let V::List(cell) = a[1] else {
                        return internal("expected byte list");
                    };
                    self.list_items(cell)?
                        .iter()
                        .map(|v| Self::int(v).map(|b| b as u8))
                        .collect::<R<Vec<_>>>()?
                } else {
                    self.str_bytes(&a[1])?.to_vec()
                };
                if fd == 2 {
                    self.stderr.extend_from_slice(&b);
                } else {
                    self.stdout.extend_from_slice(&b);
                }
                if self.passthrough {
                    self.flush();
                }
                Ok(V::Unit)
            }
            ReadStdin | ReadStdinLine => {
                let mut input = Vec::new();
                let mut read = |source: &mut dyn std::io::BufRead| {
                    if i == ReadStdinLine {
                        source.read_until(b'\n', &mut input)
                    } else {
                        source.read_to_end(&mut input)
                    }
                };
                if let Some(source) = &mut self.stdin {
                    let _ = read(source);
                } else {
                    let _ = read(&mut std::io::stdin().lock());
                }
                if i == ReadStdinLine && std::str::from_utf8(&input).is_err() {
                    input = String::from_utf8_lossy(&input).into_owned().into_bytes();
                }
                Ok(self.new_str(input))
            }
            EnvArgCount => Ok(V::Int(self.argv.len() as i128)),
            FsBytes => {
                let V::List(cell) = a[2] else {
                    return internal("FsBytes expects a byte list");
                };
                let input = self
                    .list_items(cell)?
                    .iter()
                    .map(|v| Self::int(v).map(|n| n as u8))
                    .collect::<R<Vec<_>>>()?;
                let path = std::str::from_utf8(self.str_bytes(&a[1])?).expect("Vow Str is UTF-8");
                let (status, data) =
                    crate::text_file::execute_bytes(Self::int(&a[0])? != 0, path, &input);
                let items = data.into_iter().map(|b| V::Int(b.into())).collect();
                Ok(V::Struct(vec![
                    V::Int(status.into()),
                    V::List(self.alloc(CellData::List(items))),
                ]))
            }
            FsText => {
                let path = std::str::from_utf8(self.str_bytes(&a[1])?).expect("Vow Str is UTF-8");
                let (status, value) = crate::text_file::execute(
                    Self::int(&a[0])? as i64,
                    path,
                    self.str_bytes(&a[2])?,
                );
                Ok(V::Struct(vec![
                    V::Int(status as i128),
                    self.new_str(value.into_bytes()),
                ]))
            }
            EnvArg => {
                let index = Self::int(&a[0])? as usize;
                let bytes = self
                    .argv
                    .get(index)
                    .map(|s| s.as_bytes().to_vec())
                    .unwrap_or_default();
                Ok(self.new_str(bytes))
            }
            Panic => {
                let msg = String::from_utf8_lossy(self.str_bytes(&a[0])?).into_owned();
                let v = std::mem::replace(&mut a[0], V::Undef);
                self.drop_value(v)?;
                panic(msg)
            }
            Exit => Err(Trap::Exit(Self::int(&a[0])? as i32)),
            LiveCells => Ok(V::Int(self.live as i128)),
        }
    }

    /// Converts between numeric types: to the type of the current
    /// statement's destination.
    fn convert(&self, wrap: bool, from: TyId, v: &V) -> R<V> {
        let to = self.dest;
        let to_t = self.p.types.get(to).clone();
        let name = |t: &Type| match t {
            Type::Int {
                bits: 64,
                signed: true,
            } => "Int".to_string(),
            Type::Int { bits, signed: true } => format!("Int{bits}"),
            Type::Int {
                bits: 8,
                signed: false,
            } => "UInt8".to_string(),
            Type::Int {
                bits,
                signed: false,
            } => format!("UInt{bits}"),
            Type::Float { bits: 32 } => "Float32".into(),
            _ => "Float".into(),
        };
        let _ = from;
        match (v, &to_t) {
            (V::Int(i), Type::Int { .. }) => {
                if wrap {
                    self.fit(to, *i, true)
                } else {
                    let (lo, hi) = self.range(to);
                    if *i < lo || *i > hi {
                        return panic(format!("value out of range for {}", name(&to_t)));
                    }
                    Ok(V::Int(*i))
                }
            }
            (V::Bool(b), Type::Int { .. }) => Ok(V::Int(*b as i128)),
            (V::Int(i), Type::Float { bits }) => Ok(V::Float(if *bits == 32 {
                *i as f32 as f64
            } else {
                *i as f64
            })),
            (V::Float(x), Type::Float { bits }) => {
                Ok(V::Float(if *bits == 32 { *x as f32 as f64 } else { *x }))
            }
            (V::Float(x), Type::Int { .. }) => {
                let (lo, hi) = self.range(to);
                let t = x.trunc();
                if x.is_nan()
                    || t < lo as f64
                    || t > hi as f64
                    || (hi == i64::MAX as i128 && t >= 9_223_372_036_854_775_808.0)
                {
                    return panic(format!("float out of range for {}", name(&to_t)));
                }
                Ok(V::Int(t as i128))
            }
            (v, _) => Ok(v.clone()),
        }
    }
}

fn place_ty(types: &Types, f: &Func, p: &Place) -> TyId {
    let mut t = f.local_ty(p.local);
    for pr in &p.proj {
        t = match (pr, types.get(t)) {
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

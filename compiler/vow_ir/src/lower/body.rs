//! Lowering one function body: statements, expressions and places.

use std::collections::HashMap;
use std::sync::Arc;

use vow_hir::items::ItemKind;
use vow_hir::ItemId;
use vow_syntax::{SyntaxKind::*, SyntaxNode, SyntaxToken};
use vow_types::infer::{exprs, ident};
use vow_types::lower::{adt_def, const_ty, fn_sig, info, syntax};
use vow_types::record::{key, CallRec, TypedBody, ValueRec};
use vow_types::ty::Ty;

use super::{Lowerer, Subst, Synth, Target};
use crate::ir::*;

pub struct LoopCx {
    pub label: Option<String>,
    pub brk: BlockId,
    pub cont: BlockId,
    pub result: Option<LocalId>,
}

/// A place being written: either a plain IR place, or an element of a list
/// or map that is taken out and put back.
#[derive(Clone, Debug)]
pub enum PlaceExpr {
    Direct(Place),
    ListElem(Box<PlaceExpr>, LocalId),
    MapElem(Box<PlaceExpr>, LocalId, Ty),
    /// A field of a place that is itself taken out.
    Field(Box<PlaceExpr>, Vec<Proj>),
}

/// How to put back an element taken out for a write.
enum Writeback {
    List(Place, LocalId, LocalId),
    Map(Place, LocalId, LocalId, Ty),
}

pub struct FnCx<'l, 'a> {
    pub l: &'l mut Lowerer<'a>,
    pub item: ItemId,
    pub rec: Arc<TypedBody>,
    pub sub: Subst,
    pub f: Func,
    pub cur: BlockId,
    pub vars: HashMap<(u32, u32), LocalId>,
    /// For a closure: captured declarations, in environment order.
    pub captures: Vec<(u32, u32)>,
    pub env: Option<LocalId>,
    pub loops: Vec<LoopCx>,
    pub file: String,
    pub offset: u32,
    pub text: Arc<super::Src>,
    pub fn_name: String,
    pub ret_block: BlockId,
    pub ret_local: LocalId,
    /// `old(e)` values computed on entry, by the item whose contract holds
    /// the node (an interface method's and its impl's both run here) and
    /// the node.
    pub olds: HashMap<(ItemId, (u32, u32, vow_syntax::SyntaxKind)), LocalId>,
    /// Closures nested in this body, lowered after it.
    pub closure_range: Option<(u32, u32)>,
    /// The body's frames are left out of panic traces: `assert_eq` and
    /// `assert_ne` report where they were called, like `assert`.
    pub hidden: bool,
}

pub fn lower_item(l: &mut Lowerer, fid: FuncId, item: ItemId, sub: Subst) -> Func {
    let name = l.p.funcs[fid.0 as usize].name.clone();
    let Some(n) = syntax(l.db, item) else {
        l.error(format!("no syntax for `{name}`"));
        return empty(l, name);
    };
    let rec = vow_types::record::typed_body(l.db, item);
    let sig = fn_sig(l.db, item).sig.clone();
    let (file, offset, text) = l.item_pos(item);
    let user = !vow_hir::items::is_std_path(item.file(l.db).path(l.db));
    let kind = info(l.db, item).map(|i| i.kind);
    if rec.errors {
        for (at, m) in &rec.messages {
            let (line, col) = text.line_col(at + offset);
            l.error(format!("{file}:{line}:{col}: {m} (in `{name}`)"));
        }
    }
    let mut cx = FnCx::new(l, item, rec, sub, file, offset, text, name.clone());
    cx.f.user = user;
    cx.hidden = !user && matches!(name.as_str(), "assert_eq" | "assert_ne");
    // A constant's body returns its declared type; its signature has none.
    let ret = if kind == Some(ItemKind::Const) || kind == Some(ItemKind::AssocConst) {
        let t = const_ty(cx.l.db, item);
        cx.vty(t)
    } else {
        cx.vty(&sig.ret)
    };
    cx.f.ret = ret;
    cx.ret_local = cx.local(ret, "result");
    // Parameters.
    if let Some(inout) = sig.self_param {
        let st = cx.sub.self_ty.clone().unwrap_or(Ty::Error);
        let t = cx.l.ty(&st);
        let lid = cx.local(t, "self");
        let span = n
            .child(PARAM_LIST)
            .and_then(|p| p.child(SELF_PARAM))
            .map(|s| s.trimmed_span());
        if let Some(s) = span {
            cx.vars.insert((s.start, s.end), lid);
        }
        cx.f.params.push((
            lid,
            if inout {
                ParamMode::Inout
            } else {
                ParamMode::Owned
            },
        ));
    }
    let pnodes: Vec<SyntaxNode> = n
        .child(PARAM_LIST)
        .map(|p| p.children_of(PARAM).collect())
        .unwrap_or_default();
    let mut pattern_params = Vec::new();
    for (i, p) in sig.params.iter().enumerate() {
        let t = cx.vty(&p.ty);
        let lid = cx.local(t, &p.name);
        cx.f.params.push((
            lid,
            if p.inout {
                ParamMode::Inout
            } else {
                ParamMode::Owned
            },
        ));
        if p.pattern {
            if let Some(pat) = pnodes.get(i).and_then(|pn| {
                pn.children()
                    .find(|c| vow_types::pats::is_pattern(c.kind()))
            }) {
                pattern_params.push((pat, lid));
            }
        } else {
            cx.vars.insert((p.name_span.start, p.name_span.end), lid);
        }
    }
    let entry = cx.new_block();
    cx.cur = entry;
    for (pat, lid) in pattern_params {
        cx.bind_irrefutable(&pat, lid);
    }
    cx.ret_block = cx.new_block();
    // Contracts: on entry the interface method's (spec 9.5), then the
    // function's own; on exit the function's, then the interface method's.
    let iface_m = iface_method(cx.l, item);
    // `requires` clauses, blamed on the caller.
    if let Some((m, args)) = &iface_m {
        if let Some((mn, sw)) = cx.enter_iface(*m, args) {
            cx.contract_requires(&mn);
            cx.leave_iface(sw);
        }
    }
    cx.contract_requires(&n);
    // `old(e)` in ensures clauses is evaluated on entry, once the
    // preconditions that may guard it hold (spec 9.2).
    if let Some((m, args)) = &iface_m {
        if let Some((mn, sw)) = cx.enter_iface(*m, args) {
            cx.contract_olds(&mn);
            cx.leave_iface(sw);
        }
    }
    cx.contract_olds(&n);
    // The body.
    if kind == Some(ItemKind::Const) || kind == Some(ItemKind::AssocConst) {
        if let Some(e) = exprs(&n).next() {
            let v = cx.expr(&e);
            let rl = cx.ret_local;
            cx.assign(rl, Rvalue::Use(v), 0);
            let rb = cx.ret_block;
            cx.terminate(Terminator::Goto(rb));
        }
    } else if let Some(body) = n.child(BLOCK) {
        let v = cx.block(&body);
        if !cx.dead() {
            let rl = cx.ret_local;
            let unit = cx.l.p.types.is_unit(ret);
            let v = if unit {
                cx.discard(v);
                Operand::Const(Const::Unit, ret)
            } else {
                v
            };
            cx.assign(rl, Rvalue::Use(v), 0);
            let rb = cx.ret_block;
            cx.terminate(Terminator::Goto(rb));
        }
    } else {
        cx.l.error(format!("`{name}` has no body"));
    }
    // Exit: `ensures` clauses, then return.
    let rb = cx.ret_block;
    cx.cur = rb;
    cx.contract_ensures(&n);
    if let Some((m, args)) = &iface_m {
        if let Some((mn, sw)) = cx.enter_iface(*m, args) {
            cx.contract_ensures(&mn);
            cx.leave_iface(sw);
        }
    }
    let rl = cx.ret_local;
    cx.terminate(Terminator::Return(Operand::Copy(rl)));
    cx.finish()
}

/// The interface method an implementing method answers to, with the
/// interface's type arguments: its contracts apply too (spec 9.5).
fn iface_method(l: &mut Lowerer, item: ItemId) -> Option<(ItemId, (ItemId, Vec<Ty>))> {
    let it = info(l.db, item)?;
    let parent = it.parent?;
    if info(l.db, parent).map(|i| i.kind) != Some(ItemKind::Impl) {
        return None;
    }
    let (iface, args) = vow_types::lower::impl_def(l.db, parent).iface.clone()?;
    for i in vow_types::lower::with_supers(l.db, iface) {
        let def = vow_types::lower::interface_def(l.db, i);
        if let Some((_, m)) = def.methods.iter().find(|(n, _)| *n == it.name) {
            if *m == item {
                return None;
            }
            return Some((*m, (iface, args)));
        }
    }
    None
}

/// The lowering context swapped out while an interface method's contract
/// clauses are lowered into an implementing method.
pub struct IfaceSwap {
    item: ItemId,
    rec: Arc<TypedBody>,
    sub: Subst,
    file: String,
    offset: u32,
    text: Arc<super::Src>,
    vars: Vec<((u32, u32), Option<LocalId>)>,
}

impl FnCx<'_, '_> {
    /// Switches to the interface method `m`, its parameters bound to this
    /// function's. `None` when it has no contracts.
    fn enter_iface(
        &mut self,
        m: ItemId,
        args: &(ItemId, Vec<Ty>),
    ) -> Option<(SyntaxNode, IfaceSwap)> {
        let mn = syntax(self.l.db, m)?;
        mn.children_of(CONTRACT).next()?;
        let sig = fn_sig(self.l.db, m).sig.clone();
        let rec = vow_types::record::typed_body(self.l.db, m);
        let (file, offset, text) = self.l.item_pos(m);
        // The interface's arguments are written in the impl's terms, and
        // the interface method's own type parameters stand for this
        // method's, by position: resolve both under this instance.
        let iface_args: Vec<Ty> = args.1.iter().map(|t| self.sub.apply(t)).collect();
        let n = vow_types::lower::generic_count(self.l.db, m) as u32;
        let method_args: Vec<Ty> = (0..n)
            .map(|i| self.sub.apply(&Ty::Param(self.item, i, Arc::from("_"))))
            .collect();
        let sub = self
            .sub
            .clone()
            .with(args.0, &iface_args)
            .with(m, &method_args);
        let mut spans: Vec<((u32, u32), LocalId)> = Vec::new();
        let mut k = 0;
        if sig.self_param.is_some() {
            if let Some(s) = mn
                .child(PARAM_LIST)
                .and_then(|p| p.child(SELF_PARAM))
                .map(|s| s.trimmed_span())
            {
                spans.push(((s.start, s.end), self.f.params.first()?.0));
            }
            k = 1;
        }
        for (i, p) in sig.params.iter().enumerate() {
            if p.pattern {
                continue;
            }
            let lid = self.f.params.get(i + k)?.0;
            spans.push(((p.name_span.start, p.name_span.end), lid));
        }
        let vars = spans
            .iter()
            .map(|(s, lid)| (*s, self.vars.insert(*s, *lid)))
            .collect();
        let sw = IfaceSwap {
            item: std::mem::replace(&mut self.item, m),
            rec: std::mem::replace(&mut self.rec, rec),
            sub: std::mem::replace(&mut self.sub, sub),
            file: std::mem::replace(&mut self.file, file),
            offset: std::mem::replace(&mut self.offset, offset),
            text: std::mem::replace(&mut self.text, text),
            vars,
        };
        Some((mn, sw))
    }

    fn leave_iface(&mut self, sw: IfaceSwap) {
        self.item = sw.item;
        self.rec = sw.rec;
        self.sub = sw.sub;
        self.file = sw.file;
        self.offset = sw.offset;
        self.text = sw.text;
        for (s, old) in sw.vars {
            match old {
                Some(l) => self.vars.insert(s, l),
                None => self.vars.remove(&s),
            };
        }
    }

    /// Evaluates the `old(e)` expressions of `n`'s ensures clauses on entry.
    fn contract_olds(&mut self, n: &SyntaxNode) {
        for c in n.children_of(CONTRACT) {
            if c.token(ENSURES_KW).is_none() {
                continue;
            }
            for d in c.descendants() {
                if d.kind() == CALL_EXPR
                    && d.children().next().is_some_and(|t| {
                        t.kind() == PATH_EXPR && t.first_token().is_some_and(|x| x.text() == "old")
                    })
                {
                    if let Some(arg) = d
                        .child(ARG_LIST)
                        .and_then(|a| a.children_of(ARG).next())
                        .and_then(|a| exprs(&a).next())
                    {
                        let v = self.expr(&arg);
                        let t = self.node_ty(&arg);
                        let lid = self.local(t, "old");
                        self.assign(lid, Rvalue::Use(v), 0);
                        self.olds.insert((self.item, key(&d)), lid);
                    }
                }
            }
        }
    }

    /// Checks `n`'s `requires` clauses, blamed on the caller.
    fn contract_requires(&mut self, n: &SyntaxNode) {
        for c in n.children_of(CONTRACT) {
            if c.token(REQUIRES_KW).is_none() {
                continue;
            }
            if let Some(e) = exprs(&c).next() {
                let msg = format!("requires failed: {}", e.text().trim());
                self.check_or_panic(&e, &msg, true);
            }
        }
    }

    /// Checks `n`'s `ensures` clauses, where `result` is the return value.
    fn contract_ensures(&mut self, n: &SyntaxNode) {
        for c in n.children_of(CONTRACT) {
            if c.token(ENSURES_KW).is_none() {
                continue;
            }
            let s = c.trimmed_span();
            self.vars.insert((s.start, s.end), self.ret_local);
            if let Some(e) = exprs(&c).next() {
                let msg = format!("ensures failed: {}", e.text().trim());
                self.check_or_panic(&e, &msg, false);
            }
        }
    }
}

fn empty(l: &mut Lowerer, name: String) -> Func {
    let unit = l.unit();
    Func {
        name,
        user: false,
        locals: Vec::new(),
        params: Vec::new(),
        ret: unit,
        blocks: vec![Block {
            stmts: Vec::new(),
            term: Terminator::Unreachable,
            term_loc: 0,
        }],
        env: false,
    }
}

/// The value of an integer literal's text.
pub fn int_value(text: &str) -> i128 {
    vow_types::pats::parse_int(text).unwrap_or(0)
}

impl<'l, 'a> FnCx<'l, 'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        l: &'l mut Lowerer<'a>,
        item: ItemId,
        rec: Arc<TypedBody>,
        sub: Subst,
        file: String,
        offset: u32,
        text: Arc<super::Src>,
        name: String,
    ) -> FnCx<'l, 'a> {
        let unit = l.unit();
        FnCx {
            l,
            item,
            rec,
            sub,
            f: Func {
                name: name.clone(),
                user: false,
                locals: Vec::new(),
                params: Vec::new(),
                ret: unit,
                blocks: Vec::new(),
                env: false,
            },
            cur: BlockId(0),
            vars: HashMap::new(),
            captures: Vec::new(),
            env: None,
            loops: Vec::new(),
            file,
            offset,
            text,
            fn_name: name,
            ret_block: BlockId(0),
            ret_local: LocalId(0),
            olds: HashMap::new(),
            closure_range: None,
            hidden: false,
        }
    }

    pub fn finish(mut self) -> Func {
        for b in self.f.blocks.iter_mut() {
            if matches!(b.term, Terminator::Unreachable) && b.stmts.is_empty() {
                continue;
            }
        }
        std::mem::replace(
            &mut self.f,
            Func {
                name: String::new(),
                user: false,
                locals: Vec::new(),
                params: Vec::new(),
                ret: TyId(0),
                blocks: Vec::new(),
                env: false,
            },
        )
    }

    // ----- Building blocks -----

    pub fn local(&mut self, ty: TyId, name: &str) -> LocalId {
        let id = LocalId(self.f.locals.len() as u32);
        self.f.locals.push(LocalDecl {
            ty,
            name: name.to_string(),
        });
        id
    }

    pub fn temp(&mut self, ty: TyId) -> LocalId {
        self.local(ty, "")
    }

    pub fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.f.blocks.len() as u32);
        self.f.blocks.push(Block {
            stmts: Vec::new(),
            term: Terminator::Unreachable,
            term_loc: 0,
        });
        id
    }

    pub fn emit(&mut self, kind: StmtKind, loc: u32) {
        let b = self.cur.0 as usize;
        self.f.blocks[b].stmts.push(Stmt { kind, loc });
    }

    pub fn assign(&mut self, l: LocalId, rv: Rvalue, loc: u32) {
        self.emit(StmtKind::Assign(Place::local(l), rv), loc);
    }

    /// Ends the current block. Code after it goes to a fresh block that
    /// nothing jumps to.
    pub fn terminate(&mut self, t: Terminator) {
        let b = self.cur.0 as usize;
        self.f.blocks[b].term = t;
        let nb = self.new_block();
        self.f.blocks[nb.0 as usize].term = Terminator::Unreachable;
        self.cur = nb;
    }

    /// Whether the current block can be reached: a block nothing jumps to
    /// after a terminator.
    pub fn dead(&self) -> bool {
        let cur = self.cur;
        if cur.0 == 0 {
            return false;
        }
        !self.f.blocks.iter().any(|b| match &b.term {
            Terminator::Goto(t) => *t == cur,
            Terminator::If(_, a, b) => *a == cur || *b == cur,
            Terminator::Switch(_, cs, d) => *d == cur || cs.iter().any(|c| c.1 == cur),
            _ => false,
        }) && self.f.blocks[cur.0 as usize].stmts.is_empty()
    }

    pub fn goto(&mut self, b: BlockId) {
        self.terminate(Terminator::Goto(b));
        self.cur = b;
    }

    // ----- Types -----

    /// The IR type of a Vow type written in this body's terms.
    pub fn vty(&mut self, t: &Ty) -> TyId {
        let c = self.concrete(t);
        self.l.ty(&c)
    }

    pub fn concrete(&self, t: &Ty) -> Ty {
        let t = self.sub.apply(t);
        let t = self.l.normalize(&t);
        // Unsolved literal variables default to `Int` and `Float`.
        t.subst(&|_, _| None)
    }

    pub fn node_vty(&self, n: &SyntaxNode) -> Ty {
        match self.rec.rec.exprs.get(&key(n)) {
            Some(t) => self.concrete(t),
            None => Ty::Error,
        }
    }

    pub fn node_ty(&mut self, n: &SyntaxNode) -> TyId {
        let t = self.node_vty(n);
        if matches!(t, Ty::Error) {
            // Nodes the checker did not visit as expressions.
            return self.l.unit();
        }
        self.l.ty(&t)
    }

    pub fn pat_vty(&self, n: &SyntaxNode) -> Ty {
        match self.rec.rec.pats.get(&key(n)) {
            Some(t) => self.concrete(t),
            None => Ty::Error,
        }
    }

    pub fn is_never(&self, t: TyId) -> bool {
        self.l.p.types.is_never(t)
    }

    // ----- Locations -----

    pub fn line_col(&self, rel: u32) -> (u32, u32) {
        self.text.line_col(rel + self.offset)
    }

    pub fn loc_of(&mut self, n: &SyntaxNode) -> u32 {
        let s = n.trimmed_span();
        self.loc_at(s.start)
    }

    pub fn loc_at(&mut self, rel: u32) -> u32 {
        if self.hidden {
            return 0;
        }
        let (line, col) = self.line_col(rel);
        let l = Loc {
            file: self.file.clone(),
            line,
            col,
            func: self.fn_name.clone(),
        };
        self.l.loc(l)
    }

    // ----- Constants -----

    pub fn str_const(&mut self, s: &str) -> Operand {
        let id = self.l.string(s.as_bytes());
        let t = self.l.str_ty();
        Operand::Const(Const::Str(id), t)
    }

    pub fn int_const(&mut self, v: i128) -> Operand {
        let t = self.l.int_ty();
        Operand::Const(Const::Int(v), t)
    }

    pub fn unit_const(&mut self) -> Operand {
        let t = self.l.unit();
        Operand::Const(Const::Unit, t)
    }

    pub fn bool_const(&mut self, b: bool) -> Operand {
        let t = self.l.bool_ty();
        Operand::Const(Const::Bool(b), t)
    }

    /// Stores an rvalue in a new temporary.
    pub fn tmp(&mut self, ty: TyId, rv: Rvalue, loc: u32) -> Operand {
        let t = self.temp(ty);
        self.assign(t, rv, loc);
        Operand::Copy(t)
    }

    pub fn into_local(&mut self, op: Operand, ty: TyId) -> LocalId {
        match op {
            Operand::Copy(l) | Operand::Move(l) => l,
            c => {
                let t = self.temp(ty);
                self.assign(t, Rvalue::Use(c), 0);
                t
            }
        }
    }

    pub fn op_ty(&self, op: &Operand) -> TyId {
        match op {
            Operand::Copy(l) | Operand::Move(l) => self.f.local_ty(*l),
            Operand::Const(_, t) => *t,
        }
    }

    pub fn call_intr(&mut self, i: Intrinsic, args: Vec<Arg>, ret: TyId, loc: u32) -> Operand {
        self.tmp(ret, Rvalue::Call(Callee::Intrinsic(i), args), loc)
    }

    pub fn call_fn(&mut self, f: FuncId, args: Vec<Arg>, ret: TyId, loc: u32) -> Operand {
        self.tmp(ret, Rvalue::Call(Callee::Func(f), args), loc)
    }

    /// Panics with a message; the rest of the block is dead.
    pub fn panic(&mut self, msg: Operand, loc: u32) {
        self.emit(
            StmtKind::Eval(Rvalue::Call(
                Callee::Intrinsic(Intrinsic::Panic),
                vec![Arg::Val(msg)],
            )),
            loc,
        );
        self.terminate(Terminator::Unreachable);
    }

    /// Checks a condition and panics with `msg` when it is false. A
    /// precondition is reported at the caller.
    pub fn check_or_panic(&mut self, e: &SyntaxNode, msg: &str, caller: bool) {
        let c = self.expr(e);
        let ok = self.new_block();
        let bad = self.new_block();
        self.terminate(Terminator::If(c, ok, bad));
        self.cur = bad;
        let m = self.str_const(msg);
        let loc = if caller {
            // Location 0 with the caller flag: the backend reports the
            // caller's frame.
            let l = Loc {
                file: "<caller>".into(),
                line: 0,
                col: 0,
                func: String::new(),
            };
            self.l.loc(l)
        } else {
            self.loc_of(e)
        };
        self.panic(m, loc);
        self.cur = ok;
    }

    // ----- Statements -----

    pub fn block(&mut self, n: &SyntaxNode) -> Operand {
        let stmts: Vec<SyntaxNode> = n
            .children()
            .filter(|c| matches!(c.kind(), LET_STMT | ASSIGN_STMT | EXPR_STMT | NESTED_ITEM))
            .collect();
        let mut val = None;
        let last = stmts.len().saturating_sub(1);
        for (i, s) in stmts.iter().enumerate() {
            match s.kind() {
                LET_STMT => self.let_stmt(s),
                ASSIGN_STMT => self.assign_stmt(s),
                EXPR_STMT => {
                    let Some(e) = exprs(s).next() else { continue };
                    let v = self.expr(&e);
                    if i == last {
                        val = Some(v);
                    } else {
                        self.discard(v);
                    }
                }
                _ => {}
            }
        }
        // A function's body block has no recorded type: it takes its tail's.
        let t = match (&val, self.rec.rec.exprs.contains_key(&key(n))) {
            (Some(v), false) => self.op_ty(v),
            _ => self.node_ty(n),
        };
        match val {
            Some(v) if !self.l.p.types.is_unit(t) => v,
            Some(v) => {
                self.discard(v);
                Operand::Const(Const::Unit, t)
            }
            None => Operand::Const(Const::Unit, t),
        }
    }

    /// Drops a value nobody uses.
    pub fn discard(&mut self, v: Operand) {
        if let Operand::Copy(l) = v {
            let t = self.f.local_ty(l);
            if self.l.p.types.managed(t) {
                self.emit(StmtKind::Eval(Rvalue::Use(Operand::Copy(l))), 0);
            }
        }
    }

    fn let_stmt(&mut self, s: &SyntaxNode) {
        let pat = s.children().find(|c| vow_types::pats::is_pattern(c.kind()));
        let value = exprs(s).next();
        let else_block = s.child(LET_ELSE).and_then(|e| e.child(BLOCK));
        let Some(pat) = pat else { return };
        match value {
            Some(v) => {
                let op = self.expr(&v);
                if self.dead() {
                    return;
                }
                let t = self.op_ty(&op);
                let lid = self.temp(t);
                self.assign(lid, Rvalue::Use(op), 0);
                if let Some(eb) = else_block {
                    let ok = self.new_block();
                    let fail = self.new_block();
                    self.test_pat(&pat, &Place::local(lid), fail);
                    self.terminate(Terminator::Goto(ok));
                    self.cur = fail;
                    let v = self.block(&eb);
                    self.discard(v);
                    if !self.dead() {
                        self.terminate(Terminator::Unreachable);
                    }
                    self.cur = ok;
                } else {
                    self.bind_irrefutable(&pat, lid);
                }
            }
            None => {
                // `var x: T` without a value: assigned later.
                if let Some(name) = ident(&pat) {
                    let span = name.span();
                    let t = self
                        .rec
                        .rec
                        .binds
                        .get(&(span.start, span.end))
                        .cloned()
                        .unwrap_or(Ty::Error);
                    let ty = self.vty(&t);
                    let lid = self.local(ty, name.text());
                    self.vars.insert((span.start, span.end), lid);
                }
            }
        }
    }

    /// Binds a pattern that always matches to the value in `lid`.
    pub fn bind_irrefutable(&mut self, pat: &SyntaxNode, lid: LocalId) {
        if pat.kind() == BIND_PAT && pat.children().next().is_none() {
            if let Some(name) = ident(pat) {
                let span = name.span();
                let t = self.f.local_ty(lid);
                let var = self.local(t, name.text());
                self.assign(var, Rvalue::Use(Operand::Copy(lid)), 0);
                self.vars.insert((span.start, span.end), var);
                return;
            }
        }
        self.bind_pat(pat, &Place::local(lid));
    }

    fn assign_stmt(&mut self, s: &SyntaxNode) {
        let es: Vec<SyntaxNode> = exprs(s).collect();
        let (Some(target), Some(value)) = (es.first(), es.get(1)) else {
            return;
        };
        let op = s.child_tokens().find(|t| {
            matches!(
                t.kind(),
                EQ | PLUSEQ
                    | MINUSEQ
                    | STAREQ
                    | SLASHEQ
                    | PERCENTEQ
                    | AMPEQ
                    | PIPEEQ
                    | CARETEQ
                    | SHLEQ
                    | SHREQ
            )
        });
        let Some(op) = op else { return };
        let loc = self.loc_of(s);
        // `m[k] = v` on a map inserts.
        if op.kind() == EQ && target.kind() == INDEX_EXPR {
            let es2: Vec<SyntaxNode> = exprs(target).collect();
            if let (Some(base), Some(k)) = (es2.first(), es2.get(1)) {
                let bt = self.node_vty(base);
                if self.l.is_head(&bt, self.l.b.map) {
                    if self
                        .map_read_modify_write(&bt, base, k, value, loc)
                        .is_some()
                    {
                        return;
                    }
                    let pe = self.place_expr(base);
                    let kv = self.expr(k);
                    let vv = self.expr(value);
                    let (place, wbs) = self.open(&pe);
                    self.call_method_named(
                        &bt,
                        "insert",
                        vec![Arg::Inout(place), Arg::Val(kv), Arg::Val(vv)],
                        loc,
                    );
                    self.close(wbs);
                    return;
                }
                if self.l.is_head(&bt, self.l.b.list) {
                    let pe = self.place_expr(base);
                    let iv = self.expr(k);
                    let vv = self.expr(value);
                    let (place, wbs) = self.open(&pe);
                    let unit = self.l.unit();
                    self.call_intr(
                        Intrinsic::ListSet,
                        vec![Arg::Inout(place), Arg::Val(iv), Arg::Val(vv)],
                        unit,
                        loc,
                    );
                    self.close(wbs);
                    return;
                }
            }
        }
        let pe = self.place_expr(target);
        if op.kind() == EQ {
            let v = self.expr(value);
            if self.dead() {
                return;
            }
            // A `var` declared without a value is being initialized.
            if let PlaceExpr::Direct(p) = &pe {
                if p.proj.is_empty() {
                    let l = p.local;
                    let t = self.f.local_ty(l);
                    if self.l.p.types.managed(t) {
                        self.emit(StmtKind::Drop(l), 0);
                    }
                    self.emit(StmtKind::Assign(p.clone(), Rvalue::Use(v)), loc);
                    return;
                }
            }
            let (place, wbs) = self.open(&pe);
            self.emit(StmtKind::Assign(place, Rvalue::Use(v)), loc);
            self.close(wbs);
            return;
        }
        // Compound assignment: read, combine, write.
        let bin = match op.kind() {
            PLUSEQ => PLUS,
            MINUSEQ => MINUS,
            STAREQ => STAR,
            SLASHEQ => SLASH,
            PERCENTEQ => PERCENT,
            AMPEQ => AMP,
            PIPEEQ => PIPE,
            CARETEQ => CARET,
            SHLEQ => SHL,
            _ => SHR,
        };
        let tt = self.node_vty(target);
        let rhs = self.expr(value);
        let (place, wbs) = self.open(&pe);
        let ty = self.l.ty(&tt);
        let cur = self.tmp(ty, Rvalue::Read(place.clone()), loc);
        // `s += t` on a string appends in place when unique.
        let res = self.binary_values(bin, &tt, cur, rhs, loc);
        self.emit(StmtKind::Assign(place, Rvalue::Use(res)), loc);
        self.close(wbs);
    }

    /// Reuse the lookup in m[k] = m.get_or(k, default) <op> rhs. Both paths
    /// must name the same bindings. Only builtin key comparisons and scalar
    /// operands with no side effects can participate: user code between the
    /// read and the write could change the table and invalidate the slot.
    fn map_read_modify_write(
        &mut self,
        map_ty: &Ty,
        base: &SyntaxNode,
        key_node: &SyntaxNode,
        value: &SyntaxNode,
        loc: u32,
    ) -> Option<()> {
        let Ty::Named(_, types) = map_ty else {
            return None;
        };
        let [key_ty, val_ty] = types.as_ref() else {
            return None;
        };
        if value.kind() != BIN_EXPR
            || !self.is_prim_num(val_ty)
            || !(self.is_prim_scalar(key_ty) || self.l.is_head(key_ty, self.l.b.str_))
        {
            return None;
        }
        let mut operands = exprs(value);
        let call = operands.next()?;
        let rhs = operands.next()?;
        let simple = |n: &SyntaxNode| n.kind() == LITERAL || self.named_local(n).is_some();
        if call.kind() != METHOD_CALL_EXPR || !simple(&rhs) {
            return None;
        }
        let op = value
            .child_tokens()
            .find(|t| {
                matches!(
                    t.kind(),
                    PLUS | MINUS | STAR | SLASH | PERCENT | AMP | PIPE | CARET | SHL | SHR
                )
            })?
            .kind();
        let map = self.named_local(base)?;
        let key = self.named_local(key_node)?;
        if self.named_local(&call.children().next()?) != Some(map) {
            return None;
        }
        let span = call.trimmed_span();
        let rec = self.rec.rec.calls.get(&(span.start, span.end))?;
        let item = rec.item?;
        if !rec.method
            || !vow_hir::items::is_std_path(item.file(self.l.db).path(self.l.db))
            || info(self.l.db, item)?.name != "get_or"
        {
            return None;
        }
        let args = call.child(ARG_LIST)?;
        let mut args = args.children_of(ARG);
        let read_key = exprs(&args.next()?).next()?;
        let default = exprs(&args.next()?).next()?;
        if self.named_local(&read_key) != Some(key) || !simple(&default) {
            return None;
        }

        let find = self.l.prelude_item("__map_find")?;
        let write = self.l.prelude_item("__map_store_at")?;
        let Type::Struct { fields, .. } = self.l.p.types.get(self.f.local_ty(map)) else {
            return None;
        };
        let field = fields.iter().position(|(name, _)| name == "vals")?;
        let values = Place {
            local: map,
            proj: vec![Proj::Field(field as u32)],
        };
        let find = self.l.func(find, Subst::default().with(find, types));
        let write = self.l.func(write, Subst::default().with(write, types));
        let default = self.expr(&default);
        let map_arg = Arg::Val(Operand::Copy(map));
        let key_arg = Arg::Val(Operand::Copy(key));
        let int = self.l.int_ty();
        let val = self.l.ty(val_ty);
        let unit = self.l.unit();
        let read_loc = self.loc_of(&call);
        let slot = self.call_fn(find, vec![map_arg, key_arg.clone()], int, read_loc);
        let rhs = self.expr(&rhs);
        let op_loc = self.loc_of(value);
        let bool_ty = self.l.bool_ty();
        let zero = self.int_const(0);
        let found = self.tmp(
            bool_ty,
            Rvalue::BinOp(BinOp::Ge, slot.clone(), zero),
            read_loc,
        );
        let hit = self.new_block();
        let miss = self.new_block();
        let done = self.new_block();
        self.terminate(Terminator::If(found, hit, miss));

        self.cur = hit;
        // ListSet detaches shared values. Neither the keys nor the hash table
        // change on a hit, and the lookup key is not stored a second time.
        let list = self.tmp(
            self.place_ty(&values),
            Rvalue::Read(values.clone()),
            read_loc,
        );
        let old = self.call_intr(
            Intrinsic::ListGet,
            vec![Arg::Borrow(list), Arg::Val(slot.clone())],
            val,
            read_loc,
        );
        let new = self.binary_values(op, val_ty, old, rhs.clone(), op_loc);
        self.call_intr(
            Intrinsic::ListSet,
            vec![Arg::Inout(values), Arg::Val(slot.clone()), Arg::Val(new)],
            unit,
            loc,
        );
        self.goto_(done);

        self.cur = miss;
        let new = self.binary_values(op, val_ty, default, rhs, op_loc);
        self.call_fn(
            write,
            vec![
                Arg::Inout(Place::local(map)),
                key_arg,
                Arg::Val(new),
                Arg::Val(slot),
            ],
            unit,
            loc,
        );
        self.goto_(done);
        self.cur = done;
        Some(())
    }

    // ----- Places -----

    fn named_local(&self, n: &SyntaxNode) -> Option<LocalId> {
        if !matches!(n.kind(), PATH_EXPR | SELF_EXPR) {
            return None;
        }
        let span = n.first_token()?.span();
        if let Some(local) = self
            .rec
            .rec
            .uses
            .get(&(span.start, span.end))
            .and_then(|decl| self.vars.get(decl))
        {
            return Some(*local);
        }
        if n.kind() == SELF_EXPR {
            self.self_local()
        } else {
            None
        }
    }

    /// The place an expression denotes, for writing.
    pub fn place_expr(&mut self, n: &SyntaxNode) -> PlaceExpr {
        match n.kind() {
            PATH_EXPR | SELF_EXPR => {
                if let Some(local) = self.named_local(n) {
                    return PlaceExpr::Direct(Place::local(local));
                }
                self.temp_place(n)
            }
            PAREN_EXPR => match exprs(n).next() {
                Some(e) => self.place_expr(&e),
                None => self.temp_place(n),
            },
            FIELD_EXPR => {
                let Some(base) = n.children().next() else {
                    return self.temp_place(n);
                };
                let bt = self.node_vty(&base);
                let Some(proj) = self.field_proj(n, &bt) else {
                    return self.temp_place(n);
                };
                match self.place_expr(&base) {
                    PlaceExpr::Direct(mut p) => {
                        p.proj.push(proj);
                        PlaceExpr::Direct(p)
                    }
                    PlaceExpr::Field(b, mut ps) => {
                        ps.push(proj);
                        PlaceExpr::Field(b, ps)
                    }
                    other => PlaceExpr::Field(Box::new(other), vec![proj]),
                }
            }
            INDEX_EXPR => {
                let es: Vec<SyntaxNode> = exprs(n).collect();
                let (Some(base), Some(k)) = (es.first(), es.get(1)) else {
                    return self.temp_place(n);
                };
                let bt = self.node_vty(base);
                let bp = self.place_expr(base);
                let kv = self.expr(k);
                let kt = self.op_ty(&kv);
                let kl = self.into_local(kv, kt);
                if self.l.is_head(&bt, self.l.b.map) {
                    PlaceExpr::MapElem(Box::new(bp), kl, bt)
                } else {
                    PlaceExpr::ListElem(Box::new(bp), kl)
                }
            }
            _ => self.temp_place(n),
        }
    }

    fn temp_place(&mut self, n: &SyntaxNode) -> PlaceExpr {
        let v = self.expr(n);
        let t = self.op_ty(&v);
        let l = self.into_local(v, t);
        PlaceExpr::Direct(Place::local(l))
    }

    pub fn self_local(&self) -> Option<LocalId> {
        self.f
            .locals
            .iter()
            .position(|l| l.name == "self")
            .map(|i| LocalId(i as u32))
    }

    /// The projection for `base.name` or `base.0`.
    fn field_proj(&mut self, n: &SyntaxNode, bt: &Ty) -> Option<Proj> {
        if let Some(i) = n.child_tokens().find(|t| t.kind() == INT) {
            return i.text().parse::<u32>().ok().map(Proj::Field);
        }
        let name = n.child_tokens().filter(|t| t.kind() == IDENT).last()?;
        let tid = self.l.ty(bt);
        match self.l.p.types.get(tid) {
            Type::Struct { fields, .. } => fields
                .iter()
                .position(|f| f.0 == name.text())
                .map(|i| Proj::Field(i as u32)),
            _ => None,
        }
    }

    /// Opens a place for writing: list and map elements are taken out into
    /// temporaries, to be put back by [`FnCx::close`].
    fn open(&mut self, pe: &PlaceExpr) -> (Place, Vec<Writeback>) {
        match pe {
            PlaceExpr::Direct(p) => (p.clone(), Vec::new()),
            PlaceExpr::Field(b, ps) => {
                let (mut p, wbs) = self.open(b);
                p.proj.extend(ps.iter().copied());
                (p, wbs)
            }
            PlaceExpr::ListElem(b, idx) => {
                let (bp, mut wbs) = self.open(b);
                let et = match self.l.p.types.get(self.place_ty(&bp)) {
                    Type::List(e) => *e,
                    _ => self.l.unit(),
                };
                let t = self.temp(et);
                self.assign(
                    t,
                    Rvalue::Call(
                        Callee::Intrinsic(Intrinsic::ListGet),
                        vec![Arg::Inout(bp.clone()), Arg::Val(Operand::Copy(*idx))],
                    ),
                    0,
                );
                // Taking: the element is moved out; `ListGet` on an inout
                // list is a take, and the list keeps the slot for the put.
                wbs.push(Writeback::List(bp, *idx, t));
                (Place::local(t), wbs)
            }
            PlaceExpr::MapElem(b, k, mt) => {
                let (bp, mut wbs) = self.open(b);
                let vt = Lowerer::args(mt).get(1).cloned().unwrap_or(Ty::Error);
                let vty = self.l.ty(&vt);
                let t = self.temp(vty);
                let take = self.method_func(mt, "__take");
                if let Some(take) = take {
                    self.assign(
                        t,
                        Rvalue::Call(
                            Callee::Func(take),
                            vec![Arg::Inout(bp.clone()), Arg::Val(Operand::Copy(*k))],
                        ),
                        0,
                    );
                }
                wbs.push(Writeback::Map(bp, *k, t, mt.clone()));
                (Place::local(t), wbs)
            }
        }
    }

    fn close(&mut self, wbs: Vec<Writeback>) {
        for w in wbs.into_iter().rev() {
            match w {
                Writeback::List(bp, idx, t) => {
                    let unit = self.l.unit();
                    self.call_intr(
                        Intrinsic::ListSet,
                        vec![
                            Arg::Inout(bp),
                            Arg::Val(Operand::Copy(idx)),
                            Arg::Val(Operand::Move(t)),
                        ],
                        unit,
                        0,
                    );
                }
                Writeback::Map(bp, k, t, mt) => {
                    if let Some(put) = self.method_func(&mt, "__put") {
                        let unit = self.l.unit();
                        self.call_fn(
                            put,
                            vec![
                                Arg::Inout(bp),
                                Arg::Val(Operand::Copy(k)),
                                Arg::Val(Operand::Move(t)),
                            ],
                            unit,
                            0,
                        );
                    }
                }
            }
        }
    }

    pub fn place_ty(&self, p: &Place) -> TyId {
        let mut t = self.f.local_ty(p.local);
        for pr in &p.proj {
            t = match (pr, self.l.p.types.get(t)) {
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

    /// The function implementing `name` on the concrete type `t`.
    pub fn method_func(&mut self, t: &Ty, name: &str) -> Option<FuncId> {
        match self.l.method(t, name) {
            Some(Target::Item(item, sub)) => Some(self.l.func(item, sub)),
            Some(Target::Derived(d)) => {
                let tid = self.l.ty(t);
                Some(self.l.synth(Synth::Derived(d, tid)))
            }
            Some(Target::Family(..)) | None => {
                self.l.error(format!("no method `{name}` for `{t:?}`"));
                None
            }
        }
    }

    /// A value converted to `any I`: one function value per method, each
    /// holding its own reference to the value.
    pub fn make_any(&mut self, v: Operand, from: &Ty, want: &Ty) -> Operand {
        let ft = self.l.ty(from);
        let at = self.l.ty(want);
        let l = self.into_local(v, ft);
        let ms = self.l.any_methods(want);
        let mut fields = Vec::new();
        for (name, fty) in ms {
            let thunk = self.l.synth(Synth::AnyThunk(from.clone(), name, fty));
            fields.push(self.tmp(fty, Rvalue::Closure(thunk, vec![Operand::Copy(l)]), 0));
        }
        self.tmp(at, Rvalue::Struct(fields), 0)
    }

    /// A method call on an `any I` value: through its function value.
    pub fn dyn_call(
        &mut self,
        t: &Ty,
        name: &str,
        mut avs: Vec<Arg>,
        ret: TyId,
        loc: u32,
    ) -> Operand {
        let at = self.l.ty(t);
        let ms = self.l.any_methods(t);
        let Some(k) = ms.iter().position(|(n, _)| n == name) else {
            self.l
                .error(format!("`{name}` cannot be called on an `any` value"));
            return self.unit_const();
        };
        let fty = ms[k].1;
        let recv = match avs.first() {
            Some(Arg::Val(v)) | Some(Arg::Borrow(v)) => v.clone(),
            _ => return self.unit_const(),
        };
        avs.remove(0);
        let l = self.into_local(recv, at);
        let f = self.tmp(
            fty,
            Rvalue::Read(Place {
                local: l,
                proj: vec![Proj::Field(k as u32)],
            }),
            loc,
        );
        self.tmp(ret, Rvalue::Call(Callee::Value(f), avs), loc)
    }

    pub fn call_method_named(&mut self, t: &Ty, name: &str, args: Vec<Arg>, loc: u32) -> Operand {
        if matches!(t, Ty::Any(..)) {
            let ret = self.method_ret(t, name);
            return self.dyn_call(t, name, args, ret, loc);
        }
        let ret = self.method_ret(t, name);
        match self.method_func(t, name) {
            Some(f) => self.call_fn(f, args, ret, loc),
            None => self.unit_const(),
        }
    }

    fn method_ret(&mut self, t: &Ty, name: &str) -> TyId {
        let Some(m) = self.l.env().method(t, name) else {
            return self.l.unit();
        };
        let sig = fn_sig(self.l.db, m.item).sig.clone();
        let sub = Subst {
            self_ty: Some(t.clone()),
            ..Default::default()
        }
        .with(m.owner, &m.owner_args);
        let r = self.l.normalize(&sub.apply(&sig.ret));
        self.l.ty(&r)
    }

    // ----- Expressions -----

    pub fn expr(&mut self, n: &SyntaxNode) -> Operand {
        let ty = self.node_ty(n);
        let v = self.expr_inner(n, ty);
        let sp = n.trimmed_span();
        if let Some(want) = self.rec.rec.coercions.get(&(sp.start, sp.end)).cloned() {
            let from = self.node_vty(n);
            let want = self.concrete(&want);
            if !matches!(from, Ty::Any(..)) && !self.dead() {
                return self.make_any(v, &from, &want);
            }
        }
        if self.is_never(ty) && !self.dead() {
            self.terminate(Terminator::Unreachable);
        }
        v
    }

    fn expr_inner(&mut self, n: &SyntaxNode, ty: TyId) -> Operand {
        let loc = self.loc_of(n);
        match n.kind() {
            LITERAL => self.literal(n, ty),
            STRING => self.string(n),
            PATH_EXPR | SELF_EXPR => self.path_value(n, ty),
            PAREN_EXPR => match exprs(n).next() {
                Some(e) => self.expr(&e),
                None => self.unit_const(),
            },
            UNIT_EXPR => self.unit_const(),
            TUPLE_EXPR => {
                let vs: Vec<Operand> = exprs(n).map(|e| self.expr(&e)).collect();
                self.tmp(ty, Rvalue::Struct(vs), loc)
            }
            LIST_EXPR => {
                let es: Vec<SyntaxNode> = exprs(n).collect();
                let cap = self.int_const(es.len() as i128);
                let list = self.temp(ty);
                self.assign(
                    list,
                    Rvalue::Call(Callee::Intrinsic(Intrinsic::ListNew), vec![Arg::Val(cap)]),
                    loc,
                );
                for e in es {
                    let v = self.expr(&e);
                    let unit = self.l.unit();
                    self.call_intr(
                        Intrinsic::ListPush,
                        vec![Arg::Inout(Place::local(list)), Arg::Val(v)],
                        unit,
                        loc,
                    );
                }
                Operand::Copy(list)
            }
            MAP_EXPR => self.map_expr(n, ty, loc),
            STRUCT_LIT => self.struct_lit(n, ty, loc),
            CALL_EXPR | METHOD_CALL_EXPR => self.call(n, ty, loc),
            FIELD_EXPR => self.field_value(n, ty, loc),
            INDEX_EXPR => self.index_value(n, ty, loc),
            TRY_EXPR => self.try_expr(n, ty, loc),
            PREFIX_EXPR => self.prefix(n, ty, loc),
            BIN_EXPR => self.binary(n, ty, loc),
            RANGE_EXPR => self.range_expr(n, ty, loc),
            IF_EXPR => self.if_expr(n, ty),
            MATCH_EXPR => self.match_expr(n, ty),
            WHILE_EXPR | FOR_EXPR | LOOP_EXPR => self.loop_expr(n, ty),
            BREAK_EXPR => {
                let mut label = n
                    .child(LABEL)
                    .and_then(|l| ident(&l))
                    .map(|t| t.text().to_string());
                let mut v = exprs(n).next().map(|e| self.expr(&e));
                // `break n`: a name that labels no loop is the value.
                if let (Some(l), None) = (&label, &v) {
                    if self.find_loop(Some(l)).is_none() {
                        let tok = n.child(LABEL).and_then(|l| ident(&l));
                        if let (Some(tok), Some(lp)) = (tok, self.find_loop(None)) {
                            let t = match self.loops[lp].result {
                                Some(r) => self.f.local_ty(r),
                                None => self.l.unit(),
                            };
                            let sp = tok.span();
                            let ln = n.child(LABEL).unwrap_or_else(|| n.clone());
                            v = Some(self.name_value(sp.start, sp.end, &ln, t, &tok));
                            label = None;
                        }
                    }
                }
                let Some(lp) = self.find_loop(label.as_deref()) else {
                    return self.unit_const();
                };
                let (brk, res) = (self.loops[lp].brk, self.loops[lp].result);
                if let (Some(r), Some(v)) = (res, v) {
                    self.assign(r, Rvalue::Use(v), loc);
                }
                self.terminate(Terminator::Goto(brk));
                self.unit_const()
            }
            CONTINUE_EXPR => {
                let label = n
                    .child(LABEL)
                    .and_then(|l| ident(&l))
                    .map(|t| t.text().to_string());
                if let Some(lp) = self.find_loop(label.as_deref()) {
                    let c = self.loops[lp].cont;
                    self.terminate(Terminator::Goto(c));
                }
                self.unit_const()
            }
            RETURN_EXPR => {
                let v = match exprs(n).next() {
                    Some(e) => self.expr(&e),
                    None => self.unit_const(),
                };
                if self.dead() {
                    return self.unit_const();
                }
                let rl = self.ret_local;
                self.assign(rl, Rvalue::Use(v), loc);
                let rb = self.ret_block;
                self.terminate(Terminator::Goto(rb));
                self.unit_const()
            }
            CLOSURE_EXPR => self.closure(n, ty, loc),
            BLOCK => self.block(n),
            _ => {
                self.l.error(format!(
                    "cannot generate code for `{}` yet",
                    n.text().trim()
                ));
                self.unit_const()
            }
        }
    }

    fn find_loop(&self, label: Option<&str>) -> Option<usize> {
        match label {
            None => self.loops.len().checked_sub(1),
            Some(l) => self
                .loops
                .iter()
                .rposition(|x| x.label.as_deref() == Some(l)),
        }
    }

    /// IR stores floats in an f64 slot. Round directly from the source to the
    /// target width so a binary64 intermediate cannot erase a binary32 tie-break.
    pub(super) fn numeric_literal(&self, token: &SyntaxToken, ty: TyId, negative: bool) -> Operand {
        let target = self.l.p.types.get(ty);
        let value = if token.kind() == INT {
            let magnitude = int_value(token.text());
            let n = if negative { -magnitude } else { magnitude };
            match target {
                Type::Float { bits: 32 } => Const::Float(f64::from(n as f32)),
                Type::Float { .. } => Const::Float(n as f64),
                _ => Const::Int(n),
            }
        } else {
            let digits = token.text().replace('_', "");
            let n = match target {
                Type::Float { bits: 32 } => f64::from(digits.parse::<f32>().unwrap_or(0.0)),
                _ => digits.parse::<f64>().unwrap_or(0.0),
            };
            Const::Float(if negative { -n } else { n })
        };
        Operand::Const(value, ty)
    }

    fn literal(&mut self, n: &SyntaxNode, ty: TyId) -> Operand {
        let Some(t) = n.first_token() else {
            return self.unit_const();
        };
        match t.kind() {
            TRUE_KW => self.bool_const(true),
            FALSE_KW => self.bool_const(false),
            INT | FLOAT => self.numeric_literal(&t, ty, false),
            _ => self.unit_const(),
        }
    }

    fn string(&mut self, n: &SyntaxNode) -> Operand {
        // A raw string.
        if let Some(t) = n.child_tokens().find(|t| t.kind() == RAW_STRING) {
            let s = raw_string(t.text());
            return self.str_const(&s);
        }
        let has_interp = n.child(INTERPOLATION).is_some();
        let multiline = n
            .child_tokens()
            .next()
            .is_some_and(|t| t.text() == "\"\"\"");
        let parts = string_parts(n, multiline);
        if !has_interp {
            let s: String = parts
                .into_iter()
                .map(|p| match p {
                    Part::Text(t) => t,
                    Part::Expr(_) => String::new(),
                })
                .collect();
            return self.str_const(&s);
        }
        let loc = self.loc_of(n);
        let sbt = self.l.intern(Type::StrBuilder);
        let cap = self.int_const(16);
        let sb = self.temp(sbt);
        self.assign(
            sb,
            Rvalue::Call(Callee::Intrinsic(Intrinsic::SbNew), vec![Arg::Val(cap)]),
            loc,
        );
        for p in parts {
            match p {
                Part::Text(t) if t.is_empty() => {}
                Part::Text(t) => {
                    let s = self.str_const(&t);
                    let unit = self.l.unit();
                    self.call_intr(
                        Intrinsic::SbPushStr,
                        vec![Arg::Inout(Place::local(sb)), Arg::Borrow(s)],
                        unit,
                        loc,
                    );
                }
                Part::Expr(e) => {
                    let et = self.node_vty(&e);
                    let v = self.expr(&e);
                    self.write_value(&et, v, sb, true, loc);
                }
            }
        }
        let st = self.l.str_ty();
        self.call_intr(
            Intrinsic::SbFinish,
            vec![Arg::Val(Operand::Move(sb))],
            st,
            loc,
        )
    }

    /// Writes a value's printed form into a builder: a top-level `Str` raw,
    /// anything else through `write_to`.
    pub fn write_value(&mut self, t: &Ty, v: Operand, sb: LocalId, raw: bool, loc: u32) {
        let unit = self.l.unit();
        if raw && self.l.is_head(t, self.l.b.str_) {
            self.call_intr(
                Intrinsic::SbPushStr,
                vec![Arg::Inout(Place::local(sb)), Arg::Borrow(v)],
                unit,
                loc,
            );
            return;
        }
        if matches!(t, Ty::Any(..)) {
            self.dyn_call(
                t,
                "write_to",
                vec![Arg::Val(v), Arg::Inout(Place::local(sb))],
                unit,
                loc,
            );
            return;
        }
        if let Some(f) = self.method_func(t, "write_to") {
            self.call_fn(
                f,
                vec![Arg::Val(v), Arg::Inout(Place::local(sb))],
                unit,
                loc,
            );
        }
    }

    fn path_value(&mut self, n: &SyntaxNode, ty: TyId) -> Operand {
        let Some(tok) = n.first_token() else {
            return self.unit_const();
        };
        let s = tok.span();
        self.name_value(s.start, s.end, n, ty, &tok)
    }

    fn name_value(
        &mut self,
        start: u32,
        end: u32,
        n: &SyntaxNode,
        ty: TyId,
        tok: &SyntaxToken,
    ) -> Operand {
        let loc = self.loc_of(n);
        if let Some(decl) = self.rec.rec.uses.get(&(start, end)).copied() {
            return self.read_var(decl, ty, tok.text());
        }
        if n.kind() == SELF_EXPR {
            if let Some(l) = self.self_local() {
                return self.tmp(ty, Rvalue::Use(Operand::Copy(l)), 0);
            }
        }
        match self.rec.rec.values.get(&(start, end)).cloned() {
            Some(v) => self.value_rec(v, ty, loc),
            None => {
                self.l.error(format!(
                    "cannot generate code for the name `{}`",
                    tok.text()
                ));
                self.unit_const()
            }
        }
    }

    /// Reads a local: a copy of its value.
    pub fn read_var(&mut self, decl: (u32, u32), ty: TyId, name: &str) -> Operand {
        if let Some(l) = self.vars.get(&decl).copied() {
            let t = self.f.local_ty(l);
            return self.tmp(t, Rvalue::Use(Operand::Copy(l)), 0);
        }
        // A capture of a closure.
        if let Some(env) = self.env {
            if let Some(i) = self.captures.iter().position(|c| *c == decl) {
                // The capture's type is the environment field's; the type
                // the caller knows may be unresolved.
                let env_t = self.f.local_ty(env);
                let ty = match self.l.p.types.get(env_t) {
                    Type::Box(inner) => match self.l.p.types.get(*inner) {
                        Type::Struct { fields, .. } => fields.get(i).map(|f| f.1).unwrap_or(ty),
                        _ => ty,
                    },
                    _ => ty,
                };
                return self.tmp(
                    ty,
                    Rvalue::Read(Place {
                        local: env,
                        proj: vec![Proj::Deref, Proj::Field(i as u32)],
                    }),
                    0,
                );
            }
        }
        self.l.error(format!("cannot find the variable `{name}`"));
        self.unit_const()
    }

    pub fn value_rec(&mut self, v: ValueRec, ty: TyId, loc: u32) -> Operand {
        match v {
            ValueRec::Variant(_, i) => {
                // A unit variant, or a constructor used as a function.
                match self.l.p.types.get(ty).clone() {
                    Type::Fn { ret, .. } => {
                        let f = self.l.synth(Synth::VariantValue(ret, i));
                        self.tmp(ty, Rvalue::Closure(f, Vec::new()), loc)
                    }
                    _ => self.tmp(ty, Rvalue::Variant(i, Vec::new()), loc),
                }
            }
            ValueRec::Fn {
                item,
                generic_args,
                inst,
            } => {
                let target = self.resolve_fn(item, &generic_args, &inst);
                let f = match target {
                    Some(f) => f,
                    None => return self.unit_const(),
                };
                let w = self.l.synth(Synth::FnValue(f));
                self.tmp(ty, Rvalue::Closure(w, Vec::new()), loc)
            }
            ValueRec::Const(id, self_ty) => {
                let st = self_ty.map(|t| self.concrete(&t));
                // Constants of built-in types are computed here.
                if let Some(c) = self.builtin_const(id, ty) {
                    return c;
                }
                let mut sub = Subst::default();
                if let Some(st) = st {
                    sub.self_ty = Some(st.clone());
                    if let Some(o) = info(self.l.db, id).and_then(|i| i.parent) {
                        if let Some(m) = self.l.env().method(
                            &st,
                            &info(self.l.db, id).map(|i| i.name).unwrap_or_default(),
                        ) {
                            sub = sub.with(o, &m.owner_args);
                            let f = self.l.func(m.item, sub);
                            return self.call_fn(f, Vec::new(), ty, loc);
                        }
                    }
                }
                let f = self.l.func(id, sub);
                self.call_fn(f, Vec::new(), ty, loc)
            }
        }
    }

    fn builtin_const(&mut self, id: ItemId, ty: TyId) -> Option<Operand> {
        let name = info(self.l.db, id).map(|i| i.name)?;
        if !vow_hir::items::is_std_path(id.file(self.l.db).path(self.l.db)) {
            return None;
        }
        let t = self.l.p.types.get(ty).clone();
        match t {
            Type::Int { bits, signed } => {
                let (min, max): (i128, i128) = if signed {
                    (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
                } else {
                    (0, (1i128 << bits) - 1)
                };
                let v = match name.as_str() {
                    "MIN" => min,
                    "MAX" => max,
                    _ => return None,
                };
                Some(Operand::Const(Const::Int(v), ty))
            }
            Type::Float { bits } => {
                let v = match (name.as_str(), bits) {
                    ("PI", 32) => f64::from(std::f32::consts::PI),
                    ("PI", _) => std::f64::consts::PI,
                    ("E", 32) => f64::from(std::f32::consts::E),
                    ("E", _) => std::f64::consts::E,
                    ("INFINITY", _) => f64::INFINITY,
                    ("NEG_INFINITY", _) => f64::NEG_INFINITY,
                    ("NAN", _) => f64::NAN,
                    ("EPSILON", 32) => f32::EPSILON as f64,
                    ("EPSILON", _) => f64::EPSILON,
                    ("MIN", 32) => f32::MIN as f64,
                    ("MIN", _) => f64::MIN,
                    ("MAX", 32) => f32::MAX as f64,
                    ("MAX", _) => f64::MAX,
                    _ => return None,
                };
                Some(Operand::Const(Const::Float(v), ty))
            }
            _ => None,
        }
    }

    /// The IR function a function item reaches with these type arguments.
    pub fn resolve_fn(
        &mut self,
        item: ItemId,
        generic_args: &[Ty],
        inst: &vow_types::record::Inst,
    ) -> Option<FuncId> {
        match self.resolve_target(item, generic_args, inst)? {
            Target::Item(i, s) => Some(self.l.func(i, s)),
            Target::Derived(d) => {
                let st = inst.self_ty.as_ref().map(|t| self.concrete(t))?;
                let tid = self.l.ty(&st);
                Some(self.l.synth(Synth::Derived(d, tid)))
            }
            Target::Family(..) => {
                self.l.error("a numeric method used as a value");
                None
            }
        }
    }

    pub fn resolve_target(
        &mut self,
        item: ItemId,
        generic_args: &[Ty],
        inst: &vow_types::record::Inst,
    ) -> Option<Target> {
        let args: Vec<Ty> = generic_args.iter().map(|t| self.concrete(t)).collect();
        let owner_args: Vec<Ty> = inst.owner_args.iter().map(|t| self.concrete(t)).collect();
        let self_ty = inst.self_ty.as_ref().map(|t| self.concrete(t));
        let it = info(self.l.db, item)?;
        let owner = it.parent;
        let name = it.name.clone();
        let target = match (owner, &self_ty) {
            (Some(o), Some(st)) => {
                let okind = info(self.l.db, o).map(|i| i.kind);
                if okind == Some(ItemKind::Interface) {
                    // Dispatch on the concrete receiver type.
                    match self.l.method(st, &name) {
                        Some(t) => t,
                        None => {
                            self.l.error(format!("no `{name}` for `{st:?}`"));
                            return None;
                        }
                    }
                } else {
                    self.l.target(item, o, &owner_args, st, &name)?
                }
            }
            (Some(o), None) => {
                let st = vow_types::lower::impl_def(self.l.db, o).self_ty.clone();
                let st = Subst::default().with(o, &owner_args).apply(&st);
                self.l.target(item, o, &owner_args, &st, &name)?
            }
            _ => Target::Item(item, Subst::default()),
        };
        // The function's own type arguments.
        Some(match target {
            Target::Item(i, s) => {
                let s = if i == item {
                    s.with(item, &args)
                } else {
                    // A default or implementing method reached through an
                    // interface: its own parameters line up with the
                    // interface method's.
                    s.with(i, &args)
                };
                Target::Item(i, s)
            }
            Target::Family(i, s, t) => Target::Family(i, s.with(i, &args), t),
            d => d,
        })
    }

    // ----- Calls -----

    fn call(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let s = n.trimmed_span();
        let Some(c) = self.rec.rec.calls.get(&(s.start, s.end)).cloned() else {
            // `old(x)` in an `ensures` clause.
            if let Some(l) = self.olds.get(&(self.item, key(n))).copied() {
                let t = self.f.local_ty(l);
                return self.tmp(t, Rvalue::Use(Operand::Copy(l)), 0);
            }
            self.l.error(format!(
                "cannot generate code for the call `{}`",
                n.text().trim()
            ));
            return self.unit_const();
        };
        let args: Vec<SyntaxNode> = n
            .child(ARG_LIST)
            .map(|a| {
                a.children_of(ARG)
                    .filter_map(|a| exprs(&a).next())
                    .collect()
            })
            .unwrap_or_default();
        // Built-in forms that need the call's source.
        if let Some(item) = c.item {
            if let Some(v) = self.builtin_form(item, &args, ty, loc) {
                return v;
            }
        }
        if let Some((_, vi)) = c.inst.variant {
            let vals: Vec<Operand> = args.iter().map(|a| self.expr(a)).collect();
            return self.make_variant(ty, vi, vals, loc);
        }
        // The receiver of a method call.
        let recv = if c.method { n.children().next() } else { None };
        match c.item {
            Some(item) => self.item_call(item, &c, recv.as_ref(), &args, ty, loc),
            None => {
                // A function value: a local, a field or any expression.
                let callee = if n.kind() == METHOD_CALL_EXPR {
                    let base = n.children().next();
                    let name = n.child_tokens().filter(|t| t.kind() == IDENT).last();
                    match (base, name) {
                        (Some(b), Some(nm)) => {
                            let bt = self.node_vty(&b);
                            let bv = self.expr(&b);
                            let btid = self.op_ty(&bv);
                            let bl = self.into_local(bv, btid);
                            let btid2 = self.l.ty(&bt);
                            let fi = match self.l.p.types.get(btid2) {
                                Type::Struct { fields, .. } => {
                                    fields.iter().position(|f| f.0 == nm.text()).unwrap_or(0)
                                }
                                _ => 0,
                            };
                            let ft = match self.l.p.types.get(btid) {
                                Type::Struct { fields, .. } => fields[fi].1,
                                _ => btid,
                            };
                            self.tmp(
                                ft,
                                Rvalue::Read(Place {
                                    local: bl,
                                    proj: vec![Proj::Field(fi as u32)],
                                }),
                                loc,
                            )
                        }
                        _ => self.unit_const(),
                    }
                } else {
                    match n.children().next() {
                        Some(cn) => self.expr(&cn),
                        None => self.unit_const(),
                    }
                };
                let mut avs = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    if c.inout.get(i).copied().unwrap_or(false) {
                        let pe = self.place_expr(a);
                        let (p, _wb) = self.open(&pe);
                        avs.push(Arg::Inout(p));
                    } else {
                        let v = self.expr(a);
                        avs.push(Arg::Val(v));
                    }
                }
                self.tmp(ty, Rvalue::Call(Callee::Value(callee), avs), loc)
            }
        }
    }

    pub fn make_variant(&mut self, ty: TyId, vi: u32, vals: Vec<Operand>, loc: u32) -> Operand {
        let fields = match self.l.p.types.get(ty) {
            Type::Enum { variants, .. } => variants
                .get(vi as usize)
                .map(|v| v.1.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let mut out = Vec::new();
        for (i, v) in vals.into_iter().enumerate() {
            let ft = fields.get(i).copied();
            match ft.map(|f| self.l.p.types.get(f).clone()) {
                Some(Type::Box(_))
                    if !matches!(self.l.p.types.get(self.op_ty(&v)), Type::Box(_)) =>
                {
                    let b = self.call_intr(Intrinsic::BoxNew, vec![Arg::Val(v)], ft.unwrap(), loc);
                    out.push(b);
                }
                _ => out.push(v),
            }
        }
        self.tmp(ty, Rvalue::Variant(vi, out), loc)
    }

    fn item_call(
        &mut self,
        item: ItemId,
        c: &CallRec,
        recv: Option<&SyntaxNode>,
        args: &[SyntaxNode],
        ty: TyId,
        loc: u32,
    ) -> Operand {
        let sig = fn_sig(self.l.db, item).sig.clone();
        let self_inout = sig.self_param == Some(true);
        // The prelude length methods only read their receiver. Lower both call
        // syntaxes directly so callers can use the length without an owned copy.
        let receiver = match (recv, args) {
            (Some(r), []) => Some(r),
            (None, [r]) if c.inst.self_arg => Some(r),
            _ => None,
        };
        if let (Some(r), Some(owner)) = (receiver, sig.owner) {
            if vow_hir::items::is_std_path(item.file(self.l.db).path(self.l.db))
                && info(self.l.db, item).is_some_and(|i| i.name == "len")
                && info(self.l.db, owner).is_some_and(|i| i.kind == ItemKind::Impl)
            {
                let imp = vow_types::lower::impl_def(self.l.db, owner);
                let length = if self.l.is_head(&imp.self_ty, self.l.b.list) {
                    Some(Intrinsic::ListLen)
                } else if self.l.is_head(&imp.self_ty, self.l.b.str_) {
                    Some(Intrinsic::StrLen)
                } else {
                    None
                };
                if let Some(length) = length {
                    let value = self
                        .named_local(r)
                        .map(Operand::Copy)
                        .unwrap_or_else(|| self.expr(r));
                    return self.call_intr(length, vec![Arg::Borrow(value)], ty, loc);
                }
            }
        }
        // Arguments, receiver first.
        // A borrowed intrinsic parameter may refer directly to a local if
        // evaluating the remaining arguments cannot change its value.
        let borrowed = if !sig.has_body
            && recv.is_none()
            && !c.inout.contains(&true)
            && vow_hir::items::is_std_path(item.file(self.l.db).path(self.l.db))
        {
            match info(self.l.db, item) {
                Some(i)
                    if matches!(i.name.as_str(), "__hash" | "__eq")
                        && args.first().is_some_and(|arg| {
                            self.l.is_head(&self.node_vty(arg), self.l.b.str_)
                        }) =>
                {
                    if i.name == "__eq" {
                        &[0, 1][..]
                    } else {
                        &[0][..]
                    }
                }
                Some(i) => {
                    super::builtin::intrinsic_of(&i.name).map_or(&[][..], |(_, borrowed)| borrowed)
                }
                None => &[],
            }
        } else {
            &[]
        };
        let mut avs: Vec<Arg> = Vec::new();
        let mut wbs: Vec<Writeback> = Vec::new();
        if let Some(r) = recv {
            if self_inout {
                let pe = self.place_expr(r);
                let (p, w) = self.open(&pe);
                wbs.extend(w);
                avs.push(Arg::Inout(p));
            } else {
                let v = self.expr(r);
                avs.push(Arg::Val(v));
            }
        }
        for (i, a) in args.iter().enumerate() {
            let inout = if c.inst.self_arg && i == 0 {
                self_inout
            } else {
                c.inout.get(i).copied().unwrap_or(false)
            };
            if inout {
                let pe = self.place_expr(a);
                let (p, w) = self.open(&pe);
                wbs.extend(w);
                avs.push(Arg::Inout(p));
            } else {
                let local = if borrowed.contains(&i)
                    && args[i + 1..]
                        .iter()
                        .all(|later| later.kind() == LITERAL || self.named_local(later).is_some())
                {
                    self.named_local(a)
                } else {
                    None
                };
                let v = local.map(Operand::Copy).unwrap_or_else(|| self.expr(a));
                avs.push(Arg::Val(v));
            }
        }
        if self.dead() {
            return self.unit_const();
        }
        let r = self.call_item(item, &c.generic_args, &c.inst, avs, ty, loc);
        self.close(wbs);
        r
    }

    /// Calls an item with lowered arguments.
    pub fn call_item(
        &mut self,
        item: ItemId,
        generic_args: &[Ty],
        inst: &vow_types::record::Inst,
        avs: Vec<Arg>,
        ty: TyId,
        loc: u32,
    ) -> Operand {
        let sig = fn_sig(self.l.db, item).sig.clone();
        let name = info(self.l.db, item).map(|i| i.name).unwrap_or_default();
        let std = vow_hir::items::is_std_path(item.file(self.l.db).path(self.l.db));
        if std
            && name == "push_str"
            && sig.self_param.is_some()
            && matches!(avs.as_slice(), [Arg::Inout(builder), Arg::Val(_)]
                if matches!(self.l.p.types.get(self.place_ty(builder)), Type::StrBuilder))
        {
            // The prelude wrapper only forwards these arguments. Lower
            // its borrowed string at the call site to avoid an owned call.
            return self.intrinsic("__sb_push_str", &[], avs, ty, loc);
        }
        // These prelude methods operate modulo the receiver's bit width.
        // Keeping that width also avoids checked conversions through signed Int.
        if std && sig.self_param.is_some() && matches!(self.l.p.types.get(ty), Type::Int { .. }) {
            let op = match name.as_str() {
                "wrapping_add" => Some(BinOp::WAdd),
                "wrapping_sub" => Some(BinOp::WSub),
                "wrapping_mul" => Some(BinOp::WMul),
                _ => None,
            };
            if let (Some(op), [Arg::Val(a), Arg::Val(b)]) = (op, avs.as_slice()) {
                if self.op_ty(a) == ty && self.op_ty(b) == ty {
                    return self.tmp(ty, Rvalue::BinOp(op, a.clone(), b.clone()), loc);
                }
            }
        }
        // Intrinsics: bodyless standard library functions named `__...`.
        if std && !sig.has_body && name.starts_with("__") {
            let gargs: Vec<Ty> = generic_args.iter().map(|t| self.concrete(t)).collect();
            return self.intrinsic(&name, &gargs, avs, ty, loc);
        }
        // A method of an interface called on an `any` value.
        if let Some(st) = inst.self_ty.as_ref().map(|t| self.concrete(t)) {
            let owner = info(self.l.db, item).and_then(|i| i.parent);
            let iface =
                owner.and_then(|o| info(self.l.db, o)).map(|i| i.kind) == Some(ItemKind::Interface);
            if iface && matches!(st, Ty::Any(..)) {
                return self.dyn_call(&st, &name, avs, ty, loc);
            }
        }
        match self.resolve_target(item, generic_args, inst) {
            Some(Target::Item(i, s)) => {
                let isig = fn_sig(self.l.db, i).sig.clone();
                let iname = info(self.l.db, i).map(|x| x.name).unwrap_or_default();
                let istd = vow_hir::items::is_std_path(i.file(self.l.db).path(self.l.db));
                if istd && !isig.has_body {
                    // A built-in method without a Vow body yet.
                    let st = s.self_ty.clone();
                    return self.builtin_method(&iname, st.as_ref(), avs, ty, loc);
                }
                let f = self.l.func(i, s);
                self.call_fn(f, avs, ty, loc)
            }
            Some(Target::Derived(d)) => {
                let st = inst
                    .self_ty
                    .as_ref()
                    .map(|t| self.concrete(t))
                    .unwrap_or(Ty::Error);
                let tid = self.l.ty(&st);
                let f = self.l.synth(Synth::Derived(d, tid));
                self.call_fn(f, avs, ty, loc)
            }
            Some(Target::Family(i, s, base)) => {
                let st = inst
                    .self_ty
                    .as_ref()
                    .map(|t| self.concrete(t))
                    .unwrap_or(Ty::Error);
                self.family_call(i, s, &base, &st, &name, avs, ty, loc)
            }
            None => self.unit_const(),
        }
    }

    /// A method of `Int` or `Float` called on a narrower type: widen the
    /// receiver-typed arguments, call, and narrow the result.
    #[allow(clippy::too_many_arguments)]
    fn family_call(
        &mut self,
        item: ItemId,
        sub: Subst,
        base: &Ty,
        st: &Ty,
        name: &str,
        avs: Vec<Arg>,
        ty: TyId,
        loc: u32,
    ) -> Operand {
        let stid = self.l.ty(st);
        let btid = self.l.ty(base);
        // Convert from the receiver's own width and signedness. Going through
        // Int first loses the upper half of UInt64 even for UInt64.to_uint64().
        if vow_hir::items::is_std_path(item.file(self.l.db).path(self.l.db))
            && matches!(self.l.p.types.get(stid), Type::Int { .. })
            && matches!(avs.as_slice(), [Arg::Val(_)])
        {
            let method = name
                .strip_prefix("wrap_")
                .or_else(|| name.strip_prefix("try_"))
                .unwrap_or(name);
            if matches!(
                method,
                "to_int"
                    | "to_int8"
                    | "to_int16"
                    | "to_int32"
                    | "to_int64"
                    | "to_uint8"
                    | "to_uint16"
                    | "to_uint32"
                    | "to_uint64"
            ) {
                if name.starts_with("try_") {
                    return self.intrinsic("__try_convert", std::slice::from_ref(st), avs, ty, loc);
                }
                let op = if name.starts_with("wrap_") {
                    Intrinsic::Wrap
                } else {
                    Intrinsic::Convert
                };
                return self.call_intr(op, avs, ty, loc);
            }
        }
        // Formatting UInt64 uses all 64 bits, including values above Int.MAX.
        if name == "to_str"
            && matches!(
                self.l.p.types.get(stid),
                Type::Int {
                    bits: 64,
                    signed: false
                }
            )
        {
            if let Some(Arg::Val(v)) = avs.first() {
                let unsigned = self.bool_const(true);
                return self.call_intr(
                    Intrinsic::IntToStr,
                    vec![Arg::Val(v.clone()), Arg::Val(unsigned)],
                    ty,
                    loc,
                );
            }
        }
        // A Float32 prints in its own shortest form, not as the widened Float.
        if name == "to_str" && matches!(self.l.p.types.get(stid), Type::Float { bits: 32 }) {
            if let Some(Arg::Val(v)) = avs.into_iter().next() {
                return self.call_intr(Intrinsic::FloatToStr, vec![Arg::Val(v)], ty, loc);
            }
            return self.unit_const();
        }
        let mut out = Vec::new();
        for a in avs {
            match a {
                Arg::Val(v) if self.op_ty(&v) == stid => {
                    let w = self.call_intr(Intrinsic::Convert, vec![Arg::Val(v)], btid, loc);
                    out.push(Arg::Val(w));
                }
                other => out.push(other),
            }
        }
        let isig = fn_sig(self.l.db, item).sig.clone();
        let iret = self.l.normalize(&sub.apply(&isig.ret));
        let iret_t = self.l.ty(&iret);
        // Shifts and `checked_rem` depend on the receiver's width: a type
        // narrower than `Int`, or unsigned, runs the prelude's
        // `__int_f_<name>` helper with its width and signedness; `Int`
        // itself keeps the method's lean 64-bit body.
        let narrow = match self.l.p.types.get(stid).clone() {
            Type::Int { bits, signed } if bits < 64 || !signed => Some((bits, signed)),
            _ => None,
        };
        let helper =
            narrow.and_then(|n| Some((self.l.prelude_item(&format!("__int_f_{name}"))?, n)));
        let r = if let Some((h, (bits, signed))) = helper {
            let it = self.l.int_ty();
            let bt = self.l.bool_ty();
            out.push(Arg::Val(Operand::Const(Const::Int(i128::from(bits)), it)));
            out.push(Arg::Val(Operand::Const(Const::Bool(signed), bt)));
            let f = self.l.func(h, Subst::default());
            self.call_fn(f, out, iret_t, loc)
        } else if isig.has_body {
            let f = self.l.func(item, sub);
            self.call_fn(f, out, iret_t, loc)
        } else {
            self.builtin_method(name, Some(base), out, iret_t, loc)
        };
        if iret_t == ty {
            return r;
        }
        if iret_t == btid && ty == stid {
            let conv = if name.starts_with("wrapping_") {
                Intrinsic::Wrap
            } else {
                Intrinsic::Convert
            };
            if name.starts_with("saturating_") {
                return self.saturate(r, btid, stid, loc);
            }
            return self.call_intr(conv, vec![Arg::Val(r)], ty, loc);
        }
        // `checked_*`: Option[Int] to Option[Int8].
        self.narrow_option(r, iret_t, ty, loc)
    }

    fn saturate(&mut self, v: Operand, from: TyId, to: TyId, loc: u32) -> Operand {
        let (bits, signed) = match self.l.p.types.get(to) {
            Type::Int { bits, signed } => (*bits, *signed),
            _ => return self.call_intr(Intrinsic::Convert, vec![Arg::Val(v)], to, loc),
        };
        let (min, max): (i128, i128) = if signed {
            (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
        } else {
            (0, (1i128 << bits) - 1)
        };
        let bt = self.l.bool_ty();
        let vl = self.into_local(v, from);
        let res = self.temp(to);
        let lo = self.call_intr_bin(
            BinOp::Lt,
            Operand::Copy(vl),
            Operand::Const(Const::Int(min), from),
            bt,
        );
        let b_lo = self.new_block();
        let b_chk = self.new_block();
        let b_hi = self.new_block();
        let b_mid = self.new_block();
        let done = self.new_block();
        self.terminate(Terminator::If(lo, b_lo, b_chk));
        self.cur = b_lo;
        self.assign(res, Rvalue::Use(Operand::Const(Const::Int(min), to)), loc);
        self.goto_(done);
        self.cur = b_chk;
        let hi = self.call_intr_bin(
            BinOp::Gt,
            Operand::Copy(vl),
            Operand::Const(Const::Int(max), from),
            bt,
        );
        self.terminate(Terminator::If(hi, b_hi, b_mid));
        self.cur = b_hi;
        self.assign(res, Rvalue::Use(Operand::Const(Const::Int(max), to)), loc);
        self.goto_(done);
        self.cur = b_mid;
        let c = self.call_intr(
            Intrinsic::Convert,
            vec![Arg::Val(Operand::Copy(vl))],
            to,
            loc,
        );
        self.assign(res, Rvalue::Use(c), loc);
        self.goto_(done);
        self.cur = done;
        Operand::Copy(res)
    }

    fn call_intr_bin(&mut self, op: BinOp, a: Operand, b: Operand, t: TyId) -> Operand {
        self.tmp(t, Rvalue::BinOp(op, a, b), 0)
    }

    pub fn goto_(&mut self, b: BlockId) {
        self.terminate(Terminator::Goto(b));
    }

    /// Converts `Option[Int]` to `Option[Int8]`, `None` when it does not fit.
    pub fn narrow_option(&mut self, v: Operand, from: TyId, to: TyId, loc: u32) -> Operand {
        let inner = |types: &Types, t: TyId| match types.get(t) {
            Type::Enum { variants, .. } => variants.get(1).and_then(|v| v.1.first().copied()),
            _ => None,
        };
        let (Some(fi), Some(ti)) = (inner(&self.l.p.types, from), inner(&self.l.p.types, to))
        else {
            return self.call_intr(Intrinsic::Convert, vec![Arg::Val(v)], to, loc);
        };
        let src = self.into_local(v, from);
        let res = self.temp(to);
        let it = self.l.int_ty();
        let tag = self.tmp(it, Rvalue::Tag(Place::local(src)), loc);
        let some = self.new_block();
        let none = self.new_block();
        let done = self.new_block();
        self.terminate(Terminator::Switch(tag, vec![(1, some)], none));
        self.cur = none;
        self.assign(res, Rvalue::Variant(0, Vec::new()), loc);
        self.goto_(done);
        self.cur = some;
        let x = self.tmp(
            fi,
            Rvalue::Read(Place {
                local: src,
                proj: vec![Proj::VariantField(1, 0)],
            }),
            loc,
        );
        // Fits when converting there and back gives the same value.
        let narrowed = self.call_intr(Intrinsic::Wrap, vec![Arg::Val(x.clone())], ti, loc);
        let back = self.call_intr(Intrinsic::Wrap, vec![Arg::Val(narrowed.clone())], fi, loc);
        let bt = self.l.bool_ty();
        let mut same = self.call_intr_bin(BinOp::Eq, back, x.clone(), bt);
        // A negative signed value can round-trip through unsigned bits (and
        // vice versa). A fallible conversion must preserve the numeric value.
        let signed_side = match (self.l.p.types.get(fi), self.l.p.types.get(ti)) {
            (Type::Int { signed: true, .. }, Type::Int { signed: false, .. }) => Some((x, fi)),
            (Type::Int { signed: false, .. }, Type::Int { signed: true, .. }) => {
                Some((narrowed.clone(), ti))
            }
            _ => None,
        };
        if let Some((v, t)) = signed_side {
            let nonnegative =
                self.call_intr_bin(BinOp::Ge, v, Operand::Const(Const::Int(0), t), bt);
            same = self.call_intr_bin(BinOp::And, same, nonnegative, bt);
        }
        let yes = self.new_block();
        self.terminate(Terminator::If(same, yes, none));
        self.cur = yes;
        self.assign(res, Rvalue::Variant(1, vec![narrowed]), loc);
        self.goto_(done);
        self.cur = done;
        Operand::Copy(res)
    }

    // ----- Fields, indexes, operators -----

    fn field_value(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        // A qualified name: `Color.Red`, `m.f`, `Type.CONST`.
        if let Some(name) = n.child_tokens().filter(|t| t.kind() == IDENT).last() {
            let s = name.span();
            if let Some(v) = self.rec.rec.values.get(&(s.start, s.end)).cloned() {
                return self.value_rec(v, ty, loc);
            }
        }
        let Some(base) = n.children().next() else {
            return self.unit_const();
        };
        let bt = self.node_vty(&base);
        let Some(proj) = self.field_proj(n, &bt) else {
            self.l
                .error(format!("cannot generate code for `{}`", n.text().trim()));
            return self.unit_const();
        };
        // Reading a field borrows its base. Copying a local aggregate here
        // would retain and release every managed sibling as well.
        let bl = if let Some(local) = self.named_local(&base) {
            local
        } else {
            let value = self.expr(&base);
            let base_ty = self.op_ty(&value);
            self.into_local(value, base_ty)
        };
        let p = Place {
            local: bl,
            proj: vec![proj],
        };
        let pt = self.place_ty(&p);
        let v = self.tmp(pt, Rvalue::Read(p), loc);
        self.unbox(v, ty, loc)
    }

    /// The payload of a boxed field, when the field was boxed.
    pub fn unbox(&mut self, v: Operand, want: TyId, loc: u32) -> Operand {
        let t = self.op_ty(&v);
        if t != want && matches!(self.l.p.types.get(t), Type::Box(_)) {
            return self.call_intr(Intrinsic::BoxGet, vec![Arg::Borrow(v)], want, loc);
        }
        v
    }

    /// Integer arithmetic on literals and locals can trap, but cannot replace
    /// the indexed list. Check the operand types to exclude user operators.
    fn read_only_index(&self, n: &SyntaxNode) -> bool {
        if !self.l.is_head(&self.node_vty(n), self.l.b.int) {
            return false;
        }
        match n.kind() {
            LITERAL => true,
            PATH_EXPR | SELF_EXPR => self.named_local(n).is_some(),
            PAREN_EXPR | PREFIX_EXPR | BIN_EXPR => exprs(n).all(|e| self.read_only_index(&e)),
            _ => false,
        }
    }

    fn index_value(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let es: Vec<SyntaxNode> = exprs(n).collect();
        if n.child(TYPE_ARGS).is_some() {
            // `f[T]` as a value.
            return match es.first() {
                Some(f) => self.expr(f),
                None => self.unit_const(),
            };
        }
        let (Some(base), Some(k)) = (es.first(), es.get(1)) else {
            return self.unit_const();
        };
        let bt = self.node_vty(base);
        let kt = self.node_vty(k);
        let b = self.l.b.clone();
        if self.l.is_head(&bt, b.list) && self.l.is_head(&kt, b.int) {
            // An index expression can reassign the list. Borrow its local
            // directly only when evaluating the index cannot change it.
            let local = if self.read_only_index(k) {
                self.named_local(base)
            } else {
                None
            };
            let bv = local.map(Operand::Copy).unwrap_or_else(|| self.expr(base));
            let kv = self.expr(k);
            return self.call_intr(
                Intrinsic::ListGet,
                vec![Arg::Borrow(bv), Arg::Val(kv)],
                ty,
                loc,
            );
        }
        // Slicing by a range: a prelude helper, since a list has two `index`es.
        let bv = self.expr(base);
        let kv = self.expr(k);
        if self.l.is_head(&kt, b.range) {
            let (helper, sub) = if self.l.is_head(&bt, b.list) {
                (
                    "__list_index_range",
                    vec![Lowerer::args(&bt).into_iter().next().unwrap_or(Ty::Error)],
                )
            } else {
                ("__str_index_range", Vec::new())
            };
            if let Some(item) = self.l.prelude_item(helper) {
                let s = Subst::default().with(item, &sub);
                let f = self.l.func(item, s);
                return self.call_fn(f, vec![Arg::Val(bv), Arg::Val(kv)], ty, loc);
            }
        }
        self.call_method_named(&bt, "index", vec![Arg::Val(bv), Arg::Val(kv)], loc)
    }

    fn try_expr(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let Some(e) = exprs(n).next() else {
            return self.unit_const();
        };
        let et = self.node_vty(&e);
        let v = self.expr(&e);
        let etid = self.op_ty(&v);
        let src = self.into_local(v, etid);
        let int = self.l.int_ty();
        let tag = self.tmp(int, Rvalue::Tag(Place::local(src)), loc);
        let ok = self.new_block();
        let bad = self.new_block();
        let is_option = self.l.is_head(&et, self.l.b.option);
        // Option: None is 0, Some is 1. Result: Ok is 0, Err is 1.
        let (ok_tag, ok_variant) = if is_option { (1, 1) } else { (0, 0) };
        self.terminate(Terminator::Switch(tag, vec![(ok_tag, ok)], bad));
        self.cur = bad;
        let fret = self.f.ret;
        if is_option {
            let none = self.tmp(fret, Rvalue::Variant(0, Vec::new()), loc);
            let rl = self.ret_local;
            self.emit(StmtKind::Drop(src), 0);
            self.assign(rl, Rvalue::Use(none), loc);
        } else {
            let errt = Lowerer::args(&et).get(1).cloned().unwrap_or(Ty::Error);
            let errtid = self.l.ty(&errt);
            let ev = self.tmp(
                errtid,
                Rvalue::Read(Place {
                    local: src,
                    proj: vec![Proj::VariantField(1, 0)],
                }),
                loc,
            );
            self.emit(StmtKind::Drop(src), 0);
            // Convert the error with `From` when the function's differs.
            let fe = match self.l.p.types.get(fret) {
                Type::Enum { variants, .. } => variants.get(1).and_then(|v| v.1.first().copied()),
                _ => None,
            };
            let ev = match fe {
                Some(fe) if fe != errtid => self.convert_from(&errt, fe, ev, loc),
                _ => ev,
            };
            let r = self.tmp(fret, Rvalue::Variant(1, vec![ev]), loc);
            let rl = self.ret_local;
            self.assign(rl, Rvalue::Use(r), loc);
        }
        let rb = self.ret_block;
        self.terminate(Terminator::Goto(rb));
        self.cur = ok;
        let v = self.tmp(
            ty,
            Rvalue::Read(Place {
                local: src,
                proj: vec![Proj::VariantField(ok_variant, 0)],
            }),
            loc,
        );
        self.emit(StmtKind::Drop(src), 0);
        v
    }

    /// `E2.from(e)` for `?` on a different error type.
    fn convert_from(&mut self, from: &Ty, to: TyId, v: Operand, loc: u32) -> Operand {
        // Find the target Vow type by searching the function's return type.
        let fret_vty = {
            let sig = fn_sig(self.l.db, self.item).sig.clone();
            self.concrete(&sig.ret)
        };
        let target = Lowerer::args(&fret_vty)
            .get(1)
            .cloned()
            .unwrap_or(Ty::Error);
        let Some(from_iface) = self.l.b.from else {
            return v;
        };
        let idx = vow_types::interfaces::impl_index(self.l.db, vow_db::Workspace::get(self.l.db));
        if let Ty::Named(h, _) = &target {
            for &imp in idx.for_head(*h) {
                let d = vow_types::lower::impl_def(self.l.db, imp);
                if let Some((i, iargs)) = &d.iface {
                    if *i == from_iface && iargs.first() == Some(from) {
                        if let Some((_, m)) = d.methods.iter().find(|(n, _)| n == "from") {
                            let sub = Subst {
                                self_ty: Some(target.clone()),
                                ..Default::default()
                            };
                            let f = self.l.func(*m, sub);
                            return self.call_fn(f, vec![Arg::Val(v)], to, loc);
                        }
                    }
                }
            }
        }
        v
    }

    fn prefix(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let Some(e) = exprs(n).next() else {
            return self.unit_const();
        };
        let op = n.first_token().map(|t| t.kind());
        // `-5` is a literal of the expected type.
        if op == Some(MINUS) && e.kind() == LITERAL {
            if let Some(t) = e.first_token() {
                if matches!(t.kind(), INT | FLOAT) {
                    return self.numeric_literal(&t, ty, true);
                }
            }
        }
        let et = self.node_vty(&e);
        let v = self.expr(&e);
        match op {
            Some(BANG) => self.tmp(ty, Rvalue::UnOp(UnOp::Not, v), loc),
            Some(MINUS) => {
                if self.is_prim_num(&et) {
                    self.tmp(ty, Rvalue::UnOp(UnOp::Neg, v), loc)
                } else {
                    self.call_method_named(&et, "neg", vec![Arg::Val(v)], loc)
                }
            }
            _ => v,
        }
    }

    pub fn is_prim_num(&self, t: &Ty) -> bool {
        match t {
            Ty::Named(h, _) => self.l.b.int_kind(*h).is_some() || self.l.b.is_float(*h),
            _ => false,
        }
    }

    fn is_prim_scalar(&self, t: &Ty) -> bool {
        self.is_prim_num(t) || self.l.is_head(t, self.l.b.bool_)
    }

    fn binary(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let es: Vec<SyntaxNode> = exprs(n).collect();
        let (Some(a), Some(b)) = (es.first(), es.get(1)) else {
            return self.unit_const();
        };
        let Some(op) = n
            .child_tokens()
            .find(|t| !matches!(t.kind(), WHITESPACE | NEWLINE | COMMENT))
        else {
            return self.unit_const();
        };
        let op = op.kind();
        // Short-circuit operators.
        if matches!(op, AMP2 | PIPE2) {
            let res = self.temp(ty);
            let av = self.expr(a);
            let rhs = self.new_block();
            let short = self.new_block();
            let done = self.new_block();
            if op == AMP2 {
                self.terminate(Terminator::If(av, rhs, short));
            } else {
                self.terminate(Terminator::If(av, short, rhs));
            }
            self.cur = short;
            let c = self.bool_const(op == PIPE2);
            self.assign(res, Rvalue::Use(c), loc);
            self.goto_(done);
            self.cur = rhs;
            let bv = self.expr(b);
            self.assign(res, Rvalue::Use(bv), loc);
            self.goto_(done);
            self.cur = done;
            return Operand::Copy(res);
        }
        let at = self.node_vty(a);
        let av = self.expr(a);
        if op == PLUS && self.l.is_head(&at, self.l.b.str_) {
            if let Some((number, unsigned)) = self.decimal_suffix(b) {
                let value = self.expr(&number);
                let int = self.l.int_ty();
                let bits = self.call_intr(Intrinsic::Wrap, vec![Arg::Val(value)], int, loc);
                let unsigned = self.bool_const(unsigned);
                return self.call_intr(
                    Intrinsic::StrAppendInt,
                    vec![Arg::Borrow(av), Arg::Val(bits), Arg::Val(unsigned)],
                    ty,
                    loc,
                );
            }
        }
        let bv = self.expr(b);
        self.binary_values(op, &at, av, bv, loc)
    }

    /// Recognize the built-in integer conversion so concatenation can write
    /// digits into the result's buffer without materializing a second string.
    fn decimal_suffix(&self, call: &SyntaxNode) -> Option<(SyntaxNode, bool)> {
        if call.kind() != METHOD_CALL_EXPR {
            return None;
        }
        let span = call.trimmed_span();
        let rec = self.rec.rec.calls.get(&(span.start, span.end))?;
        let item = rec.item?;
        if !rec.method
            || !vow_hir::items::is_std_path(item.file(self.l.db).path(self.l.db))
            || info(self.l.db, item)?.name != "to_str"
        {
            return None;
        }
        let receiver = call.children().next()?;
        let ty = self.node_vty(&receiver);
        if let Ty::Named(h, _) = &ty {
            Some((receiver, !self.l.b.int_kind(*h)?.signed))
        } else {
            None
        }
    }

    /// Implements Eq for collection keys and derived fields, including signed zeros and NaNs.
    pub fn trait_eq(&mut self, t: &Ty, a: Operand, b: Operand, loc: u32) -> Operand {
        let ty = self.l.ty(t);
        if matches!(self.l.p.types.get(ty), Type::Float { .. }) {
            self.call_method_named(t, "eq", vec![Arg::Val(a), Arg::Val(b)], loc)
        } else {
            self.binary_values(EQ2, t, a, b, loc)
        }
    }

    /// Applies a binary operator to values of type `at`.
    pub fn binary_values(
        &mut self,
        op: vow_syntax::SyntaxKind,
        at: &Ty,
        av: Operand,
        bv: Operand,
        loc: u32,
    ) -> Operand {
        let bt = self.l.bool_ty();
        let at_id = self.l.ty(at);
        if self.is_prim_scalar(at) {
            let (bop, ty) = match op {
                PLUS => (BinOp::Add, at_id),
                MINUS => (BinOp::Sub, at_id),
                STAR => (BinOp::Mul, at_id),
                SLASH => (BinOp::Div, at_id),
                PERCENT => (BinOp::Rem, at_id),
                AMP => (BinOp::And, at_id),
                PIPE => (BinOp::Or, at_id),
                CARET => (BinOp::Xor, at_id),
                SHL => (BinOp::Shl, at_id),
                SHR => (BinOp::Shr, at_id),
                EQ2 => (BinOp::Eq, bt),
                NEQ => (BinOp::Ne, bt),
                LT => (BinOp::Lt, bt),
                LTEQ => (BinOp::Le, bt),
                GT => (BinOp::Gt, bt),
                GTEQ => (BinOp::Ge, bt),
                _ => (BinOp::Add, at_id),
            };
            return self.tmp(ty, Rvalue::BinOp(bop, av, bv), loc);
        }
        let is_str = self.l.is_head(at, self.l.b.str_);
        match op {
            EQ2 | NEQ => {
                let eq = if is_str {
                    self.call_intr(
                        Intrinsic::StrEq,
                        vec![Arg::Borrow(av), Arg::Borrow(bv)],
                        bt,
                        loc,
                    )
                } else {
                    self.call_method_named(at, "eq", vec![Arg::Val(av), Arg::Val(bv)], loc)
                };
                if op == NEQ {
                    self.tmp(bt, Rvalue::UnOp(UnOp::Not, eq), loc)
                } else {
                    eq
                }
            }
            LT | LTEQ | GT | GTEQ => {
                let int = self.l.int_ty();
                let c = if is_str {
                    self.call_intr(
                        Intrinsic::StrCmp,
                        vec![Arg::Borrow(av), Arg::Borrow(bv)],
                        int,
                        loc,
                    )
                } else {
                    self.call_method_named(at, "cmp", vec![Arg::Val(av), Arg::Val(bv)], loc)
                };
                let bop = match op {
                    LT => BinOp::Lt,
                    LTEQ => BinOp::Le,
                    GT => BinOp::Gt,
                    _ => BinOp::Ge,
                };
                let zero = Operand::Const(Const::Int(0), int);
                self.tmp(bt, Rvalue::BinOp(bop, c, zero), loc)
            }
            _ => {
                let name = match op {
                    PLUS => "add",
                    MINUS => "sub",
                    STAR => "mul",
                    SLASH => "div",
                    _ => "rem",
                };
                self.call_method_named(at, name, vec![Arg::Val(av), Arg::Val(bv)], loc)
            }
        }
    }

    fn range_expr(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let es: Vec<SyntaxNode> = exprs(n).collect();
        let incl = n.child_tokens().any(|t| t.kind() == DOT2EQ);
        let elem = match self.l.p.types.get(ty) {
            Type::Struct { fields, .. } => fields.first().map(|f| f.1),
            _ => None,
        }
        .unwrap_or_else(|| self.l.int_ty());
        let has_lo = es
            .first()
            .is_some_and(|e| e.trimmed_span().start == n.trimmed_span().start);
        let lo = if has_lo {
            self.expr(&es[0])
        } else {
            Operand::Const(Const::Int(0), elem)
        };
        let hi_node = if has_lo { es.get(1) } else { es.first() };
        let (hi, open) = match hi_node {
            Some(h) => (self.expr(h), false),
            None => (Operand::Const(Const::Int(i64::MAX as i128), elem), true),
        };
        let b = self.bool_const(incl && !open);
        self.tmp(ty, Rvalue::Struct(vec![lo, hi, b]), loc)
    }

    fn map_expr(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let vt = self.node_vty(n);
        let res = self.temp(ty);
        let newf = self.method_func(&vt, "default");
        if let Some(f) = newf {
            self.assign(res, Rvalue::Call(Callee::Func(f), Vec::new()), loc);
        }
        for e in n.children_of(MAP_ENTRY) {
            let kv: Vec<SyntaxNode> = exprs(&e).collect();
            if let (Some(k), Some(v)) = (kv.first(), kv.get(1)) {
                let k = self.expr(k);
                let v = self.expr(v);
                self.call_method_named(
                    &vt,
                    "insert",
                    vec![Arg::Inout(Place::local(res)), Arg::Val(k), Arg::Val(v)],
                    loc,
                );
            }
        }
        Operand::Copy(res)
    }

    fn struct_lit(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let fields = match self.l.p.types.get(ty) {
            Type::Struct { fields, .. } => fields.clone(),
            _ => Vec::new(),
        };
        let mut vals: Vec<Option<Operand>> = vec![None; fields.len()];
        for f in n.children_of(STRUCT_LIT_FIELD) {
            let Some(name) = ident(&f) else { continue };
            let Some(i) = fields.iter().position(|x| x.0 == name.text()) else {
                continue;
            };
            let v = match exprs(&f).next() {
                Some(e) => self.expr(&e),
                None => {
                    // Shorthand `Point { x }`.
                    let s = name.span();
                    let t = fields[i].1;
                    match self.rec.rec.uses.get(&(s.start, s.end)).copied() {
                        Some(decl) => self.read_var(decl, t, name.text()),
                        None => self.unit_const(),
                    }
                }
            };
            let v = self.box_if_needed(v, fields[i].1, loc);
            vals[i] = Some(v);
        }
        if let Some(base) = n.child(STRUCT_BASE).and_then(|b| exprs(&b).next()) {
            let bv = self.expr(&base);
            let bl = self.into_local(bv, ty);
            for (i, v) in vals.iter_mut().enumerate() {
                if v.is_none() {
                    let ft = fields[i].1;
                    *v = Some(self.tmp(
                        ft,
                        Rvalue::Read(Place {
                            local: bl,
                            proj: vec![Proj::Field(i as u32)],
                        }),
                        loc,
                    ));
                }
            }
        }
        let vals: Vec<Operand> = vals
            .into_iter()
            .map(|v| v.unwrap_or(Operand::Const(Const::Unit, TyId(0))))
            .collect();
        self.tmp(ty, Rvalue::Struct(vals), loc)
    }

    fn box_if_needed(&mut self, v: Operand, field: TyId, loc: u32) -> Operand {
        if matches!(self.l.p.types.get(field), Type::Box(_))
            && !matches!(self.l.p.types.get(self.op_ty(&v)), Type::Box(_))
        {
            return self.call_intr(Intrinsic::BoxNew, vec![Arg::Val(v)], field, loc);
        }
        v
    }

    // ----- Control flow -----

    fn if_expr(&mut self, n: &SyntaxNode, ty: TyId) -> Operand {
        let res = self.temp(ty);
        let done = self.new_block();
        self.if_chain(n, res, done);
        self.cur = done;
        if self.is_never(ty) {
            self.terminate(Terminator::Unreachable);
        }
        Operand::Copy(res)
    }

    /// A condition of `if` or `while`: falls through when it holds and jumps
    /// to `fail` when it does not. `let` conditions bind their patterns, and
    /// `&&` chains test their parts in order.
    fn cond(&mut self, c: &SyntaxNode, fail: BlockId) {
        if c.kind() == LET_COND {
            let pat = c.children().find(|x| vow_types::pats::is_pattern(x.kind()));
            if let (Some(pat), Some(e)) = (pat, exprs(c).next()) {
                let v = self.expr(&e);
                if self.dead() {
                    return;
                }
                let t = self.op_ty(&v);
                let l = self.into_local(v, t);
                self.test_pat(&pat, &Place::local(l), fail);
            }
            return;
        }
        let has_let = c.descendants().any(|d| d.kind() == LET_COND);
        if has_let && c.kind() == PAREN_EXPR {
            if let Some(e) = exprs(c).next() {
                return self.cond(&e, fail);
            }
        }
        if has_let && c.kind() == BIN_EXPR {
            let parts: Vec<SyntaxNode> = c.children().collect();
            for p in parts {
                self.cond(&p, fail);
                if self.dead() {
                    return;
                }
            }
            return;
        }
        let v = self.expr(c);
        if self.dead() {
            return;
        }
        let ok = self.new_block();
        self.terminate(Terminator::If(v, ok, fail));
        self.cur = ok;
    }

    fn if_chain(&mut self, n: &SyntaxNode, res: LocalId, done: BlockId) {
        let cond = n.children().next();
        let blocks: Vec<SyntaxNode> = n.children_of(BLOCK).collect();
        let else_if = n.children().filter(|c| c.kind() == IF_EXPR).last();
        let then_b = self.new_block();
        let else_b = self.new_block();
        if let Some(c) = cond.filter(|c| c.kind() != BLOCK) {
            self.cond(&c, else_b);
        }
        self.goto_(then_b);
        self.cur = then_b;
        if let Some(tb) = blocks.first() {
            let v = self.block(tb);
            if !self.dead() {
                self.assign(res, Rvalue::Use(v), 0);
                self.goto_(done);
            }
        }
        self.cur = else_b;
        if let Some(ei) = else_if {
            self.if_chain(&ei, res, done);
        } else if let Some(eb) = blocks.get(1) {
            let v = self.block(eb);
            if !self.dead() {
                self.assign(res, Rvalue::Use(v), 0);
                self.goto_(done);
            }
        } else {
            let u = self.unit_const();
            self.assign(res, Rvalue::Use(u), 0);
            self.goto_(done);
        }
    }

    fn match_expr(&mut self, n: &SyntaxNode, ty: TyId) -> Operand {
        let Some(scrut) = n.children().next() else {
            return self.unit_const();
        };
        let v = self.expr(&scrut);
        let st = self.op_ty(&v);
        let sl = self.into_local(v, st);
        let res = self.temp(ty);
        let done = self.new_block();
        let arms: Vec<SyntaxNode> = n
            .child(MATCH_ARM_LIST)
            .map(|l| l.children_of(MATCH_ARM).collect())
            .unwrap_or_default();
        for arm in arms {
            let next = self.new_block();
            let pat = arm
                .children()
                .find(|c| vow_types::pats::is_pattern(c.kind()));
            if let Some(p) = &pat {
                self.test_pat(p, &Place::local(sl), next);
            }
            if let Some(g) = arm.child(MATCH_GUARD).and_then(|g| exprs(&g).next()) {
                let gv = self.expr(&g);
                let ok = self.new_block();
                self.terminate(Terminator::If(gv, ok, next));
                self.cur = ok;
            }
            if let Some(body) = exprs(&arm).last() {
                let bv = self.expr(&body);
                if !self.dead() {
                    self.assign(res, Rvalue::Use(bv), 0);
                    self.goto_(done);
                }
            }
            self.cur = next;
        }
        self.terminate(Terminator::Unreachable);
        self.cur = done;
        if self.is_never(ty) {
            self.terminate(Terminator::Unreachable);
        }
        Operand::Copy(res)
    }

    fn loop_expr(&mut self, n: &SyntaxNode, ty: TyId) -> Operand {
        let label = n
            .child(LABEL)
            .and_then(|l| ident(&l))
            .map(|t| t.text().to_string());
        let res = if n.kind() == LOOP_EXPR && !self.l.p.types.is_unit(ty) && !self.is_never(ty) {
            Some(self.temp(ty))
        } else {
            None
        };
        let head = self.new_block();
        let brk = self.new_block();
        match n.kind() {
            LOOP_EXPR => {
                self.goto_(head);
                self.cur = head;
                self.loops.push(LoopCx {
                    label,
                    brk,
                    cont: head,
                    result: res,
                });
                if let Some(b) = n.child(BLOCK) {
                    let v = self.block(&b);
                    self.discard(v);
                }
                self.loops.pop();
                if !self.dead() {
                    self.goto_(head);
                }
            }
            WHILE_EXPR => {
                self.goto_(head);
                self.cur = head;
                let body_b = self.new_block();
                if let Some(c) = n.children().next().filter(|c| c.kind() != BLOCK) {
                    self.cond(&c, brk);
                }
                self.goto_(body_b);
                self.cur = body_b;
                self.loops.push(LoopCx {
                    label,
                    brk,
                    cont: head,
                    result: None,
                });
                if let Some(b) = n.child(BLOCK) {
                    let v = self.block(&b);
                    self.discard(v);
                }
                self.loops.pop();
                if !self.dead() {
                    self.goto_(head);
                }
            }
            _ => self.for_loop(n, label, head, brk),
        }
        self.cur = brk;
        match res {
            Some(r) => Operand::Copy(r),
            None => Operand::Const(Const::Unit, ty),
        }
    }

    // Recognize a side-effect-free reduction by binding identity. The guard
    // checks the actual range and initial value before bypassing the scalar loop.
    fn indexed_sum(&self, pat: &SyntaxNode, body: &SyntaxNode) -> Option<(LocalId, LocalId)> {
        let stmt = body.children().next()?;
        if pat.kind() != BIND_PAT
            || pat.children().next().is_some()
            || body.children().count() != 1
            || stmt.kind() != ASSIGN_STMT
            || !stmt.child_tokens().any(|t| t.kind() == PLUSEQ)
        {
            return None;
        }
        let mut sides = exprs(&stmt);
        let total = self.named_local(&sides.next()?)?;
        let rhs = sides.next()?;
        if rhs.kind() != INDEX_EXPR {
            return None;
        }
        let mut operands = exprs(&rhs);
        let list = self.named_local(&operands.next()?)?;
        let index = operands.next()?;
        let binding = ident(pat)?.span();
        let span = index.trimmed_span();
        if index.kind() != PATH_EXPR
            || self.rec.rec.uses.get(&(span.start, span.end)) != Some(&(binding.start, binding.end))
        {
            return None;
        }
        let ty = self.f.local_ty(total);
        if !matches!(
            self.l.p.types.get(ty),
            Type::Int {
                bits: 64,
                signed: true
            }
        ) || !matches!(self.l.p.types.get(self.f.local_ty(list)), Type::List(elem) if *elem == ty)
            || self.f.params.contains(&(total, ParamMode::Inout))
        {
            return None;
        }
        Some((list, total))
    }

    fn for_loop(&mut self, n: &SyntaxNode, label: Option<String>, head: BlockId, brk: BlockId) {
        let pat = n.children().find(|c| vow_types::pats::is_pattern(c.kind()));
        let Some(iter_e) = exprs(n).find(|e| e.kind() != BLOCK) else {
            return;
        };
        let body = n.child(BLOCK);
        let it = self.node_vty(&iter_e);
        let b = self.l.b.clone();
        let loc = self.loc_of(&iter_e);
        let int = self.l.int_ty();
        let bt = self.l.bool_ty();
        let cont = self.new_block();
        // Ranges of integers count directly.
        if self.l.is_head(&it, b.range) {
            let et = Lowerer::args(&it).first().cloned().unwrap_or(Ty::Error);
            let etid = self.l.ty(&et);
            let rv = self.expr(&iter_e);
            let rt = self.op_ty(&rv);
            let rl = self.into_local(rv, rt);
            let i = self.temp(etid);
            let hi = self.temp(etid);
            self.assign(
                i,
                Rvalue::Read(Place {
                    local: rl,
                    proj: vec![Proj::Field(0)],
                }),
                loc,
            );
            self.assign(
                hi,
                Rvalue::Read(Place {
                    local: rl,
                    proj: vec![Proj::Field(1)],
                }),
                loc,
            );
            let exclusive = iter_e.kind() == RANGE_EXPR
                && iter_e.child_tokens().any(|token| token.kind() == DOT2);
            let body_b = self.new_block();
            let done_flag = if exclusive {
                let reduction = pat
                    .as_ref()
                    .zip(body.as_ref())
                    .and_then(|(p, b)| self.indexed_sum(p, b));
                if let Some((list, total)) = reduction.filter(|_| etid == int) {
                    let ok = self.call_intr(
                        Intrinsic::TryListSum,
                        vec![
                            Arg::Borrow(Operand::Copy(list)),
                            Arg::Val(Operand::Copy(i)),
                            Arg::Val(Operand::Copy(hi)),
                            Arg::Inout(Place::local(total)),
                        ],
                        bt,
                        loc,
                    );
                    self.terminate(Terminator::If(ok, brk, head));
                } else {
                    self.goto_(head);
                }
                self.cur = head;
                None
            } else {
                let incl = self.temp(bt);
                self.assign(
                    incl,
                    Rvalue::Read(Place {
                        local: rl,
                        proj: vec![Proj::Field(2)],
                    }),
                    loc,
                );
                let done = self.temp(bt);
                let f = self.bool_const(false);
                self.assign(done, Rvalue::Use(f), loc);
                self.goto_(head);
                self.cur = head;
                let check = self.new_block();
                self.terminate(Terminator::If(Operand::Copy(done), brk, check));
                self.cur = check;
                let c_incl = self.new_block();
                let c_excl = self.new_block();
                self.terminate(Terminator::If(Operand::Copy(incl), c_incl, c_excl));
                self.cur = c_incl;
                let le = self.tmp(
                    bt,
                    Rvalue::BinOp(BinOp::Le, Operand::Copy(i), Operand::Copy(hi)),
                    loc,
                );
                self.terminate(Terminator::If(le, body_b, brk));
                self.cur = c_excl;
                Some(done)
            };
            let lt_ = self.tmp(
                bt,
                Rvalue::BinOp(BinOp::Lt, Operand::Copy(i), Operand::Copy(hi)),
                loc,
            );
            self.terminate(Terminator::If(lt_, body_b, brk));
            self.cur = body_b;
            let x = self.temp(etid);
            self.assign(x, Rvalue::Use(Operand::Copy(i)), loc);
            if let Some(p) = &pat {
                self.bind_irrefutable(p, x);
            }
            self.loops.push(LoopCx {
                label,
                brk,
                cont,
                result: None,
            });
            if let Some(b) = &body {
                let v = self.block(b);
                self.discard(v);
            }
            self.loops.pop();
            self.goto_(cont);
            self.cur = cont;
            if let Some(done_flag) = done_flag {
                // i == hi: stop before incrementing past the end.
                let at_end = self.tmp(
                    bt,
                    Rvalue::BinOp(BinOp::Eq, Operand::Copy(i), Operand::Copy(hi)),
                    loc,
                );
                let stop = self.new_block();
                let step = self.new_block();
                self.terminate(Terminator::If(at_end, stop, step));
                self.cur = stop;
                let t = self.bool_const(true);
                self.assign(done_flag, Rvalue::Use(t), loc);
                self.goto_(head);
                self.cur = step;
            }
            let one = Operand::Const(Const::Int(1), etid);
            self.assign(i, Rvalue::BinOp(BinOp::WAdd, Operand::Copy(i), one), loc);
            self.goto_(head);
            return;
        }
        // Lists by index.
        if self.l.is_head(&it, b.list) {
            let et = Lowerer::args(&it).first().cloned().unwrap_or(Ty::Error);
            let etid = self.l.ty(&et);
            let lv = self.expr(&iter_e);
            let lt = self.op_ty(&lv);
            let ll = self.into_local(lv, lt);
            let len = self.call_intr(
                Intrinsic::ListLen,
                vec![Arg::Borrow(Operand::Copy(ll))],
                int,
                loc,
            );
            let lenl = self.into_local(len, int);
            let i = self.temp(int);
            let z = self.int_const(0);
            self.assign(i, Rvalue::Use(z), loc);
            self.goto_(head);
            self.cur = head;
            let body_b = self.new_block();
            let lt_ = self.tmp(
                bt,
                Rvalue::BinOp(BinOp::Lt, Operand::Copy(i), Operand::Copy(lenl)),
                loc,
            );
            self.terminate(Terminator::If(lt_, body_b, brk));
            self.cur = body_b;
            let x = self.call_intr(
                Intrinsic::ListGet,
                vec![Arg::Borrow(Operand::Copy(ll)), Arg::Val(Operand::Copy(i))],
                etid,
                loc,
            );
            let xl = self.into_local(x, etid);
            if let Some(p) = &pat {
                self.bind_irrefutable(p, xl);
            }
            self.loops.push(LoopCx {
                label,
                brk,
                cont,
                result: None,
            });
            if let Some(b) = &body {
                let v = self.block(b);
                self.discard(v);
            }
            self.loops.pop();
            self.goto_(cont);
            self.cur = cont;
            let one = self.int_const(1);
            self.assign(i, Rvalue::BinOp(BinOp::WAdd, Operand::Copy(i), one), loc);
            self.goto_(head);
            return;
        }
        // Everything else through `iter()` and `next()`.
        let v = self.expr(&iter_e);
        let is_iterator = b.iterator.is_some_and(|i| self.l.env().implements(&it, i));
        let (iter_v, iter_t) = if is_iterator {
            (v, it.clone())
        } else {
            let m = self.l.env().method(&it, "iter");
            let ret_t = match &m {
                Some(m) => {
                    let sig = fn_sig(self.l.db, m.item).sig.clone();
                    let sub = Subst {
                        self_ty: Some(it.clone()),
                        ..Default::default()
                    }
                    .with(m.owner, &m.owner_args);
                    self.l.normalize(&sub.apply(&sig.ret))
                }
                None => Ty::Error,
            };
            let r = self.call_method_named(&it, "iter", vec![Arg::Val(v)], loc);
            (r, ret_t)
        };
        let itid = self.op_ty(&iter_v);
        let il = self.temp(itid);
        self.assign(il, Rvalue::Use(iter_v), loc);
        let item_t = self.l.normalize(&Ty::Assoc(
            Arc::new(iter_t.clone()),
            b.iterator.expect("Iterator"),
            "Item".into(),
        ));
        let opt_t = self.l.option_of(item_t.clone());
        let opt = self.l.ty(&opt_t);
        let item_tid = self.l.ty(&item_t);
        self.goto_(head);
        self.cur = head;
        let next = self.method_func(&iter_t, "next");
        let o = self.temp(opt);
        if let Some(nf) = next {
            self.assign(
                o,
                Rvalue::Call(Callee::Func(nf), vec![Arg::Inout(Place::local(il))]),
                loc,
            );
        }
        let tag = self.tmp(int, Rvalue::Tag(Place::local(o)), loc);
        let body_b = self.new_block();
        let none_b = self.new_block();
        self.terminate(Terminator::Switch(tag, vec![(1, body_b)], none_b));
        self.cur = none_b;
        self.emit(StmtKind::Drop(o), 0);
        self.goto_(brk);
        self.cur = body_b;
        let x = self.tmp(
            item_tid,
            Rvalue::Read(Place {
                local: o,
                proj: vec![Proj::VariantField(1, 0)],
            }),
            loc,
        );
        self.emit(StmtKind::Drop(o), 0);
        let xl = self.into_local(x, item_tid);
        if let Some(p) = &pat {
            self.bind_irrefutable(p, xl);
        }
        self.loops.push(LoopCx {
            label,
            brk,
            cont,
            result: None,
        });
        if let Some(b) = &body {
            let v = self.block(b);
            self.discard(v);
        }
        self.loops.pop();
        self.goto_(cont);
        self.cur = cont;
        self.goto_(head);
    }

    // ----- Closures -----

    fn closure(&mut self, n: &SyntaxNode, ty: TyId, loc: u32) -> Operand {
        let range = (n.trimmed_span().start, n.trimmed_span().end);
        // Free variables: uses inside whose declaration is outside.
        let mut caps: Vec<(u32, u32)> = Vec::new();
        for t in n.tokens() {
            if !matches!(t.kind(), IDENT | SELF_KW) {
                continue;
            }
            let s = t.span();
            if let Some(decl) = self.rec.rec.uses.get(&(s.start, s.end)).copied() {
                let inside = decl.0 >= range.0 && decl.1 <= range.1;
                if !inside && !caps.contains(&decl) {
                    caps.push(decl);
                }
            }
        }
        caps.sort();
        // The captured values, read here.
        let mut vals = Vec::new();
        let mut cap_tys = Vec::new();
        for d in &caps {
            let t = self
                .rec
                .rec
                .binds
                .get(d)
                .cloned()
                .map(|t| self.concrete(&t));
            let tid = match t {
                Some(t) => self.l.ty(&t),
                None => self.l.unit(),
            };
            let v = self.read_var(*d, tid, "capture");
            cap_tys.push(self.op_ty(&v));
            vals.push(v);
        }
        let env_t = self.l.intern(Type::Struct {
            name: String::new(),
            fields: cap_tys
                .iter()
                .enumerate()
                .map(|(i, t)| (i.to_string(), *t))
                .collect(),
        });
        let env_box = self.l.intern(Type::Box(env_t));
        // The closure's own function.
        let (params, ret) = match self.l.p.types.get(ty).clone() {
            Type::Fn { params, ret } => (params, ret),
            _ => (Vec::new(), self.l.unit()),
        };
        let fid = self
            .l
            .new_func_pub(format!("<closure in {}>", self.fn_name));
        let fname = format!("<closure in {}>", self.fn_name);
        let mut cx = FnCx::new(
            self.l,
            self.item,
            self.rec.clone(),
            self.sub.clone(),
            self.file.clone(),
            self.offset,
            self.text.clone(),
            fname,
        );
        cx.f.user = self.f.user;
        cx.f.env = true;
        cx.f.ret = ret;
        cx.closure_range = Some(range);
        cx.ret_local = cx.local(ret, "result");
        let env = cx.local(env_box, "env");
        cx.env = Some(env);
        cx.captures = caps;
        cx.f.params.push((env, ParamMode::Borrowed));
        let pnodes: Vec<SyntaxNode> = n
            .child(PARAM_LIST)
            .map(|p| p.children_of(CLOSURE_PARAM).collect())
            .unwrap_or_default();
        let mut binds = Vec::new();
        for (i, (pt, inout)) in params.iter().enumerate() {
            let lid = cx.local(*pt, "param");
            cx.f.params.push((
                lid,
                if *inout {
                    ParamMode::Inout
                } else {
                    ParamMode::Owned
                },
            ));
            if let Some(pat) = pnodes
                .get(i)
                .and_then(|p| p.children().find(|c| vow_types::pats::is_pattern(c.kind())))
            {
                binds.push((pat, lid, *inout));
            }
        }
        let entry = cx.new_block();
        cx.cur = entry;
        for (pat, lid, inout) in binds {
            if inout {
                if let Some(name) = ident(&pat) {
                    let s = name.span();
                    cx.vars.insert((s.start, s.end), lid);
                    continue;
                }
            }
            cx.bind_irrefutable(&pat, lid);
        }
        cx.ret_block = cx.new_block();
        let body = n
            .children()
            .filter(|c| vow_types::infer::is_expr(c.kind()))
            .last();
        if let Some(b) = body {
            let v = cx.expr(&b);
            if !cx.dead() {
                let rl = cx.ret_local;
                let v = if cx.l.p.types.is_unit(ret) {
                    Operand::Const(Const::Unit, ret)
                } else {
                    v
                };
                cx.assign(rl, Rvalue::Use(v), 0);
                let rb = cx.ret_block;
                cx.terminate(Terminator::Goto(rb));
            }
        }
        let rb = cx.ret_block;
        cx.cur = rb;
        let rl = cx.ret_local;
        cx.terminate(Terminator::Return(Operand::Copy(rl)));
        let func = cx.finish();
        self.l.p.funcs[fid.0 as usize] = func;
        self.tmp(ty, Rvalue::Closure(fid, vals), loc)
    }

    // ----- Built-in forms -----

    fn builtin_form(
        &mut self,
        item: ItemId,
        args: &[SyntaxNode],
        ty: TyId,
        loc: u32,
    ) -> Option<Operand> {
        let it = info(self.l.db, item)?;
        if it.parent.is_some()
            || !vow_hir::items::is_std_path(item.file(self.l.db).path(self.l.db))
            || Some(vow_hir::modules::module_of(
                self.l.db,
                item.file(self.l.db),
            )?) != self.l.b.prelude
        {
            return None;
        }
        match it.name.as_str() {
            "print" | "eprint" => {
                let a = args.first()?;
                let at = self.node_vty(a);
                let v = self.expr(a);
                let sbt = self.l.intern(Type::StrBuilder);
                let cap = self.int_const(16);
                let sb = self.temp(sbt);
                self.assign(
                    sb,
                    Rvalue::Call(Callee::Intrinsic(Intrinsic::SbNew), vec![Arg::Val(cap)]),
                    loc,
                );
                self.write_value(&at, v, sb, true, loc);
                let unit = self.l.unit();
                let nl = self.str_const("\n");
                self.call_intr(
                    Intrinsic::SbPushStr,
                    vec![Arg::Inout(Place::local(sb)), Arg::Borrow(nl)],
                    unit,
                    loc,
                );
                let st = self.l.str_ty();
                let s = self.call_intr(
                    Intrinsic::SbFinish,
                    vec![Arg::Val(Operand::Move(sb))],
                    st,
                    loc,
                );
                let fd = self.int_const(if it.name == "print" { 1 } else { 2 });
                self.call_intr(
                    Intrinsic::Write,
                    vec![Arg::Val(fd), Arg::Borrow(s)],
                    unit,
                    loc,
                );
                Some(Operand::Const(Const::Unit, ty))
            }
            "panic" => {
                let m = args.first().map(|a| self.expr(a))?;
                self.panic(m, loc);
                Some(Operand::Const(Const::Unit, ty))
            }
            "todo" | "unreachable" => {
                let msg = if it.name == "todo" {
                    "not yet implemented"
                } else {
                    "entered unreachable code"
                };
                let m = self.str_const(msg);
                self.panic(m, loc);
                Some(Operand::Const(Const::Unit, ty))
            }
            "assert" => {
                let c = args.first()?;
                let cv = self.expr(c);
                let ok = self.new_block();
                let bad = self.new_block();
                self.terminate(Terminator::If(cv, ok, bad));
                self.cur = bad;
                let m = match args.get(1) {
                    Some(m) => {
                        let mv = self.expr(m);
                        let p = self.str_const("assertion failed: ");
                        let st = self.l.str_ty();
                        let pl = self.into_local(p, st);
                        let sbt = self.l.intern(Type::StrBuilder);
                        let cap = self.int_const(32);
                        let sb = self.call_intr(Intrinsic::SbNew, vec![Arg::Val(cap)], sbt, loc);
                        let sbl = self.into_local(sb, sbt);
                        let unit = self.l.unit();
                        self.call_intr(
                            Intrinsic::SbPushStr,
                            vec![
                                Arg::Inout(Place::local(sbl)),
                                Arg::Borrow(Operand::Copy(pl)),
                            ],
                            unit,
                            loc,
                        );
                        self.call_intr(
                            Intrinsic::SbPushStr,
                            vec![Arg::Inout(Place::local(sbl)), Arg::Borrow(mv)],
                            unit,
                            loc,
                        );
                        self.call_intr(
                            Intrinsic::SbFinish,
                            vec![Arg::Val(Operand::Move(sbl))],
                            st,
                            loc,
                        )
                    }
                    None => self.str_const(&format!("assertion failed: {}", c.text().trim())),
                };
                self.panic(m, loc);
                self.cur = ok;
                Some(self.unit_const())
            }
            _ => None,
        }
    }
}

enum Part {
    Text(String),
    Expr(SyntaxNode),
}

/// The pieces of a string literal: text with escapes applied, and
/// interpolated expressions.
fn string_parts(n: &SyntaxNode, multiline: bool) -> Vec<Part> {
    let mut out = Vec::new();
    let mut text = String::new();
    for el in n.children_with_tokens() {
        match el {
            vow_syntax::SyntaxElement::Token(t) if t.kind() == STRING_TEXT => {
                text.push_str(&unescape(t.text()));
            }
            vow_syntax::SyntaxElement::Node(c) if c.kind() == INTERPOLATION => {
                out.push(Part::Text(std::mem::take(&mut text)));
                if let Some(e) = exprs(&c).next() {
                    out.push(Part::Expr(e));
                }
            }
            _ => {}
        }
    }
    out.push(Part::Text(text));
    if multiline {
        dedent(&mut out);
    }
    out
}

/// Multi-line strings drop the first line break and the common indentation
/// of the closing delimiter (1.8.3).
fn dedent(parts: &mut [Part]) {
    // Join to find the indentation of the last line.
    let mut whole = String::new();
    for p in parts.iter() {
        match p {
            Part::Text(t) => whole.push_str(t),
            Part::Expr(_) => whole.push('\u{0}'),
        }
    }
    let indent: String = whole
        .rsplit('\n')
        .next()
        .unwrap_or("")
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let n = parts.len();
    for (i, p) in parts.iter_mut().enumerate() {
        if let Part::Text(t) = p {
            let mut s = t.clone();
            if i == 0 && s.starts_with('\n') {
                s.remove(0);
                if !indent.is_empty() && s.starts_with(&indent) {
                    s = s[indent.len()..].to_string();
                }
            }
            if !indent.is_empty() {
                s = s.replace(&format!("\n{indent}"), "\n");
            }
            if i == n - 1 {
                // Drop the closing line.
                if let Some(pos) = s.rfind('\n') {
                    if s[pos + 1..].chars().all(|c| c == ' ' || c == '\t') {
                        s.truncate(pos);
                    }
                }
            }
            *t = s;
        }
    }
}

pub fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('{') => out.push('{'),
            Some('}') => out.push('}'),
            Some('u') => {
                let mut hex = String::new();
                if it.peek() == Some(&'{') {
                    it.next();
                    for h in it.by_ref() {
                        if h == '}' {
                            break;
                        }
                        hex.push(h);
                    }
                }
                if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn raw_string(t: &str) -> String {
    let s = t.strip_prefix('r').unwrap_or(t);
    let hashes = s.chars().take_while(|c| *c == '#').count();
    let s = &s[hashes..];
    let s = s.strip_prefix('"').unwrap_or(s);
    let s = &s[..s.len().saturating_sub(1 + hashes)];
    s.to_string()
}

pub fn adt_field_index(db: &dyn vow_db::Db, h: ItemId, name: &str) -> Option<usize> {
    adt_def(db, h).fields.iter().position(|f| f.name == name)
}

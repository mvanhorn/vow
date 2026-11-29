//! Reference counting: Perceus-style insertion of `Dup` and `Drop` (KTD4).
//!
//! Lowering writes every read of a local as `Copy`. This pass computes which
//! managed locals are live after each statement and then
//! - turns the last consuming use of a local into `Move`, so a value passed
//!   on for the last time is not counted up and down again;
//! - inserts `Dup` before every other consuming use;
//! - inserts `Drop` where a local dies without being consumed: after its last
//!   borrowing use, after a definition nobody reads, and on control-flow
//!   edges into blocks where it is no longer live;
//! - inserts `DropPlace` before a store into a projected place or over a
//!   whole `inout` parameter, releasing the old value.
//!
//! `inout` and borrowed parameters belong to the caller: they are never
//! moved from or dropped.

use std::collections::HashSet;

use crate::ir::*;

/// How a statement or terminator touches a local.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Use {
    /// Takes ownership of a copy (an operand passed by value).
    Consume,
    /// Reads without taking ownership.
    Borrow,
}

type LiveSet = Vec<bool>;

// The prelude's string-key probe reads built-in hash and equality and returns
// only a slot. Direct callers keep both inputs live through the call. Preserve
// the owned entry for indirect calls, which use the declared convention.
fn borrow_string_map_lookups(p: &mut Program) {
    let mut workers = std::collections::HashMap::new();
    for i in 0..p.funcs.len() {
        let f = &p.funcs[i];
        if f.user
            || f.env
            || f.name != "__map_find"
            || f.params.len() != 2
            || f.params.iter().any(|(_, mode)| *mode != ParamMode::Owned)
            || !matches!(p.types.get(f.local_ty(f.params[1].0)), Type::Str)
        {
            continue;
        }
        let mut worker = f.clone();
        for (_, mode) in &mut worker.params {
            *mode = ParamMode::Borrowed;
        }
        workers.insert(FuncId(i as u32), FuncId(p.funcs.len() as u32));
        p.funcs.push(worker);
    }
    if workers.is_empty() {
        return;
    }
    for f in &mut p.funcs {
        for s in f.blocks.iter_mut().flat_map(|b| &mut b.stmts) {
            let StmtKind::Assign(_, Rvalue::Call(Callee::Func(id), args)) = &mut s.kind else {
                continue;
            };
            if let Some(worker) = workers.get(id) {
                *id = *worker;
                for a in args {
                    if let Arg::Val(o) = a {
                        *a = Arg::Borrow(o.clone());
                    }
                }
            }
        }
    }
}

pub fn run(p: &mut Program) {
    borrow_string_map_lookups(p);
    let types = std::mem::take(&mut p.types);
    let owned_entries = p.funcs.len();
    for i in 0..owned_entries {
        let entry = FuncId(i as u32);
        let worker = FuncId(p.funcs.len() as u32);
        let f = &mut p.funcs[i];
        let borrowed = borrowed_recursion(&types, f, entry, worker);
        func(&types, f);
        if let Some(borrowed) = borrowed {
            p.funcs.push(borrowed);
        }
    }
    p.types = types;
}

/// A read-only recursion can borrow from its caller for the whole descent.
/// The original entry retains its ownership convention for indirect callers.
/// The worker creates no owners: every managed temporary copies an input or
/// reads one of its fields, and no path can mutate, publish or return it.
fn borrowed_recursion(types: &Types, f: &mut Func, entry: FuncId, worker: FuncId) -> Option<Func> {
    if f.env || types.managed(f.ret) || f.params.iter().any(|(_, m)| *m != ParamMode::Owned) {
        return None;
    }
    let managed: Vec<_> = f
        .params
        .iter()
        .map(|(l, _)| types.managed(f.local_ty(*l)))
        .collect();
    if !managed.contains(&true) {
        return None;
    }
    let scalar = |o: &Operand| match o {
        Operand::Const(_, t) => !types.managed(*t),
        Operand::Copy(l) => !types.managed(f.local_ty(*l)),
        Operand::Move(_) => false,
    };
    let borrowed_arg = |a: &Arg| match a {
        Arg::Val(Operand::Copy(_)) => true,
        Arg::Val(o) => scalar(o),
        _ => false,
    };
    let mut recursive = false;
    for block in &f.blocks {
        for stmt in &block.stmts {
            let value = match &stmt.kind {
                StmtKind::Assign(p, v) if p.proj.is_empty() => v,
                StmtKind::Drop(_) => continue,
                _ => return None,
            };
            match value {
                Rvalue::Tag(_) | Rvalue::Read(_) | Rvalue::Use(Operand::Copy(_)) => {}
                Rvalue::Use(o) | Rvalue::UnOp(_, o) if scalar(o) => {}
                Rvalue::BinOp(_, a, b) if scalar(a) && scalar(b) => {}
                Rvalue::Call(Callee::Func(id), args)
                    if *id == entry
                        && args.len() == managed.len()
                        && args.iter().all(borrowed_arg) =>
                {
                    recursive = true;
                }
                _ => return None,
            }
        }
    }
    if !recursive {
        return None;
    }
    for b in &mut f.blocks {
        for s in &mut b.stmts {
            if let StmtKind::Assign(_, Rvalue::Call(Callee::Func(id), args)) = &mut s.kind {
                *id = worker;
                for (a, m) in args.iter_mut().zip(&managed) {
                    if let (true, Arg::Val(o)) = (m, &*a) {
                        *a = Arg::Borrow(o.clone());
                    }
                }
            }
        }
    }
    let mut borrowed = f.clone();
    for ((_, mode), m) in borrowed.params.iter_mut().zip(managed) {
        if m {
            *mode = ParamMode::Borrowed;
        }
    }
    for b in &mut borrowed.blocks {
        b.stmts.retain(|s| !matches!(s.kind, StmtKind::Drop(_)));
    }
    Some(borrowed)
}

fn managed_locals(types: &Types, f: &Func) -> Vec<bool> {
    let mut m: Vec<bool> = f.locals.iter().map(|l| types.managed(l.ty)).collect();
    for (l, mode) in &f.params {
        if *mode != ParamMode::Owned {
            m[l.0 as usize] = false;
        }
    }
    m
}

/// The callee-owned parameters, which hold the caller's values: copies of
/// them must still be counted.
fn foreign_locals(f: &Func) -> Vec<bool> {
    let mut v = vec![false; f.locals.len()];
    for (l, mode) in &f.params {
        if *mode != ParamMode::Owned {
            v[l.0 as usize] = true;
        }
    }
    v
}

fn operand_uses(o: &Operand, u: Use, out: &mut Vec<(LocalId, Use)>) {
    if let Some(l) = o.local() {
        out.push((l, u));
    }
}

fn rvalue_uses(rv: &Rvalue, out: &mut Vec<(LocalId, Use)>) {
    match rv {
        Rvalue::Use(o) | Rvalue::UnOp(_, o) => operand_uses(o, Use::Consume, out),
        Rvalue::Read(p) | Rvalue::Tag(p) => out.push((p.local, Use::Borrow)),
        Rvalue::BinOp(_, a, b) => {
            operand_uses(a, Use::Consume, out);
            operand_uses(b, Use::Consume, out);
        }
        Rvalue::Struct(os) | Rvalue::Variant(_, os) | Rvalue::Closure(_, os) => {
            for o in os {
                operand_uses(o, Use::Consume, out);
            }
        }
        Rvalue::Call(c, args) => {
            if let Callee::Value(o) = c {
                operand_uses(o, Use::Borrow, out);
            }
            for a in args {
                match a {
                    Arg::Val(o) => operand_uses(o, Use::Consume, out),
                    Arg::Borrow(o) => operand_uses(o, Use::Borrow, out),
                    Arg::Inout(p) => out.push((p.local, Use::Borrow)),
                }
            }
        }
    }
}

/// Uses and the whole-local definition of a statement.
fn stmt_uses(s: &StmtKind) -> (Vec<(LocalId, Use)>, Option<LocalId>) {
    let mut out = Vec::new();
    let def = match s {
        StmtKind::Assign(p, rv) => {
            rvalue_uses(rv, &mut out);
            if p.proj.is_empty() {
                Some(p.local)
            } else {
                out.push((p.local, Use::Borrow));
                None
            }
        }
        StmtKind::Eval(rv) => {
            rvalue_uses(rv, &mut out);
            None
        }
        StmtKind::DropPlace(p) => {
            out.push((p.local, Use::Borrow));
            None
        }
        StmtKind::Dup(_) | StmtKind::Drop(_) | StmtKind::Forget(_) => None,
    };
    (out, def)
}

fn term_uses(t: &Terminator) -> Vec<(LocalId, Use)> {
    let mut out = Vec::new();
    match t {
        Terminator::If(o, ..) | Terminator::Switch(o, ..) => operand_uses(o, Use::Borrow, &mut out),
        Terminator::Return(o) => operand_uses(o, Use::Consume, &mut out),
        _ => {}
    }
    out
}

fn succs(t: &Terminator) -> Vec<BlockId> {
    match t {
        Terminator::Goto(b) => vec![*b],
        Terminator::If(_, a, b) => vec![*a, *b],
        Terminator::Switch(_, cs, d) => {
            let mut v: Vec<BlockId> = cs.iter().map(|c| c.1).collect();
            v.push(*d);
            v
        }
        _ => Vec::new(),
    }
}

/// Live-in sets of every block, over managed locals.
fn liveness(f: &Func, managed: &[bool]) -> Vec<LiveSet> {
    let n = f.locals.len();
    let nb = f.blocks.len();
    // Per block: locals used before any definition (gen), locals defined.
    let mut gen = vec![vec![false; n]; nb];
    let mut kill = vec![vec![false; n]; nb];
    for (bi, b) in f.blocks.iter().enumerate() {
        let g = &mut gen[bi];
        let k = &mut kill[bi];
        for s in &b.stmts {
            let (uses, def) = stmt_uses(&s.kind);
            for (l, _) in uses {
                let i = l.0 as usize;
                if managed[i] && !k[i] {
                    g[i] = true;
                }
            }
            if let StmtKind::Drop(l) | StmtKind::Forget(l) = &s.kind {
                k[l.0 as usize] = true;
            }
            if let Some(d) = def {
                k[d.0 as usize] = true;
            }
        }
        for (l, _) in term_uses(&b.term) {
            let i = l.0 as usize;
            if managed[i] && !k[i] {
                g[i] = true;
            }
        }
    }
    let mut live_in = vec![vec![false; n]; nb];
    let mut changed = true;
    while changed {
        changed = false;
        for bi in (0..nb).rev() {
            let mut out = vec![false; n];
            for s in succs(&f.blocks[bi].term) {
                for (i, v) in live_in[s.0 as usize].iter().enumerate() {
                    if *v {
                        out[i] = true;
                    }
                }
            }
            for i in 0..n {
                let v = gen[bi][i] || (out[i] && !kill[bi][i]);
                if v != live_in[bi][i] {
                    live_in[bi][i] = v;
                    changed = true;
                }
            }
        }
    }
    live_in
}

fn reachable(f: &Func) -> Vec<bool> {
    let mut seen = vec![false; f.blocks.len()];
    let mut stack = vec![0usize];
    while let Some(b) = stack.pop() {
        if b >= seen.len() || seen[b] {
            continue;
        }
        seen[b] = true;
        for s in succs(&f.blocks[b].term) {
            stack.push(s.0 as usize);
        }
    }
    seen
}

fn set_operand(o: &mut Operand, l: LocalId, to_move: &mut bool) {
    if *to_move {
        if let Operand::Copy(x) = o {
            if *x == l {
                *o = Operand::Move(l);
                *to_move = false;
            }
        }
    }
}

/// Turns the last consuming `Copy(l)` of a statement into `Move(l)`.
fn make_move(s: &mut StmtKind, l: LocalId) {
    let mut m = true;
    let rv = match s {
        StmtKind::Assign(_, rv) | StmtKind::Eval(rv) => rv,
        _ => return,
    };
    match rv {
        Rvalue::Use(o) | Rvalue::UnOp(_, o) => set_operand(o, l, &mut m),
        Rvalue::BinOp(_, a, b) => {
            set_operand(b, l, &mut m);
            set_operand(a, l, &mut m);
        }
        Rvalue::Struct(os) | Rvalue::Variant(_, os) | Rvalue::Closure(_, os) => {
            for o in os.iter_mut().rev() {
                set_operand(o, l, &mut m);
            }
        }
        Rvalue::Call(_, args) => {
            for a in args.iter_mut().rev() {
                if let Arg::Val(o) = a {
                    set_operand(o, l, &mut m);
                }
            }
        }
        _ => {}
    }
}

fn func(types: &Types, f: &mut Func) {
    if f.blocks.is_empty() {
        return;
    }
    let managed = managed_locals(types, f);
    let foreign = foreign_locals(f);
    let reach = reachable(f);
    // Unreachable blocks are emptied so they do not keep locals alive.
    for (bi, b) in f.blocks.iter_mut().enumerate() {
        if !reach[bi] {
            b.stmts.clear();
            b.term = Terminator::Unreachable;
        }
    }
    let live_in = liveness(f, &managed);
    let n = f.locals.len();
    let nb = f.blocks.len();
    // Values written into projected places release the old field value.
    for b in f.blocks.iter_mut() {
        let mut out = Vec::with_capacity(b.stmts.len());
        for s in std::mem::take(&mut b.stmts) {
            if let StmtKind::Assign(p, _) = &s.kind {
                // A store into a projection, or over a whole `inout`
                // parameter, which holds the caller's value.
                let whole_inout = p.proj.is_empty()
                    && foreign[p.local.0 as usize]
                    && types.managed(f.locals[p.local.0 as usize].ty)
                    && f.params
                        .iter()
                        .any(|(l, m)| *l == p.local && *m == ParamMode::Inout);
                if !p.proj.is_empty() || whole_inout {
                    out.push(Stmt {
                        kind: StmtKind::DropPlace(p.clone()),
                        loc: s.loc,
                    });
                }
            }
            out.push(s);
        }
        b.stmts = out;
    }
    let mut edge_drops: Vec<(usize, usize, Vec<LocalId>)> = Vec::new();
    #[allow(clippy::needless_range_loop)]
    for bi in 0..nb {
        if !reach[bi] {
            continue;
        }
        // Live-out.
        let mut live = vec![false; n];
        let ss = succs(&f.blocks[bi].term);
        for s in &ss {
            for (i, v) in live_in[s.0 as usize].iter().enumerate() {
                if *v {
                    live[i] = true;
                }
            }
        }
        // Drops on edges into successors where a live-out local is dead.
        for s in &ss {
            let dead: Vec<LocalId> = (0..n)
                .filter(|i| live[*i] && !live_in[s.0 as usize][*i])
                .map(|i| LocalId(i as u32))
                .collect();
            if !dead.is_empty() {
                edge_drops.push((bi, s.0 as usize, dead));
            }
        }
        let block = &mut f.blocks[bi];
        // The terminator.
        let mut after_term: Vec<LocalId> = Vec::new();
        let tu = term_uses(&block.term);
        let mut term_moved = HashSet::new();
        for (l, u) in &tu {
            let i = l.0 as usize;
            if !managed[i] && !foreign[i] {
                continue;
            }
            if foreign[i] {
                if *u == Use::Consume {
                    // Returning a caller-owned value: return a copy.
                    after_term.push(*l);
                }
                continue;
            }
            if !live[i] {
                if *u == Use::Consume && !term_moved.contains(l) {
                    if let Terminator::Return(o) = &mut block.term {
                        if let Operand::Copy(x) = o {
                            *o = Operand::Move(*x);
                        }
                    }
                    term_moved.insert(*l);
                }
            } else if *u == Use::Consume {
                after_term.push(*l);
            }
        }
        // Dups needed for the terminator go at the end of the block.
        let mut tail: Vec<Stmt> = after_term
            .into_iter()
            .map(|l| Stmt {
                kind: StmtKind::Dup(l),
                loc: 0,
            })
            .collect();
        for (l, _) in &tu {
            let i = l.0 as usize;
            if managed[i] {
                live[i] = true;
            }
        }
        // Statements, backwards.
        let mut out: Vec<Stmt> = Vec::new();
        for s in std::mem::take(&mut block.stmts).into_iter().rev() {
            let (uses, def) = stmt_uses(&s.kind);
            let mut s = s;
            let mut before: Vec<Stmt> = Vec::new();
            let mut after: Vec<Stmt> = Vec::new();
            if let StmtKind::Drop(l) | StmtKind::Forget(l) = &s.kind {
                let i = l.0 as usize;
                if managed[i] {
                    if live[i] {
                        // Dead store of a live value: the explicit drop is
                        // redundant with what liveness decides.
                    }
                    live[i] = false;
                }
                // Explicit drops from lowering are kept only for locals the
                // pass does not track.
                if !managed[i] {
                    continue;
                }
                // A tracked local is dropped by this pass: replace the
                // explicit drop by nothing unless the local is live-in here.
                continue;
            }
            // A definition: the local was dead before it.
            if let Some(d) = def {
                let i = d.0 as usize;
                if managed[i] && !live[i] {
                    after.push(Stmt {
                        kind: StmtKind::Drop(d),
                        loc: 0,
                    });
                }
                if managed[i] {
                    live[i] = false;
                }
            }
            // Uses.
            let mut consumed: Vec<LocalId> = Vec::new();
            let mut borrowed: Vec<LocalId> = Vec::new();
            for (l, u) in &uses {
                let i = l.0 as usize;
                if foreign[i] {
                    if *u == Use::Consume {
                        before.push(Stmt {
                            kind: StmtKind::Dup(*l),
                            loc: 0,
                        });
                    }
                    continue;
                }
                if !managed[i] {
                    continue;
                }
                match u {
                    Use::Consume => consumed.push(*l),
                    Use::Borrow => borrowed.push(*l),
                }
            }
            let mut locals: Vec<LocalId> =
                consumed.iter().chain(borrowed.iter()).copied().collect();
            locals.sort_by_key(|l| l.0);
            locals.dedup();
            for l in locals {
                let i = l.0 as usize;
                let nc = consumed.iter().filter(|x| **x == l).count();
                let nb = borrowed.iter().filter(|x| **x == l).count();
                let dies = !live[i];
                if dies {
                    if nc > 0 && nb == 0 {
                        make_move(&mut s.kind, l);
                        for _ in 1..nc {
                            before.push(Stmt {
                                kind: StmtKind::Dup(l),
                                loc: 0,
                            });
                        }
                    } else {
                        for _ in 0..nc {
                            before.push(Stmt {
                                kind: StmtKind::Dup(l),
                                loc: 0,
                            });
                        }
                        after.push(Stmt {
                            kind: StmtKind::Drop(l),
                            loc: 0,
                        });
                    }
                } else {
                    for _ in 0..nc {
                        before.push(Stmt {
                            kind: StmtKind::Dup(l),
                            loc: 0,
                        });
                    }
                }
                live[i] = true;
            }
            // A read copies the value: count the copy.
            if let StmtKind::Assign(p, Rvalue::Read(_)) = &s.kind {
                if p.proj.is_empty() && managed[p.local.0 as usize] {
                    after.insert(
                        0,
                        Stmt {
                            kind: StmtKind::Dup(p.local),
                            loc: 0,
                        },
                    );
                }
            }
            for a in after.into_iter().rev() {
                out.push(a);
            }
            out.push(s);
            for b in before.into_iter().rev() {
                out.push(b);
            }
        }
        out.reverse();
        out.append(&mut tail);
        borrow_list_reads(&mut out, types, &f.locals, &foreign);
        block.stmts = out;
        // Locals that are live-in but never defined here and dead at entry
        // need nothing; locals defined before entry stay as computed.
        let _ = &live;
    }
    // Owned parameters that are never used are dropped on entry.
    let entry_live = &live_in[0];
    let mut entry_drops = Vec::new();
    for (l, mode) in &f.params {
        let i = l.0 as usize;
        if *mode == ParamMode::Owned && managed[i] && !entry_live[i] {
            entry_drops.push(Stmt {
                kind: StmtKind::Drop(*l),
                loc: 0,
            });
        }
    }
    // Edge drops: a new block on each such edge.
    for (from, to, dead) in edge_drops {
        let nbid = BlockId(f.blocks.len() as u32);
        f.blocks.push(Block {
            stmts: dead
                .into_iter()
                .map(|l| Stmt {
                    kind: StmtKind::Drop(l),
                    loc: 0,
                })
                .collect(),
            term: Terminator::Goto(BlockId(to as u32)),
            term_loc: 0,
        });
        let t = &mut f.blocks[from].term;
        let to = BlockId(to as u32);
        match t {
            Terminator::Goto(b) if *b == to => *b = nbid,
            Terminator::If(_, a, b) => {
                if *a == to {
                    *a = nbid;
                } else if *b == to {
                    *b = nbid;
                }
            }
            Terminator::Switch(_, cs, d) => {
                let mut done = false;
                for c in cs.iter_mut() {
                    if c.1 == to && !done {
                        c.1 = nbid;
                        done = true;
                    }
                }
                if !done && *d == to {
                    *d = nbid;
                }
            }
            _ => {}
        }
    }
    if !entry_drops.is_empty() {
        let b = &mut f.blocks[0];
        entry_drops.append(&mut b.stmts);
        b.stmts = entry_drops;
    }
}

/// A list field stays alive through a read-only intrinsic if the owner is
/// untouched while the index is computed. Leave the element's own retain intact.
fn borrow_list_reads(stmts: &mut Vec<Stmt>, types: &Types, locals: &[LocalDecl], foreign: &[bool]) {
    let mut remove = Vec::new();
    for (start, pair) in stmts.windows(2).enumerate() {
        let (StmtKind::Assign(dst, Rvalue::Read(src)), StmtKind::Dup(list)) =
            (&pair[0].kind, &pair[1].kind)
        else {
            continue;
        };
        if dst.local != *list || !dst.proj.is_empty() || src.local == *list {
            continue;
        }
        for (offset, tail) in stmts[start + 2..].windows(2).enumerate() {
            let StmtKind::Assign(place, rv) = &tail[0].kind else {
                break;
            };
            if !place.proj.is_empty()
                || foreign[place.local.0 as usize]
                || place.local == src.local
                || place.local == *list
            {
                break;
            }
            match rv {
                Rvalue::Use(_) | Rvalue::BinOp(..) | Rvalue::UnOp(..)
                    if matches!(
                        types.get(locals[place.local.0 as usize].ty),
                        Type::Int { .. }
                    ) =>
                {
                    continue
                }
                Rvalue::Call(Callee::Intrinsic(Intrinsic::ListLen | Intrinsic::ListGet), args)
                    if matches!(args.first(), Some(Arg::Borrow(Operand::Copy(l))) if l == list)
                        && tail[1].kind == StmtKind::Drop(*list) =>
                {
                    remove.push(start + 1);
                    remove.push(start + 3 + offset);
                }
                _ => {}
            }
            break;
        }
    }
    if !remove.is_empty() {
        let mut removed = remove.into_iter().peekable();
        let mut index = 0;
        stmts.retain(|_| {
            let keep = removed.next_if_eq(&index).is_none();
            index += 1;
            keep
        });
    }
}

//! Patterns: tests that branch to a failure block, and bindings.
//!
//! A pattern is matched in one pass that tests and binds as it goes. A
//! binding made before a later test fails is just a dead local.

use std::collections::HashMap;

use vow_syntax::{SyntaxKind::*, SyntaxNode};
use vow_types::infer::ident;
use vow_types::record::ValueRec;
use vow_types::ty::Ty;

use super::body::{int_value, unescape, FnCx};
use crate::ir::*;

fn subs(n: &SyntaxNode) -> Vec<SyntaxNode> {
    n.children()
        .filter(|c| vow_types::pats::is_pattern(c.kind()))
        .collect()
}

impl FnCx<'_, '_> {
    /// Tests `pat` against the value at `place`, jumping to `fail` when it
    /// does not match, and binds its names.
    pub fn test_pat(&mut self, pat: &SyntaxNode, place: &Place, fail: BlockId) {
        let mut alias = None;
        self.match_pat(pat, place, fail, &mut alias);
    }

    /// Binds the names of a pattern known to match.
    pub fn bind_pat(&mut self, pat: &SyntaxNode, place: &Place) {
        let fail = self.new_block();
        let mut alias = None;
        self.match_pat(pat, place, fail, &mut alias);
    }

    /// The place of field `proj` inside `place`, looking through a box.
    fn sub_place(&mut self, place: &Place, proj: Proj) -> Place {
        let mut p = place.clone();
        p.proj.push(proj);
        if matches!(self.l.p.types.get(self.place_ty(&p)), Type::Box(_)) {
            p.proj.push(Proj::Deref);
        }
        p
    }

    fn read(&mut self, place: &Place) -> Operand {
        let t = self.place_ty(place);
        self.tmp(t, Rvalue::Read(place.clone()), 0)
    }

    fn branch(&mut self, cond: Operand, fail: BlockId) {
        let ok = self.new_block();
        self.terminate(Terminator::If(cond, ok, fail));
        self.cur = ok;
    }

    fn bind_name(
        &mut self,
        name: &vow_syntax::SyntaxToken,
        place: &Place,
        alias: &mut Option<HashMap<String, LocalId>>,
    ) {
        let v = self.read(place);
        let t = self.op_ty(&v);
        if let Some(map) = alias.as_ref() {
            if let Some(l) = map.get(name.text()).copied() {
                self.assign(l, Rvalue::Use(v), 0);
                return;
            }
        }
        let s = name.span();
        let var = self.local(t, name.text());
        self.assign(var, Rvalue::Use(v), 0);
        self.vars.insert((s.start, s.end), var);
    }

    fn match_pat(
        &mut self,
        pat: &SyntaxNode,
        place: &Place,
        fail: BlockId,
        alias: &mut Option<HashMap<String, LocalId>>,
    ) {
        let bt = self.l.bool_ty();
        match pat.kind() {
            WILDCARD_PAT | REST_PAT => {}
            BIND_PAT => {
                if let Some(name) = ident(pat) {
                    self.bind_name(&name, place, alias);
                }
            }
            AT_PAT => {
                if let Some(name) = ident(pat) {
                    self.bind_name(&name, place, alias);
                }
                for s in subs(pat) {
                    self.match_pat(&s, place, fail, alias);
                }
            }
            UNIT_PAT => {}
            OR_PAT => {
                let alts = subs(pat);
                // Every alternative binds the same names: give them one
                // local each, keyed by the first alternative's spans.
                let mut names = Vec::new();
                if let Some(first) = alts.first() {
                    collect_binds(first, &mut names);
                }
                let mut map = alias.clone().unwrap_or_default();
                for n in &names {
                    if map.contains_key(n.text()) {
                        continue;
                    }
                    let s = n.span();
                    let t = self
                        .rec
                        .rec
                        .binds
                        .get(&(s.start, s.end))
                        .cloned()
                        .unwrap_or(Ty::Error);
                    let tid = self.vty(&t);
                    let l = self.local(tid, n.text());
                    self.vars.insert((s.start, s.end), l);
                    map.insert(n.text().to_string(), l);
                }
                let mut inner = Some(map);
                let done = self.new_block();
                for a in alts {
                    let next = self.new_block();
                    self.match_pat(&a, place, next, &mut inner);
                    self.goto_(done);
                    self.cur = next;
                }
                self.goto_(fail);
                self.cur = done;
            }
            LITERAL_PAT => {
                let v = self.read(place);
                let c = self.literal_pat_value(pat, self.op_ty(&v));
                let vt = self.pat_vty(pat);
                let eq = self.equal(&vt, v, c);
                self.branch(eq, fail);
            }
            RANGE_PAT => {
                let ends = subs(pat);
                let incl = pat.child_tokens().any(|t| t.kind() == DOT2EQ);
                let v = self.read(place);
                let t = self.op_ty(&v);
                let is_str = matches!(self.l.p.types.get(t), Type::Str);
                let it = self.l.int_ty();
                // Strings compare by bytes: `StrCmp` against zero.
                let test = |cx: &mut Self, op: BinOp, a: Operand, b: Operand| {
                    if is_str {
                        let c = cx.call_intr(
                            Intrinsic::StrCmp,
                            vec![Arg::Borrow(a), Arg::Borrow(b)],
                            it,
                            0,
                        );
                        cx.tmp(
                            bt,
                            Rvalue::BinOp(op, c, Operand::Const(Const::Int(0), it)),
                            0,
                        )
                    } else {
                        cx.tmp(bt, Rvalue::BinOp(op, a, b), 0)
                    }
                };
                if let Some(lo) = ends.first() {
                    let c = self.literal_pat_value(lo, t);
                    let ge = test(self, BinOp::Ge, v.clone(), c);
                    self.branch(ge, fail);
                }
                if let Some(hi) = ends.get(1) {
                    let c = self.literal_pat_value(hi, t);
                    let op = if incl { BinOp::Le } else { BinOp::Lt };
                    let le = test(self, op, v, c);
                    self.branch(le, fail);
                }
            }
            TUPLE_PAT => {
                let ss = subs(pat);
                let n = match self.l.p.types.get(self.place_ty(place)) {
                    Type::Struct { fields, .. } => fields.len(),
                    _ => ss.len(),
                };
                let rest = ss.iter().position(|s| s.kind() == REST_PAT);
                for (i, s) in ss.iter().enumerate() {
                    if s.kind() == REST_PAT {
                        continue;
                    }
                    let idx = match rest {
                        Some(r) if i > r => n - (ss.len() - i),
                        _ => i,
                    };
                    let p = self.sub_place(place, Proj::Field(idx as u32));
                    self.match_pat(s, &p, fail, alias);
                }
            }
            PATH_PAT | VARIANT_PAT => {
                let Some(path) = pat.child(PATH) else { return };
                let s = path.trimmed_span();
                match self.rec.rec.values.get(&(s.start, s.end)).cloned() {
                    Some(ValueRec::Variant(_, vi)) => {
                        let int = self.l.int_ty();
                        let tag = self.tmp(int, Rvalue::Tag(place.clone()), 0);
                        let ok = self.new_block();
                        self.terminate(Terminator::Switch(tag, vec![(vi as i128, ok)], fail));
                        self.cur = ok;
                        let ss = subs(pat);
                        let nf = match self.l.p.types.get(self.place_ty(place)) {
                            Type::Enum { variants, .. } => {
                                variants.get(vi as usize).map(|v| v.1.len()).unwrap_or(0)
                            }
                            _ => 0,
                        };
                        let rest = ss.iter().position(|s| s.kind() == REST_PAT);
                        for (i, sp) in ss.iter().enumerate() {
                            if sp.kind() == REST_PAT {
                                continue;
                            }
                            let idx = match rest {
                                Some(r) if i > r => nf - (ss.len() - i),
                                _ => i,
                            };
                            let p = self.sub_place(place, Proj::VariantField(vi, idx as u32));
                            self.match_pat(sp, &p, fail, alias);
                        }
                    }
                    Some(v @ ValueRec::Const(..)) => {
                        let pt = self.place_ty(place);
                        let c = self.value_rec(v, pt, 0);
                        let cur = self.read(place);
                        let vt = self.pat_vty(pat);
                        let eq = self.equal(&vt, cur, c);
                        self.branch(eq, fail);
                    }
                    _ => {
                        self.l.error(format!(
                            "cannot generate code for the pattern `{}`",
                            pat.text().trim()
                        ));
                    }
                }
            }
            STRUCT_PAT => {
                let fields = match self.l.p.types.get(self.place_ty(place)) {
                    Type::Struct { fields, .. } => fields.clone(),
                    _ => Vec::new(),
                };
                for f in pat.children_of(STRUCT_PAT_FIELD) {
                    let Some(name) = ident(&f) else { continue };
                    let Some(i) = fields.iter().position(|x| x.0 == name.text()) else {
                        continue;
                    };
                    let p = self.sub_place(place, Proj::Field(i as u32));
                    match subs(&f).first() {
                        Some(sp) => self.match_pat(sp, &p, fail, alias),
                        None => self.bind_name(&name, &p, alias),
                    }
                }
            }
            LIST_PAT => {
                let ss = subs(pat);
                let int = self.l.int_ty();
                let lv = self.read(place);
                let lt = self.op_ty(&lv);
                let ll = self.into_local(lv, lt);
                let et = match self.l.p.types.get(lt) {
                    Type::List(e) => *e,
                    _ => self.l.unit(),
                };
                let len = self.call_intr(
                    Intrinsic::ListLen,
                    vec![Arg::Borrow(Operand::Copy(ll))],
                    int,
                    0,
                );
                let len = self.into_local(len, int);
                let rest = ss.iter().position(|s| s.kind() == REST_PAT);
                let fixed = ss.len() - usize::from(rest.is_some());
                let n = Operand::Const(Const::Int(fixed as i128), int);
                let op = if rest.is_some() { BinOp::Ge } else { BinOp::Eq };
                let ok = self.tmp(bt, Rvalue::BinOp(op, Operand::Copy(len), n), 0);
                self.branch(ok, fail);
                for (i, sp) in ss.iter().enumerate() {
                    if sp.kind() == REST_PAT {
                        if let Some(name) = ident(sp) {
                            // `..rest`: the middle as a list.
                            let start = Operand::Const(Const::Int(i as i128), int);
                            let after = (ss.len() - i - 1) as i128;
                            let end = self.tmp(
                                int,
                                Rvalue::BinOp(
                                    BinOp::Sub,
                                    Operand::Copy(len),
                                    Operand::Const(Const::Int(after), int),
                                ),
                                0,
                            );
                            let sl = self.call_intr(
                                Intrinsic::ListSlice,
                                vec![
                                    Arg::Borrow(Operand::Copy(ll)),
                                    Arg::Val(start),
                                    Arg::Val(end),
                                ],
                                lt,
                                0,
                            );
                            let sll = self.into_local(sl, lt);
                            self.bind_name(&name, &Place::local(sll), alias);
                        }
                        continue;
                    }
                    let idx = match rest {
                        Some(r) if i > r => {
                            let back = (ss.len() - i) as i128;
                            self.tmp(
                                int,
                                Rvalue::BinOp(
                                    BinOp::Sub,
                                    Operand::Copy(len),
                                    Operand::Const(Const::Int(back), int),
                                ),
                                0,
                            )
                        }
                        _ => Operand::Const(Const::Int(i as i128), int),
                    };
                    let e = self.call_intr(
                        Intrinsic::ListGet,
                        vec![Arg::Borrow(Operand::Copy(ll)), Arg::Val(idx)],
                        et,
                        0,
                    );
                    let el = self.into_local(e, et);
                    self.match_pat(sp, &Place::local(el), fail, alias);
                }
            }
            _ => {
                self.l.error(format!(
                    "cannot generate code for the pattern `{}`",
                    pat.text().trim()
                ));
            }
        }
    }

    /// Whether the value at `place` equals `c`.
    fn equal(&mut self, vt: &Ty, v: Operand, c: Operand) -> Operand {
        let t = self.op_ty(&v);
        let bt = self.l.bool_ty();
        match self.l.p.types.get(t) {
            Type::Str => self.call_intr(
                Intrinsic::StrEq,
                vec![Arg::Borrow(v), Arg::Borrow(c)],
                bt,
                0,
            ),
            Type::Int { .. } | Type::Float { .. } | Type::Bool | Type::Unit => {
                self.tmp(bt, Rvalue::BinOp(BinOp::Eq, v, c), 0)
            }
            _ => self.binary_values(EQ2, vt, v, c, 0),
        }
    }

    /// The constant a literal pattern denotes, of IR type `t`.
    fn literal_pat_value(&mut self, p: &SyntaxNode, t: TyId) -> Operand {
        let neg = p.child_tokens().any(|x| x.kind() == MINUS);
        // A raw string has no `STRING_TEXT`; it is read from its token below.
        if let Some(s) = p
            .child(STRING)
            .filter(|s| !s.child_tokens().any(|x| x.kind() == RAW_STRING))
        {
            let text: String = s
                .child_tokens()
                .filter(|x| x.kind() == STRING_TEXT)
                .map(|x| unescape(x.text()))
                .collect();
            return self.str_const(&text);
        }
        let Some(tok) = p.tokens().find(|x| {
            matches!(
                x.kind(),
                INT | FLOAT | TRUE_KW | FALSE_KW | RAW_STRING | QUOTE_STRING
            )
        }) else {
            return self.unit_const();
        };
        match tok.kind() {
            TRUE_KW => self.bool_const(true),
            FALSE_KW => self.bool_const(false),
            INT => {
                let v = int_value(tok.text());
                let v = if neg { -v } else { v };
                match self.l.p.types.get(t) {
                    Type::Float { .. } => Operand::Const(Const::Float(v as f64), t),
                    _ => Operand::Const(Const::Int(v), t),
                }
            }
            FLOAT => {
                let s: String = tok.text().chars().filter(|c| *c != '_').collect();
                let v: f64 = s.parse().unwrap_or(0.0);
                Operand::Const(Const::Float(if neg { -v } else { v }), t)
            }
            _ => {
                // `r#"a"#` is `a`: strip the `r`, then the hashes and quote
                // on each side, without eating quotes or hashes inside.
                let s = tok.text();
                let inner = match s.strip_prefix('r') {
                    Some(raw) => {
                        let h = raw.len() - raw.trim_start_matches('#').len();
                        raw.get(h + 1..raw.len().saturating_sub(h + 1))
                            .unwrap_or("")
                    }
                    None => s.trim_matches('\''),
                };
                self.str_const(inner)
            }
        }
    }

    /// Whether a pattern can fail: used to skip tests for plain bindings.
    pub fn irrefutable(&self, p: &SyntaxNode) -> bool {
        match p.kind() {
            WILDCARD_PAT | BIND_PAT | UNIT_PAT | REST_PAT => true,
            AT_PAT | TUPLE_PAT | STRUCT_PAT => {
                subs(p).iter().all(|s| self.irrefutable(s))
                    && p.children_of(STRUCT_PAT_FIELD)
                        .all(|f| subs(&f).iter().all(|s| self.irrefutable(s)))
            }
            _ => false,
        }
    }
}

/// The binding names of a pattern, in order.
fn collect_binds(p: &SyntaxNode, out: &mut Vec<vow_syntax::SyntaxToken>) {
    match p.kind() {
        BIND_PAT | AT_PAT => {
            if let Some(n) = ident(p) {
                out.push(n);
            }
            for s in subs(p) {
                collect_binds(&s, out);
            }
        }
        REST_PAT => {
            if let Some(n) = ident(p) {
                out.push(n);
            }
        }
        OR_PAT => {
            if let Some(f) = subs(p).first() {
                collect_binds(f, out);
            }
        }
        STRUCT_PAT => {
            for f in p.children_of(STRUCT_PAT_FIELD) {
                match subs(&f).first() {
                    Some(s) => collect_binds(s, out),
                    None => {
                        if let Some(n) = ident(&f) {
                            out.push(n);
                        }
                    }
                }
            }
        }
        _ => {
            for s in subs(p) {
                collect_binds(&s, out);
            }
        }
    }
}

//! Match exhaustiveness and redundancy checking.
//!
//! A simplified version of the classic "usefulness" algorithm over a small
//! pattern language. Literal patterns (ints, strings) are treated as never
//! covering their type, so a wildcard arm is needed after them.

use crate::ast::{MatchArm, Pattern, PatternKind};
use crate::check::{AdtKind, Checker};
use crate::diag::Diagnostic;
use crate::source::Span;
use crate::types::Ty;

#[derive(Clone, Debug, PartialEq)]
enum Pat {
    Wild,
    /// Constructor index with sub-patterns. For tuples/structs the index is 0.
    Ctor(u32, Vec<Pat>),
    /// A literal: covers nothing for exhaustiveness purposes, but is not a wildcard.
    Lit(String),
    Or(Vec<Pat>),
}

/// Lower an AST pattern into the simplified form, given its type.
fn lower(cx: &Checker, p: &Pattern, t: &Ty) -> Pat {
    let t = cx.resolve(t);
    match &p.kind {
        PatternKind::Wildcard | PatternKind::Bind { .. } => Pat::Wild,
        PatternKind::Int(i) => Pat::Lit(i.to_string()),
        PatternKind::Str(s) => Pat::Lit(format!("{s:?}")),
        PatternKind::Range { lo, hi, inclusive } => Pat::Lit(format!("{lo}..{}{hi}", if *inclusive { "=" } else { "" })),
        PatternKind::Bool(b) => Pat::Ctor(if *b { 1 } else { 0 }, vec![]),
        PatternKind::Tuple(ps) => {
            let ts = match &t {
                Ty::Tuple(ts) => ts.clone(),
                _ => vec![Ty::Error; ps.len()],
            };
            Pat::Ctor(0, ps.iter().zip(ts.iter()).map(|(p, t)| lower(cx, p, t)).collect())
        }
        PatternKind::Or(alts) => Pat::Or(alts.iter().map(|a| lower(cx, a, &t)).collect()),
        PatternKind::Variant { path, fields, .. } => {
            let Ty::Adt(id, args) = &t else { return Pat::Wild };
            let adt = &cx.adts[*id as usize];
            let AdtKind::Enum { variants } = &adt.kind else { return Pat::Wild };
            let name = &path.last().unwrap().name;
            let Some(vi) = variants.iter().position(|v| &v.name == name) else { return Pat::Wild };
            let gens = adt.generics.clone();
            let subst = |q: u32| gens.iter().position(|g| *g == q).map(|i| args[i].clone());
            let ftys: Vec<Ty> = variants[vi].fields.iter().map(|(_, t)| t.subst(&subst)).collect();
            let mut subs: Vec<Pat> = fields.iter().zip(ftys.iter()).map(|(p, t)| lower(cx, p, t)).collect();
            while subs.len() < ftys.len() {
                subs.push(Pat::Wild);
            }
            Pat::Ctor(vi as u32, subs)
        }
        PatternKind::Struct { fields, .. } => {
            let Ty::Adt(id, args) = &t else { return Pat::Wild };
            let adt = &cx.adts[*id as usize];
            let AdtKind::Struct { fields: sf } = &adt.kind else { return Pat::Wild };
            let gens = adt.generics.clone();
            let subst = |q: u32| gens.iter().position(|g| *g == q).map(|i| args[i].clone());
            let subs = sf
                .iter()
                .map(|(n, ft, _)| match fields.iter().find(|(f, _)| &f.name == n) {
                    Some((_, p)) => lower(cx, p, &ft.subst(&subst)),
                    None => Pat::Wild,
                })
                .collect();
            Pat::Ctor(0, subs)
        }
    }
}

/// The constructors of a type: Some(list of (name, field types)) for finite
/// sum-like types, None for types with infinitely many values.
fn ctors(cx: &Checker, t: &Ty) -> Option<Vec<(String, Vec<Ty>)>> {
    match cx.resolve(t) {
        Ty::Bool => Some(vec![("false".into(), vec![]), ("true".into(), vec![])]),
        Ty::Tuple(ts) => Some(vec![("".into(), ts)]),
        Ty::Unit => Some(vec![("()".into(), vec![])]),
        Ty::Adt(id, args) => {
            let adt = &cx.adts[id as usize];
            let gens = adt.generics.clone();
            let subst = |q: u32| gens.iter().position(|g| *g == q).map(|i| args[i].clone());
            match &adt.kind {
                AdtKind::Enum { variants } => {
                    Some(variants.iter().map(|v| (v.name.clone(), v.fields.iter().map(|(_, t)| t.subst(&subst)).collect())).collect())
                }
                AdtKind::Struct { fields } => Some(vec![(adt.name.clone(), fields.iter().map(|(_, t, _)| t.subst(&subst)).collect())]),
            }
        }
        _ => None,
    }
}

fn expand_or(row: &[Pat]) -> Vec<Vec<Pat>> {
    if let Some(Pat::Or(alts)) = row.first() {
        let mut out = Vec::new();
        for a in alts {
            let mut r = vec![a.clone()];
            r.extend_from_slice(&row[1..]);
            out.extend(expand_or(&r));
        }
        out
    } else {
        vec![row.to_vec()]
    }
}

/// Specialize a matrix for constructor `c` with `arity` fields.
fn specialize(rows: &[Vec<Pat>], c: u32, arity: usize) -> Vec<Vec<Pat>> {
    let mut out = Vec::new();
    for r in rows {
        for r in expand_or(r) {
            match &r[0] {
                Pat::Wild => {
                    let mut n = vec![Pat::Wild; arity];
                    n.extend_from_slice(&r[1..]);
                    out.push(n);
                }
                Pat::Ctor(k, subs) if *k == c => {
                    let mut n = subs.clone();
                    n.resize(arity, Pat::Wild);
                    n.extend_from_slice(&r[1..]);
                    out.push(n);
                }
                _ => {}
            }
        }
    }
    out
}

fn default_matrix(rows: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    let mut out = Vec::new();
    for r in rows {
        for r in expand_or(r) {
            if r[0] == Pat::Wild {
                out.push(r[1..].to_vec());
            }
        }
    }
    out
}

/// Returns a witness (list of pattern strings, one per column) that is not
/// matched by any row, or None if the rows are exhaustive.
fn head_ctors(rows: &[Vec<Pat>]) -> Vec<u32> {
    let mut out = Vec::new();
    for r in rows {
        for r in expand_or(r) {
            if let Pat::Ctor(c, _) = &r[0] {
                if !out.contains(c) {
                    out.push(*c);
                }
            }
        }
    }
    out
}

/// Returns a witness (list of pattern strings, one per column) that is not
/// matched by any row, or None if the rows are exhaustive.
fn missing(cx: &Checker, rows: &[Vec<Pat>], tys: &[Ty], depth: usize) -> Option<Vec<String>> {
    if tys.is_empty() {
        return if rows.is_empty() { Some(vec![]) } else { None };
    }
    if rows.is_empty() {
        return Some(vec!["_".to_string(); tys.len()]);
    }
    if depth > 200 {
        return None;
    }
    let t = &tys[0];
    let used = head_ctors(rows);
    match ctors(cx, t) {
        Some(cs) if used.len() == cs.len() => {
            for (ci, (name, ftys)) in cs.iter().enumerate() {
                let spec = specialize(rows, ci as u32, ftys.len());
                let mut sub_tys = ftys.clone();
                sub_tys.extend_from_slice(&tys[1..]);
                if let Some(w) = missing(cx, &spec, &sub_tys, depth + 1) {
                    let (fields, rest) = w.split_at(ftys.len());
                    let head = render_ctor(cx, t, name, fields);
                    let mut out = vec![head];
                    out.extend_from_slice(rest);
                    return Some(out);
                }
            }
            None
        }
        cs => {
            let d = default_matrix(rows);
            missing(cx, &d, &tys[1..], depth + 1).map(|w| {
                let head = match &cs {
                    Some(cs) => {
                        let (ci, (name, ftys)) = cs.iter().enumerate().find(|(i, _)| !used.contains(&(*i as u32))).unwrap();
                        let _ = ci;
                        render_ctor(cx, t, name, &vec!["_".to_string(); ftys.len()])
                    }
                    None => "_".to_string(),
                };
                let mut out = vec![head];
                out.extend(w);
                out
            })
        }
    }
}

fn render_ctor(cx: &Checker, t: &Ty, name: &str, fields: &[String]) -> String {
    match cx.resolve(t) {
        Ty::Tuple(_) => format!("({})", fields.join(", ")),
        Ty::Adt(id, _) => match &cx.adts[id as usize].kind {
            AdtKind::Struct { fields: sf } => {
                let parts: Vec<String> = sf.iter().zip(fields).filter(|(_, f)| *f != "_").map(|((n, _, _), f)| format!("{n}: {f}")).collect();
                if parts.is_empty() {
                    format!("{name} {{ .. }}")
                } else {
                    format!("{name} {{ {}, .. }}", parts.join(", "))
                }
            }
            AdtKind::Enum { .. } => {
                if fields.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}({})", fields.join(", "))
                }
            }
        },
        _ => name.to_string(),
    }
}

fn useful(cx: &Checker, rows: &[Vec<Pat>], row: &[Pat], tys: &[Ty], depth: usize) -> bool {
    if row.is_empty() {
        return rows.is_empty();
    }
    if depth > 200 {
        return true;
    }
    for r in expand_or(row) {
        let ok = match &r[0] {
            Pat::Ctor(c, subs) => {
                let ftys: Vec<Ty> = match ctors(cx, &tys[0]) {
                    Some(cs) => cs.get(*c as usize).map(|x| x.1.clone()).unwrap_or_default(),
                    None => vec![Ty::Error; subs.len()],
                };
                let spec = specialize(rows, *c, ftys.len());
                let mut nr = subs.clone();
                nr.resize(ftys.len(), Pat::Wild);
                nr.extend_from_slice(&r[1..]);
                let mut nt = ftys;
                nt.extend_from_slice(&tys[1..]);
                useful(cx, &spec, &nr, &nt, depth + 1)
            }
            Pat::Lit(l) => {
                // useful unless an earlier row has the same literal or a wildcard here
                let mut same = Vec::new();
                for x in rows {
                    for x in expand_or(x) {
                        match &x[0] {
                            Pat::Wild => same.push(x[1..].to_vec()),
                            Pat::Lit(m) if m == l => same.push(x[1..].to_vec()),
                            _ => {}
                        }
                    }
                }
                useful(cx, &same, &r[1..], &tys[1..], depth + 1)
            }
            Pat::Wild => match ctors(cx, &tys[0]) {
                Some(cs) if head_ctors(rows).len() == cs.len() => cs.iter().enumerate().any(|(ci, (_, ftys))| {
                    let spec = specialize(rows, ci as u32, ftys.len());
                    let mut nr = vec![Pat::Wild; ftys.len()];
                    nr.extend_from_slice(&r[1..]);
                    let mut nt = ftys.clone();
                    nt.extend_from_slice(&tys[1..]);
                    useful(cx, &spec, &nr, &nt, depth + 1)
                }),
                _ => {
                    let d = default_matrix(rows);
                    useful(cx, &d, &r[1..], &tys[1..], depth + 1)
                }
            },
            Pat::Or(_) => unreachable!(),
        };
        if ok {
            return true;
        }
    }
    false
}

pub fn check_exhaustive(cx: &mut Checker, t: &Ty, arms: &[MatchArm], span: Span, scrut_span: Span) {
    let tys = vec![t.clone()];
    let mut rows: Vec<Vec<Pat>> = Vec::new();
    for arm in arms {
        let p = lower(cx, &arm.pat, t);
        if !useful(cx, &rows, std::slice::from_ref(&p), &tys, 0) {
            cx.err(Diagnostic::warning("W0003", arm.pat.span, "this arm is unreachable: earlier arms already match everything it matches"));
        }
        // Guarded arms do not count toward exhaustiveness.
        if arm.guard.is_none() {
            rows.push(vec![p]);
        }
    }
    if let Some(w) = missing(cx, &rows, &tys, 0) {
        let witness = w.into_iter().next().unwrap_or_else(|| "_".into());
        let ts = cx.show(t);
        let mut d = Diagnostic::error("E0506", scrut_span, format!("`match` on `{ts}` does not cover `{witness}`"));
        d = d.label(span, "add an arm for the missing case");
        // suggestion: insert an arm before the closing brace
        let at = Span::new(span.file, span.hi.saturating_sub(1), span.hi.saturating_sub(1));
        let arm_text = format!("    {witness} => panic(\"TODO: handle {}\")\n", witness.replace('"', "'"));
        d.fixes.push(crate::diag::Fix { applicable: false, message: format!("add an arm for `{witness}` (suggestion)"), edits: vec![crate::diag::Edit { span: at, replacement: arm_text }] });
        d.notes.push("suggestion-only: `vow fix` does not invent match arms".into());
        cx.err(d);
    }
}

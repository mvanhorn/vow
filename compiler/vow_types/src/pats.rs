//! Patterns (chapter 5): checking them against a type, the names they
//! bind, and exhaustiveness of `match`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use vow_diag::{Diagnostic, Safety, Span};
use vow_hir::items::ItemKind;
use vow_hir::ItemId;
use vow_syntax::{SyntaxKind, SyntaxKind::*, SyntaxNode};

use crate::expr::{variant_index, Res};
use crate::infer::{ident, Infer};
use crate::lower::{adt_def, info};
use crate::ty::Ty;

pub fn is_pattern(k: SyntaxKind) -> bool {
    matches!(
        k,
        WILDCARD_PAT
            | BIND_PAT
            | AT_PAT
            | LITERAL_PAT
            | RANGE_PAT
            | TUPLE_PAT
            | VARIANT_PAT
            | PATH_PAT
            | STRUCT_PAT
            | LIST_PAT
            | REST_PAT
            | OR_PAT
            | UNIT_PAT
    )
}

fn sub_patterns(n: &SyntaxNode) -> Vec<SyntaxNode> {
    n.children().filter(|c| is_pattern(c.kind())).collect()
}

/// What a path in a pattern names.
enum PatPath {
    Variant(ItemId, u32),
    Struct(ItemId),
    Const(Ty, ItemId),
    Unknown,
}

impl Infer<'_> {
    fn pat_path(&mut self, n: &SyntaxNode, t: &Ty) -> PatPath {
        let r = self.pat_path_inner(n, t);
        match &r {
            PatPath::Variant(e, i) => {
                self.rec_value(n.trimmed_span(), crate::record::ValueRec::Variant(*e, *i))
            }
            PatPath::Const(_, id) => {
                self.rec_value(n.trimmed_span(), crate::record::ValueRec::Const(*id, None))
            }
            _ => {}
        }
        r
    }

    fn pat_path_inner(&mut self, n: &SyntaxNode, t: &Ty) -> PatPath {
        let segs = crate::lower::segments(n);
        let Some((last, lspan)) = segs.last().cloned() else {
            return PatPath::Unknown;
        };
        let rt = self.resolve(t);
        if segs.len() == 1 {
            // A bare variant of the scrutinee's enum.
            if let Ty::Named(e, _) = &rt {
                if let Some(i) = variant_index(self.db, *e, &last) {
                    return PatPath::Variant(*e, i);
                }
            }
            match self.resolve_name(&last, lspan, Some(&rt)) {
                Some(Res::Variant(e, i)) => PatPath::Variant(e, i),
                Some(Res::Type(Ty::Named(s, _))) => PatPath::Struct(s),
                Some(Res::Item(id, ItemKind::Const)) => {
                    PatPath::Const(crate::lower::const_ty(self.db, id).clone(), id)
                }
                Some(Res::Error) => PatPath::Unknown,
                _ => {
                    if let Ty::Named(e, _) = &rt {
                        if info(self.db, *e).map(|i| i.kind) == Some(ItemKind::Enum) {
                            self.unknown_variant(*e, &last, lspan);
                            return PatPath::Unknown;
                        }
                    }
                    self.unknown_name(&last, lspan);
                    PatPath::Unknown
                }
            }
        } else {
            // `Enum.Variant` or `module.Type` or `module.Enum.Variant`.
            let mut res: Option<Res> = None;
            for (i, (name, span)) in segs.iter().enumerate() {
                res = Some(match (i, res.take()) {
                    (0, _) => match self.resolve_name(name, *span, None) {
                        Some(r) => r,
                        None => {
                            self.unknown_name(name, *span);
                            return PatPath::Unknown;
                        }
                    },
                    (_, Some(Res::Module(m))) => self.module_item(m, name, *span),
                    (_, Some(Res::Type(Ty::Named(e, _)))) => {
                        match variant_index(self.db, e, name) {
                            Some(v) => Res::Variant(e, v),
                            None => {
                                self.unknown_variant(e, name, *span);
                                return PatPath::Unknown;
                            }
                        }
                    }
                    _ => return PatPath::Unknown,
                });
            }
            match res {
                Some(Res::Variant(e, i)) => PatPath::Variant(e, i),
                Some(Res::Type(Ty::Named(s, _))) => PatPath::Struct(s),
                Some(Res::Item(id, ItemKind::Const)) => {
                    PatPath::Const(crate::lower::const_ty(self.db, id).clone(), id)
                }
                _ => PatPath::Unknown,
            }
        }
    }

    fn pattern_mismatch(&mut self, p: &SyntaxNode, what: &str, t: &Ty) {
        let s = self.show(t);
        let d = Diagnostic::error(
            "E0502",
            self.loc(p.trimmed_span()),
            format!("this pattern matches {what}, but the value is `{s}`"),
        )
        .label(format!("expected a pattern for `{s}`"));
        self.err(d);
    }

    /// The field types of variant `i` of `e`, with the arguments of `t`.
    fn variant_fields(&mut self, e: ItemId, i: u32, t: &Ty) -> Vec<Ty> {
        let (ety, fields) = self.instantiate_variant(e, i, Some(t));
        self.unify(&ety, t);
        fields
    }

    /// Checks pattern `p` against type `t`, reporting E0502, E0504, E0505
    /// and E0507.
    pub fn check_pattern(&mut self, p: &SyntaxNode, t: &Ty) {
        self.rec_pat(p, t);
        let rt = self.shallow(t);
        let unknown = matches!(rt, Ty::Error);
        match p.kind() {
            WILDCARD_PAT | BIND_PAT | REST_PAT => {}
            AT_PAT => {
                for s in sub_patterns(p) {
                    self.check_pattern(&s, t);
                }
            }
            OR_PAT => {
                let alts = sub_patterns(p);
                let mut first: Option<Vec<String>> = None;
                let mut first_types: Vec<(String, Ty)> = Vec::new();
                for a in &alts {
                    self.check_pattern(a, t);
                    let mut names = Vec::new();
                    self.pattern_bindings(a, t, &mut names);
                    // The same name must have the same type in every
                    // alternative (5.6).
                    if first_types.is_empty() {
                        first_types = names.iter().map(|b| (b.0.clone(), b.1.clone())).collect();
                    } else if let Some((name, ft, at, span)) = names.iter().find_map(|b| {
                        let (_, ft) = first_types.iter().find(|(n, _)| *n == b.0)?;
                        let (ft, at) = (self.resolve(ft), self.resolve(&b.1));
                        (!ft.has_unknowns()
                            && !at.has_unknowns()
                            && !matches!(ft, Ty::Error)
                            && !matches!(at, Ty::Error)
                            && ft != at)
                            .then(|| (b.0.clone(), ft, at, b.2))
                    }) {
                        let (fs, as_) = (self.show(&ft), self.show(&at));
                        let d = Diagnostic::error("E0503", self.loc(span), format!("`{name}` has type `{fs}` in one alternative and `{as_}` in another"))
                            .label(format!("`{as_}` here"))
                            .note("each alternative of `|` must bind the same names with the same types, so the arm's body can use them whichever matched (5.6)");
                        self.err(d);
                        break;
                    }
                    let mut ns: Vec<String> = names.into_iter().map(|b| b.0).collect();
                    ns.sort();
                    match &first {
                        None => first = Some(ns),
                        Some(f) if *f != ns => {
                            let fl = if f.is_empty() {
                                "no names".to_string()
                            } else {
                                f.iter()
                                    .map(|x| format!("`{x}`"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            };
                            let al = if ns.is_empty() {
                                "no names".to_string()
                            } else {
                                ns.iter()
                                    .map(|x| format!("`{x}`"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            };
                            let d = Diagnostic::error("E0503", self.loc(p.trimmed_span()), format!("alternatives of `|` must bind the same names: one binds {fl}, another {al}"))
                                .label("different bindings")
                                .note("each alternative must bind the same names with the same types, so the arm's body can use them whichever matched (5.4)");
                            self.err(d);
                            break;
                        }
                        _ => {}
                    }
                }
            }
            LITERAL_PAT => {
                let lt = self.literal_pattern_type(p, &rt);
                if !unknown && !self.unify(&lt, t) {
                    let what = format!("`{}`", self.show(&lt));
                    self.pattern_mismatch(p, &format!("values of type {what}"), &rt);
                }
            }
            RANGE_PAT => {
                let subs = sub_patterns(p);
                for s in &subs {
                    self.check_pattern(s, t);
                }
                let bound = |i: usize| {
                    subs.get(i).and_then(|b| {
                        let text: String =
                            b.text().chars().filter(|c| !c.is_whitespace()).collect();
                        parse_int(&text).or_else(|| scalar_value(b.text().trim()).map(i128::from))
                    })
                };
                let inclusive = p.token(DOT2EQ).is_some();
                // Bounds are integer literals or single-scalar strings (5.2).
                let bad_bound = subs.iter().find_map(|b| {
                    let tok = b
                        .tokens()
                        .find(|t| !matches!(t.kind(), MINUS | WHITESPACE | NEWLINE | COMMENT))?;
                    match tok.kind() {
                        INT => None,
                        STRING_START | RAW_STRING | QUOTE_STRING
                            if single_scalar(b.text().trim()) =>
                        {
                            None
                        }
                        STRING_START | RAW_STRING | QUOTE_STRING => {
                            Some((b.trimmed_span(), "a string that is not one character"))
                        }
                        FLOAT => Some((b.trimmed_span(), "a float")),
                        _ => Some((b.trimmed_span(), "not an integer or a one-character string")),
                    }
                });
                if let Some((bspan, what)) = bad_bound {
                    let d = Diagnostic::error("E0502", self.loc(bspan), format!("a range pattern bound cannot be {what}"))
                        .label("not a valid range bound")
                        .note("range pattern bounds are integer literals of the same type, or one-character string literals (5.2); match floats and longer strings with a guard: `x if x >= a && x <= b`");
                    self.err(d);
                } else if let (Some(lo), Some(hi)) = (bound(0), bound(1)) {
                    if hi < lo || (!inclusive && hi == lo) {
                        let range: String =
                            p.text().split_whitespace().collect::<Vec<_>>().join(" ");
                        let d = Diagnostic::error("E0502", self.loc(p.trimmed_span()), format!("the range `{range}` matches no value"))
                            .label("empty range")
                            .note("a range pattern must match at least one value (5.2); `a..b` excludes `b` and `a..=b` includes it");
                        self.err(d);
                    }
                }
            }
            UNIT_PAT => {
                if !unknown && !self.unify(&Ty::unit(), t) {
                    self.pattern_mismatch(p, "`()`", &rt);
                }
            }
            TUPLE_PAT => {
                let subs = sub_patterns(p);
                let rest = subs.iter().filter(|s| s.kind() == REST_PAT).count();
                self.two_rests(p, &subs);
                let subject = if rest > 0 {
                    self.dispatch_type(t, p.trimmed_span())
                } else {
                    self.shallow(t)
                };
                match subject {
                    Ty::Tuple(ts) => {
                        if rest == 0 && subs.len() != ts.len() {
                            let d = Diagnostic::error(
                                "E0504",
                                self.loc(p.trimmed_span()),
                                format!(
                                    "this pattern has {} element{}, but the tuple has {}",
                                    subs.len(),
                                    if subs.len() == 1 { "" } else { "s" },
                                    ts.len()
                                ),
                            )
                            .label(format!("expected {} elements", ts.len()));
                            self.err(d);
                            return;
                        }
                        self.positional(&subs, &ts);
                    }
                    Ty::Var(_) => {
                        let vars: Vec<Ty> = subs.iter().map(|_| self.fresh()).collect();
                        if rest == 0 {
                            self.unify(t, &Ty::Tuple(vars.clone().into()));
                        }
                        for (s, v) in subs.iter().zip(vars.iter()) {
                            self.check_pattern(s, v);
                        }
                    }
                    Ty::Error => {
                        for s in &subs {
                            self.check_pattern(s, &Ty::Error);
                        }
                    }
                    other => {
                        self.pattern_mismatch(p, "a tuple", &other);
                    }
                }
            }
            LIST_PAT => {
                let subs = sub_patterns(p);
                self.two_rests(p, &subs);
                let elem = match self.resolve(t) {
                    Ty::Named(h, a) if Some(h) == self.b.list => a[0].clone(),
                    Ty::Error | Ty::Var(_) => {
                        let e = self.fresh();
                        let lt = self.list_of(e.clone());
                        self.unify(t, &lt);
                        e
                    }
                    other => {
                        self.pattern_mismatch(p, "a list", &other);
                        return;
                    }
                };
                for s in subs.iter().filter(|s| s.kind() != REST_PAT) {
                    self.check_pattern(s, &elem);
                }
            }
            PATH_PAT | VARIANT_PAT => {
                let path = p.child(PATH);
                let Some(path) = path else { return };
                let subs = sub_patterns(p);
                match self.pat_path(&path, &rt) {
                    PatPath::Variant(e, i) => {
                        let enum_ty = self.instantiate_variant(e, i, Some(&rt)).0;
                        if !unknown && !self.unify(&enum_ty, t) {
                            let en = self.b.display_name(self.db, e);
                            self.pattern_mismatch(p, &format!("`{en}`"), &rt);
                            return;
                        }
                        let fields = self.variant_fields(e, i, t);
                        let vname = adt_def(self.db, e)
                            .variants
                            .get(i as usize)
                            .map(|v| v.name.clone())
                            .unwrap_or_default();
                        let rest = subs.iter().any(|s| s.kind() == REST_PAT);
                        if p.kind() == PATH_PAT && !fields.is_empty() {
                            let d = Diagnostic::error(
                                "E0504",
                                self.loc(p.trimmed_span()),
                                format!(
                                    "variant `{vname}` has {} field{}, and the pattern has none",
                                    fields.len(),
                                    if fields.len() == 1 { "" } else { "s" }
                                ),
                            )
                            .label("fields missing")
                            .fix_edit(
                                Safety::Suggestion,
                                "match the fields",
                                self.loc(Span::at(p.trimmed_span().end)),
                                format!("({})", vec!["_"; fields.len()].join(", ")),
                            );
                            self.err(d);
                            return;
                        }
                        if p.kind() == VARIANT_PAT && !rest && subs.len() != fields.len() {
                            let d = Diagnostic::error(
                                "E0504",
                                self.loc(p.trimmed_span()),
                                format!(
                                    "variant `{vname}` has {} field{}, but the pattern has {}",
                                    fields.len(),
                                    if fields.len() == 1 { "" } else { "s" },
                                    subs.len()
                                ),
                            )
                            .label(format!(
                                "expected {} field{}",
                                fields.len(),
                                if fields.len() == 1 { "" } else { "s" }
                            ))
                            .note("match every field, or use `..` for the rest (5.3)");
                            self.err(d);
                            for s in &subs {
                                self.check_pattern(s, &Ty::Error);
                            }
                            return;
                        }
                        self.positional(&subs, &fields);
                    }
                    PatPath::Const(ct, id) => {
                        if !unknown && !self.unify(&ct, t) {
                            let s = self.show(&ct);
                            self.pattern_mismatch(p, &format!("`{s}`"), &rt);
                        } else if crate::consts::const_is_nan(self.db, id) {
                            let d = Diagnostic::error("E0502", self.loc(p.trimmed_span()), "this constant is NaN, which cannot be a pattern")
                                .label("NaN")
                                .note("float patterns compare with the total order, where NaN equals nothing a program can rely on (5.2); test it with `x.is_nan()` in a guard");
                            self.err(d);
                        }
                    }
                    PatPath::Struct(s) => {
                        let sname = self.b.display_name(self.db, s);
                        let d = Diagnostic::error(
                            "E0502",
                            self.loc(p.trimmed_span()),
                            format!(
                                "`{sname}` is a struct; match it with `{sname} {{ field, .. }}`"
                            ),
                        )
                        .label("struct name");
                        self.err(d);
                    }
                    PatPath::Unknown => {
                        for s in &subs {
                            self.check_pattern(s, &Ty::Error);
                        }
                    }
                }
            }
            STRUCT_PAT => {
                let Some(path) = p.child(PATH) else { return };
                let sid = match self.pat_path(&path, &rt) {
                    PatPath::Struct(s) => s,
                    PatPath::Unknown => return,
                    _ => {
                        let d = Diagnostic::error(
                            "E0502",
                            self.loc(path.trimmed_span()),
                            "this is not a struct",
                        )
                        .label("not a struct");
                        self.err(d);
                        return;
                    }
                };
                let n = crate::lower::generic_count(self.db, sid);
                let args: Vec<Ty> = match self.shallow(t) {
                    Ty::Named(h, a) if h == sid => a.to_vec(),
                    _ => (0..n).map(|_| self.fresh()).collect(),
                };
                let st = Ty::named(sid, args.clone());
                if !unknown && !self.unify(&st, t) {
                    let s = self.b.display_name(self.db, sid);
                    self.pattern_mismatch(p, &format!("`{s}`"), &rt);
                    return;
                }
                let def = adt_def(self.db, sid);
                let sname = self.b.display_name(self.db, sid);
                let other_module =
                    vow_hir::modules::module_of(self.db, sid.file(self.db)) != self.names.module;
                let mut seen = Vec::new();
                for f in p.children_of(STRUCT_PAT_FIELD) {
                    let Some(name) = ident(&f) else { continue };
                    match def.fields.iter().find(|x| x.name == name.text()) {
                        Some(field) => {
                            // A pattern reads the field (2.12).
                            if other_module && field.vis == vow_hir::items::Vis::Private {
                                let d = Diagnostic::error("E0203", self.loc(name.span()), format!("field `{}` of `{sname}` is private", field.name))
                                    .label("private field")
                                    .note(format!("only code in the module that declares `{sname}` can read its private fields; leave it out with `..`, or use an accessor that module provides (2.12)"));
                                self.err(d);
                            }
                            seen.push(field.name.clone());
                            let ft = field.ty.subst(&|o, k| {
                                if o == sid {
                                    args.get(k as usize).cloned()
                                } else {
                                    None
                                }
                            });
                            if let Some(sp) = sub_patterns(&f).first() {
                                self.check_pattern(sp, &ft);
                            }
                        }
                        None => self.unknown_field(def, &sname, name.text(), name.span()),
                    }
                }
                let rest = p.child(REST_PAT).is_some();
                let missing: Vec<&str> = def
                    .fields
                    .iter()
                    .filter(|f| !seen.contains(&f.name))
                    .map(|f| f.name.as_str())
                    .collect();
                if !rest && !missing.is_empty() {
                    let list = missing
                        .iter()
                        .map(|m| format!("`{m}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let mut d = Diagnostic::error("E0505", self.loc(p.trimmed_span()), format!("this pattern does not mention field{} {list} of `{sname}`", if missing.len() == 1 { "" } else { "s" }))
                        .label("fields missing")
                        .note("a struct pattern names every field, or ends with `..` to ignore the rest (5.3)");
                    if let Some(rb) = p.token(R_BRACE) {
                        let last = p.children_of(STRUCT_PAT_FIELD).last();
                        let (at, text) = match last {
                            Some(l) => (l.trimmed_span().end, ", ..".to_string()),
                            None => (rb.span().start, ".. ".to_string()),
                        };
                        d = d.fix_edit(
                            Safety::Safe,
                            "ignore the other fields with `..`",
                            self.loc(Span::at(at)),
                            text,
                        );
                    }
                    self.err(d);
                }
            }
            _ => {}
        }
    }

    fn two_rests(&mut self, p: &SyntaxNode, subs: &[SyntaxNode]) {
        let rests: Vec<&SyntaxNode> = subs.iter().filter(|s| s.kind() == REST_PAT).collect();
        if rests.len() > 1 {
            let d = Diagnostic::error(
                "E0507",
                self.loc(rests[1].trimmed_span()),
                "a pattern may contain `..` only once",
            )
            .label("second `..`")
            .secondary(self.loc(rests[0].trimmed_span()), "first `..`")
            .note(
                "with two `..` the elements between them could be any of several positions (5.3)",
            );
            self.err(d);
            let _ = p;
        }
    }

    /// Checks positional sub-patterns, one of which may be `..`.
    fn positional(&mut self, subs: &[SyntaxNode], tys: &[Ty]) {
        let rest_at = subs.iter().position(|s| s.kind() == REST_PAT);
        match rest_at {
            None => {
                for (s, t) in subs.iter().zip(tys.iter()) {
                    self.check_pattern(s, t);
                }
            }
            Some(r) => {
                let after = subs.len() - r - 1;
                for (i, s) in subs.iter().enumerate() {
                    if i < r {
                        if let Some(t) = tys.get(i) {
                            self.check_pattern(s, t);
                        }
                    } else if i > r {
                        let k = tys.len().saturating_sub(after) + (i - r - 1);
                        if let Some(t) = tys.get(k) {
                            self.check_pattern(s, t);
                        }
                    }
                }
            }
        }
    }

    fn literal_pattern_type(&mut self, p: &SyntaxNode, want: &Ty) -> Ty {
        let tok = p
            .tokens()
            .find(|t| !matches!(t.kind(), MINUS | WHITESPACE | NEWLINE | COMMENT))
            .map(|t| t.kind());
        match tok {
            Some(INT) => {
                let v = self.fresh_kind(crate::infer::VarKind::Int);
                if let Ty::Named(h, _) = self.shallow(want) {
                    if self.b.int_kind(h).is_some() {
                        self.unify(&v, want);
                    }
                }
                // The literal must fit the scrutinee's type (1.6, E0102).
                let neg = p.tokens().any(|t| t.kind() == MINUS);
                if let Some(t) = p.tokens().find(|t| t.kind() == INT) {
                    self.int_literals.push((
                        p.trimmed_span(),
                        t.text().to_string(),
                        neg,
                        v.clone(),
                    ));
                }
                v
            }
            Some(FLOAT) => self.fresh_kind(crate::infer::VarKind::Float),
            Some(TRUE_KW) | Some(FALSE_KW) => self.bool_ty(),
            _ => self.str_ty(),
        }
    }

    /// The names a pattern binds, with their types.
    pub fn pattern_bindings(
        &mut self,
        p: &SyntaxNode,
        t: &Ty,
        out: &mut Vec<(String, Ty, Span, bool)>,
    ) {
        let rt = self.shallow(t);
        match p.kind() {
            BIND_PAT => {
                if let Some(name) = ident(p) {
                    out.push((
                        name.text().to_string(),
                        t.clone(),
                        name.span(),
                        p.token(VAR_KW).is_some(),
                    ));
                }
            }
            AT_PAT => {
                if let Some(name) = ident(p) {
                    out.push((name.text().to_string(), t.clone(), name.span(), false));
                }
                for s in sub_patterns(p) {
                    self.pattern_bindings(&s, t, out);
                }
            }
            OR_PAT => {
                if let Some(first) = sub_patterns(p).first() {
                    self.pattern_bindings(first, t, out);
                }
            }
            REST_PAT => {
                // `[first, ..rest]` binds the rest as a list.
                if let Some(name) = ident(p) {
                    out.push((name.text().to_string(), t.clone(), name.span(), false));
                }
            }
            TUPLE_PAT => {
                let subs = sub_patterns(p);
                let tys: Vec<Ty> = match rt {
                    Ty::Tuple(ts) => ts.to_vec(),
                    _ => vec![Ty::Error; subs.len()],
                };
                self.bind_positional(&subs, &tys, out);
            }
            LIST_PAT => {
                let lt = self.resolve(t);
                let elem = match &lt {
                    Ty::Named(h, a) if Some(*h) == self.b.list => a[0].clone(),
                    _ => Ty::Error,
                };
                for s in sub_patterns(p) {
                    if s.kind() == REST_PAT {
                        self.pattern_bindings(&s, &lt, out);
                    } else {
                        self.pattern_bindings(&s, &elem, out);
                    }
                }
            }
            VARIANT_PAT => {
                let subs = sub_patterns(p);
                let fields = match p.child(PATH).map(|path| self.pat_path_quiet(&path, &rt)) {
                    Some(Some((e, i))) => self.instantiate_variant(e, i, Some(&rt)).1,
                    _ => vec![Ty::Error; subs.len()],
                };
                self.bind_positional(&subs, &fields, out);
            }
            STRUCT_PAT => {
                let (sid, args) = match self.resolve(t) {
                    Ty::Named(h, a) => (Some(h), a.to_vec()),
                    _ => (None, Vec::new()),
                };
                for f in p.children_of(STRUCT_PAT_FIELD) {
                    let Some(name) = ident(&f) else { continue };
                    let ft = sid
                        .and_then(|s| {
                            let def = adt_def(self.db, s);
                            def.fields.iter().find(|x| x.name == name.text()).map(|x| {
                                x.ty.subst(&|o, k| {
                                    if o == s {
                                        args.get(k as usize).cloned()
                                    } else {
                                        None
                                    }
                                })
                            })
                        })
                        .unwrap_or(Ty::Error);
                    match sub_patterns(&f).first() {
                        Some(sp) => self.pattern_bindings(sp, &ft, out),
                        None => out.push((
                            name.text().to_string(),
                            ft,
                            name.span(),
                            f.token(VAR_KW).is_some(),
                        )),
                    }
                }
            }
            _ => {}
        }
    }

    fn bind_positional(
        &mut self,
        subs: &[SyntaxNode],
        tys: &[Ty],
        out: &mut Vec<(String, Ty, Span, bool)>,
    ) {
        let rest_at = subs.iter().position(|s| s.kind() == REST_PAT);
        let after = rest_at.map(|r| subs.len() - r - 1).unwrap_or(0);
        for (i, s) in subs.iter().enumerate() {
            let k = match rest_at {
                Some(r) if i > r => tys.len().saturating_sub(after) + (i - r - 1),
                _ => i,
            };
            let t = tys.get(k).cloned().unwrap_or(Ty::Error);
            self.pattern_bindings(s, &t, out);
        }
    }

    /// The constant a pattern path names, without reporting anything.
    fn pat_const_quiet(&mut self, path: &SyntaxNode, t: &Ty) -> Option<ItemId> {
        let n = self.diags.len();
        let r = match self.pat_path(path, t) {
            PatPath::Const(_, id) => Some(id),
            _ => None,
        };
        self.diags.truncate(n);
        r
    }

    /// Resolves a variant path without reporting.
    fn pat_path_quiet(&mut self, path: &SyntaxNode, t: &Ty) -> Option<(ItemId, u32)> {
        let n = self.diags.len();
        let r = match self.pat_path(path, t) {
            PatPath::Variant(e, i) => Some((e, i)),
            _ => None,
        };
        self.diags.truncate(n);
        r
    }

    /// Reports E0501 when `p` might not match a value of type `t`.
    pub fn irrefutable(&mut self, p: &SyntaxNode, t: &Ty, where_: &str) {
        let rt = self.resolve(t);
        if rt.has_error() {
            return;
        }
        let rows = vec![vec![self.lower_pat(p, &rt)]];
        let w = match self.useful_witness(&rows, std::slice::from_ref(&rt)) {
            Ok(w) => w,
            Err(TooComplex) => {
                let text = p.text().trim().to_string();
                let d = Diagnostic::error("E0501", self.loc(p.trimmed_span()), format!("the pattern `{text}` in {where_} is too complex to show that it matches every value"))
                    .label("too complex to check")
                    .note("the pattern must be shown to match every value (5.8), and this one has too many cases to check; split it, or `match` on the value");
                self.err(d);
                return;
            }
        };
        if let Some(w) = w {
            let text = p.text().trim().to_string();
            let mut d = Diagnostic::error("E0501", self.loc(p.trimmed_span()), format!("the pattern `{text}` in {where_} might not match: `{}` is not covered", w.join(", ")))
                .label("refutable pattern")
                .note(if where_ == "a `let`" {
                    "a `let` pattern must match every value; use `let ... else { ... }` or `match` for patterns that can fail (5.8)".to_string()
                } else {
                    format!("the pattern in {where_} must match every value (5.8); take the value whole and `match` on it inside")
                });
            if where_ == "a `let`" {
                if let Some(stmt) = self.body_root.clone().and_then(|r| {
                    r.descendants()
                        .filter(|s| {
                            s.kind() == LET_STMT
                                && s.trimmed_span().contains(p.trimmed_span().start)
                        })
                        .last()
                }) {
                    let end = stmt.trimmed_span().end;
                    d = d.fix_edit(
                        Safety::Suggestion,
                        "handle the other case with `else`",
                        self.loc(Span::at(end)),
                        " else { return }",
                    );
                }
            }
            self.err(d);
        }
    }

    /// Reports E0506 when the arms do not cover every value.
    pub fn exhaustive(&mut self, n: &SyntaxNode, t: &Ty, arms: &[SyntaxNode]) {
        let rt = self.resolve(t);
        if rt.has_error() || matches!(rt, Ty::Var(_)) {
            return;
        }
        let mut rows: Vec<Vec<Pat>> = Vec::new();
        for a in arms {
            let Some(p) = a.children().find(|c| is_pattern(c.kind())) else {
                continue;
            };
            let row = vec![self.lower_pat(&p, &rt)];
            // W0004: an arm whose values earlier arms already match (5.9).
            if !self.is_useful(&rows, &row, std::slice::from_ref(&rt)) {
                let d = Diagnostic::error("W0004", self.loc(p.trimmed_span()), "this arm can never match")
                    .label("unreachable arm")
                    .note("arms are tried in order, and the arms before this one already match every value it matches (5.9); move it before the more general arm, or remove it");
                self.err(d);
            }
            if a.child(MATCH_GUARD).is_none() {
                rows.push(row);
            }
        }
        let w = match self.useful_witness(&rows, std::slice::from_ref(&rt)) {
            Ok(w) => w,
            Err(TooComplex) => {
                let d = Diagnostic::error("E0506", self.loc(n.first_token().map(|t| t.span()).unwrap_or(n.trimmed_span())), "this `match` is too complex to show that it covers every value")
                    .label("too complex to check")
                    .note("a `match` must be shown to handle every possible value (5.9), and this one has too many cases to check; add `_ =>` for the rest, or match in steps");
                self.err(d);
                return;
            }
        };
        if let Some(w) = w {
            let missing = w.join(", ");
            let mut d = Diagnostic::error("E0506", self.loc(n.first_token().map(|t| t.span()).unwrap_or(n.trimmed_span())), format!("this `match` does not cover `{missing}`"))
                .label("not exhaustive")
                .note("a `match` must handle every possible value (5.5); add an arm for the missing case, or `_ =>` for the rest");
            if let Some(list) = n.child(MATCH_ARM_LIST) {
                if let (Some(last), Some(_)) =
                    (list.children_of(MATCH_ARM).last(), list.token(R_BRACE))
                {
                    let indent = "        ";
                    let sep = if last.text().trim_end().ends_with(',') {
                        ""
                    } else {
                        ","
                    };
                    d = d.fix_edit(
                        Safety::Suggestion,
                        format!("add an arm for `{missing}`"),
                        self.loc(Span::at(last.trimmed_span().end)),
                        format!("{sep}\n{indent}{missing} => todo(),"),
                    );
                }
            }
            self.err(d);
        }
    }
}

// ----- Exhaustiveness by usefulness (Maranget) -----

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Pat {
    Wild,
    /// A constructor with sub-patterns.
    Ctor(Ctor, Vec<Pat>),
    Or(Vec<Pat>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ctor {
    Variant(u32),
    Bool(bool),
    Tuple,
    Struct,
    /// An integer interval, inclusive.
    Int(i128, i128),
    /// A list of exactly n elements.
    List(usize),
    /// Lists of at least `pre + suf` elements, with columns for the first
    /// `pre` and the last `suf`. Constructors of the type only.
    VarList(usize, usize),
    /// A list pattern with a rest: `[a, .., z]` is `ListRest(1, 1)` and
    /// `[a, ..]` is `ListRest(1, 0)`. Patterns only.
    ListRest(usize, usize),
    /// A literal of a type with infinitely many values.
    Other(String),
}

impl Infer<'_> {
    pub fn lower_pat(&mut self, p: &SyntaxNode, t: &Ty) -> Pat {
        let rt = self.resolve(t);
        match p.kind() {
            WILDCARD_PAT | BIND_PAT | REST_PAT => Pat::Wild,
            AT_PAT => sub_patterns(p)
                .first()
                .map(|s| self.lower_pat(s, &rt))
                .unwrap_or(Pat::Wild),
            OR_PAT => Pat::Or(
                sub_patterns(p)
                    .iter()
                    .map(|s| self.lower_pat(s, &rt))
                    .collect(),
            ),
            UNIT_PAT => Pat::Ctor(Ctor::Tuple, Vec::new()),
            LITERAL_PAT => {
                let text = p.text().split_whitespace().collect::<String>();
                if let Some(v) = parse_int(&text) {
                    return Pat::Ctor(Ctor::Int(v, v), Vec::new());
                }
                match text.as_str() {
                    "true" => Pat::Ctor(Ctor::Bool(true), Vec::new()),
                    "false" => Pat::Ctor(Ctor::Bool(false), Vec::new()),
                    _ => Pat::Ctor(Ctor::Other(text), Vec::new()),
                }
            }
            RANGE_PAT => {
                let ends: Vec<String> = sub_patterns(p)
                    .iter()
                    .map(|s| s.text().split_whitespace().collect())
                    .collect();
                let inclusive = p.token(DOT2EQ).is_some();
                match (
                    ends.first().and_then(|a| parse_int(a)),
                    ends.get(1).and_then(|b| parse_int(b)),
                ) {
                    (Some(a), Some(b)) => Pat::Ctor(
                        Ctor::Int(a, if inclusive { b } else { b.saturating_sub(1) }),
                        Vec::new(),
                    ),
                    _ => Pat::Ctor(Ctor::Other(p.text()), Vec::new()),
                }
            }
            TUPLE_PAT => {
                let subs = sub_patterns(p);
                let tys: Vec<Ty> = match &rt {
                    Ty::Tuple(ts) => ts.to_vec(),
                    _ => return Pat::Wild,
                };
                Pat::Ctor(Ctor::Tuple, self.expand_rest(&subs, &tys))
            }
            VARIANT_PAT | PATH_PAT => {
                let Some(path) = p.child(PATH) else {
                    return Pat::Wild;
                };
                match self.pat_path_quiet(&path, &rt) {
                    Some((e, i)) => {
                        let fields = self.instantiate_variant(e, i, Some(&rt)).1;
                        let subs = sub_patterns(p);
                        let ps = if p.kind() == PATH_PAT {
                            fields.iter().map(|_| Pat::Wild).collect()
                        } else {
                            self.expand_rest(&subs, &fields)
                        };
                        if Some(e) == self.b.bool_ {
                            return Pat::Wild;
                        }
                        Pat::Ctor(Ctor::Variant(i), ps)
                    }
                    None => {
                        // A constant stands for its value (5.2).
                        let v = self
                            .pat_const_quiet(&path, &rt)
                            .and_then(|id| crate::consts::const_value(self.db, id));
                        match v {
                            Some(crate::consts::ConstValue::Bool(b)) => {
                                Pat::Ctor(Ctor::Bool(b), Vec::new())
                            }
                            Some(crate::consts::ConstValue::Int(i)) => {
                                Pat::Ctor(Ctor::Int(i, i), Vec::new())
                            }
                            None => Pat::Ctor(Ctor::Other(p.text()), Vec::new()),
                        }
                    }
                }
            }
            STRUCT_PAT => {
                let Ty::Named(sid, args) = &rt else {
                    return Pat::Wild;
                };
                let def = adt_def(self.db, *sid);
                let mut ps = vec![Pat::Wild; def.fields.len()];
                for f in p.children_of(STRUCT_PAT_FIELD) {
                    let Some(name) = ident(&f) else { continue };
                    if let Some(k) = def.fields.iter().position(|x| x.name == name.text()) {
                        if let Some(sp) = sub_patterns(&f).first() {
                            let ft = def.fields[k].ty.subst(&|o, j| {
                                if o == *sid {
                                    args.get(j as usize).cloned()
                                } else {
                                    None
                                }
                            });
                            ps[k] = self.lower_pat(sp, &ft);
                        }
                    }
                }
                Pat::Ctor(Ctor::Struct, ps)
            }
            LIST_PAT => {
                let subs = sub_patterns(p);
                let elem = match &rt {
                    Ty::Named(_, a) if a.len() == 1 => a[0].clone(),
                    _ => Ty::Error,
                };
                let has_rest = subs.iter().any(|s| s.kind() == REST_PAT);
                let fixed: Vec<Pat> = subs
                    .iter()
                    .filter(|s| s.kind() != REST_PAT)
                    .map(|s| self.lower_pat(s, &elem))
                    .collect();
                if has_rest {
                    // Elements after the rest are matched from the end.
                    let n = fixed.len();
                    let before = subs.iter().position(|s| s.kind() == REST_PAT).unwrap_or(0);
                    return Pat::Ctor(Ctor::ListRest(before, n - before), fixed);
                }
                Pat::Ctor(Ctor::List(fixed.len()), fixed)
            }
            _ => Pat::Wild,
        }
    }

    fn expand_rest(&mut self, subs: &[SyntaxNode], tys: &[Ty]) -> Vec<Pat> {
        let rest_at = subs.iter().position(|s| s.kind() == REST_PAT);
        let mut out = vec![Pat::Wild; tys.len()];
        let after = rest_at.map(|r| subs.len() - r - 1).unwrap_or(0);
        for (i, s) in subs.iter().enumerate() {
            if s.kind() == REST_PAT {
                continue;
            }
            let k = match rest_at {
                Some(r) if i > r => tys.len().saturating_sub(after) + (i - r - 1),
                _ => i,
            };
            if let Some(t) = tys.get(k) {
                out[k] = self.lower_pat(s, t);
            }
        }
        out
    }

    /// The constructors of a type, or `None` when it has too many to list.
    /// `column` is the first column of the rows, which decides how integer
    /// ranges are split and how long a list must be to stand for all longer
    /// ones.
    fn ctors(&self, t: &Ty, column: &[&Pat]) -> Option<Vec<(Ctor, Vec<Ty>)>> {
        let b = &self.b;
        match t {
            Ty::Tuple(ts) => Some(vec![(Ctor::Tuple, ts.to_vec())]),
            Ty::Named(h, args) => {
                if Some(*h) == b.bool_ {
                    return Some(vec![
                        (Ctor::Bool(false), vec![]),
                        (Ctor::Bool(true), vec![]),
                    ]);
                }
                if let Some(k) = b.int_kind(*h) {
                    // Split the domain at the bounds the patterns mention.
                    let mut cuts = vec![k.min(), k.max() + 1];
                    for p in column {
                        collect_cuts(p, &mut cuts);
                    }
                    cuts.retain(|c| *c >= k.min() && *c <= k.max() + 1);
                    cuts.sort();
                    cuts.dedup();
                    return Some(
                        cuts.windows(2)
                            .map(|w| (Ctor::Int(w[0], w[1] - 1), vec![]))
                            .collect(),
                    );
                }
                if Some(*h) == b.list {
                    let elem = args.first().cloned().unwrap_or(Ty::Error);
                    // Lists shorter than `len` by their exact length; all
                    // longer ones by one constructor whose first `pre` and
                    // last `suf` elements are columns. `len` is long enough
                    // that no pattern's prefix and suffix meet (5.9).
                    let (mut exact, mut pre, mut suf) = (None::<usize>, 0, 0);
                    for p in column {
                        list_shape(p, &mut exact, &mut pre, &mut suf);
                    }
                    let len = exact.map_or(0, |n| n + 1).max(pre + suf);
                    let mut out: Vec<(Ctor, Vec<Ty>)> = (0..len)
                        .map(|n| (Ctor::List(n), vec![elem.clone(); n]))
                        .collect();
                    out.push((Ctor::VarList(len - suf, suf), vec![elem.clone(); len]));
                    return Some(out);
                }
                match info(self.db, *h).map(|i| i.kind) {
                    Some(ItemKind::Enum) => {
                        let def = adt_def(self.db, *h);
                        Some(
                            def.variants
                                .iter()
                                .enumerate()
                                .map(|(i, v)| {
                                    (
                                        Ctor::Variant(i as u32),
                                        v.fields
                                            .iter()
                                            .map(|f| {
                                                f.subst(&|o, k| {
                                                    if o == *h {
                                                        args.get(k as usize).cloned()
                                                    } else {
                                                        None
                                                    }
                                                })
                                            })
                                            .collect(),
                                    )
                                })
                                .collect(),
                        )
                    }
                    Some(ItemKind::Struct) => {
                        let def = adt_def(self.db, *h);
                        Some(vec![(
                            Ctor::Struct,
                            def.fields
                                .iter()
                                .map(|f| {
                                    f.ty.subst(&|o, k| {
                                        if o == *h {
                                            args.get(k as usize).cloned()
                                        } else {
                                            None
                                        }
                                    })
                                })
                                .collect(),
                        )])
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// A value not matched by any row, as text per column; `None` if the
    /// rows cover everything. `Err` when the match is too complex to decide
    /// within the step budget: the caller must not treat that as covered.
    pub fn useful_witness(
        &self,
        rows: &[Vec<Pat>],
        tys: &[Ty],
    ) -> Result<Option<Vec<String>>, TooComplex> {
        let u = Usefulness::new(self);
        let rows = normalize(rows);
        let w = u.witness(&rows, tys);
        if u.over.get() {
            return Err(TooComplex);
        }
        Ok(w)
    }

    /// Whether some value matches `q` and no row (usefulness, Maranget).
    /// Too complex to decide counts as useful, so nothing is reported
    /// unreachable that might not be.
    pub fn is_useful(&self, rows: &[Vec<Pat>], q: &[Pat], tys: &[Ty]) -> bool {
        let u = Usefulness::new(self);
        let rows = normalize(rows);
        let r = u.useful(&rows, q, tys);
        r || u.over.get()
    }

    fn show_ctor(&self, t: &Ty, c: &Ctor, args: &[String]) -> String {
        match c {
            Ctor::Bool(b) => b.to_string(),
            Ctor::Int(a, b) => {
                if a == b {
                    a.to_string()
                } else {
                    format!("{a}..={b}")
                }
            }
            Ctor::Tuple => format!("({})", args.join(", ")),
            Ctor::Struct => match t {
                Ty::Named(h, _) => {
                    let def = adt_def(self.db, *h);
                    let fs: Vec<String> = def
                        .fields
                        .iter()
                        .zip(args.iter())
                        .map(|(f, a)| format!("{}: {a}", f.name))
                        .collect();
                    format!(
                        "{} {{ {} }}",
                        self.b.display_name(self.db, *h),
                        fs.join(", ")
                    )
                }
                _ => "_".into(),
            },
            Ctor::Variant(i) => match t {
                Ty::Named(h, _) => {
                    let def = adt_def(self.db, *h);
                    let name = def
                        .variants
                        .get(*i as usize)
                        .map(|v| v.name.clone())
                        .unwrap_or_default();
                    if args.is_empty() {
                        name
                    } else {
                        format!("{name}({})", args.join(", "))
                    }
                }
                _ => "_".into(),
            },
            Ctor::List(_) => format!("[{}]", args.join(", ")),
            Ctor::VarList(pre, _) => {
                let mut items: Vec<String> = args.iter().take(*pre).cloned().collect();
                items.push("..".into());
                items.extend(args.iter().skip(*pre).cloned());
                format!("[{}]", items.join(", "))
            }
            Ctor::ListRest(..) => "[..]".into(),
            Ctor::Other(s) => s.clone(),
        }
    }
}

/// The match was too large to decide within the step budget (5.9).
#[derive(Debug)]
pub struct TooComplex;

/// How many matrix steps a single `match` may take. Real matches take a
/// few hundred; the budget only stops pathological ones, which are then
/// rejected rather than accepted.
const STEP_BUDGET: u64 = 200_000;

type WitnessKey = (Vec<Vec<Pat>>, Vec<Ty>);
type UsefulKey = (Vec<Vec<Pat>>, Vec<Pat>, Vec<Ty>);

/// One exhaustiveness or reachability question, with its memo tables and
/// step count. Rows never start with an or-pattern: `normalize` expands
/// them, so every alternative is kept (5.6, 5.9).
struct Usefulness<'a, 'db> {
    cx: &'a Infer<'db>,
    witness_memo: RefCell<HashMap<WitnessKey, Option<Vec<String>>>>,
    useful_memo: RefCell<HashMap<UsefulKey, bool>>,
    steps: Cell<u64>,
    over: Cell<bool>,
}

impl<'a, 'db> Usefulness<'a, 'db> {
    fn new(cx: &'a Infer<'db>) -> Self {
        Usefulness {
            cx,
            witness_memo: RefCell::new(HashMap::new()),
            useful_memo: RefCell::new(HashMap::new()),
            steps: Cell::new(0),
            over: Cell::new(false),
        }
    }

    /// Counts a step; false once the budget is spent.
    fn tick(&self) -> bool {
        let n = self.steps.get() + 1;
        self.steps.set(n);
        if n > STEP_BUDGET {
            self.over.set(true);
        }
        !self.over.get()
    }

    /// Charges the rows a step added, so or-patterns that multiply rows
    /// spend the budget too. False once the budget is spent.
    fn grow(&self, before: usize, after: &[Vec<Pat>]) -> bool {
        if after.len() > before {
            let n = self.steps.get() + (after.len() - before) as u64;
            self.steps.set(n);
            if n > STEP_BUDGET {
                self.over.set(true);
            }
        }
        !self.over.get()
    }

    /// The constructors to split the first column on, when any row names
    /// one there.
    fn split(&self, t: &Ty, column: &[&Pat]) -> Option<Vec<(Ctor, Vec<Ty>)>> {
        if column.iter().any(|p| matches!(p, Pat::Ctor(..))) {
            self.cx.ctors(t, column)
        } else {
            None
        }
    }

    fn witness(&self, rows: &[Vec<Pat>], tys: &[Ty]) -> Option<Vec<String>> {
        if tys.is_empty() {
            return rows.is_empty().then(Vec::new);
        }
        // A row of wildcards matches everything that is left.
        if rows
            .iter()
            .any(|r| r.iter().all(|p| matches!(p, Pat::Wild)))
        {
            return None;
        }
        if !self.tick() {
            return None;
        }
        let key = (rows.to_vec(), tys.to_vec());
        if let Some(w) = self.witness_memo.borrow().get(&key) {
            return w.clone();
        }
        let w = self.witness_inner(rows, tys);
        self.witness_memo.borrow_mut().insert(key, w.clone());
        w
    }

    fn witness_inner(&self, rows: &[Vec<Pat>], tys: &[Ty]) -> Option<Vec<String>> {
        let t = &tys[0];
        let column: Vec<&Pat> = rows.iter().map(|r| &r[0]).collect();
        let Some(ctors) = self.split(t, &column) else {
            // No constructor here, or too many to list: only wildcard rows
            // cover the column.
            let d = defaults(rows);
            if !self.grow(rows.len(), &d) {
                return None;
            }
            let w = self.witness(&d, &tys[1..])?;
            let mut out = vec!["_".to_string()];
            out.extend(w);
            return Some(out);
        };
        // A constructor no row names: only wildcard rows can cover it.
        let missing = ctors.iter().find(|(c, ftys)| {
            !rows
                .iter()
                .any(|r| matches!(r[0], Pat::Ctor(..)) && !specialize(r, c, ftys.len()).is_empty())
        });
        if let Some((mc, mtys)) = missing {
            let d = defaults(rows);
            if !self.grow(rows.len(), &d) {
                return None;
            }
            let w = self.witness(&d, &tys[1..])?;
            let args = vec!["_".to_string(); mtys.len()];
            let mut out = vec![self.cx.show_ctor(t, mc, &args)];
            out.extend(w);
            return Some(out);
        }
        for (c, ftys) in &ctors {
            let spec = specialize_all(rows, c, ftys.len());
            if !self.grow(rows.len(), &spec) {
                return None;
            }
            let mut sub = ftys.clone();
            sub.extend_from_slice(&tys[1..]);
            if let Some(w) = self.witness(&spec, &sub) {
                let (args, rest) = w.split_at(ftys.len().min(w.len()));
                let mut out = vec![self.cx.show_ctor(t, c, args)];
                out.extend_from_slice(rest);
                return Some(out);
            }
            if self.over.get() {
                return None;
            }
        }
        None
    }

    fn useful(&self, rows: &[Vec<Pat>], q: &[Pat], tys: &[Ty]) -> bool {
        if tys.is_empty() || q.is_empty() {
            return rows.is_empty();
        }
        if rows.is_empty() {
            return true;
        }
        if rows
            .iter()
            .any(|r| r.iter().all(|p| matches!(p, Pat::Wild)))
        {
            return false;
        }
        if !self.tick() {
            return true;
        }
        let key = (rows.to_vec(), q.to_vec(), tys.to_vec());
        if let Some(r) = self.useful_memo.borrow().get(&key) {
            return *r;
        }
        let r = self.useful_inner(rows, q, tys);
        self.useful_memo.borrow_mut().insert(key, r);
        r
    }

    fn useful_inner(&self, rows: &[Vec<Pat>], q: &[Pat], tys: &[Ty]) -> bool {
        let t = &tys[0];
        if let Pat::Or(_) = &q[0] {
            return dedup(expand_or(q))
                .iter()
                .any(|a| self.useful(rows, a, tys));
        }
        let mut column: Vec<&Pat> = rows.iter().map(|r| &r[0]).collect();
        column.push(&q[0]);
        let into = |c: &Ctor, ftys: &[Ty]| -> bool {
            let spec = specialize_all(rows, c, ftys.len());
            if !self.grow(rows.len(), &spec) {
                return true;
            }
            let mut sub = ftys.to_vec();
            sub.extend_from_slice(&tys[1..]);
            dedup(specialize(q, c, ftys.len()))
                .iter()
                .any(|sq| self.useful(&spec, sq, &sub))
        };
        match &q[0] {
            Pat::Ctor(c, args) => match self.split(t, &column) {
                Some(all) => all
                    .iter()
                    .filter(|(k, f)| !specialize(q, k, f.len()).is_empty())
                    .any(|(k, f)| into(k, f)),
                None => into(c, &vec![Ty::Error; args.len()]),
            },
            _ => {
                if let Some(ctors) = self.split(t, &column) {
                    let complete = ctors.iter().all(|(c, f)| {
                        rows.iter().any(|r| {
                            matches!(r[0], Pat::Ctor(..)) && !specialize(r, c, f.len()).is_empty()
                        })
                    });
                    if complete {
                        return ctors.iter().any(|(c, f)| into(c, f));
                    }
                }
                let d = defaults(rows);
                if !self.grow(rows.len(), &d) {
                    return true;
                }
                self.useful(&d, &q[1..], &tys[1..])
            }
        }
    }
}

/// The rows whose first column is a wildcard, without that column.
fn defaults(rows: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    normalize(
        &rows
            .iter()
            .filter(|r| matches!(r[0], Pat::Wild))
            .map(|r| r[1..].to_vec())
            .collect::<Vec<_>>(),
    )
}

fn specialize_all(rows: &[Vec<Pat>], c: &Ctor, n: usize) -> Vec<Vec<Pat>> {
    dedup(rows.iter().flat_map(|r| specialize(r, c, n)).collect())
}

/// Every row with any or-pattern in its first column expanded into one row
/// per alternative.
fn normalize(rows: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    dedup(rows.iter().flat_map(|r| expand_or(r)).collect())
}

/// The rows without repeats, in order. Overlapping alternatives such as
/// `true | _` leave identical rows once specialized; a repeat changes no
/// answer but would double the work at every column.
fn dedup(rows: Vec<Vec<Pat>>) -> Vec<Vec<Pat>> {
    if rows.len() < 2 {
        return rows;
    }
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        .filter(|r| seen.insert(r.clone()))
        .collect()
}

fn expand_or(row: &[Pat]) -> Vec<Vec<Pat>> {
    match row.first() {
        Some(Pat::Or(alts)) => alts
            .iter()
            .flat_map(|a| {
                let mut r = vec![a.clone()];
                r.extend_from_slice(&row[1..]);
                expand_or(&r)
            })
            .collect(),
        _ => vec![row.to_vec()],
    }
}

/// The row with its first column specialized to constructor `c` of arity
/// `n`: one row per alternative the result starts with, or none if the row
/// does not match `c`.
fn specialize(row: &[Pat], c: &Ctor, n: usize) -> Vec<Vec<Pat>> {
    let mut out: Vec<Pat> = match &row[0] {
        Pat::Wild => vec![Pat::Wild; n],
        Pat::Or(_) => {
            return expand_or(row)
                .iter()
                .flat_map(|r| specialize(r, c, n))
                .collect()
        }
        Pat::Ctor(pc, args) => {
            let covers = match (pc, c) {
                (Ctor::Int(a, b), Ctor::Int(x, y)) => a <= x && y <= b,
                (Ctor::ListRest(p, sfx), Ctor::List(cn)) => *cn >= p + sfx,
                (Ctor::ListRest(p, sfx), Ctor::VarList(cp, cs)) => p <= cp && sfx <= cs,
                _ => pc == c,
            };
            if !covers {
                return Vec::new();
            }
            match pc {
                // The elements after the rest line up with the end (5.5).
                Ctor::ListRest(p, sfx) => {
                    let mut a: Vec<Pat> = args[..*p].to_vec();
                    a.resize(n.saturating_sub(*sfx), Pat::Wild);
                    a.extend_from_slice(&args[*p..]);
                    a.resize(n, Pat::Wild);
                    a
                }
                _ => {
                    let mut a: Vec<Pat> = args.clone();
                    a.resize(n, Pat::Wild);
                    a
                }
            }
        }
    };
    out.extend_from_slice(&row[1..]);
    expand_or(&out)
}

fn collect_cuts(p: &Pat, cuts: &mut Vec<i128>) {
    match p {
        Pat::Ctor(Ctor::Int(a, b), _) => {
            cuts.push(*a);
            cuts.push(b.saturating_add(1));
        }
        Pat::Or(alts) => alts.iter().for_each(|a| collect_cuts(a, cuts)),
        _ => {}
    }
}

/// The longest exact list length, and the longest prefix and suffix of a
/// list pattern with a rest, in `p`.
fn list_shape(p: &Pat, exact: &mut Option<usize>, pre: &mut usize, suf: &mut usize) {
    match p {
        Pat::Ctor(Ctor::List(n), _) => *exact = Some(exact.map_or(*n, |e| e.max(*n))),
        Pat::Ctor(Ctor::ListRest(p, s), _) => {
            *pre = (*pre).max(*p);
            *suf = (*suf).max(*s);
        }
        Pat::Or(alts) => alts.iter().for_each(|a| list_shape(a, exact, pre, suf)),
        _ => {}
    }
}

/// Whether a string literal's text, with its quotes, holds one scalar.
/// The scalar value of a one-character string literal, `"a"`, `"\n"`,
/// `"\u{41}"` or `r"a"`, used to order string range bounds (5.2).
fn scalar_value(text: &str) -> Option<u32> {
    if !single_scalar(text) {
        return None;
    }
    if let Some(raw) = text.strip_prefix('r') {
        let h = raw.len() - raw.trim_start_matches('#').len();
        return raw.get(h + 1..)?.chars().next().map(|c| c as u32);
    }
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    match inner.strip_prefix('\\') {
        None => inner.chars().next().map(|c| c as u32),
        Some(esc) => match esc {
            "n" => Some(10),
            "t" => Some(9),
            "r" => Some(13),
            "0" => Some(0),
            "\\" => Some(92),
            "\"" => Some(34),
            "{" => Some(123),
            "}" => Some(125),
            _ => esc
                .strip_prefix("u{")
                .and_then(|h| h.strip_suffix('}'))
                .and_then(|h| u32::from_str_radix(h, 16).ok()),
        },
    }
}

fn single_scalar(text: &str) -> bool {
    // A raw string, `r"a"` or `r#"a"#`, has no escapes (1.8.3).
    if let Some(raw) = text.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        let close = format!("\"{}", "#".repeat(hashes));
        let inner = raw[hashes..]
            .strip_prefix('"')
            .and_then(|t| t.strip_suffix(close.as_str()));
        return inner.is_some_and(|t| t.chars().count() == 1);
    }
    let inner = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .or_else(|| text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')))
        .unwrap_or(text);
    match inner.strip_prefix('\\') {
        Some(esc) => {
            esc.chars().count() == 1
                || (esc.starts_with("u{") && esc.ends_with('}') && esc.matches('}').count() == 1)
        }
        None => inner.chars().count() == 1,
    }
}

pub fn parse_int(text: &str) -> Option<i128> {
    let (neg, t) = match text.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, text),
    };
    let t = t.replace('_', "");
    let v = if let Some(h) = t.strip_prefix("0x") {
        i128::from_str_radix(h, 16).ok()?
    } else if let Some(b) = t.strip_prefix("0b") {
        i128::from_str_radix(b, 2).ok()?
    } else if let Some(o) = t.strip_prefix("0o") {
        i128::from_str_radix(o, 8).ok()?
    } else {
        t.parse::<i128>().ok()?
    };
    Some(if neg { -v } else { v })
}

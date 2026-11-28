//! Constants (6.11): cycles between them, and evaluation at compile time
//! to find initializers that would panic.

use vow_db::Db;
use vow_diag::{Diagnostic, Span};
use vow_hir::items::{item_entry, ItemKind};
use vow_hir::modules::Def;
use vow_hir::{Diag, ItemId, Loc};
use vow_syntax::{SyntaxKind::*, SyntaxNode};

use crate::infer::exprs;
use crate::lower::{info, syntax, Names};

/// The constants an initializer names directly.
pub fn const_deps(db: &dyn Db, id: ItemId) -> Vec<(ItemId, Span)> {
    let Some(n) = syntax(db, id) else {
        return Vec::new();
    };
    let names = Names::new(db, id.file(db));
    let mut out = Vec::new();
    for p in n.descendants().filter(|d| d.kind() == PATH_EXPR) {
        let Some(t) = p.first_token() else { continue };
        if let Some(Def::Item(dep)) = names.lookup(t.text()) {
            if info(db, dep).is_some_and(|i| i.kind == ItemKind::Const) {
                out.push((dep, t.span()));
            }
        }
    }
    out
}

pub fn const_checks(db: &dyn Db, id: ItemId, _refs: &[(ItemId, Span)]) -> Vec<Diag> {
    let mut out = Vec::new();
    let file = id.file(db);
    // A cycle: reported once, at the member that comes first in the file.
    if let Some(cycle) = find_cycle(db, id) {
        let first = cycle
            .iter()
            .min_by_key(|c| item_entry(db, **c).map(|e| e.offset).unwrap_or(u32::MAX))
            .copied();
        if first == Some(id) {
            let names: Vec<String> = cycle
                .iter()
                .filter_map(|c| info(db, *c).map(|i| i.name))
                .collect();
            let span = info(db, id).map(|i| i.name_span).unwrap_or(Span::at(0));
            let mut d = Diagnostic::error("E0805", Loc::in_item(file, id, span), format!("constants {} depend on each other", names.iter().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(" -> ")))
                .label("defined in terms of itself")
                .note("a constant's value cannot depend on itself, directly or through other constants (6.11); compute one of them from literals");
            for c in cycle.iter().skip(1) {
                if c.file(db) == file {
                    let s = info(db, *c).map(|i| i.name_span).unwrap_or(Span::at(0));
                    d = d.secondary(Loc::in_item(file, *c, s), "part of the cycle");
                }
            }
            out.push(d);
        }
        return out;
    }
    // Evaluate and report a panic.
    if let Some(n) = syntax(db, id) {
        if let Some(e) = exprs(&n).next() {
            let mut ev = Eval {
                db,
                names: Names::new(db, file),
                depth: 0,
                panic: None,
            };
            let _ = ev.eval(&e);
            if let Some((span, msg)) = ev.panic {
                let d = Diagnostic::error("E0326", Loc::in_item(file, id, span), format!("evaluating this constant panics: {msg}"))
                    .label("panics at compile time")
                    .note("constants are computed when the program is compiled (6.11), so an initializer that would panic is an error");
                out.push(d);
            }
        }
    }
    out
}

/// The value of a `Bool` or integer constant, for exhaustiveness (5.9).
pub enum ConstValue {
    Bool(bool),
    Int(i128),
}

/// The value of constant `id` when it is a `Bool` or an integer.
pub fn const_value(db: &dyn Db, id: ItemId) -> Option<ConstValue> {
    if find_cycle(db, id).is_some() {
        return None;
    }
    let n = syntax(db, id)?;
    let e = exprs(&n).next()?;
    let mut ev = Eval {
        db,
        names: Names::new(db, id.file(db)),
        depth: 0,
        panic: None,
    };
    match ev.eval(&e)? {
        Val::Bool(b) => Some(ConstValue::Bool(b)),
        Val::Int(i) => Some(ConstValue::Int(i)),
        _ => None,
    }
}

/// Whether constant `id` is a `Float` whose value is NaN, which cannot be a
/// pattern (5.2).
pub fn const_is_nan(db: &dyn Db, id: ItemId) -> bool {
    if find_cycle(db, id).is_some() {
        return false;
    }
    let Some(n) = syntax(db, id) else {
        return false;
    };
    let Some(e) = exprs(&n).next() else {
        return false;
    };
    let mut ev = Eval {
        db,
        names: Names::new(db, id.file(db)),
        depth: 0,
        panic: None,
    };
    matches!(ev.eval(&e), Some(Val::Float(f)) if f.is_nan())
}

fn find_cycle(db: &dyn Db, start: ItemId) -> Option<Vec<ItemId>> {
    let mut path = vec![start];
    fn dfs(db: &dyn Db, start: ItemId, path: &mut Vec<ItemId>, depth: u32) -> bool {
        if depth > 64 {
            return false;
        }
        let cur = *path.last().unwrap();
        for (d, _) in const_deps(db, cur) {
            if d == start {
                return true;
            }
            if path.contains(&d) {
                continue;
            }
            path.push(d);
            if dfs(db, start, path, depth + 1) {
                return true;
            }
            path.pop();
        }
        false
    }
    if dfs(db, start, &mut path, 0) {
        Some(path)
    } else {
        None
    }
}

#[derive(Clone, Debug)]
enum Val {
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(String),
    List(Vec<Val>),
}

struct Eval<'a> {
    db: &'a dyn Db,
    names: Names,
    depth: u32,
    panic: Option<(Span, String)>,
}

impl Eval<'_> {
    fn eval(&mut self, e: &SyntaxNode) -> Option<Val> {
        if self.panic.is_some() || self.depth > 32 {
            return None;
        }
        match e.kind() {
            LITERAL => {
                let t = e.first_token()?;
                match t.kind() {
                    INT => crate::pats::parse_int(t.text()).map(Val::Int),
                    FLOAT => t.text().replace('_', "").parse().ok().map(Val::Float),
                    TRUE_KW => Some(Val::Bool(true)),
                    FALSE_KW => Some(Val::Bool(false)),
                    _ => None,
                }
            }
            STRING => {
                if e.children_of(INTERPOLATION).next().is_some() {
                    return None;
                }
                Some(Val::Str(
                    e.tokens()
                        .filter(|t| t.kind() == STRING_TEXT)
                        .map(|t| t.text().to_string())
                        .collect(),
                ))
            }
            PAREN_EXPR => self.eval(&exprs(e).next()?),
            LIST_EXPR => {
                let mut v = Vec::new();
                for x in exprs(e).collect::<Vec<_>>() {
                    v.push(self.eval(&x)?);
                }
                Some(Val::List(v))
            }
            PATH_EXPR => {
                let t = e.first_token()?;
                let Some(Def::Item(id)) = self.names.lookup(t.text()) else {
                    return None;
                };
                if info(self.db, id).map(|i| i.kind) != Some(ItemKind::Const) {
                    return None;
                }
                let n = syntax(self.db, id)?;
                let init = exprs(&n).next()?;
                // Another constant: evaluate it in its own file.
                let mut sub = Eval {
                    db: self.db,
                    names: Names::new(self.db, id.file(self.db)),
                    depth: self.depth + 1,
                    panic: None,
                };

                sub.eval(&init)
            }
            PREFIX_EXPR => {
                let op = e.first_token()?;
                let v = self.eval(&exprs(e).next()?)?;
                match (op.kind(), v) {
                    (MINUS, Val::Int(i)) => i.checked_neg().map(Val::Int),
                    (MINUS, Val::Float(f)) => Some(Val::Float(-f)),
                    (BANG, Val::Bool(b)) => Some(Val::Bool(!b)),
                    _ => None,
                }
            }
            INDEX_EXPR => {
                let es: Vec<SyntaxNode> = exprs(e).collect();
                let base = self.eval(es.first()?)?;
                let idx = self.eval(es.get(1)?)?;
                match (base, idx) {
                    (Val::List(xs), Val::Int(i)) => {
                        if i < 0 || i as usize >= xs.len() {
                            self.panic = Some((
                                e.trimmed_span(),
                                format!(
                                    "index {i} is out of bounds for a list of length {}",
                                    xs.len()
                                ),
                            ));
                            None
                        } else {
                            Some(xs[i as usize].clone())
                        }
                    }
                    _ => None,
                }
            }
            BIN_EXPR => {
                let es: Vec<SyntaxNode> = e.children().collect();
                let op = e
                    .child_tokens()
                    .find(|t| !matches!(t.kind(), WHITESPACE | NEWLINE | COMMENT))?;
                let a = self.eval(es.first()?)?;
                let b = self.eval(es.get(1)?)?;
                match (a, b) {
                    (Val::Int(x), Val::Int(y)) => match op.kind() {
                        PLUS => Some(Val::Int(x.checked_add(y)?)),
                        MINUS => Some(Val::Int(x.checked_sub(y)?)),
                        STAR => Some(Val::Int(x.checked_mul(y)?)),
                        SLASH | PERCENT => {
                            if y == 0 {
                                self.panic = Some((e.trimmed_span(), "division by zero".into()));
                                return None;
                            }
                            Some(Val::Int(if op.kind() == SLASH { x / y } else { x % y }))
                        }
                        EQ2 => Some(Val::Bool(x == y)),
                        NEQ => Some(Val::Bool(x != y)),
                        LT => Some(Val::Bool(x < y)),
                        GT => Some(Val::Bool(x > y)),
                        LTEQ => Some(Val::Bool(x <= y)),
                        GTEQ => Some(Val::Bool(x >= y)),
                        _ => None,
                    },
                    (Val::Float(x), Val::Float(y)) => match op.kind() {
                        PLUS => Some(Val::Float(x + y)),
                        MINUS => Some(Val::Float(x - y)),
                        STAR => Some(Val::Float(x * y)),
                        SLASH => Some(Val::Float(x / y)),
                        _ => None,
                    },
                    (Val::Str(x), Val::Str(y)) if op.kind() == PLUS => Some(Val::Str(x + &y)),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

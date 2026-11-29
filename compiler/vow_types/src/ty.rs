//! Types (chapter 2) and effect sets (chapter 8).

use std::fmt;
use std::sync::Arc;

use vow_db::Db;
use vow_hir::ItemId;

/// A set of the built-in effects, one bit each in the order of 8.1.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub struct Effects(pub u16);

pub const EFFECT_NAMES: [&str; 9] = vow_hir::load::EFFECTS;

impl Effects {
    pub const NONE: Effects = Effects(0);
    pub const ALL: Effects = Effects(0x1ff);

    pub fn of(name: &str) -> Option<Effects> {
        EFFECT_NAMES
            .iter()
            .position(|e| *e == name)
            .map(|i| Effects(1 << i))
    }

    pub fn union(self, o: Effects) -> Effects {
        Effects(self.0 | o.0)
    }

    pub fn minus(self, o: Effects) -> Effects {
        Effects(self.0 & !o.0)
    }

    pub fn contains(self, o: Effects) -> bool {
        self.0 & o.0 == o.0
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn names(self) -> Vec<&'static str> {
        EFFECT_NAMES
            .iter()
            .enumerate()
            .filter(|(i, _)| self.0 & (1 << i) != 0)
            .map(|(_, n)| *n)
            .collect()
    }

    pub fn list(self) -> String {
        self.names()
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ParamTy {
    pub ty: Ty,
    pub inout: bool,
    pub label: Option<Arc<str>>,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FnTy {
    pub params: Vec<ParamTy>,
    pub ret: Ty,
    pub effects: Effects,
    /// `uses *`: the function may have any effects.
    pub star: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    /// A struct, enum, handle or built-in named type with its arguments.
    Named(ItemId, Arc<[Ty]>),
    /// Tuples; `()` is the empty tuple.
    Tuple(Arc<[Ty]>),
    Fn(Arc<FnTy>),
    /// A type parameter: the item declaring it, its index and its name.
    Param(ItemId, u32, Arc<str>),
    /// `any I`, with associated type bindings.
    Any(ItemId, Arc<[(Arc<str>, Ty)]>),
    /// `T.Item`: an associated type of a type parameter through interface.
    Assoc(Arc<Ty>, ItemId, Arc<str>, Arc<[Ty]>),
    /// An inference variable.
    Var(u32),
    /// A type that could not be determined; never reported again.
    Error,
}

impl Ty {
    pub fn unit() -> Ty {
        Ty::Tuple(Arc::from(Vec::new()))
    }

    pub fn is_unit(&self) -> bool {
        matches!(self, Ty::Tuple(t) if t.is_empty())
    }

    pub fn named(id: ItemId, args: Vec<Ty>) -> Ty {
        Ty::Named(id, Arc::from(args))
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    /// Whether the type mentions an inference variable or error anywhere.
    pub fn has_unknowns(&self) -> bool {
        match self {
            Ty::Var(_) | Ty::Error => true,
            Ty::Named(_, a) | Ty::Tuple(a) => a.iter().any(Ty::has_unknowns),
            Ty::Fn(f) => f.ret.has_unknowns() || f.params.iter().any(|p| p.ty.has_unknowns()),
            Ty::Any(_, b) => b.iter().any(|(_, t)| t.has_unknowns()),
            Ty::Assoc(t, _, _, args) => t.has_unknowns() || args.iter().any(Ty::has_unknowns),
            Ty::Param(..) => false,
        }
    }

    pub fn has_error(&self) -> bool {
        match self {
            Ty::Error => true,
            Ty::Var(_) | Ty::Param(..) => false,
            Ty::Named(_, a) | Ty::Tuple(a) => a.iter().any(Ty::has_error),
            Ty::Fn(f) => f.ret.has_error() || f.params.iter().any(|p| p.ty.has_error()),
            Ty::Any(_, b) => b.iter().any(|(_, t)| t.has_error()),
            Ty::Assoc(t, _, _, args) => t.has_error() || args.iter().any(Ty::has_error),
        }
    }

    /// Replaces type parameters with `f`'s answer.
    pub fn subst(&self, f: &dyn Fn(ItemId, u32) -> Option<Ty>) -> Ty {
        if let Ty::Param(owner, index, _) = self {
            return f(*owner, *index).unwrap_or_else(|| self.clone());
        }
        self.map_children(|child| child.subst(f))
    }

    pub(crate) fn map_children(&self, mut f: impl FnMut(&Ty) -> Ty) -> Ty {
        match self {
            Ty::Named(id, a) => Ty::Named(*id, a.iter().map(f).collect()),
            Ty::Tuple(a) => Ty::Tuple(a.iter().map(f).collect()),
            Ty::Fn(ft) => Ty::Fn(Arc::new(FnTy {
                params: ft
                    .params
                    .iter()
                    .map(|p| ParamTy {
                        ty: f(&p.ty),
                        inout: p.inout,
                        label: p.label.clone(),
                    })
                    .collect(),
                ret: f(&ft.ret),
                effects: ft.effects,
                star: ft.star,
            })),
            Ty::Any(i, b) => Ty::Any(*i, b.iter().map(|(n, t)| (n.clone(), f(t))).collect()),
            Ty::Assoc(t, i, n, args) => {
                Ty::Assoc(Arc::new(f(t)), *i, n.clone(), args.iter().map(f).collect())
            }
            Ty::Param(..) | Ty::Var(_) | Ty::Error => self.clone(),
        }
    }

    /// Interface arguments ignore function parameter labels and the written
    /// order of associated bindings. Effects and parameter modes matter.
    pub fn same_argument(&self, other: &Ty) -> bool {
        fn same_args(left: &[Ty], right: &[Ty]) -> bool {
            left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.same_argument(b))
        }
        match (self, other) {
            (Ty::Named(a, xs), Ty::Named(b, ys)) => a == b && same_args(xs, ys),
            (Ty::Tuple(xs), Ty::Tuple(ys)) => same_args(xs, ys),
            (Ty::Fn(a), Ty::Fn(b)) => {
                a.effects == b.effects
                    && a.star == b.star
                    && a.ret.same_argument(&b.ret)
                    && a.params.len() == b.params.len()
                    && a.params
                        .iter()
                        .zip(&b.params)
                        .all(|(x, y)| x.inout == y.inout && x.ty.same_argument(&y.ty))
            }
            (Ty::Any(a, xs), Ty::Any(b, ys)) => {
                a == b
                    && xs.len() == ys.len()
                    && xs
                        .iter()
                        .all(|(name, x)| ys.iter().any(|(n, y)| name == n && x.same_argument(y)))
            }
            (Ty::Assoc(x, a, m, xs), Ty::Assoc(y, b, n, ys)) => {
                a == b
                    && m == n
                    && x.same_argument(y)
                    && xs.len() == ys.len()
                    && xs.iter().zip(ys.iter()).all(|(x, y)| x.same_argument(y))
            }
            _ => self == other,
        }
    }

    pub fn walk(&self, f: &mut dyn FnMut(&Ty)) {
        f(self);
        match self {
            Ty::Named(_, a) | Ty::Tuple(a) => a.iter().for_each(|t| t.walk(f)),
            Ty::Fn(ft) => {
                ft.params.iter().for_each(|p| p.ty.walk(f));
                ft.ret.walk(f);
            }
            Ty::Any(_, b) => b.iter().for_each(|(_, t)| t.walk(f)),
            Ty::Assoc(t, _, _, args) => {
                t.walk(f);
                for arg in args.iter() {
                    arg.walk(f);
                }
            }
            _ => {}
        }
    }
}

/// Prints types as programs write them.
pub struct Show<'a> {
    pub db: &'a dyn Db,
    pub ty: &'a Ty,
    pub b: &'a crate::builtins::Builtins,
}

impl fmt::Display for Show<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = |t: &Ty| {
            Show {
                db: self.db,
                ty: t,
                b: self.b,
            }
            .to_string()
        };
        match self.ty {
            Ty::Named(id, args) => {
                let name = self.b.display_name(self.db, *id);
                if Some(*id) == self.b.list && args.len() == 1 {
                    return write!(f, "[{}]", s(&args[0]));
                }
                if Some(*id) == self.b.option && args.len() == 1 {
                    let inner = s(&args[0]);
                    return if matches!(args[0], Ty::Fn(_)) {
                        write!(f, "({inner})?")
                    } else {
                        write!(f, "{inner}?")
                    };
                }
                if args.is_empty() {
                    write!(f, "{name}")
                } else {
                    write!(
                        f,
                        "{name}[{}]",
                        args.iter().map(s).collect::<Vec<_>>().join(", ")
                    )
                }
            }
            Ty::Tuple(a) if a.is_empty() => write!(f, "()"),
            Ty::Tuple(a) => write!(f, "({})", a.iter().map(s).collect::<Vec<_>>().join(", ")),
            Ty::Fn(ft) => {
                let ps: Vec<String> = ft
                    .params
                    .iter()
                    .map(|p| {
                        let label = p
                            .label
                            .as_ref()
                            .map(|l| format!("{l}: "))
                            .unwrap_or_default();
                        let inout = if p.inout { "inout " } else { "" };
                        format!("{inout}{label}{}", s(&p.ty))
                    })
                    .collect();
                write!(f, "fn({})", ps.join(", "))?;
                if !ft.ret.is_unit() {
                    write!(f, " -> {}", s(&ft.ret))?;
                }
                if ft.star {
                    write!(f, " uses *")?;
                } else if !ft.effects.is_empty() {
                    write!(f, " uses {}", ft.effects.names().join(", "))?;
                }
                Ok(())
            }
            Ty::Param(_, _, n) => write!(f, "{n}"),
            Ty::Any(i, b) => {
                write!(f, "any {}", self.b.display_name(self.db, *i))?;
                if !b.is_empty() {
                    let bs: Vec<String> =
                        b.iter().map(|(n, t)| format!("{n} = {}", s(t))).collect();
                    write!(f, "[{}]", bs.join(", "))?;
                }
                Ok(())
            }
            Ty::Assoc(t, _, n, _) => write!(f, "{}.{n}", s(t)),
            Ty::Var(_) => write!(f, "_"),
            Ty::Error => write!(f, "_"),
        }
    }
}

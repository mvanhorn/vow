//! Semantic types.

use std::fmt;

pub type AdtId = u32;
pub type FnId = u32;
pub type IfaceId = u32;
pub type ParamId = u32;

/// Effect set as a bitmask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Effects(pub u16);

pub const EFFECT_NAMES: [&str; 8] = ["io", "fs", "net", "env", "proc", "time", "rand", "ffi"];

impl Effects {
    pub const NONE: Effects = Effects(0);
    pub const ALL: Effects = Effects(0xff);
    pub fn from_name(n: &str) -> Option<Effects> {
        EFFECT_NAMES.iter().position(|e| *e == n).map(|i| Effects(1 << i))
    }
    pub fn union(self, o: Effects) -> Effects {
        Effects(self.0 | o.0)
    }
    pub fn contains(self, o: Effects) -> bool {
        self.0 & o.0 == o.0
    }
    pub fn minus(self, o: Effects) -> Effects {
        Effects(self.0 & !o.0)
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    pub fn names(self) -> Vec<&'static str> {
        (0..8).filter(|i| self.0 & (1 << i) != 0).map(|i| EFFECT_NAMES[i]).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FnTy {
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub effects: Effects,
    /// Effect-forwarding (`uses *`).
    pub star: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    Never,
    List(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Set(Box<Ty>),
    Tuple(Vec<Ty>),
    Adt(AdtId, Vec<Ty>),
    Fn(Box<FnTy>),
    Param(ParamId),
    Var(u32),
    Error,
}

impl Ty {
    pub fn list(t: Ty) -> Ty {
        Ty::List(Box::new(t))
    }
    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }
    pub fn has_vars(&self) -> bool {
        match self {
            Ty::Var(_) => true,
            Ty::List(t) | Ty::Set(t) => t.has_vars(),
            Ty::Map(k, v) => k.has_vars() || v.has_vars(),
            Ty::Tuple(ts) | Ty::Adt(_, ts) => ts.iter().any(|t| t.has_vars()),
            Ty::Fn(f) => f.params.iter().any(|t| t.has_vars()) || f.ret.has_vars(),
            _ => false,
        }
    }
    pub fn has_params(&self) -> bool {
        match self {
            Ty::Param(_) => true,
            Ty::List(t) | Ty::Set(t) => t.has_params(),
            Ty::Map(k, v) => k.has_params() || v.has_params(),
            Ty::Tuple(ts) | Ty::Adt(_, ts) => ts.iter().any(|t| t.has_params()),
            Ty::Fn(f) => f.params.iter().any(|t| t.has_params()) || f.ret.has_params(),
            _ => false,
        }
    }
    pub fn has_error(&self) -> bool {
        match self {
            Ty::Error => true,
            Ty::List(t) | Ty::Set(t) => t.has_error(),
            Ty::Map(k, v) => k.has_error() || v.has_error(),
            Ty::Tuple(ts) | Ty::Adt(_, ts) => ts.iter().any(|t| t.has_error()),
            Ty::Fn(f) => f.params.iter().any(|t| t.has_error()) || f.ret.has_error(),
            _ => false,
        }
    }
    /// Substitute generic parameters.
    pub fn subst(&self, s: &dyn Fn(ParamId) -> Option<Ty>) -> Ty {
        match self {
            Ty::Param(p) => s(*p).unwrap_or(Ty::Param(*p)),
            Ty::List(t) => Ty::List(Box::new(t.subst(s))),
            Ty::Set(t) => Ty::Set(Box::new(t.subst(s))),
            Ty::Map(k, v) => Ty::Map(Box::new(k.subst(s)), Box::new(v.subst(s))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| t.subst(s)).collect()),
            Ty::Adt(id, ts) => Ty::Adt(*id, ts.iter().map(|t| t.subst(s)).collect()),
            Ty::Fn(f) => Ty::Fn(Box::new(FnTy {
                params: f.params.iter().map(|t| t.subst(s)).collect(),
                ret: f.ret.subst(s),
                effects: f.effects,
                star: f.star,
            })),
            other => other.clone(),
        }
    }
    /// Is this a heap-managed (reference-counted) type at runtime?
    pub fn is_scalar(&self) -> bool {
        matches!(self, Ty::Int | Ty::Float | Ty::Bool | Ty::Unit | Ty::Never)
    }
}

fn disp<'b>(ty: &'b Ty, names: &'b dyn TyNames) -> TyDisplay<'b> {
    TyDisplay { ty, names }
}

/// Context for printing types with names.
pub trait TyNames {
    fn adt_name(&self, id: AdtId) -> String;
    fn param_name(&self, id: ParamId) -> String;
}

pub struct TyDisplay<'a> {
    pub ty: &'a Ty,
    pub names: &'a dyn TyNames,
}

impl fmt::Display for TyDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.names;
        let d = |t| disp(t, n);
        match self.ty {
            Ty::Int => write!(f, "Int"),
            Ty::Float => write!(f, "Float"),
            Ty::Bool => write!(f, "Bool"),
            Ty::Str => write!(f, "Str"),
            Ty::Unit => write!(f, "()"),
            Ty::Never => write!(f, "Never"),
            Ty::List(t) => write!(f, "[{}]", d(t)),
            Ty::Map(k, v) => write!(f, "Map[{}, {}]", d(k), d(v)),
            Ty::Set(t) => write!(f, "Set[{}]", d(t)),
            Ty::Tuple(ts) => {
                write!(f, "(")?;
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", d(t))?;
                }
                write!(f, ")")
            }
            Ty::Adt(id, args) => {
                let name = n.adt_name(*id);
                if name == "Option" && args.len() == 1 {
                    return write!(f, "{}?", d(&args[0]));
                }
                write!(f, "{name}")?;
                if !args.is_empty() {
                    write!(f, "[")?;
                    for (i, t) in args.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}", d(t))?;
                    }
                    write!(f, "]")?;
                }
                Ok(())
            }
            Ty::Fn(ft) => {
                write!(f, "fn(")?;
                for (i, t) in ft.params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", d(t))?;
                }
                write!(f, ")")?;
                if ft.ret != Ty::Unit {
                    write!(f, " -> {}", d(&ft.ret))?;
                }
                if ft.star {
                    write!(f, " uses *")?;
                } else if !ft.effects.is_empty() {
                    write!(f, " uses {}", ft.effects.names().join(", "))?;
                }
                Ok(())
            }
            Ty::Param(p) => write!(f, "{}", n.param_name(*p)),
            Ty::Var(_) => write!(f, "_"),
            Ty::Error => write!(f, "{{unknown}}"),
        }
    }
}

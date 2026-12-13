//! What the checker decided about a body, kept for code generation.
//!
//! The checker works directly on the syntax tree. When it runs with a
//! [`Record`], it notes the type of every expression and pattern, what every
//! name refers to and which function every call reaches, so that lowering can
//! walk the same tree without inferring anything again. Spans are relative to
//! the item, like the checker's own.

use std::collections::HashMap;
use std::sync::Arc;

use vow_db::Db;
use vow_diag::Span;
use vow_hir::ItemId;
use vow_syntax::{SyntaxKind, SyntaxNode};

use crate::infer::{BodyKind, Infer};
use crate::ty::Ty;

/// A node's position and kind: unique among the nodes of one body.
pub type NodeKey = (u32, u32, SyntaxKind);

pub fn key(n: &SyntaxNode) -> NodeKey {
    let s = n.trimmed_span();
    (s.start, s.end, n.kind())
}

/// The function a call or a function value reaches, with the type arguments
/// of this use.
#[derive(Clone, Debug, Default)]
pub struct Inst {
    /// The impl or interface owning the function, with its type arguments.
    pub owner_args: Vec<Ty>,
    /// The `Self` type for a method or associated function.
    pub self_ty: Option<Ty>,
    /// `Type.method(value, ...)`: the receiver is the first argument.
    pub self_arg: bool,
    /// A call that builds an enum variant.
    pub variant: Option<(ItemId, u32)>,
}

#[derive(Clone, Debug)]
pub struct CallRec {
    pub item: Option<ItemId>,
    pub generic_args: Vec<Ty>,
    pub inst: Inst,
    /// Whether each parameter is `inout`, in argument order.
    pub inout: Vec<bool>,
    /// A method call with a receiver expression.
    pub method: bool,
    pub ret: Ty,
}

/// What a name in value position denotes, when it is not a local.
#[derive(Clone, Debug)]
pub enum ValueRec {
    Fn {
        item: ItemId,
        generic_args: Vec<Ty>,
        inst: Inst,
    },
    Variant(ItemId, u32),
    Const(ItemId, Option<Ty>),
}

#[derive(Clone, Debug, Default)]
pub struct Record {
    pub exprs: HashMap<NodeKey, Ty>,
    pub index_methods: HashMap<NodeKey, crate::interfaces::MethodRef>,
    pub pats: HashMap<NodeKey, Ty>,
    pub calls: HashMap<(u32, u32), CallRec>,
    /// A use of a local (by name span) to its declaration span.
    pub uses: HashMap<(u32, u32), (u32, u32)>,
    /// Declared locals by declaration span.
    pub binds: HashMap<(u32, u32), Ty>,
    pub values: HashMap<(u32, u32), ValueRec>,
    /// Expressions (by span) whose value is converted to an `any I` type.
    pub coercions: HashMap<(u32, u32), Ty>,
}

/// The checked body of a function, constant or test.
#[derive(Debug, Default)]
pub struct TypedBody {
    pub rec: Record,
    /// Whether the checker reported errors in this body.
    pub errors: bool,
    /// The errors, for reporting a broken standard library body.
    pub messages: Vec<(u32, String)>,
}

fn sp(s: Span) -> (u32, u32) {
    (s.start, s.end)
}

impl Infer<'_> {
    pub fn rec_expr(&mut self, n: &SyntaxNode, t: &Ty) {
        if let Some(r) = self.rec.as_mut() {
            r.exprs.insert(key(n), t.clone());
        }
    }

    pub fn rec_pat(&mut self, n: &SyntaxNode, t: &Ty) {
        if let Some(r) = self.rec.as_mut() {
            r.pats.insert(key(n), t.clone());
        }
    }

    pub fn rec_use(&mut self, span: Span, decl: Span) {
        self.use_decl
            .insert((span.start, span.end), (decl.start, decl.end));
        if let Some(r) = self.rec.as_mut() {
            r.uses.insert(sp(span), sp(decl));
        }
    }

    pub fn rec_bind(&mut self, decl: Span, t: &Ty) {
        if let Some(r) = self.rec.as_mut() {
            r.binds.insert(sp(decl), t.clone());
        }
    }

    pub fn rec_coercion(&mut self, span: Span, t: &Ty) {
        if let Some(r) = self.rec.as_mut() {
            r.coercions.insert(sp(span), t.clone());
        }
    }

    pub fn rec_value(&mut self, span: Span, v: ValueRec) {
        if let Some(r) = self.rec.as_mut() {
            r.values.insert(sp(span), v);
        }
    }

    pub fn rec_call(&mut self, span: Span, c: &crate::call::Callee, method: bool) {
        if let Some(r) = self.rec.as_mut() {
            r.calls.insert(
                sp(span),
                CallRec {
                    item: c.item,
                    generic_args: c.generic_args.clone(),
                    inst: c.inst.clone(),
                    inout: c.params.iter().map(|p| p.2).collect(),
                    method,
                    ret: c.ret.clone(),
                },
            );
        }
    }

    /// Replaces every inference variable in the record by its solution.
    pub fn resolve_record(&mut self) {
        let Some(mut r) = self.rec.take() else { return };
        let f = |cx: &Infer, t: &mut Ty| *t = cx.normalize(&cx.resolve(t));
        for t in r.exprs.values_mut() {
            f(self, t);
        }
        for t in r.pats.values_mut() {
            f(self, t);
        }
        for t in r.binds.values_mut() {
            f(self, t);
        }
        for t in r.coercions.values_mut() {
            f(self, t);
        }
        for method in r.index_methods.values_mut() {
            f(self, &mut method.self_ty);
            for t in &mut method.owner_args {
                f(self, t);
            }
        }
        for c in r.calls.values_mut() {
            for t in c.generic_args.iter_mut() {
                f(self, t);
            }
            for t in c.inst.owner_args.iter_mut() {
                f(self, t);
            }
            if let Some(t) = c.inst.self_ty.as_mut() {
                f(self, t);
            }
            f(self, &mut c.ret);
        }
        for v in r.values.values_mut() {
            match v {
                ValueRec::Fn {
                    generic_args, inst, ..
                } => {
                    for t in generic_args.iter_mut() {
                        f(self, t);
                    }
                    for t in inst.owner_args.iter_mut() {
                        f(self, t);
                    }
                    if let Some(t) = inst.self_ty.as_mut() {
                        f(self, t);
                    }
                }
                ValueRec::Const(_, Some(t)) => f(self, t),
                _ => {}
            }
        }
        self.rec = Some(r);
    }
}

/// The checked body of a function, test or constant, standard library
/// included.
pub fn typed_body(db: &dyn Db, id: ItemId) -> Arc<TypedBody> {
    Arc::new(crate::body::typed(db, id))
}

/// Whether a body is a function, test or constant: decides what it may do.
pub fn body_kind(kind: vow_hir::items::ItemKind) -> Option<BodyKind> {
    use vow_hir::items::ItemKind as K;
    match kind {
        K::Fn | K::Method => Some(BodyKind::Fn),
        K::Test => Some(BodyKind::Test),
        K::Const | K::AssocConst => Some(BodyKind::Const),
        _ => None,
    }
}

//! Cranelift register representations for the shared native memory layout.
use cranelift_codegen::ir::types;
use cranelift_codegen::ir::Type as ClifType;
use vow_ir::ir::{TyId, Type, Types};

pub const PTR: ClifType = types::I64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repr {
    /// No bytes: unit, never, empty structs.
    Zst,
    Scalar(ClifType),
    Mem,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub size: u32,
    pub align: u32,
    pub repr: Repr,
    /// Field offsets of a struct.
    pub fields: Vec<u32>,
    /// Field offsets of each enum variant.
    pub variants: Vec<Vec<u32>>,
}

#[derive(Default)]
pub struct Layouts {
    native: vow_ir::layout::Layouts,
}

impl Layouts {
    pub fn get(&mut self, types: &Types, t: TyId) -> Layout {
        let l = self.native.get(types, t);
        let repr = match types.get(t) {
            _ if l.size == 0 => Repr::Zst,
            Type::Bool | Type::Int { bits: 8, .. } => Repr::Scalar(types::I8),
            Type::Int { bits: 16, .. } => Repr::Scalar(types::I16),
            Type::Int { bits: 32, .. } => Repr::Scalar(types::I32),
            Type::Int { .. }
            | Type::StrBuilder
            | Type::List(_)
            | Type::Box(_)
            | Type::AnyBox
            | Type::CodePtr => Repr::Scalar(PTR),
            Type::Float { bits: 32 } => Repr::Scalar(types::F32),
            Type::Float { .. } => Repr::Scalar(types::F64),
            _ => Repr::Mem,
        };
        Self::with_repr(l, repr)
    }
    pub fn record(&mut self, types: &Types, fields: &[TyId]) -> Layout {
        let l = self.native.record(types, fields);
        let repr = if l.size == 0 { Repr::Zst } else { Repr::Mem };
        Self::with_repr(l, repr)
    }
    fn with_repr(l: vow_ir::layout::Layout, repr: Repr) -> Layout {
        Layout {
            size: l.size,
            align: l.align,
            fields: l.fields,
            variants: l.variants,
            repr,
        }
    }
}

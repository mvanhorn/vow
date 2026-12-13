//! Memory layouts of IR types.
//!
//! Every supported target is 64-bit. Values are laid out like C structs:
//!
//! - `Str`: buffer cell (null for a constant), first byte, length (24 bytes).
//! - `List`, `StrBuilder`, `Box`, `AnyBox`, `CodePtr`: one pointer.
//! - `Fn`: code pointer, then the environment cell (null when empty).
//! - Structs: fields in order, each at its alignment.
//! - Enums: a 32-bit tag, then each variant's fields laid out from the same
//!   payload offset.
//!
//! Types of one pointer or number are scalars that live in registers; the
//! rest live in memory and are passed by address.

use cranelift_codegen::ir::types;
use cranelift_codegen::ir::Type as ClifType;
use std::collections::HashMap;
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

fn align_up(x: u32, a: u32) -> u32 {
    x.div_ceil(a) * a
}

#[derive(Default)]
pub struct Layouts {
    memo: HashMap<TyId, Layout>,
}

impl Layouts {
    pub fn get(&mut self, types: &Types, t: TyId) -> Layout {
        if let Some(l) = self.memo.get(&t) {
            return l.clone();
        }
        let l = self.compute(types, t);
        self.memo.insert(t, l.clone());
        l
    }

    /// The layout of fields in order, as a struct.
    pub fn record(&mut self, types: &Types, fields: &[TyId]) -> Layout {
        let mut off = 0;
        let mut align = 1;
        let mut offs = Vec::new();
        for f in fields {
            let l = self.get(types, *f);
            off = align_up(off, l.align);
            offs.push(off);
            off += l.size;
            align = align.max(l.align);
        }
        let size = align_up(off, align);
        Layout {
            size,
            align,
            repr: if size == 0 { Repr::Zst } else { Repr::Mem },
            fields: offs,
            variants: Vec::new(),
        }
    }

    fn scalar(t: ClifType) -> Layout {
        let n = t.bytes();
        Layout {
            size: n,
            align: n,
            repr: Repr::Scalar(t),
            fields: Vec::new(),
            variants: Vec::new(),
        }
    }

    fn compute(&mut self, types: &Types, t: TyId) -> Layout {
        match types.get(t) {
            Type::Unit | Type::Never => Layout {
                size: 0,
                align: 1,
                repr: Repr::Zst,
                fields: Vec::new(),
                variants: Vec::new(),
            },
            Type::Bool => Self::scalar(types::I8),
            Type::Int { bits, .. } => Self::scalar(match bits {
                8 => types::I8,
                16 => types::I16,
                32 => types::I32,
                _ => types::I64,
            }),
            Type::Float { bits: 32 } => Self::scalar(types::F32),
            Type::Float { .. } => Self::scalar(types::F64),
            Type::StrBuilder
            | Type::List(_)
            | Type::Task(_)
            | Type::Box(_)
            | Type::AnyBox
            | Type::CodePtr => Self::scalar(PTR),
            Type::Str => Layout {
                size: 24,
                align: 8,
                repr: Repr::Mem,
                fields: vec![0, 8, 16],
                variants: Vec::new(),
            },
            Type::Fn { .. } => Layout {
                size: 16,
                align: 8,
                repr: Repr::Mem,
                fields: vec![0, 8],
                variants: Vec::new(),
            },
            Type::Struct { fields, .. } => {
                let fs: Vec<TyId> = fields.iter().map(|f| f.1).collect();
                self.record(types, &fs)
            }
            Type::Enum { variants, .. } => {
                let vs: Vec<Vec<TyId>> = variants.iter().map(|v| v.1.clone()).collect();
                let mut align = 4;
                for v in &vs {
                    for f in v {
                        align = align.max(self.get(types, *f).align);
                    }
                }
                let base = align_up(4, align);
                let mut size = base;
                let mut offs = Vec::new();
                for v in &vs {
                    let mut off = base;
                    let mut o = Vec::new();
                    for f in v {
                        let l = self.get(types, *f);
                        off = align_up(off, l.align);
                        o.push(off);
                        off += l.size;
                    }
                    size = size.max(off);
                    offs.push(o);
                }
                Layout {
                    size: align_up(size, align),
                    align,
                    repr: Repr::Mem,
                    fields: Vec::new(),
                    variants: offs,
                }
            }
        }
    }
}

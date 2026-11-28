//! Vow's native calling convention, shared by direct and indirect calls.

use inkwell::context::Context;
use inkwell::types::{BasicMetadataTypeEnum, BasicType, BasicTypeEnum, FunctionType};
use inkwell::AddressSpace;
use vow_ir::ir::{TyId, Type, Types};

pub(crate) enum Passing<'ctx> {
    Omitted,
    Scalar(BasicTypeEnum<'ctx>),
    Indirect,
}

fn zero_sized(types: &Types, id: TyId) -> bool {
    match types.get(id) {
        Type::Unit | Type::Never => true,
        Type::Struct { fields, .. } => fields.iter().all(|(_, field)| zero_sized(types, *field)),
        _ => false,
    }
}

pub(crate) fn passing<'ctx>(
    ctx: &'ctx Context,
    types: &Types,
    id: TyId,
) -> Result<Passing<'ctx>, String> {
    let scalar = match types.get(id) {
        Type::Unit | Type::Never => return Ok(Passing::Omitted),
        Type::Struct { .. } if zero_sized(types, id) => return Ok(Passing::Omitted),
        Type::Struct { .. } | Type::Enum { .. } | Type::Str | Type::Fn { .. } => {
            return Ok(Passing::Indirect)
        }
        Type::Bool | Type::Int { bits: 8, .. } => ctx.i8_type().into(),
        Type::Int { bits: 16, .. } => ctx.i16_type().into(),
        Type::Int { bits: 32, .. } => ctx.i32_type().into(),
        Type::Int { bits: 64, .. } => ctx.i64_type().into(),
        Type::Float { bits: 32 } => ctx.f32_type().into(),
        Type::Float { bits: 64 } => ctx.f64_type().into(),
        Type::Int { bits, .. } | Type::Float { bits } => {
            return Err(format!("unsupported scalar width {bits}"))
        }
        Type::StrBuilder | Type::List(_) | Type::Box(_) | Type::AnyBox | Type::CodePtr => {
            ctx.ptr_type(AddressSpace::default()).into()
        }
    };
    Ok(Passing::Scalar(scalar))
}

/// LLVM storage type, including zero-sized placeholders so field indices
/// match the IR for structs with unit fields.
pub(crate) fn storage<'ctx>(
    ctx: &'ctx Context,
    types: &Types,
    id: TyId,
) -> Result<BasicTypeEnum<'ctx>, String> {
    match types.get(id) {
        Type::Struct { fields, .. } => {
            let fields = fields
                .iter()
                .map(|(_, field)| storage(ctx, types, *field))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ctx.struct_type(&fields, false).into())
        }
        Type::Enum { .. } => {
            let l = vow_ir::layout::Layouts::default().get(types, id);
            let word = if l.align == 8 {
                ctx.i64_type()
            } else {
                ctx.i32_type()
            };
            Ok(word.array_type(l.size / l.align).into())
        }
        Type::Str => {
            let p = ctx.ptr_type(AddressSpace::default()).into();
            Ok(ctx
                .struct_type(&[p, p, ctx.i64_type().into()], false)
                .into())
        }
        Type::Fn { .. } => {
            let p = ctx.ptr_type(AddressSpace::default()).into();
            Ok(ctx.struct_type(&[p, p], false).into())
        }
        _ => match passing(ctx, types, id)? {
            Passing::Scalar(t) => Ok(t),
            Passing::Omitted => Ok(ctx.struct_type(&[], false).into()),
            Passing::Indirect => Err(format!("unsupported aggregate storage {:?}", types.get(id))),
        },
    }
}

/// Aggregates return through the first pointer argument. A closure call
/// receives its environment immediately after that pointer, if present.
pub fn signature<'ctx>(
    ctx: &'ctx Context,
    types: &Types,
    params: &[(TyId, bool)],
    ret: TyId,
    closure_env: bool,
) -> Result<FunctionType<'ctx>, String> {
    let pointer = ctx.ptr_type(AddressSpace::default());
    let result = passing(ctx, types, ret)?;
    let mut args: Vec<BasicMetadataTypeEnum> = Vec::new();
    if matches!(result, Passing::Indirect) {
        args.push(pointer.into());
    }
    if closure_env {
        args.push(pointer.into());
    }
    for &(id, inout) in params {
        if inout {
            args.push(pointer.into());
            continue;
        }
        match passing(ctx, types, id)? {
            Passing::Omitted => {}
            Passing::Scalar(t) => args.push(t.into()),
            Passing::Indirect => args.push(pointer.into()),
        }
    }
    Ok(match result {
        Passing::Scalar(t) => t.fn_type(&args, false),
        _ => ctx.void_type().fn_type(&args, false),
    })
}

pub(crate) fn offset<'ctx>(
    ctx: &'ctx Context,
    b: &inkwell::builder::Builder<'ctx>,
    base: inkwell::values::PointerValue<'ctx>,
    bytes: u32,
) -> Result<inkwell::values::PointerValue<'ctx>, String> {
    let word = ctx.i64_type();
    let addr = b
        .build_ptr_to_int(base, word, "address")
        .map_err(|e| e.to_string())?;
    let loc = b
        .build_int_add(addr, word.const_int(u64::from(bytes), false), "offset")
        .map_err(|e| e.to_string())?;
    b.build_int_to_ptr(loc, base.get_type(), "field_ptr")
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_result_closure_and_inout_follow_native_abi() {
        let ctx = Context::create();
        let mut types = Types::default();
        let unit = types.intern(Type::Unit);
        let empty = types.intern(Type::Struct {
            name: "Empty".into(),
            fields: vec![("u".into(), unit)],
        });
        let flag = types.intern(Type::Bool);
        let text = types.intern(Type::Str);
        let double = types.intern(Type::Float { bits: 64 });
        let args = [
            (empty, false),
            (flag, false),
            (unit, true),
            (text, false),
            (double, false),
        ];
        let sig = signature(&ctx, &types, &args, text, true).unwrap();
        assert_eq!(
            sig.print_to_string().to_string(),
            "void (ptr, ptr, i8, ptr, ptr, double)"
        );
    }
}

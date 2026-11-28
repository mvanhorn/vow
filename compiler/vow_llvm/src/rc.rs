//! Apply the ownership operations already selected by the Vow IR passes.

use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::BasicValueEnum;
use vow_ir::ir::{TyId, Type, Types};

pub(crate) fn adjust<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
    types: &Types,
    id: TyId,
    v: BasicValueEnum<'ctx>,
    duplicate: bool,
) -> Result<(), String> {
    if !types.managed(id) {
        return Ok(());
    }
    let cell = match types.get(id) {
        Type::Struct { fields, .. } => {
            for (i, (_, ty)) in fields.iter().enumerate() {
                if types.managed(*ty) {
                    let field = b
                        .build_extract_value(v.into_struct_value(), i as u32, "managed_field")
                        .map_err(|e| e.to_string())?;
                    adjust(ctx, module, b, types, *ty, field, duplicate)?;
                }
            }
            return Ok(());
        }
        Type::Str | Type::Fn { .. } => {
            let index = u32::from(matches!(types.get(id), Type::Fn { .. }));
            b.build_extract_value(v.into_struct_value(), index, "cell")
                .map_err(|e| e.to_string())?
                .into_pointer_value()
        }
        Type::List(_) | Type::StrBuilder | Type::AnyBox | Type::Box(_) => v.into_pointer_value(),
        ty => return Err(format!("unsupported reference counting for {ty:?}")),
    };
    let ptr = ctx.ptr_type(Default::default());
    let name = if duplicate {
        "vow_rt_dup"
    } else {
        "vow_rt_drop"
    };
    let fun = module.get_function(name).unwrap_or_else(|| {
        module.add_function(name, ctx.void_type().fn_type(&[ptr.into()], false), None)
    });
    let parent = b
        .get_insert_block()
        .and_then(|block| block.get_parent())
        .ok_or("reference count outside function")?;
    let some = ctx.append_basic_block(parent, "owned");
    let next = ctx.append_basic_block(parent, "resume");
    let owned = b
        .build_is_not_null(cell, "owned_cell")
        .map_err(|e| e.to_string())?;
    b.build_conditional_branch(owned, some, next)
        .map_err(|e| e.to_string())?;
    b.position_at_end(some);
    b.build_call(fun, &[cell.into()], "")
        .map_err(|e| e.to_string())?;
    b.build_unconditional_branch(next)
        .map_err(|e| e.to_string())?;
    b.position_at_end(next);
    Ok(())
}

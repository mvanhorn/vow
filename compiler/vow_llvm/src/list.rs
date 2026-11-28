//! Element layout and ownership callbacks for the runtime's copy-on-write lists.

use crate::abi::storage;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::values::{IntValue, PointerValue};
use inkwell::IntPredicate;
use vow_ir::ir::{TyId, Type, Types};

pub(crate) fn allocate<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
    types: &Types,
    elem: TyId,
    capacity: IntValue<'ctx>,
) -> Result<PointerValue<'ctx>, String> {
    let repr = storage(ctx, types, elem)?;
    let int = ctx.i32_type();
    let word = ctx.i64_type();
    let ptr = ctx.ptr_type(Default::default());
    let layout = inkwell::targets::TargetData::create(
        module
            .get_data_layout()
            .as_str()
            .to_str()
            .map_err(|e| e.to_string())?,
    );
    let bytes = u32::try_from(layout.get_abi_size(&repr))
        .map_err(|_| "list element exceeds platform ABI size")?;
    let size = int.const_int(u64::from(bytes), false);
    let align = int.const_int(u64::from(layout.get_abi_alignment(&repr)), false);
    let visit = visitor(ctx, module, types, elem)?;
    let neg = b
        .build_int_compare(IntPredicate::SLT, capacity, word.const_zero(), "negative")
        .map_err(|e| e.to_string())?;
    let cap = b
        .build_select(neg, word.const_zero(), capacity, "capacity")
        .map_err(|e| e.to_string())?;
    let create = module.get_function("vow_list_new").unwrap_or_else(|| {
        module.add_function(
            "vow_list_new",
            ptr.fn_type(&[word.into(), int.into(), int.into(), ptr.into()], false),
            None,
        )
    });
    let result = b
        .build_call(
            create,
            &[cap.into(), size.into(), align.into(), visit.into()],
            "list",
        )
        .map_err(|e| e.to_string())?;
    Ok(result
        .try_as_basic_value()
        .basic()
        .unwrap()
        .into_pointer_value())
}

fn visitor<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    types: &Types,
    elem: TyId,
) -> Result<PointerValue<'ctx>, String> {
    let ptr = ctx.ptr_type(Default::default());
    if !types.managed(elem) {
        return Ok(ptr.const_null());
    }
    let name = format!("vow_visit_{}", elem.0);
    if let Some(f) = module.get_function(&name) {
        return Ok(f.as_global_value().as_pointer_value());
    }
    let sig = ctx.void_type().fn_type(&[ptr.into(), ptr.into()], false);
    let f = module.add_function(&name, sig, Some(Linkage::Internal));
    let b = ctx.create_builder();
    b.position_at_end(ctx.append_basic_block(f, "entry"));
    let addr = f.get_nth_param(0).unwrap().into_pointer_value();
    let visit = f.get_nth_param(1).unwrap().into_pointer_value();
    let repr = storage(ctx, types, elem)?;
    match types.get(elem) {
        Type::Struct { fields, .. } => {
            for (i, (_, ty)) in fields.iter().enumerate() {
                if types.managed(*ty) {
                    let field = b
                        .build_struct_gep(repr.into_struct_type(), addr, i as u32, "field")
                        .map_err(|e| e.to_string())?;
                    let child = visitor(ctx, module, types, *ty)?;
                    b.build_indirect_call(sig, child, &[field.into(), visit.into()], "")
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        _ => {
            let cell_addr = match types.get(elem) {
                Type::Str | Type::Fn { .. } => {
                    let index = u32::from(matches!(types.get(elem), Type::Fn { .. }));
                    b.build_struct_gep(repr.into_struct_type(), addr, index, "owner")
                        .map_err(|e| e.to_string())?
                }
                Type::List(_) | Type::Box(_) | Type::AnyBox | Type::StrBuilder => addr,
                t => return Err(format!("unsupported list element visitor for {t:?}")),
            };
            let cell = b
                .build_load(ptr, cell_addr, "cell")
                .map_err(|e| e.to_string())?
                .into_pointer_value();
            let some = ctx.append_basic_block(f, "owned");
            let done = ctx.append_basic_block(f, "done");
            let owned = b
                .build_is_not_null(cell, "owned_cell")
                .map_err(|e| e.to_string())?;
            b.build_conditional_branch(owned, some, done)
                .map_err(|e| e.to_string())?;
            b.position_at_end(some);
            b.build_indirect_call(
                ctx.void_type().fn_type(&[ptr.into()], false),
                visit,
                &[cell.into()],
                "",
            )
            .map_err(|e| e.to_string())?;
            b.build_unconditional_branch(done)
                .map_err(|e| e.to_string())?;
            b.position_at_end(done);
        }
    }
    b.build_return(None).map_err(|e| e.to_string())?;
    Ok(f.as_global_value().as_pointer_value())
}

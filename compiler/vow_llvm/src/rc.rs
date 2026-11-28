//! Apply the ownership operations already selected by the Vow IR passes.

use crate::abi::storage;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::values::{BasicValueEnum, PointerValue};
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
    let cell = match types.get(id) {
        Type::Enum { .. } => {
            let repr = storage(ctx, types, id)?;
            let alloc = ctx.create_builder();
            let entry = parent.get_first_basic_block().ok_or("missing entry")?;
            alloc.position_before(&entry.get_terminator().ok_or("missing entry branch")?);
            let slot = alloc
                .build_alloca(repr, "enum_for_visit")
                .map_err(|e| e.to_string())?;
            b.build_store(slot, v).map_err(|e| e.to_string())?;
            let glue = visitor(ctx, module, types, id)?;
            let sig = ctx.void_type().fn_type(&[ptr.into(), ptr.into()], false);
            b.build_indirect_call(
                sig,
                glue,
                &[slot.into(), fun.as_global_value().as_pointer_value().into()],
                "",
            )
            .map_err(|e| e.to_string())?;
            return Ok(());
        }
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

pub(crate) fn visitor<'ctx>(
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
        Type::Enum { variants, .. } => {
            let layout = vow_ir::layout::Layouts::default().get(types, elem);
            let tag = b
                .build_load(ctx.i32_type(), addr, "tag")
                .map_err(|e| e.to_string())?
                .into_int_value();
            let dispatch = b.get_insert_block().unwrap();
            let done = ctx.append_basic_block(f, "done");
            let mut cases = Vec::new();
            for (i, (_, fields)) in variants.iter().enumerate() {
                if !fields.iter().any(|ty| types.managed(*ty)) {
                    continue;
                }
                let block = ctx.append_basic_block(f, "variant");
                cases.push((ctx.i32_type().const_int(i as u64, false), block));
                b.position_at_end(block);
                for (ty, offset) in fields.iter().zip(&layout.variants[i]) {
                    if types.managed(*ty) {
                        let at = crate::abi::offset(ctx, &b, addr, *offset)?;
                        let child = visitor(ctx, module, types, *ty)?;
                        b.build_indirect_call(sig, child, &[at.into(), visit.into()], "")
                            .map_err(|e| e.to_string())?;
                    }
                }
                b.build_unconditional_branch(done)
                    .map_err(|e| e.to_string())?;
            }
            b.position_at_end(dispatch);
            b.build_switch(tag, done, &cases)
                .map_err(|e| e.to_string())?;
            b.position_at_end(done);
        }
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

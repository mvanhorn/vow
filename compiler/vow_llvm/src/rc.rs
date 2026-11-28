//! Apply the ownership operations already selected by the Vow IR passes.

use crate::abi::storage;
use inkwell::builder::{Builder, BuilderError};
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::values::{BasicValue, BasicValueEnum, IntValue, PointerValue};
use inkwell::{AtomicOrdering, IntPredicate};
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
    // Positive counts belong to the current task. Shared updates, destruction,
    // and overflow still use the runtime's synchronization and diagnostics.
    let int = ctx.i32_type();
    let rc = b.build_load(int, cell, "rc").map_err(|e| e.to_string())?;
    let load = rc.as_instruction_value().unwrap();
    load.set_alignment(4).map_err(|e| e.to_string())?;
    load.set_atomic_ordering(AtomicOrdering::Monotonic)
        .map_err(|e| e.to_string())?;
    let (can_update, updated) =
        local_count_update(b, rc.into_int_value(), duplicate).map_err(|e| e.to_string())?;
    let fast = ctx.append_basic_block(parent, "adjust_local");
    let slow = ctx.append_basic_block(parent, "adjust_runtime");
    b.build_conditional_branch(can_update, fast, slow)
        .map_err(|e| e.to_string())?;
    b.position_at_end(fast);
    let store = b.build_store(cell, updated).map_err(|e| e.to_string())?;
    store.set_alignment(4).map_err(|e| e.to_string())?;
    store
        .set_atomic_ordering(AtomicOrdering::Monotonic)
        .map_err(|e| e.to_string())?;
    b.build_unconditional_branch(next)
        .map_err(|e| e.to_string())?;
    b.position_at_end(slow);
    b.build_call(fun, &[cell.into()], "")
        .map_err(|e| e.to_string())?;
    b.build_unconditional_branch(next)
        .map_err(|e| e.to_string())?;
    b.position_at_end(next);
    Ok(())
}

/// Return the local-path guard and the new count. Overflow is handled by
/// the runtime fallback and wrapping LLVM arithmetic is safe to speculate.
fn local_count_update<'ctx>(
    b: &Builder<'ctx>,
    rc: IntValue<'ctx>,
    duplicate: bool,
) -> Result<(IntValue<'ctx>, IntValue<'ctx>), BuilderError> {
    let int = rc.get_type();
    let one = int.const_int(1, false);
    if duplicate {
        let local = b.build_int_compare(IntPredicate::SGT, rc, int.const_zero(), "local")?;
        let room = b.build_int_compare(
            IntPredicate::NE,
            rc,
            int.const_int(i32::MAX as u64, false),
            "has_room",
        )?;
        Ok((
            b.build_and(local, room, "local_dup")?,
            b.build_int_add(rc, one, "incremented")?,
        ))
    } else {
        Ok((
            b.build_int_compare(IntPredicate::SGT, rc, one, "local_drop")?,
            b.build_int_sub(rc, one, "decremented")?,
        ))
    }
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

/// Fieldless enum variants carry only a tag. Every box of such a value can
/// share a static cell with rc = 0. BoxUnique still copies it to writable
/// storage before a mutation, just as it does for any other non-unique cell.
pub(crate) fn box_value<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
    types: &Types,
    inner: TyId,
    value: BasicValueEnum<'ctx>,
) -> Result<PointerValue<'ctx>, String> {
    let Type::Enum { variants, .. } = types.get(inner) else {
        return boxed(ctx, module, b, types, inner, value);
    };
    if !variants.iter().any(|(_, fields)| fields.is_empty()) {
        return boxed(ctx, module, b, types, inner, value);
    }

    let start = b.get_insert_block().ok_or("box outside block")?;
    let func = start.get_parent().ok_or("box outside function")?;
    let heap = ctx.append_basic_block(func, "box_heap");
    let done = ctx.append_basic_block(func, "box_ready");
    let int = ctx.i32_type();
    // The enum ABI stores the tag in the low 32 bits of word zero on all
    // supported targets (little endian).
    let word = b
        .build_extract_value(value.into_array_value(), 0, "tag_word")
        .map_err(|e| e.to_string())?
        .into_int_value();
    let tag = b
        .build_int_cast(word, int, "box_tag")
        .map_err(|e| e.to_string())?;
    let size = vow_ir::layout::Layouts::default().get(types, inner).size;
    let padding = ctx.i8_type().array_type(size - 4).const_zero();
    let header = ctx.i64_type().array_type(2).const_zero();
    let mut cases = Vec::new();
    let mut cells = Vec::new();
    for (index, (_, fields)) in variants.iter().enumerate() {
        if !fields.is_empty() {
            continue;
        }
        let name = format!("vow_immortal_box_{}_{index}", inner.0);
        let discriminant = int.const_int(index as u64, false);
        let global = module.get_global(&name).unwrap_or_else(|| {
            let init =
                ctx.const_struct(&[header.into(), discriminant.into(), padding.into()], false);
            let g = module.add_global(init.get_type(), None, &name);
            g.set_initializer(&init);
            g.set_constant(true);
            g.set_alignment(16);
            g.set_linkage(Linkage::Internal);
            g
        });
        let arm = ctx.append_basic_block(func, "box_static");
        cases.push((discriminant, arm));
        b.position_at_end(arm);
        b.build_unconditional_branch(done)
            .map_err(|e| e.to_string())?;
        cells.push((global.as_pointer_value(), arm));
    }
    b.position_at_end(start);
    b.build_switch(tag, heap, &cases)
        .map_err(|e| e.to_string())?;
    b.position_at_end(heap);
    cells.push((boxed(ctx, module, b, types, inner, value)?, heap));
    b.build_unconditional_branch(done)
        .map_err(|e| e.to_string())?;
    b.position_at_end(done);
    let phi = b
        .build_phi(ctx.ptr_type(Default::default()), "box_cell")
        .map_err(|e| e.to_string())?;
    for (cell, block) in &cells {
        phi.add_incoming(&[(cell, *block)]);
    }
    Ok(phi.as_basic_value().into_pointer_value())
}

/// Allocate an RC cell whose descriptor visits the fields of its payload.
pub(crate) fn boxed<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
    types: &Types,
    inner: TyId,
    value: BasicValueEnum<'ctx>,
) -> Result<PointerValue<'ctx>, String> {
    let ptr = ctx.ptr_type(Default::default());
    let word = ctx.i64_type();
    let name = format!("vow_cell_type_{}", inner.0);
    let desc = if let Some(g) = module.get_global(&name) {
        g
    } else {
        let visits = visitor(ctx, module, types, inner)?;
        let pair = ctx.struct_type(&[ptr.into(), ptr.into()], false);
        let g = module.add_global(pair, None, &name);
        g.set_initializer(&pair.const_named_struct(&[visits.into(), ptr.const_null().into()]));
        g.set_constant(true);
        g.set_linkage(Linkage::Internal);
        g
    };
    let alloc = module.get_function("vow_rt_alloc").unwrap_or_else(|| {
        module.add_function(
            "vow_rt_alloc",
            ptr.fn_type(&[ptr.into(), word.into()], false),
            None,
        )
    });
    let size = vow_ir::layout::Layouts::default().get(types, inner).size;
    let cell = b
        .build_call(
            alloc,
            &[
                desc.as_pointer_value().into(),
                word.const_int(u64::from(size), false).into(),
            ],
            "box",
        )
        .map_err(|e| e.to_string())?
        .try_as_basic_value()
        .basic()
        .unwrap()
        .into_pointer_value();
    b.build_store(crate::abi::offset(ctx, b, cell, 16)?, value)
        .map_err(|e| e.to_string())?;
    Ok(cell)
}

pub(crate) fn make_unique<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
    types: &Types,
    inner: TyId,
    slot: PointerValue<'ctx>,
) -> Result<(), String> {
    let ptr = ctx.ptr_type(Default::default());
    let cell = b
        .build_load(ptr, slot, "owner")
        .map_err(|e| e.to_string())?
        .into_pointer_value();
    let int = ctx.i32_type();
    let f = b
        .get_insert_block()
        .and_then(|bb| bb.get_parent())
        .ok_or("box outside function")?;
    let check = ctx.append_basic_block(f, "check_unique");
    let copy = ctx.append_basic_block(f, "copy_shared");
    let done = ctx.append_basic_block(f, "unique");
    let present = b
        .build_is_not_null(cell, "present")
        .map_err(|e| e.to_string())?;
    b.build_conditional_branch(present, check, done)
        .map_err(|e| e.to_string())?;
    b.position_at_end(check);
    let query = module.get_function("vow_rt_is_unique").unwrap_or_else(|| {
        module.add_function("vow_rt_is_unique", int.fn_type(&[ptr.into()], false), None)
    });
    let unique = b
        .build_call(query, &[cell.into()], "unique_count")
        .map_err(|e| e.to_string())?
        .try_as_basic_value()
        .basic()
        .unwrap()
        .into_int_value();
    let shared = b
        .build_int_compare(
            inkwell::IntPredicate::EQ,
            unique,
            int.const_zero(),
            "shared",
        )
        .map_err(|e| e.to_string())?;
    b.build_conditional_branch(shared, copy, done)
        .map_err(|e| e.to_string())?;
    b.position_at_end(copy);
    let value = b
        .build_load(
            storage(ctx, types, inner)?,
            crate::abi::offset(ctx, b, cell, 16)?,
            "payload",
        )
        .map_err(|e| e.to_string())?;
    adjust(ctx, module, b, types, inner, value, true)?;
    let fresh = boxed(ctx, module, b, types, inner, value)?;
    b.build_store(slot, fresh).map_err(|e| e.to_string())?;
    let drop = module.get_function("vow_rt_drop").unwrap_or_else(|| {
        module.add_function(
            "vow_rt_drop",
            ctx.void_type().fn_type(&[ptr.into()], false),
            None,
        )
    });
    b.build_call(drop, &[cell.into()], "")
        .map_err(|e| e.to_string())?;
    b.build_unconditional_branch(done)
        .map_err(|e| e.to_string())?;
    b.position_at_end(done);
    Ok(())
}

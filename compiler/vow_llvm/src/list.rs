//! Element layout and ownership callbacks for the runtime's copy-on-write lists.

use crate::abi::storage;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::Module;
use inkwell::values::{IntValue, PointerValue};
use inkwell::IntPredicate;
use vow_ir::ir::{TyId, Types};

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
    let visit = crate::rc::visitor(ctx, module, types, elem)?;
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

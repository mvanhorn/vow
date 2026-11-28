//! Integer operations with language-defined panic conditions.

use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::intrinsics::Intrinsic;
use inkwell::module::Module;
use inkwell::values::IntValue;
use vow_ir::ir::BinOp;

pub(crate) fn checked<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    builder: &Builder<'ctx>,
    op: BinOp,
    signed: bool,
    lhs: IntValue<'ctx>,
    rhs: IntValue<'ctx>,
) -> Result<IntValue<'ctx>, String> {
    let name = match (op, signed) {
        (BinOp::Add, true) => "llvm.sadd.with.overflow",
        (BinOp::Add, false) => "llvm.uadd.with.overflow",
        (BinOp::Sub, true) => "llvm.ssub.with.overflow",
        (BinOp::Sub, false) => "llvm.usub.with.overflow",
        (BinOp::Mul, true) => "llvm.smul.with.overflow",
        (BinOp::Mul, false) => "llvm.umul.with.overflow",
        _ => return Err(format!("invalid checked integer operation {op:?}")),
    };
    let op = Intrinsic::find(name)
        .and_then(|i| i.get_declaration(module, &[lhs.get_type().into()]))
        .ok_or_else(|| format!("LLVM does not provide {name}"))?;
    let pair = builder
        .build_call(op, &[lhs.into(), rhs.into()], "checked")
        .map_err(|e| e.to_string())?
        .try_as_basic_value()
        .basic()
        .unwrap()
        .into_struct_value();
    let value = builder
        .build_extract_value(pair, 0, "value")
        .map_err(|e| e.to_string())?
        .into_int_value();
    let overflow = builder
        .build_extract_value(pair, 1, "overflow")
        .map_err(|e| e.to_string())?
        .into_int_value();
    trap_if(ctx, module, builder, overflow, 1)?;
    Ok(value)
}

fn trap_if<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    builder: &Builder<'ctx>,
    condition: IntValue<'ctx>,
    kind: u64,
) -> Result<(), String> {
    let f = builder
        .get_insert_block()
        .and_then(|b| b.get_parent())
        .ok_or("trap outside a function")?;
    let fail = ctx.append_basic_block(f, "trap");
    let next = ctx.append_basic_block(f, "ok");
    builder
        .build_conditional_branch(condition, fail, next)
        .map_err(|e| e.to_string())?;
    builder.position_at_end(fail);
    let word = ctx.i64_type();
    let ptr = ctx.ptr_type(Default::default());
    let trap = module.get_function("vow_rt_trap").unwrap_or_else(|| {
        let params = [
            ctx.i32_type().into(),
            word.into(),
            word.into(),
            word.into(),
            ptr.into(),
            word.into(),
            ptr.into(),
        ];
        module.add_function("vow_rt_trap", ctx.void_type().fn_type(&params, false), None)
    });
    let zero = word.const_zero().into();
    let null = ptr.const_null().into();
    builder
        .build_call(
            trap,
            &[
                ctx.i32_type().const_int(kind, false).into(),
                zero,
                zero,
                zero,
                null,
                zero,
                null,
            ],
            "",
        )
        .map_err(|e| e.to_string())?;
    builder.build_unreachable().map_err(|e| e.to_string())?;
    builder.position_at_end(next);
    Ok(())
}

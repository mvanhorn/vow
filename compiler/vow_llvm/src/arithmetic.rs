//! Integer operations with language-defined panic conditions.

use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::intrinsics::Intrinsic;
use inkwell::module::Module;
use inkwell::values::{BasicValueEnum, FloatValue, IntValue};
use inkwell::{FloatPredicate, IntPredicate};
use vow_ir::ir::{BinOp, Type};

pub(crate) fn binary<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    builder: &Builder<'ctx>,
    op: BinOp,
    ty: &Type,
    lhs: Option<BasicValueEnum<'ctx>>,
    rhs: Option<BasicValueEnum<'ctx>>,
) -> Result<BasicValueEnum<'ctx>, String> {
    match (lhs, rhs) {
        (Some(BasicValueEnum::FloatValue(a)), Some(BasicValueEnum::FloatValue(b))) => {
            float_binary(ctx, builder, op, a, b)
        }
        (Some(BasicValueEnum::IntValue(a)), Some(BasicValueEnum::IntValue(b))) => {
            let signed = matches!(ty, Type::Int { signed: true, .. });
            let v = match op {
                BinOp::Add
                | BinOp::Sub
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Rem
                | BinOp::Shl
                | BinOp::Shr => Ok(checked(ctx, module, builder, op, signed, a, b)?),
                BinOp::WAdd => builder.build_int_add(a, b, "wrap_add"),
                BinOp::WSub => builder.build_int_sub(a, b, "wrap_sub"),
                BinOp::WMul => builder.build_int_mul(a, b, "wrap_mul"),
                BinOp::And => builder.build_and(a, b, "and"),
                BinOp::Or => builder.build_or(a, b, "or"),
                BinOp::Xor => builder.build_xor(a, b, "xor"),
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let pred = match (op, signed) {
                        (BinOp::Eq, _) => IntPredicate::EQ,
                        (BinOp::Ne, _) => IntPredicate::NE,
                        (BinOp::Lt, true) => IntPredicate::SLT,
                        (BinOp::Lt, false) => IntPredicate::ULT,
                        (BinOp::Le, true) => IntPredicate::SLE,
                        (BinOp::Le, false) => IntPredicate::ULE,
                        (BinOp::Gt, true) => IntPredicate::SGT,
                        (BinOp::Gt, false) => IntPredicate::UGT,
                        (BinOp::Ge, true) => IntPredicate::SGE,
                        (BinOp::Ge, false) => IntPredicate::UGE,
                        _ => unreachable!(),
                    };
                    builder
                        .build_int_compare(pred, a, b, "compare")
                        .and_then(|bit| builder.build_int_z_extend(bit, ctx.i8_type(), "bool"))
                }
            }
            .map_err(|e| e.to_string())?;
            Ok(v.into())
        }
        (None, None) if matches!(ty, Type::Unit | Type::Never) => Ok(ctx
            .i8_type()
            .const_int(
                u64::from(matches!(op, BinOp::Eq | BinOp::Le | BinOp::Ge)),
                false,
            )
            .into()),
        _ => Err(format!("unsupported operands for {op:?} on {ty:?}")),
    }
}

fn float_binary<'ctx>(
    ctx: &'ctx Context,
    builder: &Builder<'ctx>,
    op: BinOp,
    a: FloatValue<'ctx>,
    b: FloatValue<'ctx>,
) -> Result<BasicValueEnum<'ctx>, String> {
    let value = match op {
        BinOp::Add | BinOp::WAdd => builder.build_float_add(a, b, "sum"),
        BinOp::Sub | BinOp::WSub => builder.build_float_sub(a, b, "difference"),
        BinOp::Mul | BinOp::WMul => builder.build_float_mul(a, b, "product"),
        BinOp::Div => builder.build_float_div(a, b, "quotient"),
        BinOp::Rem => builder.build_float_rem(a, b, "remainder"),
        _ => {
            let pred = match op {
                BinOp::Eq => FloatPredicate::OEQ,
                BinOp::Ne => FloatPredicate::UNE,
                BinOp::Lt => FloatPredicate::OLT,
                BinOp::Le => FloatPredicate::OLE,
                BinOp::Gt => FloatPredicate::OGT,
                BinOp::Ge => FloatPredicate::OGE,
                _ => return Err(format!("invalid floating-point operation {op:?}")),
            };
            let flag = builder
                .build_float_compare(pred, a, b, "compare")
                .map_err(|e| e.to_string())?;
            return builder
                .build_int_z_extend(flag, ctx.i8_type(), "bool")
                .map(Into::into)
                .map_err(|e| e.to_string());
        }
    }
    .map_err(|e| e.to_string())?;
    Ok(value.into())
}

pub(crate) fn checked<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    builder: &Builder<'ctx>,
    op: BinOp,
    signed: bool,
    lhs: IntValue<'ctx>,
    rhs: IntValue<'ctx>,
) -> Result<IntValue<'ctx>, String> {
    let ty = lhs.get_type();
    let width = ty.get_bit_width();
    if matches!(op, BinOp::Div | BinOp::Rem) {
        let zero = builder
            .build_int_compare(IntPredicate::EQ, rhs, ty.const_zero(), "zero_divisor")
            .map_err(|e| e.to_string())?;
        trap_if(ctx, module, builder, zero, 2, None)?;
        if signed {
            let min = ty.const_int(1u64 << (width - 1), false);
            let at_min = builder
                .build_int_compare(IntPredicate::EQ, lhs, min, "at_min")
                .map_err(|e| e.to_string())?;
            let minus_one = builder
                .build_int_compare(IntPredicate::EQ, rhs, ty.const_all_ones(), "minus_one")
                .map_err(|e| e.to_string())?;
            let overflow = builder
                .build_and(at_min, minus_one, "overflow")
                .map_err(|e| e.to_string())?;
            trap_if(ctx, module, builder, overflow, 1, None)?;
        }
        return match (op, signed) {
            (BinOp::Div, true) => builder.build_int_signed_div(lhs, rhs, "quotient"),
            (BinOp::Div, false) => builder.build_int_unsigned_div(lhs, rhs, "quotient"),
            (_, true) => builder.build_int_signed_rem(lhs, rhs, "remainder"),
            (_, false) => builder.build_int_unsigned_rem(lhs, rhs, "remainder"),
        }
        .map_err(|e| e.to_string());
    }
    if matches!(op, BinOp::Shl | BinOp::Shr) {
        let invalid = builder
            .build_int_compare(
                IntPredicate::UGE,
                rhs,
                ty.const_int(width.into(), false),
                "invalid_shift",
            )
            .map_err(|e| e.to_string())?;
        trap_if(ctx, module, builder, invalid, 6, None)?;
        return if op == BinOp::Shl {
            builder.build_left_shift(lhs, rhs, "shift_left")
        } else {
            builder.build_right_shift(lhs, rhs, signed, "shift_right")
        }
        .map_err(|e| e.to_string());
    }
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
    trap_if(ctx, module, builder, overflow, 1, None)?;
    Ok(value)
}

pub(crate) fn trap_if<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    builder: &Builder<'ctx>,
    condition: IntValue<'ctx>,
    kind: u64,
    message: Option<&str>,
) -> Result<(), String> {
    emit_trap_if(ctx, module, builder, condition, kind, message, None)
}

pub(crate) fn emit_trap_if<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    builder: &Builder<'ctx>,
    condition: IntValue<'ctx>,
    kind: u64,
    message: Option<&str>,
    operands: Option<[IntValue<'ctx>; 3]>,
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
    let trap = trap_wrapper(ctx, module)?;
    let zero = word.const_zero().into();
    let null = ptr.const_null().into();
    let (text, length) = if let Some(message) = message {
        let text = builder
            .build_global_string_ptr(message, "trap_message")
            .map_err(|e| e.to_string())?;
        (
            text.as_pointer_value().into(),
            word.const_int(message.len() as u64, false).into(),
        )
    } else {
        (null, zero)
    };
    builder
        .build_call(
            trap,
            &[
                ctx.i32_type().const_int(kind, false).into(),
                operands.map_or(zero, |v| v[0].into()),
                operands.map_or(zero, |v| v[1].into()),
                operands.map_or(zero, |v| v[2].into()),
                text,
                length,
            ],
            "",
        )
        .map_err(|e| e.to_string())?;
    builder.build_unreachable().map_err(|e| e.to_string())?;
    builder.position_at_end(next);
    Ok(())
}

/// Pass the wrapper's physical frame to the runtime so the first return
/// address points at the instruction after the Vow panic call.
pub(crate) fn trap_wrapper<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
) -> Result<inkwell::values::FunctionValue<'ctx>, String> {
    use inkwell::attributes::{Attribute, AttributeLoc};
    if let Some(f) = module.get_function("vow_trap") {
        return Ok(f);
    }
    let ptr = ctx.ptr_type(Default::default());
    let word = ctx.i64_type();
    let mut params = vec![
        ctx.i32_type().into(),
        word.into(),
        word.into(),
        word.into(),
        ptr.into(),
        word.into(),
    ];
    let f = module.add_function(
        "vow_trap",
        ctx.void_type().fn_type(&params, false),
        Some(inkwell::module::Linkage::Internal),
    );
    for attr in ["noinline", "cold", "nomerge"] {
        f.add_attribute(
            AttributeLoc::Function,
            ctx.create_enum_attribute(Attribute::get_named_enum_kind_id(attr), 0),
        );
    }
    f.add_attribute(
        AttributeLoc::Function,
        ctx.create_string_attribute("disable-tail-calls", "true"),
    );
    let b = ctx.create_builder();
    b.position_at_end(ctx.append_basic_block(f, "entry"));
    // Win64 frame pointer offsets depend on each function's prologue.
    // A null frame asks the runtime to walk the platform unwind tables.
    let fp = if module
        .get_triple()
        .as_str()
        .to_string_lossy()
        .contains("-windows-")
    {
        ptr.const_null().into()
    } else {
        let address = Intrinsic::find("llvm.frameaddress")
            .and_then(|i| i.get_declaration(module, &[ptr.into()]))
            .ok_or("missing LLVM frameaddress")?;
        b.build_call(address, &[ctx.i32_type().const_zero().into()], "frame")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
    };
    params.push(ptr.into());
    let rt = module.add_function("vow_rt_trap", ctx.void_type().fn_type(&params, false), None);
    let mut args: Vec<_> = f.get_param_iter().map(Into::into).collect();
    args.push(fp.into());
    b.build_call(rt, &args, "").map_err(|e| e.to_string())?;
    b.build_unreachable().map_err(|e| e.to_string())?;
    Ok(f)
}

/// Stop before reaching the guard page, while the runtime can still print
/// the Vow frames. All supported targets have a downward-growing stack.
pub(crate) fn check_stack<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
) -> Result<(), String> {
    let ptr = ctx.ptr_type(Default::default());
    let word = ctx.i64_type();
    let save = Intrinsic::find("llvm.stacksave")
        .and_then(|i| i.get_declaration(module, &[ptr.into()]))
        .ok_or("missing LLVM stacksave")?;
    let sp = b
        .build_call(save, &[], "stack")
        .map_err(|e| e.to_string())?
        .try_as_basic_value()
        .basic()
        .unwrap()
        .into_pointer_value();
    let addr = b
        .build_ptr_to_int(sp, word, "stack_addr")
        .map_err(|e| e.to_string())?;
    let limit = module.get_global("vow_rt_stack_limit").unwrap_or_else(|| {
        let limit = module.add_global(word, None, "vow_rt_stack_limit");
        // On AArch64 Linux this lets the static linker relax the address load.
        // On x86-64 the default visibility produces the faster measured guard.
        let triple = module.get_triple();
        let target = triple.as_str().to_string_lossy();
        if target.starts_with("aarch64-") && target.contains("-linux-") {
            limit.set_visibility(inkwell::GlobalVisibility::Hidden);
        }
        limit
    });
    let low = b
        .build_load(word, limit.as_pointer_value(), "limit")
        .map_err(|e| e.to_string())?
        .into_int_value();
    let below = b
        .build_int_compare(IntPredicate::ULT, addr, low, "stack_overflow")
        .map_err(|e| e.to_string())?;
    trap_if(ctx, module, b, below, 9, None)
}

/// Check the mathematical result before emitting LLVM's potentially
/// poison-producing float-to-integer instruction.
pub(crate) fn convert<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
    from: &Type,
    to: &Type,
    v: BasicValueEnum<'ctx>,
    wrap: bool,
) -> Result<BasicValueEnum<'ctx>, String> {
    let Type::Int { bits, signed } = to else {
        let Type::Float { bits } = to else {
            return Err(format!("unsupported conversion to {to:?}"));
        };
        let dest = if *bits == 32 {
            ctx.f32_type()
        } else {
            ctx.f64_type()
        };
        let x = match from {
            Type::Float { bits: source } if source == bits => return Ok(v),
            Type::Float { bits: 32 } => b.build_float_ext(v.into_float_value(), dest, "widened"),
            Type::Float { .. } => b.build_float_trunc(v.into_float_value(), dest, "narrowed"),
            Type::Int { signed: true, .. } => {
                b.build_signed_int_to_float(v.into_int_value(), dest, "float")
            }
            Type::Int { signed: false, .. } => {
                b.build_unsigned_int_to_float(v.into_int_value(), dest, "float")
            }
            _ => return Err(format!("unsupported conversion from {from:?}")),
        }
        .map_err(|e| e.to_string())?;
        return Ok(x.into());
    };
    let dest = match bits {
        8 => ctx.i8_type(),
        16 => ctx.i16_type(),
        32 => ctx.i32_type(),
        64 => ctx.i64_type(),
        _ => return Err(format!("unsupported integer width {bits}")),
    };
    let name = match (*bits, *signed) {
        (64, true) => "Int".to_owned(),
        (n, true) => format!("Int{n}"),
        (n, false) => format!("UInt{n}"),
    };
    match from {
        Type::Int { .. } | Type::Bool => {
            let source_signed = matches!(from, Type::Int { signed: true, .. });
            let x = v.into_int_value();
            let converted = b
                .build_int_cast_sign_flag(x, dest, source_signed, "converted")
                .map_err(|e| e.to_string())?;
            if !wrap {
                let wide = ctx.i128_type();
                let before = b
                    .build_int_cast_sign_flag(x, wide, source_signed, "original")
                    .map_err(|e| e.to_string())?;
                let after = b
                    .build_int_cast_sign_flag(converted, wide, *signed, "roundtrip")
                    .map_err(|e| e.to_string())?;
                let bad = b
                    .build_int_compare(IntPredicate::NE, before, after, "out_of_range")
                    .map_err(|e| e.to_string())?;
                trap_if(ctx, module, b, bad, 7, Some(&name))?;
            }
            Ok(converted.into())
        }
        Type::Float { .. } => {
            let x = v.into_float_value();
            let ft = x.get_type();
            let trunc = Intrinsic::find("llvm.trunc")
                .and_then(|i| i.get_declaration(module, &[ft.into()]))
                .ok_or("missing LLVM trunc intrinsic")?;
            let n = b
                .build_call(trunc, &[x.into()], "truncated")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap()
                .into_float_value();
            let hi = 2.0_f64.powi(i32::from(*bits) - i32::from(*signed));
            let lo = if *signed { -hi } else { 0.0 };
            let below = b
                .build_float_compare(FloatPredicate::ULT, n, ft.const_float(lo), "below_range")
                .map_err(|e| e.to_string())?;
            let above = b
                .build_float_compare(FloatPredicate::UGE, n, ft.const_float(hi), "above_range")
                .map_err(|e| e.to_string())?;
            let bad = b
                .build_or(below, above, "out_of_range")
                .map_err(|e| e.to_string())?;
            trap_if(ctx, module, b, bad, 8, Some(&name))?;
            let integer = if *signed {
                b.build_float_to_signed_int(n, dest, "integer")
            } else {
                b.build_float_to_unsigned_int(n, dest, "integer")
            };
            Ok(integer.map_err(|e| e.to_string())?.into())
        }
        _ => Err(format!("unsupported conversion from {from:?}")),
    }
}

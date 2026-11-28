//! Lower runtime intrinsics to platform ABI calls.

use inkwell::{
    builder::Builder, context::Context, module::Module, values::BasicValueEnum, IntPredicate,
};
use vow_ir::ir::Intrinsic;

pub(crate) fn lower<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    b: &Builder<'ctx>,
    op: Intrinsic,
    arg: impl Fn(usize) -> Result<BasicValueEnum<'ctx>, String>,
    discard: bool,
    scratch: impl Fn(
        inkwell::types::BasicTypeEnum<'ctx>,
        &'static str,
    ) -> Result<inkwell::values::PointerValue<'ctx>, String>,
) -> Result<Option<BasicValueEnum<'ctx>>, String> {
    let parts = |i| {
        let BasicValueEnum::StructValue(s) = arg(i)? else {
            return Err("expected Str".to_string());
        };
        let data = b
            .build_extract_value(s, 1, "bytes")
            .map_err(|e| e.to_string())?;
        let len = b
            .build_extract_value(s, 2, "length")
            .map_err(|e| e.to_string())?;
        Ok((data, len))
    };
    let ptr = ctx.ptr_type(Default::default()).into();
    let word = ctx.i64_type();
    let value = match op {
        Intrinsic::SbNew => {
            let cap = arg(0)?.into_int_value();
            let negative = b
                .build_int_compare(IntPredicate::SLT, cap, word.const_zero(), "negative")
                .map_err(|e| e.to_string())?;
            let cap = b
                .build_select(negative, word.const_zero(), cap, "capacity")
                .map_err(|e| e.to_string())?;
            let p = ctx.ptr_type(Default::default());
            let int = ctx.i32_type();
            let create = module.get_function("vow_list_new").unwrap_or_else(|| {
                module.add_function(
                    "vow_list_new",
                    p.fn_type(&[word.into(), int.into(), int.into(), ptr], false),
                    None,
                )
            });
            let one = int.const_int(1, false).into();
            b.build_call(
                create,
                &[cap.into(), one, one, p.const_null().into()],
                "buffer",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
        }
        Intrinsic::SbPushStr | Intrinsic::SbPushByte => {
            let (data, len) = if op == Intrinsic::SbPushByte {
                let byte = b
                    .build_int_cast(arg(1)?.into_int_value(), ctx.i8_type(), "byte")
                    .map_err(|e| e.to_string())?;
                let slot = scratch(ctx.i8_type().into(), "one_byte")?;
                b.build_store(slot, byte).map_err(|e| e.to_string())?;
                (slot.into(), word.const_int(1, false).into())
            } else {
                parts(1)?
            };
            let append = module.get_function("vow_bytes_push").unwrap_or_else(|| {
                module.add_function(
                    "vow_bytes_push",
                    ctx.void_type().fn_type(&[ptr, ptr, word.into()], false),
                    None,
                )
            });
            b.build_call(append, &[arg(0)?.into(), data.into(), len.into()], "")
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        Intrinsic::SbLen | Intrinsic::ListLen | Intrinsic::SbFinish => {
            let cell = arg(0)?.into_pointer_value();
            let p = ctx.ptr_type(Default::default());
            // VowCell header, then vow_list.len, cap and data (platform ABI).
            let list = ctx.struct_type(
                &[
                    ctx.i32_type().into(),
                    ctx.i32_type().into(),
                    p.into(),
                    word.into(),
                    word.into(),
                    p.into(),
                ],
                false,
            );
            let len_addr = b
                .build_struct_gep(list, cell, 3, "len_addr")
                .map_err(|e| e.to_string())?;
            let len = b
                .build_load(word, len_addr, "length")
                .map_err(|e| e.to_string())?;
            if matches!(op, Intrinsic::SbLen | Intrinsic::ListLen) {
                len
            } else {
                let data_addr = b
                    .build_struct_gep(list, cell, 5, "data_addr")
                    .map_err(|e| e.to_string())?;
                let data = b
                    .build_load(p, data_addr, "data")
                    .map_err(|e| e.to_string())?;
                let string = ctx.struct_type(&[p.into(), p.into(), word.into()], false);
                let mut value = string.const_zero();
                for (i, field) in [cell.into(), data, len].into_iter().enumerate() {
                    value = b
                        .build_insert_value(value, field, i as u32, "string")
                        .map_err(|e| e.to_string())?
                        .into_struct_value();
                }
                value.into()
            }
        }
        Intrinsic::StrLen => parts(0)?.1,
        Intrinsic::StrEq | Intrinsic::StrCmp => {
            let (a, n) = parts(0)?;
            let (c, m) = parts(1)?;
            let cmp = module.get_function("vow_str_cmp").unwrap_or_else(|| {
                module.add_function(
                    "vow_str_cmp",
                    word.fn_type(&[ptr, word.into(), ptr, word.into()], false),
                    None,
                )
            });
            let result = b
                .build_call(cmp, &[a.into(), n.into(), c.into(), m.into()], "cmp")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap()
                .into_int_value();
            if op == Intrinsic::StrEq {
                let eq = b
                    .build_int_compare(IntPredicate::EQ, result, word.const_zero(), "equal")
                    .map_err(|e| e.to_string())?;
                b.build_int_z_extend(eq, ctx.i8_type(), "bool")
                    .map_err(|e| e.to_string())?
                    .into()
            } else {
                result.into()
            }
        }
        Intrinsic::FloatToStr | Intrinsic::FloatFixed => {
            let x = arg(0)?.into_float_value();
            let is32 = x.get_type() == ctx.f32_type();
            let x = if is32 {
                b.build_float_ext(x, ctx.f64_type(), "promoted")
                    .map_err(|e| e.to_string())?
            } else {
                x
            };
            let p = ctx.ptr_type(Default::default());
            let repr = ctx.struct_type(&[p.into(), p.into(), word.into()], false);
            let slot = scratch(repr.into(), "formatted")?;
            let (name, param) = if op == Intrinsic::FloatToStr {
                (
                    "vow_float_to_str",
                    ctx.i8_type().const_int(u64::from(is32), false),
                )
            } else {
                ("vow_float_fixed", arg(1)?.into_int_value())
            };
            let format = module.get_function(name).unwrap_or_else(|| {
                module.add_function(
                    name,
                    ctx.void_type().fn_type(
                        &[ctx.f64_type().into(), param.get_type().into(), ptr],
                        false,
                    ),
                    None,
                )
            });
            b.build_call(format, &[x.into(), param.into(), slot.into()], "")
                .map_err(|e| e.to_string())?;
            b.build_load(repr, slot, "string")
                .map_err(|e| e.to_string())?
        }
        Intrinsic::Panic => {
            let (data, len) = parts(0)?;
            let panic = module.get_function("vow_rt_panic").unwrap_or_else(|| {
                module.add_function(
                    "vow_rt_panic",
                    ctx.void_type().fn_type(&[ptr, word.into()], false),
                    None,
                )
            });
            b.build_call(panic, &[data.into(), len.into()], "")
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        Intrinsic::Exit => {
            let int = ctx.i32_type();
            let code = b
                .build_int_cast(arg(0)?.into_int_value(), int, "code")
                .map_err(|e| e.to_string())?;
            let finish = module.get_function("vow_rt_finish").unwrap_or_else(|| {
                module.add_function("vow_rt_finish", int.fn_type(&[int.into()], false), None)
            });
            let status = b
                .build_call(finish, &[code.into()], "status")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap();
            let exit = module.get_function("vow_proc_exit").unwrap_or_else(|| {
                module.add_function(
                    "vow_proc_exit",
                    ctx.void_type().fn_type(&[int.into()], false),
                    None,
                )
            });
            b.build_call(exit, &[status.into()], "")
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        Intrinsic::Write => {
            let fd = b
                .build_int_cast(arg(0)?.into_int_value(), ctx.i32_type(), "fd")
                .map_err(|e| e.to_string())?;
            let (data, len) = parts(1)?;
            let write = module.get_function("vow_io_write").unwrap_or_else(|| {
                module.add_function(
                    "vow_io_write",
                    ctx.i32_type()
                        .fn_type(&[ctx.i32_type().into(), ptr, word.into()], false),
                    None,
                )
            });
            b.build_call(write, &[fd.into(), data.into(), len.into()], "")
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        _ => return Err(format!("LLVM lowering is not implemented for {op:?}")),
    };
    if discard
        && matches!(
            op,
            Intrinsic::SbNew | Intrinsic::SbFinish | Intrinsic::FloatToStr | Intrinsic::FloatFixed
        )
    {
        let cell = if op == Intrinsic::SbNew {
            value
        } else {
            b.build_extract_value(value.into_struct_value(), 0, "owner")
                .map_err(|e| e.to_string())?
        };
        let drop = module.get_function("vow_rt_drop").unwrap_or_else(|| {
            module.add_function("vow_rt_drop", ctx.void_type().fn_type(&[ptr], false), None)
        });
        b.build_call(drop, &[cell.into()], "")
            .map_err(|e| e.to_string())?;
    }
    Ok(Some(value))
}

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
    let list_field = |cell, index, ty: inkwell::types::BasicTypeEnum<'ctx>, name| {
        let p = ctx.ptr_type(Default::default());
        // VowCell header, then vow_list.len, cap and data (platform ABI).
        let layout = ctx.struct_type(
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
        let addr = b
            .build_struct_gep(layout, cell, index, "list_field")
            .map_err(|e| e.to_string())?;
        b.build_load(ty, addr, name).map_err(|e| e.to_string())
    };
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
        Intrinsic::SbPushInt => {
            let byte = ctx.i8_type();
            let unsigned = b
                .build_int_cast(arg(2)?.into_int_value(), byte, "unsigned")
                .map_err(|e| e.to_string())?;
            let append = module
                .get_function("vow_builder_push_int")
                .unwrap_or_else(|| {
                    module.add_function(
                        "vow_builder_push_int",
                        ctx.void_type()
                            .fn_type(&[ptr, word.into(), byte.into()], false),
                        None,
                    )
                });
            b.build_call(
                append,
                &[arg(0)?.into(), arg(1)?.into(), unsigned.into()],
                "",
            )
            .map_err(|e| e.to_string())?;
            return Ok(None);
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
        Intrinsic::SbLen | Intrinsic::SbFinish | Intrinsic::StrFromBytes => {
            let cell = arg(0)?.into_pointer_value();
            let p = ctx.ptr_type(Default::default());
            let len = list_field(cell, 3, word.into(), "length")?;
            if op == Intrinsic::SbLen {
                len
            } else {
                let data = list_field(cell, 5, p.into(), "data")?;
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
        Intrinsic::StrByte | Intrinsic::StrSlice => {
            let (data, length) = parts(0)?;
            let len = length.into_int_value();
            let start = arg(1)?.into_int_value();
            let p = ctx.ptr_type(Default::default());
            let zero = word.const_zero();
            let addr = b
                .build_ptr_to_int(data.into_pointer_value(), word, "bytes_addr")
                .map_err(|e| e.to_string())?;
            let offset = |index| {
                let at = b
                    .build_int_add(addr, index, "byte_addr")
                    .map_err(|e| e.to_string())?;
                b.build_int_to_ptr(at, p, "byte_ptr")
                    .map_err(|e| e.to_string())
            };
            if op == Intrinsic::StrByte {
                let bad = b
                    .build_int_compare(IntPredicate::UGE, start, len, "outside")
                    .map_err(|e| e.to_string())?;
                crate::arithmetic::emit_trap_if(
                    ctx,
                    module,
                    b,
                    bad,
                    3,
                    None,
                    Some([start, len, zero]),
                )?;
                b.build_load(ctx.i8_type(), offset(start)?, "byte")
                    .map_err(|e| e.to_string())?
            } else {
                let end = arg(2)?.into_int_value();
                let backwards = b
                    .build_int_compare(IntPredicate::UGT, start, end, "reversed")
                    .map_err(|e| e.to_string())?;
                let past = b
                    .build_int_compare(IntPredicate::UGT, end, len, "past_end")
                    .map_err(|e| e.to_string())?;
                let bad = b
                    .build_or(backwards, past, "invalid_range")
                    .map_err(|e| e.to_string())?;
                crate::arithmetic::emit_trap_if(
                    ctx,
                    module,
                    b,
                    bad,
                    4,
                    None,
                    Some([start, end, len]),
                )?;
                let f = b
                    .get_insert_block()
                    .and_then(|block| block.get_parent())
                    .ok_or("slice outside function")?;
                let byte = ctx.i8_type();
                for index in [start, end] {
                    let inspect = ctx.append_basic_block(f, "inspect_boundary");
                    let done = ctx.append_basic_block(f, "valid_boundary");
                    let inside = b
                        .build_int_compare(IntPredicate::ULT, index, len, "inside")
                        .map_err(|e| e.to_string())?;
                    b.build_conditional_branch(inside, inspect, done)
                        .map_err(|e| e.to_string())?;
                    b.position_at_end(inspect);
                    let ch = b
                        .build_load(byte, offset(index)?, "byte")
                        .map_err(|e| e.to_string())?
                        .into_int_value();
                    let high = b
                        .build_and(ch, byte.const_int(0xc0, false), "high_bits")
                        .map_err(|e| e.to_string())?;
                    let cont = b
                        .build_int_compare(
                            IntPredicate::EQ,
                            high,
                            byte.const_int(0x80, false),
                            "continuation",
                        )
                        .map_err(|e| e.to_string())?;
                    crate::arithmetic::emit_trap_if(
                        ctx,
                        module,
                        b,
                        cont,
                        5,
                        None,
                        Some([start, end, zero]),
                    )?;
                    b.build_unconditional_branch(done)
                        .map_err(|e| e.to_string())?;
                    b.position_at_end(done);
                }
                if discard {
                    return Ok(None);
                }
                let original = arg(0)?.into_struct_value();
                let owner = b
                    .build_extract_value(original, 0, "owner")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let retain = ctx.append_basic_block(f, "retain");
                let ready = ctx.append_basic_block(f, "ready");
                let owned = b
                    .build_is_not_null(owner, "owned")
                    .map_err(|e| e.to_string())?;
                b.build_conditional_branch(owned, retain, ready)
                    .map_err(|e| e.to_string())?;
                b.position_at_end(retain);
                let dup = module.get_function("vow_rt_dup").unwrap_or_else(|| {
                    module.add_function("vow_rt_dup", ctx.void_type().fn_type(&[ptr], false), None)
                });
                b.build_call(dup, &[owner.into()], "")
                    .map_err(|e| e.to_string())?;
                b.build_unconditional_branch(ready)
                    .map_err(|e| e.to_string())?;
                b.position_at_end(ready);
                let value = b
                    .build_insert_value(original, offset(start)?, 1, "window")
                    .map_err(|e| e.to_string())?
                    .into_struct_value();
                let size = b
                    .build_int_sub(end, start, "window_len")
                    .map_err(|e| e.to_string())?;
                b.build_insert_value(value, size, 2, "slice")
                    .map_err(|e| e.to_string())?
                    .into_struct_value()
                    .into()
            }
        }
        Intrinsic::StrBytes => {
            let value = arg(0)?;
            let slot = scratch(value.get_type(), "string_view")?;
            b.build_store(slot, value).map_err(|e| e.to_string())?;
            let fun = module
                .get_function("vow_str_value_bytes")
                .unwrap_or_else(|| {
                    module.add_function(
                        "vow_str_value_bytes",
                        ctx.ptr_type(Default::default()).fn_type(&[ptr], false),
                        None,
                    )
                });
            b.build_call(fun, &[slot.into()], "bytes")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap()
        }
        Intrinsic::StrHash | Intrinsic::StrClass | Intrinsic::StrCase => {
            let (data, len) = parts(0)?;
            let p = ctx.ptr_type(Default::default());
            let mut params = vec![ptr, word.into()];
            let mut args = vec![data.into(), len.into()];
            let string = ctx.struct_type(&[p.into(), p.into(), word.into()], false);
            let mut out = None;
            let (name, signature) = match op {
                Intrinsic::StrHash => {
                    params.push(word.into());
                    args.push(arg(1)?.into());
                    ("vow_str_hash", word.fn_type(&params, false))
                }
                Intrinsic::StrClass => {
                    params.push(word.into());
                    args.push(arg(1)?.into());
                    ("vow_str_class", ctx.i8_type().fn_type(&params, false))
                }
                _ => {
                    let slot = scratch(string.into(), "result")?;
                    params.extend([ctx.i8_type().into(), ptr]);
                    args.push(arg(1)?.into());
                    args.push(slot.into());
                    out = Some(slot);
                    ("vow_str_case", ctx.void_type().fn_type(&params, false))
                }
            };
            let fun = module
                .get_function(name)
                .unwrap_or_else(|| module.add_function(name, signature, None));
            let call = b.build_call(fun, &args, "").map_err(|e| e.to_string())?;
            if let Some(slot) = out {
                b.build_load(string, slot, "string")
                    .map_err(|e| e.to_string())?
            } else {
                call.try_as_basic_value().basic().unwrap()
            }
        }
        Intrinsic::StrLen => parts(0)?.1,
        Intrinsic::StrEq | Intrinsic::StrCmp => {
            let (a, n) = parts(0)?;
            let (c, m) = parts(1)?;
            let (symbol, result_type) = if op == Intrinsic::StrEq {
                ("vow_str_eq", ctx.i8_type())
            } else {
                ("vow_str_cmp", word)
            };
            let cmp = module.get_function(symbol).unwrap_or_else(|| {
                module.add_function(
                    symbol,
                    result_type.fn_type(&[ptr, word.into(), ptr, word.into()], false),
                    None,
                )
            });
            b.build_call(cmp, &[a.into(), n.into(), c.into(), m.into()], "cmp")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap()
        }
        Intrinsic::StrToFloat | Intrinsic::StrIsFloat => {
            let (data, len) = parts(0)?;
            let ok = scratch(ctx.i8_type().into(), "parse_ok")?;
            let fun = module.get_function("vow_str_to_float").unwrap_or_else(|| {
                module.add_function(
                    "vow_str_to_float",
                    ctx.f64_type().fn_type(&[ptr, word.into(), ptr], false),
                    None,
                )
            });
            let result = b
                .build_call(fun, &[data.into(), len.into(), ok.into()], "parsed")
                .map_err(|e| e.to_string())?;
            if op == Intrinsic::StrToFloat {
                result.try_as_basic_value().basic().unwrap()
            } else {
                b.build_load(ctx.i8_type(), ok, "ok")
                    .map_err(|e| e.to_string())?
            }
        }
        Intrinsic::FloatMath(op) => {
            use vow_ir::ir::FloatFn;
            let ft = ctx.f64_type();
            let x = arg(0)?;
            let y = if matches!(op, FloatFn::Pow | FloatFn::Atan2) {
                arg(1)?
            } else {
                ft.const_zero().into()
            };
            let int = ctx.i32_type();
            let fun = module.get_function("vow_float_math").unwrap_or_else(|| {
                module.add_function(
                    "vow_float_math",
                    ft.fn_type(&[int.into(), ft.into(), ft.into()], false),
                    None,
                )
            });
            b.build_call(
                fun,
                &[
                    int.const_int(op.runtime_index().into(), false).into(),
                    x.into(),
                    y.into(),
                ],
                "math",
            )
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
        }
        Intrinsic::IntToStr | Intrinsic::StrAppendInt => {
            let p = ctx.ptr_type(Default::default());
            let repr = ctx.struct_type(&[p.into(), p.into(), word.into()], false);
            let slot = scratch(repr.into(), "decimal")?;
            let (name, mut params, mut args, index) = if op == Intrinsic::StrAppendInt {
                let (data, len) = parts(0)?;
                (
                    "vow_str_append_int",
                    vec![ptr, word.into()],
                    vec![data.into(), len.into()],
                    1,
                )
            } else {
                ("vow_int_to_str", vec![], vec![], 0)
            };
            let byte = ctx.i8_type();
            let unsigned = b
                .build_int_cast(arg(index + 1)?.into_int_value(), byte, "unsigned")
                .map_err(|e| e.to_string())?;
            params.extend([word.into(), byte.into(), ptr]);
            args.push(arg(index)?.into());
            args.push(unsigned.into());
            args.push(slot.into());
            let fun = module.get_function(name).unwrap_or_else(|| {
                module.add_function(name, ctx.void_type().fn_type(&params, false), None)
            });
            b.build_call(fun, &args, "").map_err(|e| e.to_string())?;
            b.build_load(repr, slot, "string")
                .map_err(|e| e.to_string())?
        }
        Intrinsic::FloatBits => {
            let x = arg(0)?.into_float_value();
            let narrow = x.get_type() == ctx.f32_type();
            let ty = if narrow { ctx.i32_type() } else { word };
            let bits = b
                .build_bit_cast(x, ty, "float_bits")
                .map_err(|e| e.to_string())?;
            if narrow {
                b.build_int_s_extend(bits.into_int_value(), word, "signed_bits")
                    .map_err(|e| e.to_string())?
                    .into()
            } else {
                bits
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
        Intrinsic::EnvArgCount => {
            let name = "vow_program_arg_count";
            let fun = module
                .get_function(name)
                .unwrap_or_else(|| module.add_function(name, word.fn_type(&[], false), None));
            b.build_call(fun, &[], "argc")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic()
                .unwrap()
        }
        Intrinsic::FsBytes => {
            let p = ctx.ptr_type(Default::default());
            let pair = ctx.struct_type(&[word.into(), p.into()], false);
            let slot = scratch(pair.into(), "file_bytes")?;
            let (path, size) = parts(1)?;
            let fun = module.get_function("vow_fs_bytes").unwrap_or_else(|| {
                module.add_function(
                    "vow_fs_bytes",
                    ctx.void_type()
                        .fn_type(&[word.into(), ptr, word.into(), ptr, ptr], false),
                    None,
                )
            });
            b.build_call(
                fun,
                &[
                    arg(0)?.into(),
                    path.into(),
                    size.into(),
                    arg(2)?.into(),
                    slot.into(),
                ],
                "",
            )
            .map_err(|e| e.to_string())?;
            b.build_load(pair, slot, "file_bytes_value")
                .map_err(|e| e.to_string())?
        }
        Intrinsic::FsText => {
            let p = ctx.ptr_type(Default::default());
            let string = ctx.struct_type(&[p.into(), p.into(), word.into()], false);
            let pair = ctx.struct_type(&[word.into(), string.into()], false);
            let slot = scratch(pair.into(), "file_result")?;
            let (path, size) = parts(1)?;
            let (data, len) = parts(2)?;
            let fun = module.get_function("vow_fs_text").unwrap_or_else(|| {
                module.add_function(
                    "vow_fs_text",
                    ctx.void_type().fn_type(
                        &[word.into(), ptr, word.into(), ptr, word.into(), ptr],
                        false,
                    ),
                    None,
                )
            });
            b.build_call(
                fun,
                &[
                    arg(0)?.into(),
                    path.into(),
                    size.into(),
                    data.into(),
                    len.into(),
                    slot.into(),
                ],
                "",
            )
            .map_err(|e| e.to_string())?;
            b.build_load(pair, slot, "file_result_value")
                .map_err(|e| e.to_string())?
        }
        Intrinsic::ReadStdin | Intrinsic::ReadStdinLine | Intrinsic::EnvArg => {
            let p = ctx.ptr_type(Default::default());
            let ty = ctx.struct_type(&[p.into(), p.into(), word.into()], false);
            let out = scratch(ty.into(), "string_buffer")?;
            let (name, params, values) = if op == Intrinsic::EnvArg {
                (
                    "vow_program_arg",
                    vec![word.into(), ptr],
                    vec![arg(0)?.into(), out.into()],
                )
            } else if op == Intrinsic::ReadStdinLine {
                ("vow_read_stdin_line", vec![ptr], vec![out.into()])
            } else {
                ("vow_read_stdin_all", vec![ptr], vec![out.into()])
            };
            let fun = module.get_function(name).unwrap_or_else(|| {
                module.add_function(name, ctx.void_type().fn_type(&params, false), None)
            });
            b.build_call(fun, &values, "").map_err(|e| e.to_string())?;
            b.build_load(ty, out, "stdin").map_err(|e| e.to_string())?
        }
        Intrinsic::Panic => {
            let (data, len) = parts(0)?;
            let panic = crate::arithmetic::trap_wrapper(ctx, module)?;
            let zero = word.const_zero().into();
            b.build_call(
                panic,
                &[
                    ctx.i32_type().const_zero().into(),
                    zero,
                    zero,
                    zero,
                    data.into(),
                    len.into(),
                ],
                "",
            )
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
        Intrinsic::Write | Intrinsic::WriteBytes => {
            let fd = b
                .build_int_cast(arg(0)?.into_int_value(), ctx.i32_type(), "fd")
                .map_err(|e| e.to_string())?;
            let (data, len) = if op == Intrinsic::WriteBytes {
                let cell = arg(1)?.into_pointer_value();
                (
                    list_field(cell, 5, ctx.ptr_type(Default::default()).into(), "bytes")?,
                    list_field(cell, 3, word.into(), "length")?,
                )
            } else {
                parts(1)?
            };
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
            Intrinsic::SbNew
                | Intrinsic::SbFinish
                | Intrinsic::StrAppendInt
                | Intrinsic::IntToStr
                | Intrinsic::FloatToStr
                | Intrinsic::FloatFixed
                | Intrinsic::StrCase
                | Intrinsic::ReadStdin
                | Intrinsic::EnvArg
                | Intrinsic::FsText
                | Intrinsic::FsBytes
                | Intrinsic::ReadStdinLine
                | Intrinsic::StrFromBytes
                | Intrinsic::StrBytes
        )
    {
        let cell = if matches!(op, Intrinsic::SbNew | Intrinsic::StrBytes) {
            value
        } else if op == Intrinsic::FsBytes {
            b.build_extract_value(value.into_struct_value(), 1, "file_bytes_owner")
                .map_err(|e| e.to_string())?
        } else {
            let string = if op == Intrinsic::FsText {
                b.build_extract_value(value.into_struct_value(), 1, "file_string")
                    .map_err(|e| e.to_string())?
            } else {
                value
            };
            b.build_extract_value(string.into_struct_value(), 0, "owner")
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

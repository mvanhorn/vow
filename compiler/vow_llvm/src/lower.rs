//! Lower monomorphic Vow functions and their control flow.

use crate::abi::{passing, signature, storage, Passing};
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::types::{BasicType, BasicTypeEnum};
use inkwell::values::{BasicValueEnum, PointerValue};
use inkwell::IntPredicate;
use vow_ir::ir::{
    Arg, BinOp, Callee, Const, Func, Operand, ParamMode, Place, Program, Proj, Rvalue, StmtKind,
    Terminator, Type,
};

/// Declare the entire program first so later lowering can reference forward and recursive calls.
pub fn lower<'ctx>(ctx: &'ctx Context, module: &Module<'ctx>, p: &Program) -> Result<(), String> {
    let mut bodies = Vec::new();
    for (i, f) in p
        .funcs
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.blocks.is_empty())
    {
        let params = f
            .params
            .iter()
            .map(|(l, mode)| (f.local_ty(*l), *mode == ParamMode::Inout))
            .collect::<Vec<_>>();
        // Closure bodies already include the environment local in their parameter list.
        let sig = signature(ctx, &p.types, &params, f.ret, false)?;
        let value = module.add_function(&format!("vow_f{i}"), sig, Some(Linkage::Internal));
        bodies.push((f, value));
    }
    for (f, value) in bodies {
        let builder = ctx.create_builder();
        let entry = ctx.append_basic_block(value, "entry");
        builder.position_at_end(entry);
        let mut args = value.get_param_iter();
        let output = if matches!(passing(ctx, &p.types, f.ret)?, Passing::Indirect) {
            Some(
                args.next()
                    .ok_or("missing return address")?
                    .into_pointer_value(),
            )
        } else {
            None
        };
        let mut slots = Vec::new();
        for local in &f.locals {
            slots.push(
                if matches!(passing(ctx, &p.types, local.ty)?, Passing::Omitted) {
                    None
                } else {
                    let ty = storage(ctx, &p.types, local.ty)?;
                    Some((
                        ty,
                        builder
                            .build_alloca(ty, &local.name)
                            .map_err(|e| e.to_string())?,
                    ))
                },
            );
        }
        for &(local, mode) in &f.params {
            let slot = &mut slots[local.0 as usize];
            if mode == ParamMode::Inout {
                let ptr = args
                    .next()
                    .ok_or("missing inout parameter")?
                    .into_pointer_value();
                if let Some((_, addr)) = slot {
                    *addr = ptr;
                }
            } else if let Some((ty, addr)) = slot {
                let arg = args.next().ok_or("missing parameter")?;
                let value = if matches!(
                    passing(ctx, &p.types, f.local_ty(local))?,
                    Passing::Indirect
                ) {
                    builder
                        .build_load(*ty, arg.into_pointer_value(), "parameter")
                        .map_err(|e| e.to_string())?
                } else {
                    arg
                };
                builder
                    .build_store(*addr, value)
                    .map_err(|e| e.to_string())?;
            }
        }
        let blocks = (0..f.blocks.len())
            .map(|i| ctx.append_basic_block(value, &format!("bb{i}")))
            .collect::<Vec<_>>();
        builder
            .build_unconditional_branch(blocks[0])
            .map_err(|e| e.to_string())?;
        let read = |op: &Operand| operand(ctx, module, p, &builder, &slots, op);
        let address = |place: &Place| {
            let mut ty = f.local_ty(place.local);
            let mut addr = slots[place.local.0 as usize].map(|(_, ptr)| ptr);
            for proj in &place.proj {
                match (p.types.get(ty), proj) {
                    (Type::Struct { fields, .. }, Proj::Field(index)) => {
                        if let Some(ptr) = addr {
                            addr = Some(
                                builder
                                    .build_struct_gep(
                                        storage(ctx, &p.types, ty)?.into_struct_type(),
                                        ptr,
                                        *index,
                                        "field",
                                    )
                                    .map_err(|e| e.to_string())?,
                            );
                        }
                        ty = fields.get(*index as usize).ok_or("invalid field index")?.1;
                    }
                    (Type::Enum { variants, .. }, Proj::VariantField(variant, field)) => {
                        let vi = *variant as usize;
                        let fi = *field as usize;
                        let elem = *variants
                            .get(vi)
                            .and_then(|v| v.1.get(fi))
                            .ok_or("invalid enum field")?;
                        if let Some(ptr) = addr {
                            let layout = vow_ir::layout::Layouts::default().get(&p.types, ty);
                            addr = Some(crate::abi::offset(
                                ctx,
                                &builder,
                                ptr,
                                layout.variants[vi][fi],
                            )?);
                        }
                        ty = elem;
                    }
                    _ => return Err(unsupported(f, proj)),
                }
            }
            if matches!(passing(ctx, &p.types, ty)?, Passing::Omitted) {
                addr = None;
            }
            Ok((ty, addr))
        };
        // Call temporaries live in the entry block, including calls inside loops.
        let scratch = |ty, name| {
            let alloc = ctx.create_builder();
            alloc.position_before(&entry.get_terminator().unwrap());
            alloc.build_alloca(ty, name).map_err(|e| e.to_string())
        };
        let call = |id: vow_ir::ir::FuncId, args: &[Arg]| {
            let name = format!("vow_f{}", id.0);
            let callee = module
                .get_function(&name)
                .ok_or_else(|| format!("missing definition for {name}"))?;
            let mut values = Vec::new();
            let signature = p.func(id);
            if signature.params.len() != args.len() {
                return Err("wrong argument count".into());
            }
            let output = if matches!(passing(ctx, &p.types, signature.ret)?, Passing::Indirect) {
                let ty = storage(ctx, &p.types, signature.ret)?;
                let addr = scratch(ty, "call_result")?;
                values.push(addr.into());
                Some((ty, addr))
            } else {
                None
            };
            for (arg, (param, _)) in args.iter().zip(&signature.params) {
                match arg {
                    Arg::Val(op) | Arg::Borrow(op) => {
                        if let Some(v) = read(op)? {
                            if matches!(
                                passing(ctx, &p.types, signature.local_ty(*param))?,
                                Passing::Indirect
                            ) {
                                let addr = scratch(v.get_type(), "call_arg")?;
                                builder.build_store(addr, v).map_err(|e| e.to_string())?;
                                values.push(addr.into());
                            } else {
                                values.push(v.into());
                            }
                        }
                    }
                    Arg::Inout(place) => {
                        let ptr = address(place)?
                            .1
                            .unwrap_or_else(|| ctx.ptr_type(Default::default()).const_null());
                        values.push(ptr.into());
                    }
                }
            }
            let result = builder
                .build_call(callee, &values, "call")
                .map(|v| v.try_as_basic_value().basic())
                .map_err(|e| e.to_string())?;
            match output {
                Some((ty, ptr)) => builder
                    .build_load(ty, ptr, "returned")
                    .map(Some)
                    .map_err(|e| e.to_string()),
                None => Ok(result),
            }
        };
        let intrinsic = |op, args: &[Arg], result| {
            let arg = |i: usize| match args.get(i) {
                Some(Arg::Borrow(v) | Arg::Val(v)) => {
                    read(v)?.ok_or_else(|| format!("missing value for {op:?}"))
                }
                Some(Arg::Inout(p)) => address(p)?
                    .1
                    .map(Into::into)
                    .ok_or_else(|| format!("missing address for {op:?}")),
                None => Err(format!("missing argument {i} to {op:?}")),
            };
            use vow_ir::ir::Intrinsic;
            if op == Intrinsic::ListNew {
                let Some(dest) = result else {
                    // A fresh empty list with no users owns no element values.
                    return Ok(None);
                };
                let Type::List(elem) = p.types.get(dest) else {
                    return Err("expected list result".into());
                };
                return crate::list::allocate(
                    ctx,
                    module,
                    &builder,
                    &p.types,
                    *elem,
                    arg(0)?.into_int_value(),
                )
                .map(|v| Some(v.into()));
            }
            if op == Intrinsic::ListGet {
                let elem = match &args[0] {
                    Arg::Borrow(Operand::Copy(l) | Operand::Move(l))
                    | Arg::Val(Operand::Copy(l) | Operand::Move(l)) => {
                        match p.types.get(f.local_ty(*l)) {
                            Type::List(e) => *e,
                            _ => return Err("expected list receiver".into()),
                        }
                    }
                    _ => return Err("expected list value".into()),
                };
                let cell = arg(0)?.into_pointer_value();
                let index = arg(1)?.into_int_value();
                let ptr = ctx.ptr_type(Default::default());
                let word = ctx.i64_type();
                let int = ctx.i32_type();
                let header = ctx.struct_type(
                    &[
                        int.into(),
                        int.into(),
                        ptr.into(),
                        word.into(),
                        word.into(),
                        ptr.into(),
                    ],
                    false,
                );
                let len_addr = builder
                    .build_struct_gep(header, cell, 3, "len_addr")
                    .map_err(|e| e.to_string())?;
                let len = builder
                    .build_load(word, len_addr, "length")
                    .map_err(|e| e.to_string())?
                    .into_int_value();
                let invalid = builder
                    .build_int_compare(IntPredicate::UGE, index, len, "invalid_index")
                    .map_err(|e| e.to_string())?;
                crate::arithmetic::emit_trap_if(
                    ctx,
                    module,
                    &builder,
                    invalid,
                    3,
                    None,
                    Some([index, len, word.const_zero()]),
                )?;
                if result.is_none() || matches!(passing(ctx, &p.types, elem)?, Passing::Omitted) {
                    return Ok(None);
                }
                let data_addr = builder
                    .build_struct_gep(header, cell, 5, "data_addr")
                    .map_err(|e| e.to_string())?;
                let data = builder
                    .build_load(ptr, data_addr, "data")
                    .map_err(|e| e.to_string())?
                    .into_pointer_value();
                let ty = storage(ctx, &p.types, elem)?;
                let base = builder
                    .build_ptr_to_int(data, word, "base")
                    .map_err(|e| e.to_string())?;
                let size = ty.size_of().ok_or("unsized list element")?;
                let offset = builder
                    .build_int_mul(index, size, "offset")
                    .map_err(|e| e.to_string())?;
                let location = builder
                    .build_int_add(base, offset, "location")
                    .map_err(|e| e.to_string())?;
                let at = builder
                    .build_int_to_ptr(location, ptr, "element")
                    .map_err(|e| e.to_string())?;
                let value = builder
                    .build_load(ty, at, "value")
                    .map_err(|e| e.to_string())?;
                crate::rc::adjust(ctx, module, &builder, &p.types, elem, value, true)?;
                return Ok(Some(value));
            }
            if op == Intrinsic::ListPush {
                let elem = match args.first() {
                    Some(Arg::Inout(place)) => match p.types.get(address(place)?.0) {
                        Type::List(elem) => *elem,
                        _ => return Err("expected list receiver".into()),
                    },
                    _ => return Err("expected mutable list receiver".into()),
                };
                let ty = storage(ctx, &p.types, elem)?;
                let slot = scratch(ty, "list_element")?;
                if !matches!(passing(ctx, &p.types, elem)?, Passing::Omitted) {
                    builder
                        .build_store(slot, arg(1)?)
                        .map_err(|e| e.to_string())?;
                }
                let ptr = ctx.ptr_type(Default::default()).into();
                let fun = module.get_function("vow_list_push").unwrap_or_else(|| {
                    module.add_function(
                        "vow_list_push",
                        ctx.void_type().fn_type(&[ptr, ptr], false),
                        None,
                    )
                });
                builder
                    .build_call(fun, &[arg(0)?.into(), slot.into()], "")
                    .map_err(|e| e.to_string())?;
                return Ok(None);
            }
            crate::intrinsics::lower(ctx, module, &builder, op, arg, result.is_none(), scratch)
        };
        for (i, block) in f.blocks.iter().enumerate() {
            builder.position_at_end(blocks[i]);
            for stmt in &block.stmts {
                match &stmt.kind {
                    StmtKind::Assign(place, rhs) => {
                        let (dest, ptr) = address(place)?;
                        let value = match rhs {
                            Rvalue::Call(
                                Callee::Intrinsic(
                                    op @ (vow_ir::ir::Intrinsic::Wrap
                                    | vow_ir::ir::Intrinsic::Convert),
                                ),
                                args,
                            ) => {
                                let [Arg::Val(source) | Arg::Borrow(source)] = args.as_slice()
                                else {
                                    return Err(unsupported(f, rhs));
                                };
                                let source_ty = match source {
                                    Operand::Copy(l) | Operand::Move(l) => f.local_ty(*l),
                                    Operand::Const(_, id) => *id,
                                };
                                let (
                                    Type::Int { signed, .. },
                                    Type::Int {
                                        bits,
                                        signed: target_signed,
                                    },
                                    Some(BasicValueEnum::IntValue(value)),
                                ) = (p.types.get(source_ty), p.types.get(dest), read(source)?)
                                else {
                                    return Err(unsupported(f, rhs));
                                };
                                let target = storage(ctx, &p.types, dest)?.into_int_type();
                                let converted = builder
                                    .build_int_cast_sign_flag(value, target, *signed, "converted")
                                    .map_err(|e| e.to_string())?;
                                if *op == vow_ir::ir::Intrinsic::Convert {
                                    // Compare mathematical values in a width that represents every signed and unsigned source.
                                    let wide = ctx.i128_type();
                                    let before = builder
                                        .build_int_cast_sign_flag(value, wide, *signed, "original")
                                        .map_err(|e| e.to_string())?;
                                    let after = builder
                                        .build_int_cast_sign_flag(
                                            converted,
                                            wide,
                                            *target_signed,
                                            "roundtrip",
                                        )
                                        .map_err(|e| e.to_string())?;
                                    let invalid = builder
                                        .build_int_compare(
                                            IntPredicate::NE,
                                            before,
                                            after,
                                            "out_of_range",
                                        )
                                        .map_err(|e| e.to_string())?;
                                    let name = match (*bits, *target_signed) {
                                        (64, true) => "Int".to_owned(),
                                        (n, true) => format!("Int{n}"),
                                        (n, false) => format!("UInt{n}"),
                                    };
                                    crate::arithmetic::trap_if(
                                        ctx,
                                        module,
                                        &builder,
                                        invalid,
                                        7,
                                        Some(&name),
                                    )?;
                                }
                                Some(converted.into())
                            }
                            Rvalue::Call(Callee::Intrinsic(op), args) => {
                                intrinsic(*op, args, Some(dest))?
                            }
                            Rvalue::Call(Callee::Func(id), args) => call(*id, args)?,
                            Rvalue::Use(op) => read(op)?,
                            Rvalue::Read(src) => {
                                let (ty, ptr) = address(src)?;
                                ptr.map(|addr| {
                                    builder
                                        .build_load(storage(ctx, &p.types, ty)?, addr, "read")
                                        .map_err(|e| e.to_string())
                                })
                                .transpose()?
                            }
                            Rvalue::Variant(index, fields) => {
                                let ty = storage(ctx, &p.types, dest)?;
                                let slot = scratch(ty, "variant")?;
                                builder
                                    .build_store(slot, ty.const_zero())
                                    .map_err(|e| e.to_string())?;
                                builder
                                    .build_store(
                                        slot,
                                        ctx.i32_type().const_int(u64::from(*index), false),
                                    )
                                    .map_err(|e| e.to_string())?;
                                let layout = vow_ir::layout::Layouts::default().get(&p.types, dest);
                                let offsets = layout
                                    .variants
                                    .get(*index as usize)
                                    .ok_or("invalid variant")?;
                                if offsets.len() != fields.len() {
                                    return Err("wrong enum field count".into());
                                }
                                for (field, off) in fields.iter().zip(offsets) {
                                    if let Some(v) = read(field)? {
                                        let at = crate::abi::offset(ctx, &builder, slot, *off)?;
                                        builder.build_store(at, v).map_err(|e| e.to_string())?;
                                    }
                                }
                                Some(
                                    builder
                                        .build_load(ty, slot, "variant_value")
                                        .map_err(|e| e.to_string())?,
                                )
                            }
                            Rvalue::Tag(place) => {
                                let ptr = address(place)?.1.ok_or("missing enum tag")?;
                                let tag = builder
                                    .build_load(ctx.i32_type(), ptr, "tag")
                                    .map_err(|e| e.to_string())?
                                    .into_int_value();
                                Some(
                                    builder
                                        .build_int_cast_sign_flag(
                                            tag,
                                            storage(ctx, &p.types, dest)?.into_int_type(),
                                            false,
                                            "tag_value",
                                        )
                                        .map_err(|e| e.to_string())?
                                        .into(),
                                )
                            }
                            Rvalue::Struct(fields) => {
                                let mut record = storage(ctx, &p.types, dest)?
                                    .into_struct_type()
                                    .const_zero();
                                for (index, field) in fields.iter().enumerate() {
                                    if let Some(v) = read(field)? {
                                        record = builder
                                            .build_insert_value(
                                                record,
                                                v,
                                                index as u32,
                                                "init_field",
                                            )
                                            .map_err(|e| e.to_string())?
                                            .into_struct_value();
                                    }
                                }
                                ptr.map(|_| record.into())
                            }
                            Rvalue::UnOp(op, operand) => {
                                use vow_ir::ir::UnOp;
                                let ty = p.types.get(dest);
                                let v = match (op, ty, read(operand)?) {
                                    (
                                        UnOp::Neg,
                                        Type::Float { .. },
                                        Some(BasicValueEnum::FloatValue(x)),
                                    ) => builder
                                        .build_float_neg(x, "neg")
                                        .map_err(|e| e.to_string())?
                                        .into(),
                                    (
                                        UnOp::Neg,
                                        Type::Int { signed, .. },
                                        Some(BasicValueEnum::IntValue(x)),
                                    ) => crate::arithmetic::checked(
                                        ctx,
                                        module,
                                        &builder,
                                        BinOp::Sub,
                                        *signed,
                                        x.get_type().const_zero(),
                                        x,
                                    )?
                                    .into(),
                                    (UnOp::Not, Type::Bool, Some(BasicValueEnum::IntValue(x))) => {
                                        builder
                                            .build_xor(x, x.get_type().const_int(1, false), "not")
                                            .map_err(|e| e.to_string())?
                                            .into()
                                    }
                                    (
                                        UnOp::Not,
                                        Type::Int { .. },
                                        Some(BasicValueEnum::IntValue(x)),
                                    ) => builder
                                        .build_not(x, "complement")
                                        .map_err(|e| e.to_string())?
                                        .into(),
                                    _ => return Err(unsupported(f, rhs)),
                                };
                                Some(v)
                            }
                            Rvalue::BinOp(op, lhs, rhs) => {
                                let ty = match lhs {
                                    Operand::Copy(local) | Operand::Move(local) => {
                                        f.local_ty(*local)
                                    }
                                    Operand::Const(_, ty) => *ty,
                                };
                                Some(crate::arithmetic::binary(
                                    ctx,
                                    module,
                                    &builder,
                                    *op,
                                    p.types.get(ty),
                                    read(lhs)?,
                                    read(rhs)?,
                                )?)
                            }
                            other => return Err(unsupported(f, other)),
                        };
                        if let Some(v) = value {
                            let ty = storage(ctx, &p.types, dest)?;
                            let ptr = ptr.ok_or("assignment into zero-sized local")?;
                            if v.get_type() != ty {
                                return Err(format!("assignment type mismatch in {}", f.name));
                            }
                            builder.build_store(ptr, v).map_err(|e| e.to_string())?;
                        }
                    }
                    StmtKind::Eval(Rvalue::Call(Callee::Intrinsic(op), args)) => {
                        intrinsic(*op, args, None)?;
                    }
                    StmtKind::Eval(Rvalue::Call(Callee::Func(id), args)) => {
                        if let Some(v) = call(*id, args)? {
                            crate::rc::adjust(
                                ctx,
                                module,
                                &builder,
                                &p.types,
                                p.func(*id).ret,
                                v,
                                false,
                            )?;
                        }
                    }
                    StmtKind::Dup(l) | StmtKind::Drop(l) => {
                        let ty = f.local_ty(*l);
                        if p.types.managed(ty) {
                            let v =
                                read(&Operand::Copy(*l))?.ok_or("managed local has no value")?;
                            crate::rc::adjust(
                                ctx,
                                module,
                                &builder,
                                &p.types,
                                ty,
                                v,
                                matches!(stmt.kind, StmtKind::Dup(_)),
                            )?;
                        }
                    }
                    StmtKind::DropPlace(place) => {
                        let (ty, ptr) = address(place)?;
                        if p.types.managed(ty) {
                            let v = builder
                                .build_load(
                                    storage(ctx, &p.types, ty)?,
                                    ptr.ok_or("missing managed place")?,
                                    "drop",
                                )
                                .map_err(|e| e.to_string())?;
                            crate::rc::adjust(ctx, module, &builder, &p.types, ty, v, false)?;
                        }
                    }
                    StmtKind::Forget(_) => {}
                    other => return Err(unsupported(f, other)),
                }
            }
            match &block.term {
                Terminator::Goto(to) => builder.build_unconditional_branch(blocks[to.0 as usize]),
                Terminator::If(op, yes, no) => {
                    let cond = read(op)?.ok_or("zero-sized condition")?.into_int_value();
                    let truth = builder
                        .build_int_compare(
                            IntPredicate::NE,
                            cond,
                            cond.get_type().const_zero(),
                            "truth",
                        )
                        .map_err(|e| e.to_string())?;
                    builder.build_conditional_branch(
                        truth,
                        blocks[yes.0 as usize],
                        blocks[no.0 as usize],
                    )
                }
                Terminator::Switch(op, arms, default) => {
                    let Some(BasicValueEnum::IntValue(value)) = read(op)? else {
                        return Err(format!("non-integer switch in {}", f.name));
                    };
                    let cases = arms
                        .iter()
                        .map(|(label, dest)| {
                            (
                                value.get_type().const_int(*label as u64, false),
                                blocks[dest.0 as usize],
                            )
                        })
                        .collect::<Vec<_>>();
                    builder.build_switch(value, blocks[default.0 as usize], &cases)
                }
                Terminator::Return(op) => match read(op)? {
                    Some(v) if output.is_some() => {
                        builder
                            .build_store(output.unwrap(), v)
                            .map_err(|e| e.to_string())?;
                        builder.build_return(None)
                    }
                    Some(v) => builder.build_return(Some(&v)),
                    None => builder.build_return(None),
                },
                Terminator::Unreachable => builder.build_unreachable(),
            }
            .map_err(|e| e.to_string())?;
        }
    }
    module.verify().map_err(|e| e.to_string())
}

fn unsupported(f: &Func, item: &impl std::fmt::Debug) -> String {
    format!(
        "LLVM lowering in {} is not implemented for {item:?}",
        f.name
    )
}

fn operand<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    p: &Program,
    b: &Builder<'ctx>,
    slots: &[Option<(BasicTypeEnum<'ctx>, PointerValue<'ctx>)>],
    op: &Operand,
) -> Result<Option<BasicValueEnum<'ctx>>, String> {
    match op {
        Operand::Copy(l) | Operand::Move(l) => slots[l.0 as usize]
            .map(|(t, ptr)| b.build_load(t, ptr, "load").map_err(|e| e.to_string()))
            .transpose(),
        Operand::Const(Const::Unit, _) => Ok(None),
        Operand::Const(Const::Str(index), _) => {
            let data = p
                .strings
                .get(*index as usize)
                .ok_or("invalid string index")?;
            let name = format!("vow_str{index}");
            let global = module.get_global(&name).unwrap_or_else(|| {
                let bytes = ctx.const_string(data, true);
                let g = module.add_global(bytes.get_type(), None, &name);
                g.set_initializer(&bytes);
                g.set_constant(true);
                g.set_linkage(Linkage::Private);
                g
            });
            let ptr = ctx.ptr_type(Default::default());
            Ok(Some(
                ctx.const_struct(
                    &[
                        ptr.const_null().into(),
                        global.as_pointer_value().into(),
                        ctx.i64_type().const_int(data.len() as u64, false).into(),
                    ],
                    false,
                )
                .into(),
            ))
        }
        Operand::Const(c, id) => {
            let Passing::Scalar(t) = passing(ctx, &p.types, *id)? else {
                return Err(format!("unsupported constant {c:?}"));
            };
            let v = match (c, p.types.get(*id)) {
                (Const::Bool(v), Type::Bool) => {
                    t.into_int_type().const_int(u64::from(*v), false).into()
                }
                (Const::Int(v), Type::Int { .. }) => {
                    t.into_int_type().const_int(*v as u64, false).into()
                }
                (Const::Float(v), Type::Float { .. }) => t.into_float_type().const_float(*v).into(),
                _ => return Err(format!("unsupported constant {c:?}")),
            };
            Ok(Some(v))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkwell::passes::PassBuilderOptions;
    use vow_ir::ir::{Block, BlockId, LocalDecl, LocalId, Place, Stmt};

    #[test]
    fn lowers_and_optimizes_a_vow_branch_with_a_local_assignment() {
        let mut program = Program::default();
        let int = program.types.intern(Type::Int {
            bits: 32,
            signed: true,
        });
        let flag = program.types.intern(Type::Bool);
        let constant = |n| Operand::Const(Const::Int(n), int);
        let local = LocalId(0);
        let block = |term| Block {
            stmts: vec![],
            term,
            term_loc: 0,
        };
        let mut entry = block(Terminator::If(
            Operand::Const(Const::Bool(true), flag),
            BlockId(1),
            BlockId(2),
        ));
        entry.stmts.push(Stmt {
            kind: StmtKind::Assign(
                Place::local(local),
                Rvalue::BinOp(
                    BinOp::WAdd,
                    constant(i32::MIN as i128),
                    constant(i32::MIN as i128 + 42),
                ),
            ),
            loc: 0,
        });
        program.funcs.push(Func {
            name: "choose".into(),
            user: true,
            locals: vec![LocalDecl {
                ty: int,
                name: "answer".into(),
            }],
            params: vec![],
            ret: int,
            blocks: vec![
                entry,
                block(Terminator::Return(Operand::Move(local))),
                block(Terminator::Return(constant(9))),
            ],
            env: false,
        });
        let ctx = Context::create();
        let module = ctx.create_module("branch");
        let machine = crate::configure(&module, "aarch64-apple-darwin").unwrap();
        lower(&ctx, &module, &program).unwrap();
        module
            .get_function("vow_f0")
            .unwrap()
            .set_linkage(Linkage::External);
        module
            .run_passes("default<O3>", &machine, PassBuilderOptions::create())
            .unwrap();
        assert!(module.print_to_string().to_string().contains("ret i32 42"));
    }
    #[test]
    fn forward_call_mutates_an_inout_local_and_omits_unit_arguments() {
        use vow_ir::ir::FuncId;
        let mut program = Program::default();
        let int = program.types.intern(Type::Int {
            bits: 32,
            signed: true,
        });
        let unit = program.types.intern(Type::Unit);
        let x = LocalId(0);
        let unused = LocalId(1);
        let void = || Operand::Const(Const::Unit, unit);
        let number = || LocalDecl {
            ty: int,
            name: "x".into(),
        };
        let stmt = |kind| Stmt { kind, loc: 0 };
        let body = |stmts, ret| {
            vec![Block {
                stmts,
                term: Terminator::Return(ret),
                term_loc: 0,
            }]
        };
        program.funcs.push(Func {
            name: "main".into(),
            user: true,
            env: false,
            locals: vec![number()],
            params: vec![],
            ret: int,
            blocks: body(
                vec![stmt(StmtKind::Eval(Rvalue::Call(
                    Callee::Func(FuncId(1)),
                    vec![Arg::Val(void()), Arg::Inout(Place::local(x))],
                )))],
                Operand::Move(x),
            ),
        });
        program.funcs.push(Func {
            name: "set".into(),
            user: true,
            env: false,
            locals: vec![
                number(),
                LocalDecl {
                    ty: unit,
                    name: "unused".into(),
                },
            ],
            params: vec![(unused, ParamMode::Owned), (x, ParamMode::Inout)],
            ret: unit,
            blocks: body(
                vec![stmt(StmtKind::Assign(
                    Place::local(x),
                    Rvalue::Use(Operand::Const(Const::Int(23), int)),
                ))],
                void(),
            ),
        });
        let ctx = Context::create();
        let module = ctx.create_module("forward");
        let machine = crate::configure(&module, "aarch64-apple-darwin").unwrap();
        lower(&ctx, &module, &program).unwrap();
        module
            .get_function("vow_f0")
            .unwrap()
            .set_linkage(Linkage::External);
        module
            .run_passes("default<O3>", &machine, PassBuilderOptions::create())
            .unwrap();
        assert!(module.print_to_string().to_string().contains("ret i32 23"));
    }
    #[test]
    fn compares_the_same_high_bit_as_signed_and_unsigned() {
        for signed in [true, false] {
            for (op, expected) in [
                (BinOp::Eq, false),
                (BinOp::Ne, true),
                (BinOp::Lt, signed),
                (BinOp::Le, signed),
                (BinOp::Gt, !signed),
                (BinOp::Ge, !signed),
            ] {
                let mut program = Program::default();
                let byte = program.types.intern(Type::Int { bits: 8, signed });
                let flag = program.types.intern(Type::Bool);
                let result = LocalId(0);
                let constant = |n| Operand::Const(Const::Int(n), byte);
                let hi = if signed { -128 } else { 128 };
                program.funcs.push(Func {
                    name: "compare".into(),
                    user: true,
                    env: false,
                    params: vec![],
                    ret: flag,
                    locals: vec![LocalDecl {
                        ty: flag,
                        name: "result".into(),
                    }],
                    blocks: vec![Block {
                        stmts: vec![Stmt {
                            kind: StmtKind::Assign(
                                Place::local(result),
                                Rvalue::BinOp(op, constant(hi), constant(1)),
                            ),
                            loc: 0,
                        }],
                        term: Terminator::Return(Operand::Move(result)),
                        term_loc: 0,
                    }],
                });
                let ctx = Context::create();
                let module = ctx.create_module("compare");
                let machine = crate::configure(&module, "aarch64-apple-darwin").unwrap();
                lower(&ctx, &module, &program).unwrap();
                module
                    .get_function("vow_f0")
                    .unwrap()
                    .set_linkage(Linkage::External);
                module
                    .run_passes("default<O3>", &machine, PassBuilderOptions::create())
                    .unwrap();
                assert!(
                    module
                        .print_to_string()
                        .to_string()
                        .contains(&format!("ret i8 {}", u8::from(expected))),
                    "{op:?}, signed={signed}"
                );
            }
        }
    }
    #[test]
    fn switch_uses_the_discriminant_width_and_falls_back_to_default() {
        for (input, expected) in [(-1, 17), (1, 29), (-2, 31)] {
            let mut program = Program::default();
            let byte = program.types.intern(Type::Int {
                bits: 8,
                signed: true,
            });
            let constant = |n| Operand::Const(Const::Int(n), byte);
            let terms = [
                Terminator::Switch(
                    constant(input),
                    vec![(-1, BlockId(1)), (1, BlockId(2))],
                    BlockId(3),
                ),
                Terminator::Return(constant(17)),
                Terminator::Return(constant(29)),
                Terminator::Return(constant(31)),
            ];
            program.funcs.push(Func {
                name: "select_case".into(),
                user: true,
                locals: vec![],
                params: vec![],
                ret: byte,
                blocks: terms
                    .into_iter()
                    .map(|term| Block {
                        stmts: vec![],
                        term,
                        term_loc: 0,
                    })
                    .collect(),
                env: false,
            });
            let ctx = Context::create();
            let module = ctx.create_module("switch");
            let machine = crate::configure(&module, "x86_64-unknown-linux-musl").unwrap();
            lower(&ctx, &module, &program).unwrap();
            module
                .get_function("vow_f0")
                .unwrap()
                .set_linkage(Linkage::External);
            module
                .run_passes("default<O3>", &machine, PassBuilderOptions::create())
                .unwrap();
            assert!(module
                .print_to_string()
                .to_string()
                .contains(&format!("ret i8 {expected}")));
        }
    }
}

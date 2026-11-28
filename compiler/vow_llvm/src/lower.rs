//! Lower monomorphic Vow functions and their control flow.

use crate::abi::{passing, signature, Passing};
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::types::BasicTypeEnum;
use inkwell::values::{BasicValueEnum, PointerValue};
use inkwell::IntPredicate;
use vow_ir::ir::{
    Arg, BinOp, Callee, Const, Func, Operand, ParamMode, Program, Rvalue, StmtKind, Terminator,
    Type,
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
        if matches!(passing(ctx, &p.types, f.ret)?, Passing::Indirect) {
            return Err(format!("aggregate return in {} is not implemented", f.name));
        }
        let mut slots = Vec::new();
        for local in &f.locals {
            slots.push(match passing(ctx, &p.types, local.ty)? {
                Passing::Omitted => None,
                Passing::Scalar(t) => Some((
                    t,
                    builder
                        .build_alloca(t, &local.name)
                        .map_err(|e| e.to_string())?,
                )),
                Passing::Indirect => {
                    return Err(format!("aggregate local in {} is not implemented", f.name))
                }
            });
        }
        let mut args = value.get_param_iter();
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
            } else if let Some((_, addr)) = slot {
                builder
                    .build_store(*addr, args.next().ok_or("missing scalar parameter")?)
                    .map_err(|e| e.to_string())?;
            }
        }
        let blocks = (0..f.blocks.len())
            .map(|i| ctx.append_basic_block(value, &format!("bb{i}")))
            .collect::<Vec<_>>();
        builder
            .build_unconditional_branch(blocks[0])
            .map_err(|e| e.to_string())?;
        let read = |op: &Operand| operand(ctx, p, &builder, &slots, op);
        let call = |id: vow_ir::ir::FuncId, args: &[Arg]| {
            let name = format!("vow_f{}", id.0);
            let callee = module
                .get_function(&name)
                .ok_or_else(|| format!("missing definition for {name}"))?;
            let mut values = Vec::new();
            for arg in args {
                match arg {
                    Arg::Val(op) | Arg::Borrow(op) => {
                        if let Some(v) = read(op)? {
                            values.push(v.into());
                        }
                    }
                    Arg::Inout(place) if place.proj.is_empty() => {
                        let ptr = slots[place.local.0 as usize]
                            .map(|(_, ptr)| ptr)
                            .unwrap_or_else(|| ctx.ptr_type(Default::default()).const_null());
                        values.push(ptr.into());
                    }
                    other => return Err(unsupported(f, other)),
                }
            }
            builder
                .build_call(callee, &values, "call")
                .map(|v| v.try_as_basic_value().basic())
                .map_err(|e| e.to_string())
        };
        for (i, block) in f.blocks.iter().enumerate() {
            builder.position_at_end(blocks[i]);
            for stmt in &block.stmts {
                match &stmt.kind {
                    StmtKind::Assign(place, rhs) if place.proj.is_empty() => {
                        let value = match rhs {
                            Rvalue::Call(Callee::Func(id), args) => call(*id, args)?,
                            Rvalue::Use(op) => read(op)?,
                            Rvalue::Read(src) if src.proj.is_empty() => {
                                read(&Operand::Copy(src.local))?
                            }
                            Rvalue::BinOp(op, lhs, rhs) => {
                                let (
                                    Some(BasicValueEnum::IntValue(a)),
                                    Some(BasicValueEnum::IntValue(b)),
                                ) = (read(lhs)?, read(rhs)?)
                                else {
                                    return Err(unsupported(f, rhs));
                                };
                                let operand_ty = match lhs {
                                    Operand::Copy(local) | Operand::Move(local) => {
                                        f.local_ty(*local)
                                    }
                                    Operand::Const(_, ty) => *ty,
                                };
                                let signed = matches!(
                                    p.types.get(operand_ty),
                                    Type::Int { signed: true, .. }
                                );
                                let v = match op {
                                    BinOp::Add | BinOp::Sub | BinOp::Mul => {
                                        Ok(crate::arithmetic::checked(
                                            ctx, module, &builder, *op, signed, a, b,
                                        )?)
                                    }
                                    BinOp::WAdd => builder.build_int_add(a, b, "wrap_add"),
                                    BinOp::WSub => builder.build_int_sub(a, b, "wrap_sub"),
                                    BinOp::WMul => builder.build_int_mul(a, b, "wrap_mul"),
                                    BinOp::And => builder.build_and(a, b, "and"),
                                    BinOp::Or => builder.build_or(a, b, "or"),
                                    BinOp::Xor => builder.build_xor(a, b, "xor"),
                                    BinOp::Eq
                                    | BinOp::Ne
                                    | BinOp::Lt
                                    | BinOp::Le
                                    | BinOp::Gt
                                    | BinOp::Ge => {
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
                                        builder.build_int_compare(pred, a, b, "compare").and_then(
                                            |bit| {
                                                builder.build_int_z_extend(
                                                    bit,
                                                    ctx.i8_type(),
                                                    "bool",
                                                )
                                            },
                                        )
                                    }
                                    other => return Err(unsupported(f, other)),
                                }
                                .map_err(|e| e.to_string())?;
                                Some(v.into())
                            }
                            other => return Err(unsupported(f, other)),
                        };
                        if let Some(v) = value {
                            let (ty, ptr) = slots[place.local.0 as usize]
                                .ok_or("assignment into zero-sized local")?;
                            if v.get_type() != ty {
                                return Err(format!("assignment type mismatch in {}", f.name));
                            }
                            builder.build_store(ptr, v).map_err(|e| e.to_string())?;
                        }
                    }
                    StmtKind::Eval(Rvalue::Call(Callee::Func(id), args)) => {
                        call(*id, args)?;
                    }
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

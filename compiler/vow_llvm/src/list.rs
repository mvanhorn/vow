//! Element layout and ownership callbacks for the runtime's copy-on-write lists.

use crate::abi::storage;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::types::{BasicType, BasicTypeEnum};
use inkwell::values::{BasicValue, BasicValueEnum, IntValue, PointerValue};
use inkwell::{AtomicOrdering, IntPredicate};
use vow_ir::ir::{Intrinsic, TyId, Types};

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
    if capacity.get_zero_extended_constant() == Some(0) {
        // An empty list has no children. Its zero RC makes it immortal,
        // and the first write detaches using this element layout and visitor.
        let name = format!("vow_empty_list_{}", elem.0);
        let cell = module.get_global(&name).unwrap_or_else(|| {
            let header = word.array_type(2).const_zero();
            let init = ctx.const_struct(
                &[
                    header.into(),
                    word.const_zero().into(),
                    word.const_zero().into(),
                    ptr.const_null().into(),
                    size.into(),
                    align.into(),
                    visit.into(),
                ],
                false,
            );
            let global = module.add_global(init.get_type(), None, &name);
            global.set_linkage(Linkage::Internal);
            global.set_constant(true);
            global.set_alignment(16);
            global.set_initializer(&init);
            global
        });
        return Ok(cell.as_pointer_value());
    }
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

pub(crate) struct List<'a, 'ctx> {
    pub ctx: &'ctx Context,
    pub module: &'a Module<'ctx>,
    pub b: &'a Builder<'ctx>,
    pub types: &'a Types,
    pub elem: TyId,
    pub cell: PointerValue<'ctx>,
    pub slot: Option<PointerValue<'ctx>>,
}

impl<'ctx> List<'_, 'ctx> {
    pub fn lower(
        &self,
        op: Intrinsic,
        arg: impl Fn(usize) -> Result<BasicValueEnum<'ctx>, String>,
        scratch: impl Fn(BasicTypeEnum<'ctx>, &'static str) -> Result<PointerValue<'ctx>, String>,
        discard: bool,
    ) -> Result<Option<BasicValueEnum<'ctx>>, String> {
        use Intrinsic::*;
        let Self {
            ctx,
            module,
            b,
            types,
            elem,
            cell,
            slot,
        } = *self;
        let ptr = ctx.ptr_type(Default::default());
        let word = ctx.i64_type();
        let zero = word.const_zero();
        let header = ctx.struct_type(
            &[
                ctx.i32_type().into(),
                ctx.i32_type().into(),
                ptr.into(),
                word.into(),
                word.into(),
                ptr.into(),
            ],
            false,
        );
        let field = |i| {
            b.build_struct_gep(header, cell, i, "list_field")
                .map_err(|e| e.to_string())
        };
        let len = b
            .build_load(word, field(3)?, "length")
            .map_err(|e| e.to_string())?
            .into_int_value();
        if op == ListLen {
            return Ok(Some(len.into()));
        }
        let int = |i| arg(i).map(|x| x.into_int_value());
        let check = |i, allow_end| {
            let pred = if allow_end {
                IntPredicate::UGT
            } else {
                IntPredicate::UGE
            };
            let bad = b
                .build_int_compare(pred, i, len, "outside")
                .map_err(|e| e.to_string())?;
            crate::arithmetic::emit_trap_if(ctx, module, b, bad, 3, None, Some([i, len, zero]))
        };
        let ty = storage(ctx, types, elem)?;
        let omitted = matches!(
            crate::abi::passing(ctx, types, elem)?,
            crate::abi::Passing::Omitted
        );
        let element_at = |i| {
            let data = b
                .build_load(ptr, field(5)?, "data")
                .map_err(|e| e.to_string())?
                .into_pointer_value();
            let base = b
                .build_ptr_to_int(data, word, "base")
                .map_err(|e| e.to_string())?;
            let size = ty.size_of().ok_or("unsized list element")?;
            let off = b
                .build_int_mul(i, size, "offset")
                .map_err(|e| e.to_string())?;
            let loc = b
                .build_int_add(base, off, "location")
                .map_err(|e| e.to_string())?;
            b.build_int_to_ptr(loc, ptr, "element")
                .map_err(|e| e.to_string())
        };
        if op == ListGet {
            let i = int(1)?;
            check(i, false)?;
            if discard || omitted {
                return Ok(None);
            }
            let at = element_at(i)?;
            let value = b.build_load(ty, at, "value").map_err(|e| e.to_string())?;
            crate::rc::adjust(ctx, module, b, types, elem, value, true)?;
            return Ok(Some(value));
        }
        if op == ListSlice {
            let start = int(1)?;
            let end = int(2)?;
            let reversed = b
                .build_int_compare(IntPredicate::UGT, start, end, "reversed")
                .map_err(|e| e.to_string())?;
            let past = b
                .build_int_compare(IntPredicate::UGT, end, len, "past_end")
                .map_err(|e| e.to_string())?;
            let bad = b
                .build_or(reversed, past, "invalid")
                .map_err(|e| e.to_string())?;
            crate::arithmetic::emit_trap_if(ctx, module, b, bad, 4, None, Some([start, end, len]))?;
            if discard {
                return Ok(None);
            }
            let fun = module.get_function("vow_list_slice").unwrap_or_else(|| {
                module.add_function(
                    "vow_list_slice",
                    ptr.fn_type(&[ptr.into(), word.into(), word.into()], false),
                    None,
                )
            });
            return Ok(b
                .build_call(fun, &[cell.into(), start.into(), end.into()], "slice")
                .map_err(|e| e.to_string())?
                .try_as_basic_value()
                .basic());
        }
        let mut args: Vec<BasicValueEnum> = vec![slot.ok_or("expected mutable list")?.into()];
        let mut output = None;
        let mut mutation_done = None;
        let name = match op {
            ListSet | ListPush | ListInsert => {
                let index = if op == ListPush {
                    len
                } else {
                    let index = int(1)?;
                    check(index, op == ListInsert)?;
                    args.push(index.into());
                    index
                };
                let value = if omitted {
                    None
                } else {
                    Some(arg(if op == ListPush { 1 } else { 2 })?)
                };
                if op == ListPush || (op == ListSet && !types.managed(elem)) {
                    // An unshared list can take the moved value directly. Overwriting
                    // a managed element also needs to release its old contents.
                    let rc = b
                        .build_load(ctx.i32_type(), cell, "rc")
                        .map_err(|e| e.to_string())?;
                    let load = rc.as_instruction_value().unwrap();
                    load.set_alignment(4).map_err(|e| e.to_string())?;
                    load.set_atomic_ordering(AtomicOrdering::Monotonic)
                        .map_err(|e| e.to_string())?;
                    let unique = b
                        .build_int_compare(
                            IntPredicate::EQ,
                            rc.into_int_value(),
                            ctx.i32_type().const_int(1, false),
                            "local_unique",
                        )
                        .map_err(|e| e.to_string())?;
                    let fast = if op == ListPush {
                        let cap = b
                            .build_load(word, field(4)?, "capacity")
                            .map_err(|e| e.to_string())?
                            .into_int_value();
                        let room = b
                            .build_int_compare(IntPredicate::ULT, len, cap, "has_room")
                            .map_err(|e| e.to_string())?;
                        b.build_and(unique, room, "can_append")
                            .map_err(|e| e.to_string())?
                    } else {
                        unique
                    };
                    let fun = b.get_insert_block().unwrap().get_parent().unwrap();
                    let write = ctx.append_basic_block(fun, "write_element");
                    let slow = ctx.append_basic_block(fun, "grow_or_detach");
                    let done = ctx.append_basic_block(fun, "after_write");
                    b.build_conditional_branch(fast, write, slow)
                        .map_err(|e| e.to_string())?;
                    b.position_at_end(write);
                    if let Some(v) = value {
                        b.build_store(element_at(index)?, v)
                            .map_err(|e| e.to_string())?;
                    }
                    if op == ListPush {
                        let next = b
                            .build_int_add(len, word.const_int(1, false), "next_len")
                            .map_err(|e| e.to_string())?;
                        b.build_store(field(3)?, next).map_err(|e| e.to_string())?;
                    }
                    b.build_unconditional_branch(done)
                        .map_err(|e| e.to_string())?;
                    b.position_at_end(slow);
                    mutation_done = Some(done);
                }
                let element = scratch(ty, "list_element")?;
                if let Some(v) = value {
                    b.build_store(element, v).map_err(|e| e.to_string())?;
                }
                args.push(element.into());
                match op {
                    ListSet => "vow_list_set",
                    ListPush => "vow_list_push",
                    _ => "vow_list_insert",
                }
            }
            ListPop | ListRemove => {
                let index = if op == ListPop { zero } else { int(1)? };
                check(index, false)?;
                if op == ListRemove {
                    args.push(index.into());
                }
                let dst = scratch(ty, "removed")?;
                args.push(dst.into());
                output = Some(dst);
                if op == ListPop {
                    "vow_list_pop"
                } else {
                    "vow_list_remove"
                }
            }
            ListTruncate => {
                args.push(int(1)?.into());
                "vow_list_truncate"
            }
            ListSwap => {
                for k in [1, 2] {
                    let index = int(k)?;
                    check(index, false)?;
                    args.push(index.into());
                }
                "vow_list_swap"
            }
            _ => return Err(format!("unexpected list operation {op:?}")),
        };
        let f = module.get_function(name).unwrap_or_else(|| {
            let params = args.iter().map(|v| v.get_type().into()).collect::<Vec<_>>();
            module.add_function(name, ctx.void_type().fn_type(&params, false), None)
        });
        let call_args = args.into_iter().map(Into::into).collect::<Vec<_>>();
        b.build_call(f, &call_args, "").map_err(|e| e.to_string())?;
        if let Some(done) = mutation_done {
            b.build_unconditional_branch(done)
                .map_err(|e| e.to_string())?;
            b.position_at_end(done);
        }
        if let Some(dst) = output.filter(|_| !omitted) {
            let v = b
                .build_load(ty, dst, "removed_value")
                .map_err(|e| e.to_string())?;
            if !discard {
                return Ok(Some(v));
            }
            crate::rc::adjust(ctx, module, b, types, elem, v, false)?;
        }
        Ok(None)
    }
}

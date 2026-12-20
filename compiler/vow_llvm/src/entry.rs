//! Process entry and test selection for native executables.

use inkwell::{context::Context, module::Module};
use vow_ir::ir::{Program, Type};

pub(crate) fn define<'ctx>(
    ctx: &'ctx Context,
    module: &Module<'ctx>,
    program: &Program,
) -> Result<(), String> {
    let int = ctx.i32_type();
    let index = ctx.i64_type();
    let ptr = ctx.ptr_type(Default::default());
    let args = [int.into(), ptr.into()];
    let main = module.add_function("main", int.fn_type(&args, false), None);
    let init = module.add_function("vow_rt_init", ctx.void_type().fn_type(&[], false), None);
    let finish = module.get_function("vow_rt_finish").unwrap_or_else(|| {
        module.add_function("vow_rt_finish", int.fn_type(&[int.into()], false), None)
    });
    let entry = ctx.append_basic_block(main, "entry");
    let done = ctx.append_basic_block(main, "finish");
    let builder = ctx.create_builder();
    builder.position_at_end(entry);
    let table = module.add_global(ctx.i8_type(), None, "vow_trace_table");
    let register = module.add_function(
        "vow_rt_set_trace_table",
        ctx.void_type().fn_type(&[ptr.into()], false),
        None,
    );
    builder
        .build_call(register, &[table.as_pointer_value().into()], "")
        .map_err(|e| e.to_string())?;
    builder
        .build_call(init, &[], "")
        .map_err(|e| e.to_string())?;

    let mut default = done;
    if module.get_function("vow_program_arg").is_some()
        || module.get_function("vow_program_arg_count").is_some()
    {
        let set_args = module.add_function(
            "vow_rt_set_args",
            ctx.void_type().fn_type(&args, false),
            None,
        );
        let argc = if program.tests.is_empty() {
            main.get_nth_param(0).unwrap()
        } else {
            int.const_int(1, false).into()
        };
        let argv = [argc.into(), main.get_nth_param(1).unwrap().into()];
        builder
            .build_call(set_args, &argv, "")
            .map_err(|e| e.to_string())?;
    }
    let mut cases = Vec::new();
    for (test, id) in program
        .tests
        .iter()
        .enumerate()
        .map(|(i, (_, f))| (Some(i), *f))
        .chain(program.main.map(|f| (None, f)))
    {
        let f = program.func(id);
        if !matches!(program.types.get(f.ret), Type::Unit | Type::Never) || !f.params.is_empty() {
            return Err(format!(
                "LLVM entry for {} requires unit or Never return and no parameters",
                f.name
            ));
        }
        let target = module
            .get_function(&format!("vow_f{}", id.0))
            .ok_or_else(|| format!("missing entry {}", f.name))?;
        let block = ctx.append_basic_block(main, "invoke");
        builder.position_at_end(block);
        builder
            .build_call(target, &[], "")
            .map_err(|e| e.to_string())?;
        builder
            .build_unconditional_branch(done)
            .map_err(|e| e.to_string())?;
        if let Some(i) = test {
            cases.push((index.const_int(i as u64, false), block));
        } else {
            default = block;
        }
    }
    builder.position_at_end(entry);
    if cases.is_empty() {
        builder
            .build_unconditional_branch(default)
            .map_err(|e| e.to_string())?;
    } else {
        let select = module.add_function("vow_rt_test_index", index.fn_type(&args, false), None);
        let args = main.get_param_iter().map(Into::into).collect::<Vec<_>>();
        let selected = builder
            .build_call(select, &args, "index")
            .map_err(|e| e.to_string())?
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_int_value();
        builder
            .build_switch(selected, default, &cases)
            .map_err(|e| e.to_string())?;
    }
    builder.position_at_end(done);
    let code = builder
        .build_call(finish, &[int.const_zero().into()], "status")
        .map_err(|e| e.to_string())?
        .try_as_basic_value()
        .basic()
        .unwrap();
    builder
        .build_return(Some(&code))
        .map_err(|e| e.to_string())?;
    Ok(())
}

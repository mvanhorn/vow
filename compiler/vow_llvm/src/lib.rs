//! Object emission for the Vow release backend.

pub mod abi;
mod arithmetic;
mod entry;
mod intrinsics;
mod list;
pub mod lower;
mod rc;

use inkwell::module::Module;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{
    CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetMachine, TargetTriple,
};
use inkwell::OptimizationLevel;
use std::sync::Once;

/// The target and data layout must be set before any target-dependent IR is built.
pub fn configure(module: &Module<'_>, triple: &str) -> Result<TargetMachine, String> {
    static INITIALIZE: Once = Once::new();
    INITIALIZE.call_once(|| {
        let config = InitializationConfig::default();
        Target::initialize_x86(&config);
        Target::initialize_aarch64(&config);
    });
    let triple = TargetTriple::create(triple);
    let target = Target::from_triple(&triple).map_err(|e| e.to_string())?;
    let machine = target
        .create_target_machine(
            &triple,
            "generic",
            "",
            OptimizationLevel::Aggressive,
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or_else(|| format!("cannot create LLVM target machine for {triple:?}"))?;
    module.set_triple(&triple);
    module.set_data_layout(&machine.get_target_data().get_data_layout());
    Ok(machine)
}

/// Verify the lowered module, optimize it for the configured target and emit a relocatable object.
pub fn emit(module: &Module<'_>, machine: &TargetMachine) -> Result<Vec<u8>, String> {
    module.verify().map_err(|e| e.to_string())?;
    module
        .run_passes("default<O3>", machine, PassBuilderOptions::create())
        .map_err(|e| e.to_string())?;
    machine
        .write_to_memory_buffer(module, FileType::Object)
        .map(|buffer| buffer.as_slice().to_vec())
        .map_err(|e| e.to_string())
}

/// Compile a checked Vow program to an object for the native linker.
pub fn compile(program: &vow_ir::ir::Program, triple: &str) -> Result<Vec<u8>, String> {
    let ctx = inkwell::context::Context::create();
    let module = ctx.create_module("vow");
    let machine = configure(&module, triple)?;
    lower::lower(&ctx, &module, program)?;
    entry::define(&ctx, &module, program)?;
    emit(&module, &machine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkwell::context::Context;
    use object::{Architecture, BinaryFormat, Object, ObjectSymbol};
    use vow_ir::ir::{Type, Types};

    #[test]
    fn emits_exported_functions_for_all_vow_targets() {
        for (arch, expected_arch) in [
            ("x86_64", Architecture::X86_64),
            ("aarch64", Architecture::Aarch64),
        ] {
            for (suffix, format) in [
                ("apple-darwin", BinaryFormat::MachO),
                ("unknown-linux-musl", BinaryFormat::Elf),
                ("unknown-linux-gnu", BinaryFormat::Elf),
                ("pc-windows-gnullvm", BinaryFormat::Coff),
            ] {
                let ctx = Context::create();
                let module = ctx.create_module("vow");
                let machine = configure(&module, &format!("{arch}-{suffix}")).unwrap();
                let ty = ctx.i64_type();
                let mut types = Types::default();
                let int = types.intern(Type::Int {
                    bits: 64,
                    signed: true,
                });
                let signature = abi::signature(&ctx, &types, &[], int, false).unwrap();
                let f = module.add_function("answer", signature, None);
                let builder = ctx.create_builder();
                builder.position_at_end(ctx.append_basic_block(f, "entry"));
                builder
                    .build_return(Some(&ty.const_int(42, false)))
                    .unwrap();
                let bytes = emit(&module, &machine).unwrap();
                let obj = object::File::parse(bytes.as_slice()).unwrap();
                assert_eq!((obj.architecture(), obj.format()), (expected_arch, format));
                assert!(obj.symbols().any(|s| s.is_definition()
                    && s.is_global()
                    && matches!(s.name(), Ok("answer" | "_answer"))));
            }
        }
    }
}

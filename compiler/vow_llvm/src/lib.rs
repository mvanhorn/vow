//! Object emission for the Vow release backend.
#![cfg(feature = "llvm")]

pub mod abi;
mod arithmetic;
mod debug;
mod entry;
mod intrinsics;
mod list;
pub mod lower;
mod rc;
mod trace;

use inkwell::module::Module;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{
    CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetMachine, TargetTriple,
};
use inkwell::OptimizationLevel;
use std::sync::Once;

/// The target and data layout must be set before any target-dependent IR is built.
pub fn configure(module: &Module<'_>, triple: &str) -> Result<TargetMachine, String> {
    configure_with_level(module, triple, OptimizationLevel::Aggressive)
}

fn configure_with_level(
    module: &Module<'_>,
    triple: &str,
    level: OptimizationLevel,
) -> Result<TargetMachine, String> {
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
            level,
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
    optimize(module, machine)?;
    object_bytes(module, machine)
}

fn optimize(module: &Module<'_>, machine: &TargetMachine) -> Result<(), String> {
    module.verify().map_err(|e| e.to_string())?;
    module
        .run_passes("default<O3>", machine, PassBuilderOptions::create())
        .map_err(|e| e.to_string())
}

fn object_bytes(module: &Module<'_>, machine: &TargetMachine) -> Result<Vec<u8>, String> {
    machine
        .write_to_memory_buffer(module, FileType::Object)
        .map(|buffer| buffer.as_slice().to_vec())
        .map_err(|e| e.to_string())
}

/// Compile a checked Vow program to an object for the native linker.
pub fn compile(
    program: &vow_ir::ir::Program,
    triple: &str,
    optimized: bool,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let ctx = inkwell::context::Context::create();
    let module = ctx.create_module("vow");
    let level = if optimized {
        OptimizationLevel::Aggressive
    } else {
        OptimizationLevel::None
    };
    let machine = configure_with_level(&module, triple, level)?;
    lower::lower(&ctx, &module, program, optimized)?;
    entry::define(&ctx, &module, program)?;
    if optimized {
        optimize(&module, &machine)?;
    } else {
        module.verify().map_err(|e| e.to_string())?;
    }
    if let Some(path) = std::env::var_os("VOW_DUMP_LLVM_IR") {
        module
            .print_to_file(std::path::Path::new(&path))
            .map_err(|e| e.to_string())?;
    }
    // Export only surviving bodies after O3 has specialized and eliminated private functions.
    for f in module.get_functions() {
        if f.get_name().to_bytes().starts_with(b"vow_f") && f.count_basic_blocks() > 0 {
            f.set_linkage(inkwell::module::Linkage::External);
            f.as_global_value()
                .set_visibility(inkwell::GlobalVisibility::Hidden);
        }
    }
    let code = object_bytes(&module, &machine)?;
    let table = trace::compile(program, &code, triple)?;
    Ok((code, table))
}

#[cfg(test)]
mod tests {
    use super::*;
    use inkwell::context::Context;
    use object::{Architecture, BinaryFormat, Object, ObjectSymbol};
    use vow_ir::ir::{Type, Types};

    #[test]
    fn debugger_and_release_builds_retain_source_coordinates_on_all_targets() {
        use gimli::{ColumnType, DebugLine, DebugLineOffset, LittleEndian};
        use object::ObjectSection;
        use vow_ir::ir::*;

        let mut program = Program::default();
        let unit = program.types.intern(Type::Unit);
        let int = program.types.intern(Type::Int {
            bits: 32,
            signed: true,
        });
        let source = Loc {
            file: "src/bin/exit.vow".into(),
            line: 7,
            col: 11,
            func: "main".into(),
        };
        program.locs.extend([
            Loc {
                line: 0,
                ..source.clone()
            },
            source,
        ]);
        program.main = Some(FuncId(0));
        program.funcs.push(Func {
            name: "main".into(),
            user: true,
            locals: vec![],
            params: vec![],
            ret: unit,
            env: false,
            blocks: vec![Block {
                stmts: vec![Stmt {
                    loc: 1,
                    kind: StmtKind::Eval(Rvalue::Call(
                        Callee::Intrinsic(Intrinsic::Exit),
                        vec![Arg::Val(Operand::Const(Const::Int(1), int))],
                    )),
                }],
                term: Terminator::Unreachable,
                term_loc: 0,
            }],
        });
        for arch in ["x86_64", "aarch64"] {
            for suffix in [
                "apple-darwin",
                "unknown-linux-musl",
                "unknown-linux-gnu",
                "pc-windows-gnullvm",
            ] {
                let target = format!("{arch}-{suffix}");
                for optimized in [false, true] {
                    let (bytes, table) = compile(&program, &target, optimized).unwrap();
                    let table = object::File::parse(table.as_slice()).unwrap();
                    let f = table
                        .symbols()
                        .find(|s| s.is_undefined() && matches!(s.name(), Ok("vow_f0" | "_vow_f0")))
                        .expect("trace table references its function");
                    let entries = table
                        .sections()
                        .flat_map(|s| s.relocations())
                        .filter(|(_, r)| r.target() == object::RelocationTarget::Symbol(f.index()))
                        .count();
                    assert!(
                        entries >= 2,
                        "missing located instruction range for {target}"
                    );
                    let obj = object::File::parse(bytes.as_slice()).unwrap();
                    let section = obj.section_by_name(".debug_line").expect(&target);
                    let lines = DebugLine::new(section.data().unwrap(), LittleEndian);
                    let mut rows = lines
                        .program(DebugLineOffset(0), 8, None, None)
                        .unwrap()
                        .rows();
                    let mut found = false;
                    while let Some((_, row)) = rows.next_row().unwrap() {
                        found |= !row.end_sequence()
                            && row.line().is_some_and(|n| n.get() == 7)
                            && matches!(row.column(), ColumnType::Column(n) if n.get() == 11);
                    }
                    assert!(
                        found,
                        "missing source row for {target} (optimized={optimized})"
                    );
                }
            }
        }
    }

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

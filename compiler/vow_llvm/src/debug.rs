//! Vow source rows for native debuggers and the release panic line table.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::context::Context;
use inkwell::debug_info::{
    debug_metadata_version, AsDIScope, DICompileUnit, DIFile, DIFlags, DIFlagsConstants,
    DILocation, DISubprogram, DWARFEmissionKind, DWARFSourceLanguage, DebugInfoBuilder,
};
use inkwell::module::{FlagBehavior, Module};
use inkwell::values::FunctionValue;
use vow_ir::ir::{Func, Loc, Program};

pub(crate) struct DebugInfo<'ctx> {
    builder: DebugInfoBuilder<'ctx>,
    unit: DICompileUnit<'ctx>,
    directory: String,
    optimized: bool,
}

impl<'ctx> DebugInfo<'ctx> {
    pub fn new(ctx: &'ctx Context, module: &Module<'ctx>, p: &Program, optimized: bool) -> Self {
        let flags = ctx.i32_type();
        module.add_basic_value_flag(
            "Debug Info Version",
            FlagBehavior::Warning,
            flags.const_int(debug_metadata_version().into(), false),
        );
        module.add_basic_value_flag(
            "Dwarf Version",
            FlagBehavior::Warning,
            flags.const_int(4, false),
        );
        if module
            .get_triple()
            .as_str()
            .to_string_lossy()
            .contains("-windows-")
        {
            // The trace builder still reads DWARF. Native Windows debuggers read CodeView.
            module.add_basic_value_flag(
                "CodeView",
                FlagBehavior::Warning,
                flags.const_int(1, false),
            );
        }
        let source = p
            .locs
            .iter()
            .find(|l| source_line(l))
            .map_or("vow", |l| l.file.as_str());
        let directory = p.source_root.to_string_lossy().replace('\\', "/");
        let (builder, unit) = module.create_debug_info_builder(
            true,
            DWARFSourceLanguage::C,
            source,
            &directory,
            "Vow",
            optimized,
            "",
            0,
            "",
            DWARFEmissionKind::Full,
            0,
            false,
            false,
            "",
            "",
        );
        Self {
            builder,
            unit,
            directory,
            optimized,
        }
    }

    pub fn function(
        &self,
        p: &Program,
        f: &Func,
        value: FunctionValue<'ctx>,
    ) -> Option<(DISubprogram<'ctx>, DIFile<'ctx>)> {
        let first = f
            .blocks
            .iter()
            .flat_map(|block| {
                block
                    .stmts
                    .iter()
                    .map(|stmt| stmt.loc)
                    .chain([block.term_loc])
            })
            .filter_map(|index| p.locs.get(index as usize))
            .find(|l| source_line(l));
        if f.user && first.is_none() {
            return None;
        }
        // The runtime walks physical frames, including calls in tail position.
        let ctx = value.get_type().get_context();
        value.add_attribute(
            AttributeLoc::Function,
            ctx.create_enum_attribute(Attribute::get_named_enum_kind_id("noinline"), 0),
        );
        for (name, setting) in [("frame-pointer", "all"), ("disable-tail-calls", "true")] {
            value.add_attribute(
                AttributeLoc::Function,
                ctx.create_string_attribute(name, setting),
            );
        }
        let first = first?;
        let file = self.builder.create_file(&first.file, &self.directory);
        let ty = self
            .builder
            .create_subroutine_type(file, None, &[], DIFlags::ZERO);
        let scope = self.builder.create_function(
            self.unit.as_debug_info_scope(),
            &first.func,
            None,
            file,
            first.line,
            ty,
            true,
            true,
            first.line,
            DIFlags::ZERO,
            self.optimized,
        );
        value.set_subprogram(scope);
        Some((scope, file))
    }

    pub fn location(
        &self,
        ctx: &'ctx Context,
        scope: DISubprogram<'ctx>,
        function_file: DIFile<'ctx>,
        loc: Option<&Loc>,
    ) -> DILocation<'ctx> {
        let Some(loc) = loc.filter(|l| source_line(l)) else {
            return self.builder.create_debug_location(
                ctx,
                0,
                0,
                scope.as_debug_info_scope(),
                None,
            );
        };
        let file = self.builder.create_file(&loc.file, &self.directory);
        let scope = if file != function_file {
            self.builder
                .create_lexical_block(scope.as_debug_info_scope(), file, loc.line, loc.col)
                .as_debug_info_scope()
        } else {
            scope.as_debug_info_scope()
        };
        self.builder
            .create_debug_location(ctx, loc.line, loc.col, scope, None)
    }

    pub fn finish(&self) {
        self.builder.finalize();
    }
}

fn source_line(loc: &Loc) -> bool {
    loc.line > 0 && !loc.file.is_empty() && loc.file != "<caller>"
}

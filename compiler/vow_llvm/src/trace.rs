//! Resolve instruction offsets from the optimized object. The linker relocates
//! each range against its own function, so dead stripping and function order
//! do not affect runtime address lookup.
use gimli::{ColumnType, DebugLine, DebugLineOffset, LittleEndian};
use inkwell::{
    context::Context,
    module::{Linkage, Module},
    values::PointerValue,
};
use object::{Object, ObjectSection, ObjectSymbol};
use std::collections::HashMap;
use vow_ir::ir::Program;

struct Range {
    symbol: String,
    start: u32,
    end: u32,
    loc: u32,
}

fn ranges(program: &Program, code: &[u8]) -> Result<Vec<Range>, String> {
    let object = object::File::parse(code).map_err(|e| e.to_string())?;
    let Some(lines) = object.section_by_name(".debug_line") else {
        return Ok(vec![]);
    };
    // Relocatable ELF sections may all start at zero. Give each code section
    // a disjoint address interval while resolving DWARF, including cold code.
    let mut layout = HashMap::new();
    let mut next = 0u64;
    for s in object
        .sections()
        .filter(|s| s.kind() == object::SectionKind::Text)
    {
        let end = next
            .checked_add(s.size())
            .ok_or("LLVM code size overflow")?;
        layout.insert(s.index(), (next.wrapping_sub(s.address()), end));
        next = end.checked_add(1).ok_or("LLVM code size overflow")?;
    }
    let mut data = lines.data().map_err(|e| e.to_string())?.to_vec();
    let reloc = lines.relocation_map().map_err(|e| e.to_string())?;
    for (offset, r) in lines.relocations() {
        if r.size() != 64 {
            return Err("unexpected relocation width in LLVM line table".into());
        }
        let bytes = data
            .get_mut(offset as usize..offset as usize + 8)
            .ok_or("invalid LLVM line relocation")?;
        let value = u64::from_le_bytes((&*bytes).try_into().unwrap());
        let section = match r.target() {
            object::RelocationTarget::Section(s) => Some(s),
            object::RelocationTarget::Symbol(s) => object
                .symbol_by_index(s)
                .map_err(|e| e.to_string())?
                .section_index(),
            _ => None,
        };
        let (delta, _) = section
            .and_then(|i| layout.get(&i))
            .ok_or("line address outside LLVM code")?;
        bytes.copy_from_slice(
            &reloc
                .relocate(offset, value)
                .wrapping_add(*delta)
                .to_le_bytes(),
        );
    }
    let mut functions = Vec::new();
    for s in object
        .symbols()
        .filter(|s| s.is_definition() && s.kind() == object::SymbolKind::Text)
    {
        let raw = s.name().map_err(|e| e.to_string())?;
        let name = raw.strip_prefix('_').unwrap_or(raw);
        if let Some(&(delta, end)) = s.section_index().and_then(|i| layout.get(&i)) {
            functions.push((s.address().wrapping_add(delta), name, s.size(), end));
        }
    }
    functions.sort_unstable();
    let mut by_location = HashMap::new();
    for (i, f) in program.funcs.iter().enumerate() {
        for block in &f.blocks {
            for id in block.stmts.iter().map(|s| s.loc).chain([block.term_loc]) {
                if let Some(l) = program.locs.get(id as usize) {
                    by_location.insert((i, l.file.as_str(), l.line as u64, l.col as u64), id);
                }
            }
        }
    }
    let mut intervals = Vec::new();
    let mut files = HashMap::new();
    let mut rows = DebugLine::new(&data, LittleEndian)
        .program(DebugLineOffset(0), 8, None, None)
        .map_err(|e| e.to_string())?
        .rows();
    let mut last = None;
    while let Some((header, row)) = rows.next_row().map_err(|e| e.to_string())? {
        if let Some((start, file, line, col)) = last.take() {
            if start < row.address() {
                intervals.push((start, row.address(), file, line, col));
            }
        }
        if !row.end_sequence() {
            let file = row.file_index();
            if let std::collections::hash_map::Entry::Vacant(entry) = files.entry(file) {
                let f = row.file(header).ok_or("missing LLVM source file")?;
                let gimli::AttributeValue::String(name) = f.path_name() else {
                    return Err("expected inline DWARF v4 filename".into());
                };
                let name = name.to_string().map_err(|e| e.to_string())?;
                let path = if let Some(gimli::AttributeValue::String(dir)) = f.directory(header) {
                    let dir = dir.to_string().map_err(|e| e.to_string())?;
                    format!("{}/{name}", dir.trim_end_matches('/'))
                } else {
                    name.into()
                };
                entry.insert(path.trim_start_matches("./").to_owned());
            }
            let col = match row.column() {
                ColumnType::LeftEdge => 0,
                ColumnType::Column(n) => n.get(),
            };
            last = Some((row.address(), file, row.line().map_or(0, |n| n.get()), col));
        }
    }
    intervals.sort_unstable();
    let mut ranges = Vec::new();
    for (i, &(base, name, size, section_end)) in functions.iter().enumerate() {
        let Some(id) = name
            .strip_prefix("vow_f")
            .and_then(|s| s.split('.').next())
            .and_then(|s| s.parse::<usize>().ok())
        else {
            continue;
        };
        let end = if size > 0 {
            base + size
        } else {
            functions
                .get(i + 1)
                .map_or(section_end, |f| f.0.min(section_end))
        };
        let offset =
            |addr: u64| u32::try_from(addr - base).map_err(|_| "LLVM function exceeds trace range");
        ranges.push(Range {
            symbol: name.into(),
            start: 0,
            end: offset(end)?,
            loc: 0,
        });
        let first = intervals.partition_point(|r| r.1 <= base);
        for &(start, stop, file, line, col) in &intervals[first..] {
            if start >= end {
                break;
            }
            if let Some(&loc) = by_location
                .get(&(id, files[&file].as_str(), line, col))
                .filter(|&&l| l != 0)
            {
                ranges.push(Range {
                    symbol: name.into(),
                    start: offset(start.max(base))?,
                    end: offset(stop.min(end))?,
                    loc,
                });
            }
        }
    }
    Ok(ranges)
}

fn string<'c>(ctx: &'c Context, module: &Module<'c>, s: &str) -> PointerValue<'c> {
    let bytes = ctx.const_string(s.as_bytes(), false);
    let g = module.add_global(bytes.get_type(), None, "name");
    g.set_linkage(Linkage::Private);
    g.set_constant(true);
    g.set_initializer(&bytes);
    g.as_pointer_value()
}

pub fn compile(program: &Program, code: &[u8], triple: &str) -> Result<Vec<u8>, String> {
    let ranges = ranges(program, code)?;
    let ctx = Context::create();
    let module = ctx.create_module("vow_trace");
    let machine = crate::configure(&module, triple)?;
    let w = ctx.i32_type();
    let ptr = ctx.ptr_type(Default::default());
    let num = |n: u32| w.const_int(n.into(), false).into();
    let range_ty = ctx.struct_type(&[ptr.into(), w.into(), w.into(), w.into(), w.into()], false);
    let loc_ty = ctx.struct_type(
        &[
            ptr.into(),
            w.into(),
            w.into(),
            ptr.into(),
            w.into(),
            w.into(),
        ],
        false,
    );
    // Keep only locations which survived optimization. Entry zero is the
    // runtime's sentinel for a physical frame with no visible source row.
    let mut ids = HashMap::from([(0, 0)]);
    let mut live = vec![0];
    let mut rs = Vec::new();
    for r in ranges {
        let loc = *ids.entry(r.loc).or_insert_with(|| {
            let index = live.len() as u32;
            live.push(r.loc);
            index
        });
        let f = module.get_function(&r.symbol).unwrap_or_else(|| {
            module.add_function(&r.symbol, ctx.void_type().fn_type(&[], false), None)
        });
        rs.push(range_ty.const_named_struct(&[
            f.as_global_value().as_pointer_value().into(),
            num(r.start),
            num(r.end),
            num(loc),
            num(0),
        ]));
    }
    let mut names = HashMap::new();
    let mut name_ptr = |name| {
        *names
            .entry(name)
            .or_insert_with(|| string(&ctx, &module, name))
    };
    let mut ls = Vec::new();
    for l in live.iter().filter_map(|id| program.locs.get(*id as usize)) {
        ls.push(loc_ty.const_named_struct(&[
            name_ptr(l.func.as_str()).into(),
            num(l.func.len() as u32),
            num(l.line),
            name_ptr(l.file.as_str()).into(),
            num(l.file.len() as u32),
            num(l.col),
        ]));
    }
    let mut fields = Vec::new();
    for (ty, values) in [(range_ty, rs), (loc_ty, ls)] {
        let array = ty.const_array(&values);
        let g = module.add_global(array.get_type(), None, "entries");
        g.set_linkage(Linkage::Private);
        g.set_constant(true);
        g.set_initializer(&array);
        fields.push(ctx.i64_type().const_int(values.len() as u64, false).into());
        fields.push(g.as_pointer_value().into());
    }
    let table = ctx.const_struct(&fields, false);
    let global = module.add_global(table.get_type(), None, "vow_trace_table");
    global.set_constant(true);
    global.set_initializer(&table);
    crate::emit(&module, &machine)
}

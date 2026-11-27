//! Assembling the diagnostics of a program from its per-item queries.

use std::sync::Arc;

use vow_db::{Db, SourceFile, Workspace};
use vow_diag::{Diagnostic, Location, Span};
use vow_hir::items::{file_items, item_entry, item_info, parse_file, ItemKind};
use vow_hir::load::modules_to_check;
use vow_hir::modules::{module, module_scope, workspace_diagnostics};
use vow_hir::{Diag, ItemId, Loc};

use crate::lower::{adt_def, fn_sig, impl_def, interface_def};

/// Every diagnostic of one item: its signature, its body and the rules
/// about its kind. Locations are relative to the item.
#[salsa::tracked]
pub fn item_diagnostics(db: &dyn Db, id: ItemId) -> Arc<Vec<Diag>> {
    let Some(info) = item_info(db, id).clone() else {
        return Arc::new(Vec::new());
    };
    let mut out: Vec<Diag> = Vec::new();
    match info.kind {
        ItemKind::Fn | ItemKind::Method | ItemKind::Test | ItemKind::ExternFn => {
            out.extend(fn_sig(db, id).diags.iter().cloned());
            out.extend(crate::body::body_diagnostics(db, id).iter().cloned());
        }
        ItemKind::Struct
        | ItemKind::Enum
        | ItemKind::ExternStruct
        | ItemKind::ExternEnum
        | ItemKind::Handle => {
            out.extend(adt_def(db, id).diags.iter().cloned());
        }
        ItemKind::Interface => out.extend(interface_def(db, id).diags.iter().cloned()),
        ItemKind::Impl => out.extend(impl_def(db, id).diags.iter().cloned()),
        ItemKind::Alias | ItemKind::Const | ItemKind::AssocConst => {
            out.extend(crate::body::body_diagnostics(db, id).iter().cloned());
        }
    }
    out.extend(crate::items::item_rules(db, id).iter().cloned());
    Arc::new(out)
}

/// A location made absolute within its file.
pub fn absolute(db: &dyn Db, loc: Loc) -> (SourceFile, Span) {
    match loc.item {
        Some(id) => {
            let off = item_entry(db, id).map(|e| e.offset).unwrap_or(0);
            (loc.file, loc.span.shift(off))
        }
        None => (loc.file, loc.span),
    }
}

/// The diagnostics of one file, with absolute locations.
pub fn file_diagnostics(db: &dyn Db, file: SourceFile) -> Vec<Diag> {
    let mut out: Vec<Diag> = Vec::new();
    let parsed = parse_file(db, file);
    let syntax_errors = !parsed.errors.is_empty();
    for e in parsed.errors.iter() {
        out.push(e.clone().map_locs(|s| Loc::abs(file, s)));
    }
    out.extend(module_scope(db, file).diagnostics.iter().cloned());
    if !syntax_errors && !vow_hir::items::is_std_path(file.path(db)) {
        out.extend(unused_imports(db, file, &parsed.root()));
    }
    let items = file_items(db, file);
    for it in items.items.iter() {
        let ds = item_diagnostics(db, it.id);
        for d in ds.iter() {
            // After a syntax error, report type errors only in items the
            // parser had no trouble with.
            if syntax_errors && item_has_syntax_error(&parsed.errors, it.offset, it.green.len()) {
                continue;
            }
            out.push(d.clone());
        }
    }
    out
}

/// W0002: imports whose names the module never mentions (11.3).
fn unused_imports(db: &dyn Db, file: SourceFile, root: &vow_syntax::SyntaxNode) -> Vec<Diag> {
    use vow_syntax::SyntaxKind::{IDENT, IMPORT};
    let scope = module_scope(db, file);
    if scope.imports.is_empty() {
        return Vec::new();
    }
    let mut used = std::collections::HashSet::new();
    for c in root.children().filter(|c| c.kind() != IMPORT) {
        for t in c.tokens().filter(|t| t.kind() == IDENT) {
            used.insert(t.text().to_string());
        }
    }
    let mut out = Vec::new();
    for imp in root.children_of(IMPORT) {
        let span = imp.trimmed_span();
        let names: Vec<&vow_hir::modules::ImportBinding> = scope
            .imports
            .iter()
            .filter(|b| span.contains(b.span.start))
            .collect();
        // An imported interface brings its methods into scope (4.8), so a
        // call of one of them uses the import.
        let methods_used = |b: &vow_hir::modules::ImportBinding| match b.target {
            vow_hir::modules::Def::Item(i)
                if item_info(db, i).as_ref().map(|x| x.kind) == Some(ItemKind::Interface) =>
            {
                interface_def(db, i)
                    .methods
                    .iter()
                    .any(|(m, _)| used.contains(m))
            }
            _ => false,
        };
        let unused: Vec<&&vow_hir::modules::ImportBinding> = names
            .iter()
            .filter(|b| !used.contains(&b.name) && !methods_used(b))
            .collect();
        if unused.is_empty() {
            continue;
        }
        let whole = unused.len() == names.len();
        for b in &unused {
            let mut d = Diagnostic::error(
                "W0002",
                Loc::abs(file, b.span),
                format!("`{}` is imported but never used", b.name),
            )
            .label("unused import")
            .note("an import that nothing uses only slows reading (11.3)");
            if whole && b.span == unused[0].span {
                // Remove the whole line, with its newline.
                let text = file.text(db);
                let mut end = span.end as usize;
                let rest = &text[end.min(text.len())..];
                let line_end = rest.find('\n').map(|i| i + 1).unwrap_or(rest.len());
                // Only trailing spaces or a comment may share the line.
                if rest[..line_end].trim().is_empty() {
                    end += line_end;
                    // An import alone in its group at the top of the file
                    // or after a blank line takes the blank line after it.
                    let before = &text[..(span.start as usize).min(text.len())];
                    let alone = before.trim().is_empty() || before.ends_with("\n\n");
                    if alone && text[end.min(text.len())..].starts_with('\n') {
                        end += 1;
                    }
                }
                d = d.fix_edit(
                    vow_diag::Safety::Safe,
                    "remove the import",
                    Loc::abs(file, Span::new(span.start, end as u32)),
                    "",
                );
            }
            out.push(d);
        }
    }
    out
}

fn item_has_syntax_error(errors: &[Diagnostic<Span>], off: u32, len: u32) -> bool {
    errors
        .iter()
        .any(|e| e.primary.loc.start >= off && e.primary.loc.start <= off + len)
}

/// Every diagnostic `vow check` reports, with absolute locations.
pub fn check_program(db: &dyn Db) -> Vec<Diag> {
    let _ws = Workspace::get(db);
    let mut out = Vec::new();
    for m in modules_to_check(db) {
        out.extend(file_diagnostics(db, module(db, m).file));
    }
    out.extend(workspace_diagnostics(db).iter().cloned());
    let mut abs: Vec<Diag> = out
        .into_iter()
        .map(|d| {
            d.map_locs(|l| {
                let (f, s) = absolute(db, l);
                Loc::abs(f, s)
            })
        })
        .collect();
    abs.dedup();
    abs
}

/// Converts locations to file paths, using `path` to show each file.
pub fn to_locations(
    db: &dyn Db,
    diags: Vec<Diag>,
    path: &dyn Fn(&str) -> String,
) -> Vec<Diagnostic<Location>> {
    diags
        .into_iter()
        .map(|d| {
            d.map_locs(|l| {
                let (f, s) = absolute(db, l);
                Location {
                    file: path(f.path(db)),
                    span: s,
                }
            })
        })
        .collect()
}

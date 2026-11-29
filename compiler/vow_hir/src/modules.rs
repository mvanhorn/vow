//! Modules, imports, visibility and the names each module sees (chapter 11).

use std::collections::HashMap;
use std::sync::Arc;

use vow_db::{Db, Module, SourceFile, Workspace};
use vow_diag::{close_matches, Diagnostic, Safety, Span};

use crate::items::{file_items, ImportEntry, ItemId, ItemKind, Vis};
use crate::{Diag, Loc};

/// The module list indexed for lookup.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ModuleIndex {
    pub by_file: HashMap<SourceFile, u32>,
    /// (package, module name) to module.
    pub by_name: HashMap<(u32, String), u32>,
    pub std_package: Option<u32>,
}

#[salsa::tracked]
pub fn module_index(db: &dyn Db, ws: Workspace) -> Arc<ModuleIndex> {
    let mut ix = ModuleIndex::default();
    for (i, m) in ws.modules(db).iter().enumerate() {
        ix.by_file.insert(m.file, i as u32);
        ix.by_name.insert((m.package, m.name.clone()), i as u32);
    }
    ix.std_package = ws
        .packages(db)
        .iter()
        .position(|p| p.is_std)
        .map(|p| p as u32);
    Arc::new(ix)
}

pub fn module(db: &dyn Db, idx: u32) -> Module {
    Workspace::get(db).modules(db)[idx as usize].clone()
}

/// The module a file is, if it belongs to the program.
pub fn module_of(db: &dyn Db, file: SourceFile) -> Option<u32> {
    module_index(db, Workspace::get(db))
        .by_file
        .get(&file)
        .copied()
}

/// What a name refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Def {
    Item(ItemId),
    /// An enum variant: the enum and the variant's index.
    Variant(ItemId, u32),
    /// A module, as an index into the workspace's modules.
    Module(u32),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImportBinding {
    pub name: String,
    pub target: Def,
    /// The span of the name in the import, absolute.
    pub span: Span,
}

/// The names a module declares and imports.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ModuleScope {
    /// Top-level items by name: the first declaration wins.
    pub items: Vec<(String, ItemId, ItemKind, Vis)>,
    pub imports: Vec<ImportBinding>,
    /// Imports that resolved to modules: (import index, module).
    pub imported_modules: Vec<(usize, u32)>,
    pub diagnostics: Vec<Diag>,
}

impl ModuleScope {
    pub fn item(&self, name: &str) -> Option<(ItemId, ItemKind, Vis)> {
        self.items
            .iter()
            .find(|i| i.0 == name)
            .map(|i| (i.1, i.2, i.3))
    }

    pub fn import(&self, name: &str) -> Option<Def> {
        self.imports
            .iter()
            .find(|i| i.name == name)
            .map(|i| i.target)
    }
}

/// The standard modules a program can import.
pub fn std_module_names(db: &dyn Db) -> Vec<String> {
    let ws = Workspace::get(db);
    let ix = module_index(db, ws);
    let Some(sp) = ix.std_package else {
        return Vec::new();
    };
    let mut v: Vec<String> = ws
        .modules(db)
        .iter()
        .filter(|m| m.package == sp && m.name != "prelude")
        .map(|m| m.name.clone())
        .collect();
    v.sort();
    v
}

/// Resolves an import path from module `from`. Returns the module, or the
/// diagnostic to report.
#[allow(clippy::result_large_err)]
fn resolve_import(
    db: &dyn Db,
    from: u32,
    imp: &ImportEntry,
    file: SourceFile,
) -> Result<u32, Diag> {
    let ws = Workspace::get(db);
    let ix = module_index(db, ws);
    let me = &ws.modules(db)[from as usize];
    let pkgs = ws.packages(db);
    let path = imp.path_text();
    let first = imp.path.first().map(|p| p.0.clone()).unwrap_or_default();
    let span = imp
        .path
        .first()
        .map(|p| p.1)
        .unwrap_or(imp.span)
        .cover(imp.path.last().map(|p| p.1).unwrap_or(imp.span));
    let std_names = std_module_names(db);
    let is_std_name = std_names.contains(&first);
    let pkg = &pkgs[me.package as usize];
    // Module names are lowercase identifiers (11.1).
    if let Some((seg, sspan)) = imp.path.iter().find(|(s, _)| {
        !s.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            || !s
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }) {
        return Err(Diagnostic::error(
            "E0803",
            Loc::abs(file, *sspan),
            format!("`{seg}` is not a valid module name"),
        )
        .label("not a module name")
        .note("module names are lowercase identifiers, so a file whose name is not one cannot be imported (11.1); rename the file in snake_case"));
    }
    // 1. A module of this package.
    if let Some(&m) = ix.by_name.get(&(me.package, path.clone())) {
        if m == from {
            return Err(Diagnostic::error(
                "E0804",
                Loc::abs(file, span),
                format!("module `{path}` imports itself"),
            )
            .label("this module")
            .note("a module sees its own items without importing them")
            .fix_edit(
                Safety::Safe,
                "remove the import",
                Loc::abs(file, imp.span),
                "",
            ));
        }
        if is_std_name && !pkg.is_std {
            return Err(shadow(file, span, &first, "a module of this package"));
        }
        return Ok(m);
    }
    // 2. A dependency by local name.
    if let Some((_, dep)) = pkg.deps.iter().find(|(n, _)| *n == first) {
        if is_std_name {
            return Err(shadow(file, span, &first, "a dependency"));
        }
        let rest: Vec<&str> = imp.path.iter().skip(1).map(|p| p.0.as_str()).collect();
        let name = if rest.is_empty() {
            "lib".to_string()
        } else {
            rest.join(".")
        };
        if let Some(&m) = ix.by_name.get(&(*dep, name.clone())) {
            return Ok(m);
        }
        return Err(Diagnostic::error(
            "E0803",
            Loc::abs(file, span),
            format!("dependency `{first}` has no module `{name}`"),
        )
        .label("no such module"));
    }
    // 3. A standard module.
    if is_std_name {
        if let Some(sp) = ix.std_package {
            if let Some(&m) = ix.by_name.get(&(sp, path.clone())) {
                return Ok(m);
            }
        }
    }
    let mut candidates: Vec<String> = std_names.clone();
    for m in ws.modules(db).iter() {
        if m.package == me.package && m.name != me.name {
            candidates.push(m.name.clone());
        }
    }
    candidates.extend(pkg.deps.iter().map(|d| d.0.clone()));
    let close = close_matches(&path, candidates.iter().map(String::as_str));
    let mut d = Diagnostic::error(
        "E0803",
        Loc::abs(file, span),
        format!("no module named `{path}`"),
    )
    .label("not found");
    d = d.note(format!(
        "an import names a module of this package, a dependency from vow.toml, or a standard module ({})",
        std_names.join(", ")
    ));
    if let Some(best) = close.first() {
        d = d.label(format!("did you mean `{best}`?"));
        d = d.fix_edit(
            Safety::Suggestion,
            format!("import `{best}`"),
            Loc::abs(file, span),
            best.clone(),
        );
    }
    Err(d)
}

fn shadow(file: SourceFile, span: Span, name: &str, what: &str) -> Diag {
    Diagnostic::error(
        "E0812",
        Loc::abs(file, span),
        format!("`{name}` names both {what} and the standard module `{name}`"),
    )
    .label("ambiguous import")
    .note("standard module names are reserved as the first segment of imports; rename the module or give the dependency another local name with `as` in vow.toml")
}

#[salsa::tracked]
pub fn module_scope(db: &dyn Db, file: SourceFile) -> Arc<ModuleScope> {
    let items = file_items(db, file);
    let mut scope = ModuleScope::default();
    // Items and duplicates (E0202).
    let mut seen: HashMap<String, Span> = HashMap::new();
    for e in items.top_level() {
        if e.kind == ItemKind::Impl {
            continue;
        }
        let key = if e.kind == ItemKind::Test {
            format!("test {}", e.name)
        } else {
            e.name.clone()
        };
        if e.name.is_empty() {
            continue;
        }
        let at = Span::new(e.offset + e.name_span.start, e.offset + e.name_span.end);
        if let Some(first) = seen.get(&key) {
            let what = if e.kind == ItemKind::Test {
                "a test"
            } else {
                "an item"
            };
            let mut d = Diagnostic::error(
                "E0202",
                Loc::abs(file, at),
                if e.kind == ItemKind::Test {
                    format!(
                        "{what} named \"{}\" is already declared in this module",
                        e.name
                    )
                } else {
                    format!("`{}` is already declared in this module", e.name)
                },
            )
            .label("declared again here")
            .secondary(Loc::abs(file, *first), "first declared here");
            d = d.note("rename one of them; items of a module share one namespace");
            scope.diagnostics.push(d);
            continue;
        }
        seen.insert(key, at);
        if e.kind != ItemKind::Test {
            scope.items.push((e.name.clone(), e.id, e.kind, e.vis));
        }
    }
    // Imports.
    let Some(me) = module_of(db, file) else {
        return Arc::new(scope);
    };
    let mut bound: HashMap<String, Span> = HashMap::new();
    for (i, imp) in items.imports.iter().enumerate() {
        if imp.path.is_empty() {
            continue;
        }
        let m = match resolve_import(db, me, imp, file) {
            Ok(m) => m,
            Err(d) => {
                // A shadowed standard module still resolves to the local one.
                let local = d.code == "E0812";
                scope.diagnostics.push(d);
                if !local {
                    continue;
                }
                let ws = Workspace::get(db);
                let ix = module_index(db, ws);
                let pkg = ws.modules(db)[me as usize].package;
                match ix.by_name.get(&(pkg, imp.path_text())) {
                    Some(&m) => m,
                    None => continue,
                }
            }
        };
        scope.imported_modules.push((i, m));
        let mut bind = |name: String, span: Span, target: Def, scope: &mut ModuleScope| {
            if let Some(prev) = bound.get(&name) {
                scope.diagnostics.push(
                    Diagnostic::error(
                        "E0236",
                        Loc::abs(file, span),
                        format!("`{name}` is imported twice"),
                    )
                    .label("second import of this name")
                    .secondary(Loc::abs(file, *prev), "first imported here")
                    .note("give one of them another name with `as`"),
                );
                return;
            }
            bound.insert(name.clone(), span);
            scope.imports.push(ImportBinding { name, target, span });
        };
        match &imp.list {
            None => {
                let name = imp.bound_name().unwrap_or_default().to_string();
                let span = imp
                    .alias
                    .as_ref()
                    .map(|a| a.1)
                    .unwrap_or(imp.path.last().unwrap().1);
                bind(name, span, Def::Module(m), &mut scope);
            }
            Some(list) => {
                let target_file = module(db, m).file;
                let target = module_scope(db, target_file);
                for (name, span, alias) in list {
                    match target.item(name) {
                        Some((id, _, vis)) => {
                            if !visible(db, vis, me, m) {
                                scope.diagnostics.push(private_item(
                                    db,
                                    file,
                                    *span,
                                    name,
                                    id,
                                    &imp.path_text(),
                                ));
                            }
                            bind(
                                alias.clone().unwrap_or(name.clone()),
                                *span,
                                Def::Item(id),
                                &mut scope,
                            );
                        }
                        None => {
                            let pubs: Vec<&str> = target
                                .items
                                .iter()
                                .filter(|i| i.3 != Vis::Private)
                                .map(|i| i.0.as_str())
                                .collect();
                            let close = close_matches(name, pubs.iter().copied());
                            let mut d = Diagnostic::error(
                                "E0229",
                                Loc::abs(file, *span),
                                format!("module `{}` has no item named `{name}`", imp.path_text()),
                            )
                            .label("not found");
                            if let Some(best) = close.first() {
                                d = d.label(format!("did you mean `{best}`?"));
                                d = d.fix_edit(
                                    Safety::Suggestion,
                                    format!("import `{best}`"),
                                    Loc::abs(file, *span),
                                    best.clone(),
                                );
                            }
                            scope.diagnostics.push(d);
                        }
                    }
                }
            }
        }
    }
    Arc::new(scope)
}

/// Whether an item with `vis` in module `owner` is visible from module `from`.
pub fn visible(db: &dyn Db, vis: Vis, from: u32, owner: u32) -> bool {
    if from == owner {
        return true;
    }
    match vis {
        Vis::Pub => true,
        Vis::Private => false,
        Vis::Package => module(db, from).package == module(db, owner).package,
    }
}

/// E0807, with a suggestion to make the item `pub`.
pub fn private_item(
    db: &dyn Db,
    file: SourceFile,
    span: Span,
    name: &str,
    id: ItemId,
    module_name: &str,
) -> Diag {
    let entry = crate::items::item_entry(db, id);
    let package_only = entry.as_ref().is_some_and(|e| e.vis == Vis::Package);
    let boundary = if package_only {
        "its package".to_owned()
    } else {
        format!("module `{module_name}`")
    };
    let mut d = Diagnostic::error(
        "E0807",
        Loc::abs(file, span),
        format!("`{name}` is private to {boundary}"),
    )
    .label("private item");
    if let Some(entry) = entry {
        let node = entry.syntax();
        let (edit, replacement, label) =
            if let Some(vis) = node.child(vow_syntax::SyntaxKind::VISIBILITY) {
                (vis.trimmed_span(), "pub", "declared package-internal here")
            } else {
                let kw = node
                    .child_tokens()
                    .find(|t| !t.kind().is_trivia())
                    .map(|t| t.span().start)
                    .unwrap_or(0);
                (Span::at(kw), "pub ", "declared here without `pub`")
            };
        d = d.secondary(Loc::in_item(id.file(db), id, entry.name_span), label);
        d = d.fix_edit(
            Safety::Suggestion,
            format!("make `{name}` public"),
            Loc::in_item(id.file(db), id, edit),
            replacement,
        );
    }
    d = d.note(if package_only {
        "`pub(pkg)` items are accessible only within the declaring package"
    } else {
        "items are private to their module unless declared `pub`"
    });
    d
}

/// Import cycles (E0805), found by visiting modules depth-first in import
/// order from the entry module, then from every other module in order.
#[salsa::tracked]
pub fn import_cycles(db: &dyn Db, ws: Workspace) -> Arc<Vec<Diag>> {
    let n = ws.modules(db).len();
    let mut state = vec![0u8; n]; // 0 new, 1 on stack, 2 done
    let mut stack: Vec<(u32, Loc)> = Vec::new();
    let mut out = Vec::new();
    let mut order: Vec<u32> = Vec::new();
    if let Some(e) = ws.entry(db) {
        order.push(e);
    }
    order.extend((0..n as u32).filter(|i| Some(*i) != ws.entry(db)));
    fn visit(
        db: &dyn Db,
        m: u32,
        state: &mut [u8],
        stack: &mut Vec<(u32, Loc)>,
        out: &mut Vec<Diag>,
    ) {
        state[m as usize] = 1;
        let file = module(db, m).file;
        let scope = module_scope(db, file);
        let items = file_items(db, file);
        for &(i, target) in &scope.imported_modules {
            if module(db, target).package != module(db, m).package {
                continue;
            }
            let imp = &items.imports[i];
            let loc = Loc::abs(file, imp.span);
            match state[target as usize] {
                0 => {
                    stack.push((m, loc));
                    visit(db, target, state, stack, out);
                    stack.pop();
                }
                1 => {
                    let start = stack
                        .iter()
                        .position(|(sm, _)| *sm == target)
                        .unwrap_or(stack.len());
                    let names: Vec<String> = stack[start..]
                        .iter()
                        .map(|(sm, _)| module(db, *sm).name)
                        .chain([module(db, m).name, module(db, target).name])
                        .collect();
                    let mut d = Diagnostic::error(
                        "E0805",
                        loc,
                        format!("import cycle: {}", names.join(" -> ")),
                    )
                    .label("this import closes the cycle");
                    for (_, l) in &stack[start..] {
                        d = d.secondary(*l, "part of the cycle");
                    }
                    d = d.note("move the shared items into a module that both can import, or merge the modules");
                    out.push(d);
                }
                _ => {}
            }
        }
        state[m as usize] = 2;
    }
    for m in order {
        if state[m as usize] == 0 && !ws.packages(db)[module(db, m).package as usize].is_std {
            visit(db, m, &mut state, &mut stack, &mut out);
        }
    }
    Arc::new(out)
}

/// Diagnostics about the module structure of the whole program: import
/// cycles.
pub fn workspace_diagnostics(db: &dyn Db) -> Arc<Vec<Diag>> {
    import_cycles(db, Workspace::get(db)).clone()
}

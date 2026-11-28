//! Compiler-resolved, direct call sites and their transitive caller slice.
use super::{analyze, has_errors, print_diagnostics, usage, Opts, EXIT_ERRORS};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use vow_db::Workspace;
use vow_hir::items::{file_items, ItemKind};
use vow_types::record::{body_kind, typed_body};

pub(super) fn change(o: Opts) -> ExitCode {
    let Some(target) = o.symbol else {
        return usage("query change requires --symbol PACKAGE::MODULE::ITEM");
    };
    let analysis = match analyze(&o.path) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if has_errors(&analysis.diagnostics) {
        print_diagnostics(&analysis.sources, &analysis.diagnostics, true, o.max);
        return ExitCode::from(EXIT_ERRORS);
    }
    let db = &analysis.db;
    let ws = Workspace::get(db);
    let mut ids = std::collections::HashMap::new();
    let mut bodies = BTreeMap::new();
    for m in ws.modules(db) {
        let pkg = &ws.packages(db)[m.package as usize];
        if pkg.is_std {
            continue;
        }
        for item in &file_items(db, m.file).items {
            if body_kind(item.kind).is_none() {
                continue;
            }
            let id = format!("{}::{}::{}", pkg.name, m.name, item.id.path(db));
            ids.insert(item.id, id.clone());
            bodies.insert(id, item.clone());
        }
    }
    if !bodies.contains_key(&target) {
        return usage(&format!("unknown workspace symbol {target}"));
    }
    let mut reverse = BTreeMap::<String, BTreeSet<String>>::new();
    let mut sites = Vec::new();
    let mut unknown_calls = 0;
    for (caller, item) in &bodies {
        let typed = typed_body(db, item.id);
        for (&(start, end), call) in &typed.rec.calls {
            let Some(callee) = call.item else {
                if call.inst.variant.is_none() {
                    unknown_calls += 1;
                }
                continue;
            };
            if let Some(id) = ids.get(&callee) {
                reverse
                    .entry(id.clone())
                    .or_default()
                    .insert(caller.clone());
                sites.push((
                    id.clone(),
                    caller.clone(),
                    item.offset + start,
                    item.offset + end,
                ));
            }
        }
    }
    let mut slice = BTreeSet::new();
    let mut todo = vec![target.clone()];
    while let Some(id) = todo.pop() {
        if slice.insert(id.clone()) {
            if let Some(callers) = reverse.get(&id) {
                todo.extend(callers.iter().cloned());
            }
        }
    }
    sites.sort();
    let nodes: Vec<_> = slice.iter().map(|id| {
        let item = &bodies[id];
        let file = item.id.file(db);
        let path = std::path::Path::new(file.path(db));
        let effects = matches!(item.kind, ItemKind::Fn | ItemKind::Method).then(|| {
            let signature = vow_types::lower::fn_sig(db, item.id);
            json!({"names": signature.sig.effects.names(), "polymorphic": signature.sig.star})
        });
        json!({"id":id,"file":path.strip_prefix(&analysis.root).unwrap_or(path).to_string_lossy().replace('\\', "/"),
            "declaration_byte":item.offset + item.name_span.start,"kind":format!("{:?}",item.kind),
            "declared_effects":effects})
    }).collect();
    let edges: Vec<_> = sites.into_iter().filter(|(id, ..)|slice.contains(id))
        .map(|(callee,caller,start,end)|json!({"from":caller,"to":callee,"byte_range":[start,end]})).collect();
    println!(
        "{}",
        json!({"schema":1,"target":target,"scope":"compiler-resolved workspace calls",
        "nodes":nodes,"calls":edges,"unresolved_indirect_calls_in_workspace":unknown_calls,
        "unresolved":["external consumers","dynamic dispatch and callbacks","wire compatibility and runtime behavior"]})
    );
    ExitCode::SUCCESS
}

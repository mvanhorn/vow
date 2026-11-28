//! Compiler-resolved, direct call sites and their transitive caller slice.
use super::{analyze, has_errors, print_diagnostics, usage, Opts, EXIT_ERRORS};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use vow_db::Workspace;
use vow_hir::items::{file_items, ItemKind};
use vow_syntax::SyntaxKind::{ARG_LIST, CALL_EXPR, CONTRACT, IDENT, METHOD_CALL_EXPR, PATH_EXPR};
use vow_types::record::{body_kind, typed_body};

/// Read concrete declaration facts after a single whole-workspace check.
pub(super) fn effects(o: Opts) -> ExitCode {
    if o.symbols.is_empty() {
        return usage("query effects requires at least one --symbol");
    }
    if o.snapshots {
        return effect_snapshots(o);
    }
    let analysis = match analyze(&o.path) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if has_errors(&analysis.diagnostics) {
        print_diagnostics(&analysis.sources, &analysis.diagnostics, true, o.max);
        return ExitCode::from(EXIT_ERRORS);
    }
    println!("{}", declaration_effects(&analysis.db, &o.symbols));
    ExitCode::SUCCESS
}

fn declaration_effects(db: &vow_db::Database, symbols: &[String]) -> serde_json::Value {
    let ws = Workspace::get(db);
    let mut declarations: BTreeMap<_, _> = symbols
        .iter()
        .cloned()
        .map(|symbol| (symbol, serde_json::Value::Null))
        .collect();
    for module in ws.modules(db) {
        let package = &ws.packages(db)[module.package as usize];
        if package.is_std {
            continue;
        }
        for item in &file_items(db, module.file).items {
            if item.kind != ItemKind::Fn {
                continue;
            }
            let id = format!("{}::{}::{}", package.name, module.name, item.id.path(db));
            if let Some(facts) = declarations.get_mut(&id) {
                let signature = vow_types::lower::fn_sig(db, item.id);
                *facts = json!({"names": signature.sig.effects.names(), "polymorphic": signature.sig.star});
            }
        }
    }
    json!({"schema":1, "declared_effects":declarations})
}

/// Each line supplies the entire virtual source tree for this revision.
fn effect_snapshots(o: Opts) -> ExitCode {
    use std::io::{BufRead, Write};
    use vow_db::Setter;
    if !o.path.join("main.vow").is_file() || o.path.join("vow.toml").exists() {
        return usage("effect snapshots require a standalone directory containing main.vow");
    }
    let mut db = vow_db::Database::default();
    let loaded = match vow_hir::load::load(&mut db, &o.path) {
        Ok(loaded) if loaded.diagnostics.is_empty() => loaded,
        _ => return usage("cannot load snapshot workspace"),
    };
    let files: BTreeMap<_, _> = loaded
        .workspace
        .modules(&db)
        .iter()
        .filter(|m| !loaded.workspace.packages(&db)[m.package as usize].is_std)
        .map(|m| (m.file.path(&db).clone(), m.file))
        .collect();
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else {
            return usage("cannot read snapshot");
        };
        let Ok(sources) = serde_json::from_str::<BTreeMap<String, String>>(&line) else {
            return usage("expected a JSON object mapping source paths to text");
        };
        if sources.keys().ne(files.keys()) {
            return usage("source set changed; start a new session for this workspace");
        }
        for (name, text) in sources {
            let file = files[&name];
            if file.text(&db) != &text {
                file.set_text(&mut db).to(text);
            }
        }
        let errors = vow_types::check_program(&db)
            .iter()
            .any(|diag| diag.severity == vow_diag::Severity::Error);
        let facts = if errors {
            serde_json::Value::Null
        } else {
            declaration_effects(&db, &o.symbols)
        };
        let executed = db.take_executed().len();
        let reply = json!({"facts":facts, "executed_queries":executed});
        if writeln!(stdout, "{reply}")
            .and_then(|()| stdout.flush())
            .is_err()
        {
            return usage("cannot write snapshot result");
        }
    }
    ExitCode::SUCCESS
}

pub(super) fn change(o: Opts) -> ExitCode {
    let [target] = o.symbols.as_slice() else {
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
    let target = target.clone();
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
    let rename = if let Some(new) = o.rename_to {
        match rename_plan(&analysis, &bodies, &sites, &target, &new) {
            Ok(plan) => Some(plan),
            Err(message) => return usage(message),
        }
    } else {
        None
    };
    sites.sort();
    let nodes: Vec<_> = slice.iter().map(|id| {
        let item = &bodies[id];
        let file = item.id.file(db);
        let path = std::path::Path::new(file.path(db));
        let effects = matches!(item.kind, ItemKind::Fn | ItemKind::Method).then(|| {
            let signature = vow_types::lower::fn_sig(db, item.id);
            json!({"names": signature.sig.effects.names(), "polymorphic": signature.sig.star})
        });
        json!({"id":id,"file":path.to_string_lossy().replace('\\', "/"),
            "declaration_byte":item.offset + item.name_span.start,"kind":format!("{:?}",item.kind),
            "declared_effects":effects,"byte_range":[item.offset,item.offset+item.green.len()],
            "contracts":item.syntax().children_of(CONTRACT).map(|c|c.text().trim().to_owned()).collect::<Vec<_>>() })
    }).collect();
    let edges: Vec<_> = sites.into_iter().filter(|(id, ..)|slice.contains(id))
        .map(|(callee,caller,start,end)|json!({"from":caller,"to":callee,"byte_range":[start,end]})).collect();
    println!(
        "{}",
        json!({"schema":1,"target":target,"scope":"compiler-resolved workspace calls",
        "nodes":nodes,"calls":edges,"rename":rename,"recorded_calls_without_item_in_workspace":unknown_calls,
        "unresolved":["external consumers","dynamic dispatch and callbacks","wire compatibility and runtime behavior"]})
    );
    ExitCode::SUCCESS
}

fn rename_plan(
    analysis: &vow_types::driver::Analysis,
    bodies: &BTreeMap<String, vow_hir::items::ItemEntry>,
    sites: &[(String, String, u32, u32)],
    target: &str,
    new: &str,
) -> Result<serde_json::Value, &'static str> {
    let db = &analysis.db;
    let item = &bodies[target];
    if item.kind != ItemKind::Fn || item.parent.is_some() || new == item.name || item.name == "main"
    {
        return Err("rename requires a top-level function and a different name");
    }
    let lexed = vow_syntax::lex(new);
    if !lexed.errors.is_empty() || lexed.tokens.len() != 1 || lexed.tokens[0].kind != IDENT {
        return Err("the replacement must be a Vow identifier");
    }
    let mut spans = BTreeSet::new();
    let file = item.id.file(db);
    spans.insert((file.path(db).clone(), item.offset + item.name_span.start));
    let mut by_caller = BTreeMap::<&str, BTreeSet<(u32, u32)>>::new();
    for (callee, caller, start, end) in sites {
        if callee == target {
            by_caller.entry(caller).or_default().insert((*start, *end));
        }
    }
    for (caller, mut wanted) in by_caller {
        let owner = &bodies[caller];
        for call in owner
            .syntax()
            .descendants()
            .filter(|n| matches!(n.kind(), CALL_EXPR | METHOD_CALL_EXPR))
        {
            let r = call.trimmed_span();
            if !wanted.remove(&(owner.offset + r.start, owner.offset + r.end)) {
                continue;
            }
            let token = if call.kind() == METHOD_CALL_EXPR {
                call.child_tokens().filter(|t| t.kind() == IDENT).last()
            } else {
                call.children()
                    .take_while(|c| c.kind() != ARG_LIST)
                    .find(|c| c.kind() == PATH_EXPR)
                    .and_then(|n| n.last_token())
            };
            let t = token
                .filter(|t| t.text() == item.name)
                .ok_or("rename cannot establish the callee token")?;
            spans.insert((
                owner.id.file(db).path(db).clone(),
                owner.offset + t.span().start,
            ));
        }
        if !wanted.is_empty() {
            return Err("unsupported call syntax");
        }
    }
    let mut edits = Vec::new();
    for (_, f) in &analysis.files {
        let rel = std::path::Path::new(f.path(db));
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err("external package references are unsupported");
        }
        for t in vow_hir::items::parse_file(db, *f)
            .root()
            .tokens()
            .filter(|t| t.kind() == IDENT)
        {
            if t.text() == new {
                return Err("the new name already occurs in the workspace");
            }
            if t.text() != item.name {
                continue;
            }
            let r = t.span();
            if !spans.remove(&(f.path(db).clone(), r.start)) {
                return Err("old name occurs outside a resolved direct call or its declaration");
            }
            edits.push((rel.to_string_lossy().replace('\\', "/"), r.start, r.end));
        }
    }
    if !spans.is_empty() {
        return Err("could not verify all rename sites");
    }
    edits.sort();
    Ok(json!({"old":item.name,"new":new,"edits":edits,
           "precondition":"all uses direct, name fresh, closed Vow workspace",
           "external_api":"a public rename can break clients outside the workspace"}))
}

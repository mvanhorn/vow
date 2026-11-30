//! Incremental behavior: which queries re-run after an edit.

use std::path::PathBuf;

use vow_db::salsa::plumbing::AsId;
use vow_db::{Database, Setter, SourceFile, Workspace};
use vow_hir::items::file_items;
use vow_hir::load::load;
use vow_hir::ItemId;

/// A fresh directory holding `files`.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("vow-incr-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn file(db: &Database, name: &str) -> SourceFile {
    let ws = Workspace::get(db);
    ws.modules(db)
        .iter()
        .find(|m| m.file.path(db).ends_with(name))
        .map(|m| m.file)
        .expect("file loaded")
}

fn item(db: &Database, f: SourceFile, name: &str) -> ItemId {
    file_items(db, f)
        .items
        .iter()
        .find(|i| i.name == name)
        .map(|i| i.id)
        .expect("item exists")
}

fn ran(log: &[String], query: &str, id: ItemId) -> bool {
    let key = format!("{query}({:?})", id.as_id());
    log.contains(&key)
}

const PROGRAM: &str = "fn helper(n: Int) -> Int {\n    n + 1\n}\n\nfn other() -> Int {\n    2\n}\n\nfn main() uses io {\n    print(helper(1))\n    print(other())\n}\n";

#[test]
fn body_edit_rechecks_only_that_body() {
    let dir = project("body", &[("main.vow", PROGRAM)]);
    let mut db = Database::default();
    load(&mut db, &dir.join("main.vow")).unwrap();
    assert!(vow_types::check_program(&db).is_empty());
    let f = file(&db, "main.vow");
    let (helper, other, main) = (
        item(&db, f, "helper"),
        item(&db, f, "other"),
        item(&db, f, "main"),
    );
    db.take_executed();
    f.set_text(&mut db).to(PROGRAM.replace("n + 1", "n + 2"));
    assert!(vow_types::check_program(&db).is_empty());
    let log = db.take_executed();
    assert!(
        ran(&log, "body_diagnostics", helper),
        "the edited body is checked again: {log:?}"
    );
    assert!(
        !ran(&log, "body_diagnostics", other),
        "an untouched body is not checked again: {log:?}"
    );
    assert!(
        !ran(&log, "body_diagnostics", main),
        "a caller is not checked again when only a body changed: {log:?}"
    );
}

#[test]
fn unchanged_callback_consumption_keeps_callers_cached() {
    let source = "fn both[T, U](a: fn() -> T uses *, b: fn() -> U uses *) -> (T, U) { (a(), b()) }
fn caller[T, U](f: fn() -> T uses *, g: fn() -> U uses *) -> (T, U) { both(f, g) }
fn main() {}";
    let dir = project("callback", &[("main.vow", source)]);
    let mut db = Database::default();
    load(&mut db, &dir.join("main.vow")).unwrap();
    assert!(vow_types::check_program(&db).is_empty());
    let f = file(&db, "main.vow");
    let caller = item(&db, f, "caller");
    db.take_executed();
    f.set_text(&mut db)
        .to(source.replace("{ (a(), b()) }", "{ let _ = 1; (a(), b()) }"));
    assert!(vow_types::check_program(&db).is_empty());
    let log = db.take_executed();
    assert!(!ran(&log, "body_diagnostics", caller), "{log:?}");
}

#[test]
fn signature_edit_rechecks_callers() {
    let dir = project("sig", &[("main.vow", PROGRAM)]);
    let mut db = Database::default();
    load(&mut db, &dir.join("main.vow")).unwrap();
    vow_types::check_program(&db);
    let f = file(&db, "main.vow");
    let (main, other) = (item(&db, f, "main"), item(&db, f, "other"));
    db.take_executed();
    f.set_text(&mut db).to(PROGRAM
        .replace("fn helper(n: Int) -> Int", "fn helper(n: Int) -> Str")
        .replace("n + 1", "\"x\""));
    let diags = vow_types::check_program(&db);
    assert!(diags.is_empty(), "{diags:?}");
    let log = db.take_executed();
    assert!(
        ran(&log, "body_diagnostics", main),
        "a caller of the changed signature is checked again: {log:?}"
    );
    assert!(!ran(&log, "body_diagnostics", other), "{log:?}");
}

#[test]
fn moving_an_item_keeps_other_results() {
    let dir = project("move", &[("main.vow", PROGRAM)]);
    let mut db = Database::default();
    load(&mut db, &dir.join("main.vow")).unwrap();
    vow_types::check_program(&db);
    let f = file(&db, "main.vow");
    let other = item(&db, f, "other");
    db.take_executed();
    // Lines inserted above shift every later item.
    f.set_text(&mut db)
        .to(format!("// a comment\n// another\n{PROGRAM}"));
    assert!(vow_types::check_program(&db).is_empty());
    let log = db.take_executed();
    assert!(!ran(&log, "body_diagnostics", other), "{log:?}");
}

#[test]
fn import_cycle_names_both_imports() {
    let dir = project(
        "cycle",
        &[
            ("main.vow", "import a\n\nfn main() {}\n"),
            ("a.vow", "import b\n"),
            ("b.vow", "import a\n"),
        ],
    );
    let mut db = Database::default();
    load(&mut db, &dir.join("main.vow")).unwrap();
    let diags = vow_types::check_program(&db);
    let cycle: Vec<_> = diags.iter().filter(|d| d.code == "E0805").collect();
    assert_eq!(cycle.len(), 1, "{diags:?}");
    let d = cycle[0];
    assert!(d.primary.loc.file.path(&db).ends_with("b.vow"));
    assert!(
        d.secondary
            .iter()
            .any(|s| s.loc.file.path(&db).ends_with("a.vow")),
        "the other import is shown: {d:?}"
    );
}

#[test]
fn private_item_gets_a_pub_fix() {
    let dir = project(
        "private",
        &[
            (
                "main.vow",
                "import util\n\nfn main() uses io {\n    print(util.secret())\n}\n",
            ),
            ("util.vow", "fn secret() -> Int {\n    1\n}\n"),
        ],
    );
    let mut db = Database::default();
    load(&mut db, &dir.join("main.vow")).unwrap();
    let diags = vow_types::check_program(&db);
    let d = diags
        .iter()
        .find(|d| d.code == "E0807")
        .expect("E0807 reported");
    let fix = d.fixes.first().expect("a fix");
    assert_eq!(fix.edits[0].text, "pub ");
    assert!(fix.edits[0].loc.file.path(&db).ends_with("util.vow"));
}

#[test]
fn standard_library_is_not_parsed_again() {
    let dir = project("std", &[("main.vow", PROGRAM)]);
    let mut db = Database::default();
    load(&mut db, &dir.join("main.vow")).unwrap();
    vow_types::check_program(&db);
    let f = file(&db, "main.vow");
    db.take_executed();
    f.set_text(&mut db).to(PROGRAM.replace("n + 1", "n + 3"));
    vow_types::check_program(&db);
    let log = db.take_executed();
    let ws = Workspace::get(&db);
    for m in ws
        .modules(&db)
        .iter()
        .filter(|m| m.file.path(&db).starts_with("<std>"))
    {
        let key = format!("parse_file({:?})", m.file.as_id());
        assert!(
            !log.contains(&key),
            "std file {} parsed again",
            m.file.path(&db)
        );
    }
}

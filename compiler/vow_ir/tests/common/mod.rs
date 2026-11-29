//! Compiles small Vow programs and runs them in the reference interpreter.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use vow_hir::items::ItemKind;
use vow_ir::interp::{Interp, Outcome};
use vow_ir::ir::Program;

static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A fresh directory holding `main.vow` with `src`.
fn write(src: &str) -> PathBuf {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("vow_ir_test_{}_{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.vow");
    std::fs::write(&path, src).unwrap();
    path
}

/// Checks and lowers a program, with the reference counting pass applied.
pub fn compile(src: &str) -> Program {
    let path = write(src);
    let a = vow_types::driver::analyze(&path).expect("analyze");
    let errors: Vec<String> = a
        .diagnostics
        .iter()
        .filter(|d| d.severity == vow_diag::Severity::Error)
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert!(errors.is_empty(), "the program has errors: {errors:?}");
    let db = &a.db;
    let ws = vow_db::Workspace::get(db);
    let entry = ws.entry(db).expect("an entry module");
    let file = ws.modules(db)[entry as usize].file;
    let main = vow_hir::items::file_items(db, file)
        .top_level()
        .find(|e| e.kind == ItemKind::Fn && e.name == "main")
        .map(|e| e.id)
        .expect("a main function");
    let l = vow_ir::lower::Lowerer::new(
        db,
        Box::new(|p: &str| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()),
    );
    let mut p = l.program(main).expect("lowering");
    vow_ir::rc::run(&mut p);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    p
}

pub fn run(src: &str) -> Outcome {
    let p = compile(src);
    Interp::new(&p).run_main().expect("no internal error")
}

pub fn stdout(o: &Outcome) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

pub fn stderr(o: &Outcome) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

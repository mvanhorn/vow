//! Checking a program on disk: what `vow check` and `vow fix` run.

use std::path::Path;

use vow_db::{Database, SourceFile};
use vow_diag::render::Sources;
use vow_diag::{Diagnostic, Location};
use vow_hir::load::{load, LoadError};

pub struct Analysis {
    pub db: Database,
    pub diagnostics: Vec<Diagnostic<Location>>,
    pub sources: Sources,
    /// The program's own files: (shown path, file).
    pub files: Vec<(String, SourceFile)>,
    /// The directory shown paths are relative to.
    pub root: std::path::PathBuf,
}

/// How a file's path is shown: relative to the current directory when it
/// is inside it.
pub fn display_path(p: &str) -> String {
    let path = Path::new(p);
    if let Ok(cwd) = std::env::current_dir() {
        if let Ok(rel) = path.strip_prefix(&cwd) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    p.strip_prefix("./").unwrap_or(p).replace('\\', "/")
}

/// Loads and checks the program at `path`.
pub fn analyze(path: &Path) -> Result<Analysis, LoadError> {
    let mut db = Database::default();
    let loaded = load(&mut db, path)?;
    let mut diags = loaded.diagnostics;
    diags.extend(crate::check_program(&db));
    let diagnostics = crate::to_locations(&db, diags, &|p| display_path(p));
    let mut sources = Sources::new();
    let mut files = Vec::new();
    let ws = vow_db::Workspace::get(&db);
    for m in ws.modules(&db).iter() {
        let p = m.file.path(&db);
        if vow_hir::items::is_std_path(p) {
            continue;
        }
        let shown = display_path(p);
        sources.add(shown.clone(), m.file.text(&db).clone());
        files.push((shown, m.file));
    }
    for p in ws.packages(&db).iter() {
        if let Some(f) = p.manifest {
            let shown = display_path(f.path(&db));
            sources.add(shown.clone(), f.text(&db).clone());
        }
    }
    let mut diagnostics = diagnostics;
    vow_diag::render::sort(&mut diagnostics);
    diagnostics.dedup();
    Ok(Analysis {
        db,
        diagnostics,
        sources,
        files,
        root: loaded.root,
    })
}

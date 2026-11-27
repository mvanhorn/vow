//! The query database.
//!
//! Salsa is pinned and vendored; this crate is the only place that names its
//! database type. Inputs are the texts of source files and the shape of the
//! program: its modules and packages. Everything else is derived by tracked
//! queries in the crates above this one, which take `&dyn Db`.

use std::sync::{Arc, Mutex};

pub use salsa;
pub use salsa::{Durability, Setter};

/// A source file: a path for messages and its text.
#[salsa::input(debug)]
pub struct SourceFile {
    #[returns(ref)]
    pub path: String,
    #[returns(ref)]
    pub text: String,
}

/// One module of the program (11.1).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Module {
    /// The dotted module path within its package: `net.retry`, `main`.
    pub name: String,
    pub file: SourceFile,
    /// Index into [`Workspace::packages`].
    pub package: u32,
}

/// A package (12.1), or the standard library.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Package {
    /// `owner/name`, or `std`.
    pub name: String,
    pub is_std: bool,
    /// Dependencies by local name, as indexes into [`Workspace::packages`].
    pub deps: Vec<(String, u32)>,
    /// The `[effects] allow` cap, when present.
    pub effects_allow: Option<Vec<String>>,
    /// Where the `allow` list is written, for diagnostics.
    pub manifest: Option<SourceFile>,
    /// Per dependency (index into packages), the effects `[policy]` allows.
    pub policy: Vec<(u32, Vec<String>)>,
}

/// The whole program: every module of every package, the standard library
/// included. There is one per database.
#[salsa::input(singleton, debug)]
pub struct Workspace {
    #[returns(ref)]
    pub modules: Vec<Module>,
    #[returns(ref)]
    pub packages: Vec<Package>,
    /// The entry module, an index into `modules`.
    #[returns(copy)]
    pub entry: Option<u32>,
}

#[salsa::db]
pub trait Db: salsa::Database {}

/// The concrete database. Records which queries execute, for tests of
/// incremental behavior.
#[salsa::db]
#[derive(Clone)]
pub struct Database {
    storage: salsa::Storage<Self>,
    executed: Arc<Mutex<Vec<salsa::DatabaseKeyIndex>>>,
}

impl Default for Database {
    fn default() -> Self {
        let executed: Arc<Mutex<Vec<salsa::DatabaseKeyIndex>>> = Arc::default();
        let log = executed.clone();
        let storage = salsa::Storage::new(Some(Box::new(move |event: salsa::Event| {
            if let salsa::EventKind::WillExecute { database_key } = event.kind {
                if let Ok(mut l) = log.lock() {
                    l.push(database_key);
                }
            }
        })));
        Database { storage, executed }
    }
}

impl Database {
    /// Names of the queries executed since the last call, in order, as
    /// `query_name(id)`.
    pub fn take_executed(&self) -> Vec<String> {
        let keys: Vec<salsa::DatabaseKeyIndex> = match self.executed.lock() {
            Ok(mut l) => std::mem::take(&mut *l),
            Err(_) => Vec::new(),
        };
        keys.into_iter()
            .map(|k| {
                let name = salsa::Database::ingredient_debug_name(self, k.ingredient_index());
                format!("{name}({:?})", k.key_index())
            })
            .collect()
    }
}

#[salsa::db]
impl salsa::Database for Database {}

#[salsa::db]
impl Db for Database {}

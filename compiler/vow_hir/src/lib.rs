//! Items, modules, imports and name resolution.
//!
//! Every query here is per file or per item, so an edit to one function's
//! body re-runs the queries of that function only. Spans inside an item are
//! relative to the item's start, so moving an item does not invalidate what
//! was computed for it.

pub mod items;
pub mod load;
pub mod modules;
pub mod semver;

pub use items::{file_items, item_syntax, parse_file, FileItems, ItemEntry, ItemId, ItemKind};
pub use modules::{module_scope, workspace_diagnostics, Def, ModuleScope};

use vow_db::SourceFile;
use vow_diag::Span;

/// Where a diagnostic points: a span in a file, relative to the start of an
/// item when `item` is set, so the location survives edits elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Loc {
    pub file: SourceFile,
    pub item: Option<ItemId>,
    pub span: Span,
}

impl Loc {
    pub fn abs(file: SourceFile, span: Span) -> Loc {
        Loc {
            file,
            item: None,
            span,
        }
    }

    pub fn in_item(file: SourceFile, item: ItemId, span: Span) -> Loc {
        Loc {
            file,
            item: Some(item),
            span,
        }
    }
}

pub type Diag = vow_diag::Diagnostic<Loc>;

/// The standard library declaration files, by module name.
pub fn std_files() -> &'static [(&'static str, &'static str)] {
    include!(concat!(env!("OUT_DIR"), "/std_files.rs"))
}

//! The prelude's types and interfaces, found by name in the standard
//! library declarations.

use std::sync::Arc;

use vow_db::{Db, Workspace};
use vow_hir::modules::{module, module_index, module_scope};
use vow_hir::ItemId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IntKind {
    pub signed: bool,
    pub bits: u32,
}

impl IntKind {
    pub fn min(self) -> i128 {
        if self.signed {
            -(1i128 << (self.bits - 1))
        } else {
            0
        }
    }

    pub fn max(self) -> i128 {
        if self.signed {
            (1i128 << (self.bits - 1)) - 1
        } else {
            (1i128 << self.bits) - 1
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Builtins {
    pub prelude: Option<u32>,
    pub ints: Vec<(ItemId, IntKind)>,
    pub floats: Vec<ItemId>,
    pub int: Option<ItemId>,
    pub float: Option<ItemId>,
    pub bool_: Option<ItemId>,
    pub str_: Option<ItemId>,
    pub never: Option<ItemId>,
    pub list: Option<ItemId>,
    pub map: Option<ItemId>,
    pub set: Option<ItemId>,
    pub range: Option<ItemId>,
    pub option: Option<ItemId>,
    pub result: Option<ItemId>,
    pub iter: Option<ItemId>,
    pub eq: Option<ItemId>,
    pub ord: Option<ItemId>,
    pub hash: Option<ItemId>,
    pub show: Option<ItemId>,
    pub default: Option<ItemId>,
    pub from: Option<ItemId>,
    pub add: Option<ItemId>,
    pub sub: Option<ItemId>,
    pub mul: Option<ItemId>,
    pub div: Option<ItemId>,
    pub rem: Option<ItemId>,
    pub neg: Option<ItemId>,
    pub index: Option<ItemId>,
    pub iterator: Option<ItemId>,
    pub iterable: Option<ItemId>,
    pub from_iterator: Option<ItemId>,
    pub send: Option<ItemId>,
    pub error: Option<ItemId>,
    pub arbitrary: Option<ItemId>,
    /// `task.Scope`, which may not escape its call (13.2).
    pub scope: Option<ItemId>,
    /// Types of the `ffi` module, by name.
    pub ffi: Vec<(String, ItemId)>,
    /// The `ffi` module, visible without an import.
    pub ffi_module: Option<u32>,
    pub std_package: Option<u32>,
}

#[salsa::tracked]
pub fn builtins(db: &dyn Db, ws: Workspace) -> Arc<Builtins> {
    let mut b = Builtins::default();
    let ix = module_index(db, ws);
    let Some(sp) = ix.std_package else {
        return Arc::new(b);
    };
    b.std_package = Some(sp);
    let find_mod = |name: &str| ix.by_name.get(&(sp, name.to_string())).copied();
    let Some(prelude) = find_mod("prelude") else {
        return Arc::new(b);
    };
    b.prelude = Some(prelude);
    let scope = module_scope(db, module(db, prelude).file);
    let get = |n: &str| scope.item(n).map(|i| i.0);
    for (n, signed, bits) in [
        ("Int", true, 64),
        ("Int8", true, 8),
        ("Int16", true, 16),
        ("Int32", true, 32),
        ("UInt8", false, 8),
        ("UInt16", false, 16),
        ("UInt32", false, 32),
        ("UInt64", false, 64),
    ] {
        if let Some(id) = get(n) {
            b.ints.push((id, IntKind { signed, bits }));
        }
    }
    for n in ["Float", "Float32"] {
        if let Some(id) = get(n) {
            b.floats.push(id);
        }
    }
    b.int = get("Int");
    b.float = get("Float");
    b.bool_ = get("Bool");
    b.str_ = get("Str");
    b.never = get("Never");
    b.list = get("List");
    b.map = get("Map");
    b.set = get("Set");
    b.range = get("Range");
    b.option = get("Option");
    b.result = get("Result");
    b.iter = get("Iter");
    b.eq = get("Eq");
    b.ord = get("Ord");
    b.hash = get("Hash");
    b.show = get("Show");
    b.default = get("Default");
    b.from = get("From");
    b.add = get("Add");
    b.sub = get("Sub");
    b.mul = get("Mul");
    b.div = get("Div");
    b.rem = get("Rem");
    b.neg = get("Neg");
    b.index = get("Index");
    b.iterator = get("Iterator");
    b.iterable = get("Iterable");
    b.from_iterator = get("FromIterator");
    b.send = get("Send");
    b.error = get("Error");
    b.arbitrary = get("Arbitrary");
    if let Some(t) = find_mod("task") {
        b.scope = module_scope(db, module(db, t).file)
            .item("Scope")
            .map(|i| i.0);
    }
    if let Some(f) = find_mod("ffi") {
        b.ffi_module = Some(f);
        for (n, id, ..) in module_scope(db, module(db, f).file).items.iter() {
            b.ffi.push((n.clone(), *id));
        }
    }
    Arc::new(b)
}

impl Builtins {
    pub fn int_kind(&self, id: ItemId) -> Option<IntKind> {
        self.ints.iter().find(|i| i.0 == id).map(|i| i.1)
    }

    pub fn is_float(&self, id: ItemId) -> bool {
        self.floats.contains(&id)
    }

    pub fn is_ffi(&self, id: ItemId) -> bool {
        self.ffi.iter().any(|f| f.1 == id)
    }

    pub fn display_name(&self, db: &dyn Db, id: ItemId) -> String {
        let name = vow_hir::items::item_info(db, id)
            .clone()
            .map(|i| i.name)
            .unwrap_or_else(|| "?".into());
        if self.is_ffi(id) {
            format!("ffi.{name}")
        } else {
            name
        }
    }
}

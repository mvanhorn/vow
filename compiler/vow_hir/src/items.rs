//! Parsing and the item list of each file.

use std::sync::Arc;

use vow_db::{Db, SourceFile};
use vow_diag::{Diagnostic, Span};
use vow_syntax::{GreenNode, Mode, SyntaxKind, SyntaxKind::*, SyntaxNode};

/// A parsed file and its syntax errors.
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedFile {
    pub green: GreenNode,
    pub errors: Vec<Diagnostic<Span>>,
}

impl ParsedFile {
    pub fn root(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }
}

/// Whether a file holds standard library declarations.
pub fn is_std_path(path: &str) -> bool {
    path.starts_with("<std>/")
}

#[salsa::tracked]
pub fn parse_file(db: &dyn Db, file: SourceFile) -> Arc<ParsedFile> {
    let mode = if is_std_path(file.path(db)) {
        Mode::Std
    } else {
        Mode::User
    };
    let p = vow_syntax::parse(file.text(db), mode);
    Arc::new(ParsedFile {
        green: p.green,
        errors: p.errors,
    })
}

/// An item, identified by its file and a path that names it within the file:
/// `helper`, `impl Show for Money`, `impl Show for Money::show`.
#[salsa::interned(debug, unsafe(no_lifetime), revisions = usize::MAX)]
pub struct ItemId {
    #[returns(copy)]
    pub file: SourceFile,
    #[returns(ref)]
    pub path: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Fn,
    Struct,
    Enum,
    Interface,
    Impl,
    Alias,
    Const,
    Test,
    /// A function in an `extern` block.
    ExternFn,
    /// `extern handle`.
    Handle,
    ExternStruct,
    ExternEnum,
    /// A function in an `impl` or `interface`.
    Method,
    /// A constant in an `impl` (standard library only).
    AssocConst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vis {
    Private,
    Pub,
    Package,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemEntry {
    pub id: ItemId,
    pub kind: ItemKind,
    pub name: String,
    pub vis: Vis,
    /// Absolute offset of the item's node in the file.
    pub offset: u32,
    /// The item's name, relative to `offset`.
    pub name_span: Span,
    pub parent: Option<ItemId>,
    pub green: GreenNode,
    /// The extern block holding an extern function, for `@link`.
    pub block_offset: Option<u32>,
}

impl ItemEntry {
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::at(self.green.clone(), 0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportEntry {
    /// The whole declaration.
    pub span: Span,
    /// Path segments with their spans.
    pub path: Vec<(String, Span)>,
    pub alias: Option<(String, Span)>,
    /// `import m.{a, b as c}`: (name, span, alias).
    pub list: Option<Vec<(String, Span, Option<String>)>>,
}

impl ImportEntry {
    pub fn path_text(&self) -> String {
        self.path
            .iter()
            .map(|p| p.0.as_str())
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The name the module itself is bound to, when it is.
    pub fn bound_name(&self) -> Option<&str> {
        if self.list.is_some() {
            return None;
        }
        Some(
            self.alias
                .as_ref()
                .map(|a| a.0.as_str())
                .unwrap_or(self.path.last()?.0.as_str()),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FileItems {
    pub items: Vec<ItemEntry>,
    pub imports: Vec<ImportEntry>,
}

impl FileItems {
    pub fn get(&self, id: ItemId) -> Option<&ItemEntry> {
        self.items.iter().find(|e| e.id == id)
    }

    pub fn top_level(&self) -> impl Iterator<Item = &ItemEntry> {
        self.items.iter().filter(|e| e.parent.is_none())
    }

    pub fn children(&self, parent: ItemId) -> impl Iterator<Item = &ItemEntry> {
        self.items.iter().filter(move |e| e.parent == Some(parent))
    }
}

/// The first identifier token directly under `n`.
pub fn name_token(n: &SyntaxNode) -> Option<vow_syntax::SyntaxToken> {
    if n.kind() == TOP_LEVEL_VAR {
        // `var x = 1` at the top level (an error) still declares `x`.
        return n
            .descendants()
            .find(|d| d.kind() == BIND_PAT)
            .and_then(|b| b.child_tokens().find(|t| t.kind() == IDENT));
    }
    n.child_tokens()
        .find(|t| t.kind() == IDENT || t.kind() == SELF_TYPE_KW)
}

/// The visibility of an item node.
pub fn visibility(n: &SyntaxNode) -> Vis {
    match n.child(VISIBILITY) {
        None => Vis::Private,
        Some(v) if v.text().contains("pkg") => Vis::Package,
        Some(_) => Vis::Pub,
    }
}

/// Source text with runs of whitespace collapsed, for item paths.
pub fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The header of an impl block as written: `Show for Money`, `[T] Stack[T]`.
pub fn impl_header(n: &SyntaxNode) -> String {
    let mut s = String::new();
    for e in n.children_with_tokens() {
        if e.kind() == ITEM_LIST {
            break;
        }
        if matches!(e.kind(), IMPL_KW | ATTRIBUTE | VISIBILITY) {
            continue;
        }
        match e {
            vow_syntax::SyntaxElement::Node(n) => s.push_str(&n.text()),
            vow_syntax::SyntaxElement::Token(t) => s.push_str(t.text()),
        }
    }
    compact(&s)
}

fn item_kind(k: SyntaxKind) -> Option<ItemKind> {
    Some(match k {
        FN => ItemKind::Fn,
        STRUCT => ItemKind::Struct,
        ENUM => ItemKind::Enum,
        INTERFACE => ItemKind::Interface,
        IMPL => ItemKind::Impl,
        TYPE_ALIAS => ItemKind::Alias,
        CONST | TOP_LEVEL_VAR => ItemKind::Const,
        TEST => ItemKind::Test,
        EXTERN_HANDLE => ItemKind::Handle,
        EXTERN_STRUCT => ItemKind::ExternStruct,
        EXTERN_ENUM => ItemKind::ExternEnum,
        _ => return None,
    })
}

/// The name of a test: its string literal's text.
pub fn test_name(n: &SyntaxNode) -> String {
    n.child(STRING)
        .map(|s| {
            let t = s.text();
            t.trim_matches('"').to_string()
        })
        .unwrap_or_default()
}

#[salsa::tracked]
pub fn file_items(db: &dyn Db, file: SourceFile) -> Arc<FileItems> {
    let parsed = parse_file(db, file);
    let root = parsed.root();
    let mut out = FileItems::default();
    let mut used: std::collections::HashMap<String, u32> = Default::default();
    let mut unique = |base: String| -> String {
        let n = used.entry(base.clone()).or_insert(0);
        *n += 1;
        if *n == 1 {
            base
        } else {
            format!("{base}#{n}")
        }
    };
    for node in root.children() {
        let k = node.kind();
        if k == IMPORT {
            out.imports.push(import_entry(&node));
            continue;
        }
        if k == EXTERN_BLOCK {
            if let Some(list) = node.child(ITEM_LIST) {
                for f in list.children_of(FN) {
                    let name = name_token(&f)
                        .map(|t| t.text().to_string())
                        .unwrap_or_default();
                    let path = unique(name.clone());
                    push(
                        db,
                        file,
                        &mut out,
                        &f,
                        ItemKind::ExternFn,
                        name,
                        path,
                        None,
                        Some(node.span().start),
                    );
                }
            }
            continue;
        }
        let Some(kind) = item_kind(k) else { continue };
        let name = match kind {
            ItemKind::Impl => impl_header(&node),
            ItemKind::Test => test_name(&node),
            ItemKind::Handle => node
                .child_tokens()
                .filter(|t| t.kind() == IDENT)
                .nth(1)
                .map(|t| t.text().to_string())
                .unwrap_or_default(),
            _ => name_token(&node)
                .map(|t| t.text().to_string())
                .unwrap_or_default(),
        };
        let path = match kind {
            ItemKind::Impl => unique(format!("impl {name}")),
            ItemKind::Test => unique(format!("test {name:?}")),
            _ => unique(name.clone()),
        };
        let id = push(
            db,
            file,
            &mut out,
            &node,
            kind,
            name,
            path.clone(),
            None,
            None,
        );
        if matches!(kind, ItemKind::Impl | ItemKind::Interface) {
            if let Some(list) = node.child(ITEM_LIST) {
                for m in list.children() {
                    let mk = match m.kind() {
                        FN => ItemKind::Method,
                        CONST => ItemKind::AssocConst,
                        _ => continue,
                    };
                    let mname = name_token(&m)
                        .map(|t| t.text().to_string())
                        .unwrap_or_default();
                    let mpath = unique(format!("{path}::{mname}"));
                    push(db, file, &mut out, &m, mk, mname, mpath, Some(id), None);
                }
            }
        }
    }
    Arc::new(out)
}

#[allow(clippy::too_many_arguments)]
fn push(
    db: &dyn Db,
    file: SourceFile,
    out: &mut FileItems,
    node: &SyntaxNode,
    kind: ItemKind,
    name: String,
    path: String,
    parent: Option<ItemId>,
    block_offset: Option<u32>,
) -> ItemId {
    let id = ItemId::new(db, file, path);
    let offset = node.span().start;
    let name_span = match kind {
        ItemKind::Impl | ItemKind::Test => node.first_token().map(|t| t.span()),
        ItemKind::Handle => node
            .child_tokens()
            .filter(|t| t.kind() == IDENT)
            .nth(1)
            .map(|t| t.span()),
        _ => name_token(node).map(|t| t.span()),
    }
    .unwrap_or_else(|| node.trimmed_span());
    out.items.push(ItemEntry {
        id,
        kind,
        name,
        vis: visibility(node),
        offset,
        name_span: Span::new(name_span.start - offset, name_span.end - offset),
        parent,
        green: node.green().clone(),
        block_offset,
    });
    id
}

fn import_entry(n: &SyntaxNode) -> ImportEntry {
    let mut path = Vec::new();
    if let Some(p) = n.child(PATH) {
        for seg in p.children_of(PATH_SEGMENT) {
            if let Some(t) = seg.first_token() {
                path.push((t.text().to_string(), t.span()));
            }
        }
    }
    let mut alias = None;
    let mut seen_as = false;
    for t in n.child_tokens() {
        if t.kind() == AS_KW {
            seen_as = true;
        } else if seen_as && t.kind() == IDENT {
            alias = Some((t.text().to_string(), t.span()));
        }
    }
    let list = n.child(IMPORT_LIST).map(|l| {
        l.children_of(IMPORT_ITEM)
            .filter_map(|it| {
                let mut ids = it.child_tokens().filter(|t| t.kind() == IDENT);
                let first = ids.next()?;
                let alias = ids.next().map(|t| t.text().to_string());
                Some((first.text().to_string(), first.span(), alias))
            })
            .collect()
    });
    ImportEntry {
        span: n.trimmed_span(),
        path,
        alias,
        list,
    }
}

/// The syntax of one item, positioned at offset 0. Unchanged when only other
/// items of the file change, so queries over it are not re-run.
#[salsa::tracked]
pub fn item_syntax(db: &dyn Db, id: ItemId) -> Option<GreenNode> {
    let items = file_items(db, id.file(db));
    items.get(id).map(|e| e.green.clone())
}

/// The entry of an item. Changes whenever the file's items move, so body
/// queries should read [`item_syntax`] instead.
pub fn item_entry(db: &dyn Db, id: ItemId) -> Option<ItemEntry> {
    file_items(db, id.file(db)).get(id).cloned()
}

/// What other queries need to know about an item besides its syntax.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ItemInfo {
    pub kind: ItemKind,
    pub name: String,
    pub vis: Vis,
    pub parent: Option<ItemId>,
    pub name_span: Span,
}

#[salsa::tracked]
pub fn item_info(db: &dyn Db, id: ItemId) -> Option<ItemInfo> {
    let items = file_items(db, id.file(db));
    items.get(id).map(|e| ItemInfo {
        kind: e.kind,
        name: e.name.clone(),
        vis: e.vis,
        parent: e.parent,
        name_span: e.name_span,
    })
}

/// The items of an impl or interface, in order.
#[salsa::tracked]
pub fn item_children(db: &dyn Db, id: ItemId) -> Arc<Vec<ItemId>> {
    let items = file_items(db, id.file(db));
    Arc::new(items.children(id).map(|e| e.id).collect())
}

//! Rules about items as a whole: names, duplicates, `main`, impls against
//! their interfaces, attributes and foreign declarations.

use std::collections::HashMap;
use std::sync::Arc;

use vow_db::Db;
use vow_diag::{Diagnostic, Safety, Span};
use vow_hir::items::{item_entry, parse_file, ItemKind};
use vow_hir::modules::module_of;
use vow_hir::{Diag, ItemId, Loc};
use vow_syntax::{SyntaxKind::*, SyntaxNode};

use crate::infer::show;
use crate::lower::{
    adt_def, attributes, b, fn_sig, impl_def, info, interface_def, syntax, with_supers, ImplDef,
};
use crate::ty::{Effects, Ty};

/// C library functions available on every target (18.2).
const LIBC: &[&str] = &[
    "abs", "labs", "atoi", "atol", "strtol", "strtoul", "strtod", "malloc", "calloc", "realloc",
    "free", "memcpy", "memmove", "memset", "memcmp", "strlen", "strcmp", "strncmp", "strcpy",
    "strncpy", "strcat", "strchr", "strrchr", "strstr", "strdup", "puts", "printf", "fprintf",
    "sprintf", "snprintf", "putchar", "getchar", "fputs", "fgets", "fopen", "fclose", "fread",
    "fwrite", "fflush", "qsort", "bsearch", "rand", "srand", "time", "clock", "exit", "abort",
    "getenv", "system", "sqrt", "pow", "sin", "cos", "tan", "exp", "log", "floor", "ceil", "fabs",
    "toupper", "tolower", "isalpha", "isdigit", "isspace", "write", "read", "close", "open",
    "getpid", "sleep", "usleep", "div", "ldiv", "lldiv", "llabs", "atoll", "strtoll", "strtoull",
    "strtof", "fmod", "round", "trunc", "log10", "log2", "atan", "atan2", "asin", "acos", "sinh",
    "cosh", "tanh", "isupper", "islower", "isalnum", "ispunct", "isxdigit", "strerror", "perror",
    "remove", "rename", "fseek", "ftell", "rewind", "feof", "ferror", "fputc", "fgetc", "putc",
    "getc", "ungetc", "atexit", "getcwd", "chdir", "unlink", "rmdir", "mkdir", "access", "dup",
    "dup2", "pipe", "fork", "lseek", "isatty",
];

const ATTRIBUTES: &[&str] = &["discardable", "deprecated", "link", "c_name", "sendable"];

#[salsa::tracked]
pub fn item_rules(db: &dyn Db, id: ItemId) -> Arc<Vec<Diag>> {
    let mut r = Rules {
        db,
        id,
        out: Vec::new(),
    };
    if !vow_hir::items::is_std_path(id.file(db).path(db)) {
        r.run();
    }
    Arc::new(r.out)
}

struct Rules<'a> {
    db: &'a dyn Db,
    id: ItemId,
    out: Vec<Diag>,
}

impl Rules<'_> {
    fn loc(&self, span: Span) -> Loc {
        Loc::in_item(self.id.file(self.db), self.id, span)
    }

    /// The absolute spans of every use of the type `name` in this file,
    /// when renaming them all is safe: the type is private to the module,
    /// and every other token spelled `name` is in a type position.
    fn type_mentions(&self, name: &str, vis: vow_hir::items::Vis) -> Option<Vec<Span>> {
        if vis != vow_hir::items::Vis::Private {
            return None;
        }
        let file = self.id.file(self.db);
        let root = parse_file(self.db, file).root();
        let off = item_entry(self.db, self.id).map(|e| e.offset).unwrap_or(0);
        let it = info(self.db, self.id)?;
        let def = Span::new(off + it.name_span.start, off + it.name_span.end);
        let mut typed: Vec<Span> = Vec::new();
        for n in root.descendants() {
            if !matches!(
                n.kind(),
                PATH_TYPE | STRUCT_LIT | STRUCT_PAT | VARIANT_PAT | PATH_PAT
            ) {
                continue;
            }
            // A struct literal names its type with an expression path.
            let head = if n.kind() == STRUCT_LIT {
                n.children().next().filter(|c| c.kind() == PATH_EXPR)
            } else {
                None
            };
            if let Some(t) = head.and_then(|h| {
                h.child_tokens()
                    .find(|t| t.kind() == IDENT && t.text() == name)
            }) {
                if !typed.contains(&t.span()) {
                    typed.push(t.span());
                }
                continue;
            }
            let Some(path) = n.child(PATH) else { continue };
            let first = path.children_of(PATH_SEGMENT).next();
            if let Some(seg) = first {
                if let Some(t) = seg
                    .child_tokens()
                    .find(|t| t.kind() == IDENT && t.text() == name)
                {
                    if !typed.contains(&t.span()) {
                        typed.push(t.span());
                    }
                }
            }
        }
        let all = root
            .tokens()
            .filter(|t| t.kind() == IDENT && t.text() == name && t.span() != def)
            .count();
        (all == typed.len()).then_some(typed)
    }

    fn loc_of(&self, item: ItemId, span: Span) -> Loc {
        Loc::in_item(item.file(self.db), item, span)
    }

    fn run(&mut self) {
        let Some(it) = info(self.db, self.id) else {
            return;
        };
        let Some(n) = syntax(self.db, self.id) else {
            return;
        };
        self.attributes(&n, it.kind);
        match it.kind {
            ItemKind::Struct
            | ItemKind::Enum
            | ItemKind::Interface
            | ItemKind::Alias
            | ItemKind::Handle
            | ItemKind::ExternStruct
            | ItemKind::ExternEnum
                if it.name.starts_with(|c: char| c.is_ascii_lowercase()) =>
            {
                let fixed = crate::lower::upper_first(&it.name);
                let mut d = Diagnostic::error("E0201", self.loc(it.name_span), format!("type name `{}` must start with an uppercase letter", it.name))
                        .label(format!("write `{fixed}`"))
                        .note("types, interfaces and variants are written in UpperCamelCase; functions, variables and fields in snake_case (1.4)");
                d = match self.type_mentions(&it.name, it.vis) {
                    Some(spans) => {
                        let file = self.id.file(self.db);
                        let off = item_entry(self.db, self.id).map(|e| e.offset).unwrap_or(0);
                        let mut edits = vec![vow_diag::Edit {
                            loc: Loc::abs(
                                file,
                                Span::new(off + it.name_span.start, off + it.name_span.end),
                            ),
                            text: fixed.clone(),
                        }];
                        edits.extend(spans.into_iter().map(|sp| vow_diag::Edit {
                            loc: Loc::abs(file, sp),
                            text: fixed.clone(),
                        }));
                        d.fix(vow_diag::Fix {
                            message: format!("rename `{}` to `{fixed}` everywhere", it.name),
                            safety: Safety::Safe,
                            edits,
                        })
                    }
                    None => d.fix_edit(
                        Safety::Suggestion,
                        format!("rename to `{fixed}`"),
                        self.loc(it.name_span),
                        fixed.clone(),
                    ),
                };
                self.out.push(d);
            }
            ItemKind::Const if !is_upper_snake(&it.name) => {
                let fixed = upper_snake(&it.name);
                let d = Diagnostic::error(
                    "E0201",
                    self.loc(it.name_span),
                    format!("constant `{}` must be written in upper snake case", it.name),
                )
                .label(format!("write `{fixed}`"))
                .note("constants are written in UPPER_SNAKE_CASE (6.7)");
                self.out.push(d);
            }
            _ => {}
        }
        match it.kind {
            ItemKind::Struct => self.structure(&n, &it.name),
            ItemKind::Enum => self.enumeration(&n, &it.name),
            ItemKind::Fn | ItemKind::Method | ItemKind::Test | ItemKind::ExternFn => {
                self.function(&n, &it.name, it.kind, it.parent)
            }
            ItemKind::Impl => {
                let methods = impl_def(self.db, self.id).methods.clone();
                self.duplicate_methods(&methods);
                self.implementation(&n)
            }
            ItemKind::Interface => {
                let methods = crate::lower::interface_def(self.db, self.id)
                    .methods
                    .clone();
                self.duplicate_methods(&methods);
            }
            ItemKind::Handle => self.handle(&n),
            ItemKind::Alias => self.alias(&n, &it.name),
            _ => {}
        }
    }

    fn attributes(&mut self, n: &SyntaxNode, kind: ItemKind) {
        for (name, span, _) in attributes(n) {
            if !ATTRIBUTES.contains(&name.as_str()) {
                let close = vow_diag::close_matches(&name, ATTRIBUTES.iter().copied());
                let mut d = Diagnostic::error(
                    "E0238",
                    self.loc(span),
                    format!("unknown attribute `@{name}`"),
                )
                .label("not an attribute")
                .note(format!(
                    "the attributes are {} (6.8)",
                    ATTRIBUTES
                        .iter()
                        .map(|a| format!("`@{a}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                if let Some(c) = close.first() {
                    d = d.fix_edit(
                        Safety::Suggestion,
                        format!("write `@{c}`"),
                        self.loc(span),
                        c.clone(),
                    );
                }
                self.out.push(d);
                continue;
            }
            let ok = match name.as_str() {
                "discardable" => {
                    matches!(kind, ItemKind::Fn | ItemKind::Method | ItemKind::ExternFn)
                }
                "c_name" => kind == ItemKind::ExternFn,
                "sendable" => kind == ItemKind::Handle,
                "link" => false,
                _ => true,
            };
            if !ok {
                let d = Diagnostic::error(
                    "E0238",
                    self.loc(span),
                    format!("`@{name}` cannot be used here"),
                )
                .label("misplaced attribute");
                self.out.push(d);
            }
        }
    }

    fn structure(&mut self, n: &SyntaxNode, name: &str) {
        let mut seen: Vec<(String, Span)> = Vec::new();
        if let Some(fl) = n.child(FIELD_LIST) {
            for f in fl.children_of(FIELD) {
                let Some(t) = f.child_tokens().find(|t| t.kind() == IDENT) else {
                    continue;
                };
                if let Some((_, first)) = seen.iter().find(|(s, _)| s == t.text()) {
                    let d = Diagnostic::error(
                        "E0210",
                        self.loc(t.span()),
                        format!("field `{}` is declared twice in `{name}`", t.text()),
                    )
                    .label("duplicate field")
                    .secondary(self.loc(*first), "first declared here");
                    self.out.push(d);
                } else {
                    seen.push((t.text().to_string(), t.span()));
                }
            }
        }
        // A struct that contains itself with no indirection (2.12).
        let def = adt_def(self.db, self.id);
        for f in &def.fields {
            if self.contains_directly(&f.ty, self.id, 0) {
                let span = info(self.db, self.id)
                    .map(|i| i.name_span)
                    .unwrap_or(Span::at(0));
                let d = Diagnostic::error(
                    "E0212",
                    self.loc(span),
                    format!(
                        "`{name}` contains itself through field `{}`, so it has no finite size",
                        f.name
                    ),
                )
                .label("infinitely sized")
                .secondary(self.loc(f.span), "contains the struct directly")
                .note(format!(
                    "hold the inner value in an option or a list, for example `{}: {name}?` (2.12)",
                    f.name
                ));
                self.out.push(d);
                break;
            }
        }
    }

    fn contains_directly(&self, t: &Ty, target: ItemId, depth: u32) -> bool {
        if depth > 8 {
            return false;
        }
        match t {
            Ty::Named(h, _) if *h == target => true,
            Ty::Named(h, _) => {
                if info(self.db, *h).map(|i| i.kind) == Some(ItemKind::Struct)
                    && !vow_hir::items::is_std_path(h.file(self.db).path(self.db))
                {
                    adt_def(self.db, *h)
                        .fields
                        .iter()
                        .any(|f| self.contains_directly(&f.ty, target, depth + 1))
                } else {
                    false
                }
            }
            Ty::Tuple(ts) => ts
                .iter()
                .any(|x| self.contains_directly(x, target, depth + 1)),
            _ => false,
        }
    }

    fn enumeration(&mut self, n: &SyntaxNode, name: &str) {
        let Some(vl) = n.child(VARIANT_LIST) else {
            return;
        };
        let variants: Vec<SyntaxNode> = vl.children_of(VARIANT).collect();
        if variants.is_empty() {
            let span = info(self.db, self.id)
                .map(|i| i.name_span)
                .unwrap_or(Span::at(0));
            let d = Diagnostic::error(
                "E0211",
                self.loc(span),
                format!("enum `{name}` has no variants"),
            )
            .label("empty enum")
            .note(
                "an enum needs at least one variant; for a type with no values use `Never` (3.6)",
            );
            self.out.push(d);
        }
        let mut seen: Vec<(String, Span)> = Vec::new();
        for v in variants {
            let Some(t) = v.child_tokens().find(|t| t.kind() == IDENT) else {
                continue;
            };
            if let Some((_, first)) = seen.iter().find(|(s, _)| s == t.text()) {
                let d = Diagnostic::error(
                    "E0210",
                    self.loc(t.span()),
                    format!("variant `{}` is declared twice in `{name}`", t.text()),
                )
                .label("duplicate variant")
                .secondary(self.loc(*first), "first declared here");
                self.out.push(d);
            } else {
                seen.push((t.text().to_string(), t.span()));
            }
        }
    }

    fn alias(&mut self, n: &SyntaxNode, name: &str) {
        let Some(target) = n.children().find(|c| crate::lower::is_type_node(c.kind())) else {
            return;
        };
        let params: Vec<String> = n
            .descendants()
            .filter(|d| d.kind() == GENERIC_PARAM)
            .filter_map(|g| g.first_token())
            .map(|t| t.text().to_string())
            .collect();
        // A path's first segment names something in this file; a type
        // parameter of the same name shadows the alias (2.14).
        if !params.iter().any(|p| p == name)
            && target
                .descendants()
                .filter(|d| d.kind() == PATH)
                .filter_map(|p| p.children().find(|c| c.kind() == PATH_SEGMENT))
                .any(|s| s.first_token().is_some_and(|t| t.text() == name))
        {
            let span = info(self.db, self.id)
                .map(|i| i.name_span)
                .unwrap_or(Span::at(0));
            let d = Diagnostic::error("E0212", self.loc(span), format!("type alias `{name}` refers to itself"))
                .label("recursive alias")
                .note("an alias is another name for an existing type (2.13); declare a struct or enum for a recursive type");
            self.out.push(d);
            return;
        }
        // Through other aliases: `type Tree = [Forest]`, `type Forest = [Tree]`.
        if let Some(path) = alias_cycle(self.db, self.id) {
            let span = info(self.db, self.id)
                .map(|i| i.name_span)
                .unwrap_or(Span::at(0));
            let d = Diagnostic::error("E0212", self.loc(span), format!("type alias `{name}` refers to itself through {}", path.join(" and ")))
                .label("recursive alias")
                .note("an alias is another name for an existing type (2.14); declare a struct or enum for a recursive type");
            self.out.push(d);
        }
    }

    fn function(&mut self, n: &SyntaxNode, name: &str, kind: ItemKind, parent: Option<ItemId>) {
        // Duplicate parameters.
        let sig = fn_sig(self.db, self.id).sig.clone();
        let mut seen: Vec<(String, Span)> = Vec::new();
        for p in &sig.params {
            if p.pattern || p.name.is_empty() {
                continue;
            }
            if let Some((_, first)) = seen.iter().find(|(s, _)| *s == p.name) {
                let d = Diagnostic::error(
                    "E0213",
                    self.loc(p.name_span),
                    format!("parameter `{}` is declared twice", p.name),
                )
                .label("duplicate parameter")
                .secondary(self.loc(*first), "first declared here");
                self.out.push(d);
            } else {
                seen.push((p.name.clone(), p.name_span));
            }
        }
        // `self` outside an impl or interface.
        if parent.is_none() {
            if let Some(sp) = n.child(PARAM_LIST).and_then(|p| p.child(SELF_PARAM)) {
                let d = Diagnostic::error("E0214", self.loc(sp.trimmed_span()), format!("`{name}` takes `self` but is not inside an `impl` or `interface`"))
                    .label("`self` outside an impl")
                    .note("methods are declared in `impl Type { ... }` (6.5); give a free function an ordinary parameter instead");
                self.out.push(d);
            }
        }
        if kind == ItemKind::Fn && name == "main" && parent.is_none() && self.is_entry() {
            if !sig.params.is_empty() {
                let span = n
                    .child(PARAM_LIST)
                    .map(|p| p.trimmed_span())
                    .unwrap_or(Span::at(0));
                let d = Diagnostic::error("E0221", self.loc(span), "`main` takes no parameters")
                    .label("parameters not allowed")
                    .note("command-line arguments come from `env.args()` (6.9, 15.12)")
                    .fix_edit(
                        Safety::Suggestion,
                        "remove the parameters",
                        self.loc(span),
                        "()",
                    );
                self.out.push(d);
            }
            let bi = b(self.db);
            let ok = sig.ret.is_unit()
                || sig.ret.has_error()
                || matches!(&sig.ret, Ty::Named(h, a) if Some(*h) == bi.result && a.first().is_some_and(|t| t.is_unit()));
            if !ok {
                let span = n
                    .child(RET_TYPE)
                    .map(|r| r.trimmed_span())
                    .unwrap_or(Span::at(0));
                let rs = show(self.db, &bi, &sig.ret);
                let d = Diagnostic::error("E0324", self.loc(span), format!("`main` cannot return `{rs}`"))
                    .label("invalid return type")
                    .note("`main` returns `()` or `Result[(), E]`; the exit code is 0, or 1 after an `Err` (6.9). Print the value instead of returning it")
                    .fix_edit(Safety::Suggestion, "return `()`", self.loc(Span::new(n.child(PARAM_LIST).map(|p| p.trimmed_span().end).unwrap_or(span.start), span.end)), "");
                self.out.push(d);
            }
        }
        if kind == ItemKind::ExternFn {
            self.extern_fn(n, name, &sig);
        }
    }

    fn is_entry(&self) -> bool {
        let ws = vow_db::Workspace::get(self.db);
        module_of(self.db, self.id.file(self.db)).is_some_and(|m| ws.entry(self.db) == Some(m))
    }

    fn extern_fn(&mut self, n: &SyntaxNode, name: &str, sig: &crate::lower::FnSig) {
        let bi = b(self.db);
        let ffi = Effects::of("ffi").unwrap_or_default();
        if !sig.effects.contains(ffi) {
            let at = n
                .child(RET_TYPE)
                .map(|r| r.trimmed_span().end)
                .or_else(|| n.child(PARAM_LIST).map(|p| p.trimmed_span().end))
                .unwrap_or(0);
            let (span, text) = match sig.effects_span {
                Some(s) => (
                    s,
                    format!("uses {}", sig.effects.union(ffi).names().join(", ")),
                ),
                None => (Span::at(at), " uses ffi".to_string()),
            };
            let d = Diagnostic::error(
                "E0403",
                self.loc(
                    info(self.db, self.id)
                        .map(|i| i.name_span)
                        .unwrap_or(Span::at(0)),
                ),
                format!("extern function `{name}` must declare `uses ffi`"),
            )
            .label("missing `uses ffi`")
            .note("every call into C is an `ffi` effect (18.2)")
            .fix_edit(Safety::Safe, "add `uses ffi`", self.loc(span), text);
            self.out.push(d);
        }
        // Parameter and return types must be C types (18.3).
        let pl = n.child(PARAM_LIST);
        for (i, p) in sig.params.iter().enumerate() {
            if !c_type(self.db, &bi, &p.ty) {
                let span = pl
                    .as_ref()
                    .and_then(|pl| pl.children_of(PARAM).nth(i))
                    .and_then(|pn| pn.children().find(|c| crate::lower::is_type_node(c.kind())))
                    .map(|t| t.trimmed_span())
                    .unwrap_or(p.span);
                let ts = show(self.db, &bi, &p.ty);
                let mut d = Diagnostic::error("E1001", self.loc(span), format!("`{ts}` cannot cross the C boundary"))
                    .label("not a C type")
                    .note("extern signatures use the `ffi` types (18.3): integers, floats, `ffi.Ptr`, `ffi.CStr`, `ffi.Buf` and `ffi.FnPtr`");
                if Some(&p.ty) == bi.str_.map(|s| Ty::named(s, vec![])).as_ref() {
                    d = d.fix_edit(
                        Safety::Suggestion,
                        "use `ffi.CStr`",
                        self.loc(span),
                        "ffi.CStr",
                    );
                }
                self.out.push(d);
            }
        }
        if !sig.ret.is_unit() && !c_type(self.db, &bi, &sig.ret) {
            let span = n
                .child(RET_TYPE)
                .and_then(|r| r.children().next())
                .map(|t| t.trimmed_span())
                .unwrap_or(Span::at(0));
            let ts = show(self.db, &bi, &sig.ret);
            let d = Diagnostic::error(
                "E1001",
                self.loc(span),
                format!("`{ts}` cannot cross the C boundary"),
            )
            .label("not a C type");
            self.out.push(d);
        }
        // A library for the symbol (18.8).
        let c_name = attributes(n)
            .into_iter()
            .find(|a| a.0 == "c_name")
            .and_then(|a| {
                a.2.descendants()
                    .find(|d| d.kind() == STRING)
                    .map(|s| s.text().trim().trim_matches('"').to_string())
            })
            .unwrap_or_else(|| name.to_string());
        if !LIBC.contains(&c_name.as_str()) && !self.block_has_link() {
            let span = info(self.db, self.id)
                .map(|i| i.name_span)
                .unwrap_or(Span::at(0));
            let d = Diagnostic::error("E1004", self.loc(span), format!("`{c_name}` is not in the C standard library, and its `extern` block names no library"))
                .label("no library to link")
                .note("name the library that defines it on the block, `@link(\"name\")`, or in the manifest's `[native] libs` (18.8)");
            self.out.push(d);
        }
    }

    fn block_has_link(&self) -> bool {
        let Some(e) = item_entry(self.db, self.id) else {
            return false;
        };
        let Some(off) = e.block_offset else {
            return false;
        };
        let root = parse_file(self.db, self.id.file(self.db)).root();
        let block = root
            .children()
            .find(|c| c.kind() == EXTERN_BLOCK && c.span().start == off);
        block.is_some_and(|b| attributes(&b).iter().any(|a| a.0 == "link"))
    }

    fn handle(&mut self, n: &SyntaxNode) {
        // `extern handle Name = ffi.Ptr release f` (18.6).
        let idents: Vec<_> = n.child_tokens().filter(|t| t.kind() == IDENT).collect();
        let Some(rel_kw) = idents.iter().position(|t| t.text() == "release") else {
            return;
        };
        let Some(f) = idents.get(rel_kw + 1) else {
            return;
        };
        let names = crate::lower::Names::new(self.db, self.id.file(self.db));
        let bi = b(self.db);
        let ok = match names.lookup(f.text()) {
            Some(vow_hir::Def::Item(fid)) => {
                let s = fn_sig(self.db, fid).sig.clone();
                let ptr = bi
                    .ffi
                    .iter()
                    .find(|x| x.0 == "Ptr")
                    .map(|x| Ty::named(x.1, vec![]));
                s.params.len() == 1
                    && Some(&s.params[0].ty) == ptr.as_ref()
                    && s.ret.is_unit()
                    && s.self_param.is_none()
            }
            _ => false,
        };
        if !ok {
            let d = Diagnostic::error("E1003", self.loc(f.span()), format!("the release function `{}` must have the signature `fn(ffi.Ptr) uses ffi`", f.text()))
                .label("wrong release function")
                .note("when the last copy of a handle goes away, its release function is called with the pointer alone (18.6)");
            self.out.push(d);
        }
    }

    /// E0216: two methods with one name in an `impl` or interface.
    fn duplicate_methods(&mut self, methods: &[(String, ItemId)]) {
        for (k, (name, m)) in methods.iter().enumerate() {
            let Some((_, first)) = methods[..k].iter().find(|(n, _)| n == name) else {
                continue;
            };
            let span = info(self.db, *m)
                .map(|i| i.name_span)
                .unwrap_or(Span::at(0));
            let first_span = info(self.db, *first)
                .map(|i| i.name_span)
                .unwrap_or(Span::at(0));
            let d = Diagnostic::error("E0216", self.loc_of(*m, span), format!("method `{name}` is defined twice"))
                .label("second definition")
                .secondary(self.loc_of(*first, first_span), "first definition")
                .note("Vow has no overloading (6.1): rename one of them, or remove the one you do not need");
            self.out.push(d);
        }
    }

    /// Checks this impl against the impls before it for the same type: an
    /// inherent method defined twice (E0216, 6.5) and two implementations of
    /// one interface that can apply to the same type (E0232, 7.4).
    fn earlier_impls(&mut self) {
        let d = impl_def(self.db, self.id);
        let idx = crate::interfaces::impl_index(self.db, vow_db::Workspace::get(self.db));
        let bi = b(self.db);
        // Impls that could apply to the same types: those with the same head
        // item, and those whose self type has none (a tuple, a function or a
        // type parameter), in program order before this one.
        let Some(&me) = idx.pos.get(&salsa::plumbing::AsId::as_id(&self.id)) else {
            return;
        };
        let rank = |x: &ItemId| {
            idx.pos
                .get(&salsa::plumbing::AsId::as_id(x))
                .copied()
                .unwrap_or(usize::MAX)
        };
        let my_iface = d.iface.as_ref().map(|i| i.0);
        let by_iface = my_iface.and_then(|i| idx.by_iface.get(&salsa::plumbing::AsId::as_id(&i)));
        let receiver_count = match &d.self_ty {
            Ty::Named(head, _) => idx.for_head(*head).len() + idx.other.len(),
            Ty::Param(..) => me,
            _ => idx.other.len(),
        };
        let candidates = if let Some(group) = by_iface.filter(|g| g.len() <= receiver_count) {
            group.iter().copied().take_while(|x| rank(x) < me).collect()
        } else {
            let mut candidates: Vec<ItemId> = match &d.self_ty {
                Ty::Named(head, _) => idx
                    .for_head(*head)
                    .iter()
                    .chain(idx.other.iter())
                    .copied()
                    .filter(|x| rank(x) < me)
                    .collect(),
                Ty::Param(..) => idx.seq[..me].to_vec(),
                _ => idx.other.iter().copied().filter(|x| rank(x) < me).collect(),
            };
            // Only impls of the same interface, or two inherent impls, can
            // conflict.
            candidates.retain(|x| impl_def(self.db, *x).iface.as_ref().map(|i| i.0) == my_iface);
            candidates.sort_by_key(rank);
            candidates
        };
        for other in candidates {
            let o = impl_def(self.db, other);
            // The self type and the interface's arguments must all be equal
            // under one choice of both impls' type arguments.
            let whole = |t: &ImplDef| {
                let mut xs = vec![t.self_ty.clone()];
                if let Some((_, args)) = &t.iface {
                    xs.extend(args.iter().cloned());
                }
                Ty::Tuple(xs.into())
            };
            let same_iface_shape = match (&d.iface, &o.iface) {
                (Some((a, aa)), Some((b_, ba))) => a == b_ && aa.len() == ba.len(),
                _ => false,
            };
            let unified = if same_iface_shape {
                overlap(&whole(o.as_ref()), other, &whole(d.as_ref()), self.id)
            } else {
                overlap(&o.self_ty, other, &d.self_ty, self.id)
            };
            let Some(s) = unified else {
                continue;
            };
            // Bounds a concrete type cannot meet leave the impls disjoint.
            if !self.bounds_satisfiable(&[(other, o.as_ref()), (self.id, d.as_ref())], &s) {
                continue;
            }
            let header = Span::new(0, d.self_span.end);
            let other_header = Span::new(0, o.self_span.end);
            match (&d.iface, &o.iface) {
                (None, None) => {
                    for (name, m) in &d.methods {
                        let Some((_, first)) = o.methods.iter().find(|(n, _)| n == name) else {
                            continue;
                        };
                        let span = info(self.db, *m)
                            .map(|i| i.name_span)
                            .unwrap_or(Span::at(0));
                        let fspan = info(self.db, *first)
                            .map(|i| i.name_span)
                            .unwrap_or(Span::at(0));
                        let e = Diagnostic::error("E0216", self.loc_of(*m, span), format!("method `{name}` is defined twice"))
                            .label("second definition")
                            .secondary(self.loc_of(*first, fspan), "first definition, in another `impl` block")
                            .note("a type's methods share one namespace across all its `impl` blocks, and Vow has no overloading (6.5); rename one of them");
                        self.out.push(e);
                    }
                }
                (Some((a, _)), Some(_)) if same_iface_shape => {
                    let iname = bi.display_name(self.db, *a);
                    let tname = show(self.db, &bi, &d.self_ty);
                    let e = Diagnostic::error("E0232", self.loc(header), format!("`{iname}` is already implemented for `{tname}`"))
                        .label("conflicting implementation")
                        .secondary(self.loc_of(other, other_header), "an implementation that also applies")
                        .note("at most one implementation of an interface may apply to any type (7.4); remove one, or make their types disjoint");
                    self.out.push(e);
                    return;
                }
                _ => {}
            }
        }
    }

    /// Whether every interface bound of the impls in `defs` can hold under
    /// the unifier `s`. A bound on a parameter that stays generic can; one
    /// whose parameter became a concrete type holds only if that type
    /// implements the interface (7.4).
    fn bounds_satisfiable(&self, defs: &[(ItemId, &ImplDef)], s: &Bindings) -> bool {
        let owners: Vec<ItemId> = defs.iter().map(|(id, _)| *id).collect();
        let bi = b(self.db);
        let env = crate::interfaces::Env {
            db: self.db,
            b: &bi,
            params: &[],
            preds: &[],
            eqs: &[],
        };
        defs.iter().all(|(id, d)| {
            d.generics.params.iter().enumerate().all(|(k, gp)| {
                let t = apply(&Ty::Param(*id, k as u32, gp.name.clone()), &owners, s);
                let mut generic = false;
                t.walk(&mut |x| generic |= matches!(x, Ty::Param(..) | Ty::Var(_) | Ty::Error));
                generic
                    || gp.bounds.iter().all(|bd| match bd {
                        crate::lower::Bound::Iface { iface, .. } => {
                            env.missing(&t, *iface, 0).is_none()
                        }
                        crate::lower::Bound::Fn(_) => true,
                    })
            })
        })
    }

    fn implementation(&mut self, n: &SyntaxNode) {
        let d = impl_def(self.db, self.id);
        let here = package_of(self.db, self.id);
        let bi = b(self.db);
        let head_here = match &d.self_ty {
            Ty::Named(h, _) => package_of(self.db, *h) == here,
            _ => false,
        };
        let Some((iface, inputs)) = d.iface.clone() else {
            // `impl Type { ... }` adds functions to a struct, enum or alias
            // declared in the same package (6.5).
            // An alias declared here may name a type declared elsewhere.
            let alias_here = || {
                let names = crate::lower::Names::new(self.db, self.id.file(self.db));
                n.children()
                    .find(|c| crate::lower::is_type_node(c.kind()))
                    .and_then(|t| t.descendants().find(|d| d.kind() == PATH))
                    .and_then(|p| p.children().find(|c| c.kind() == PATH_SEGMENT))
                    .and_then(|s| s.first_token())
                    .and_then(|t| match names.lookup(t.text()) {
                        Some(vow_hir::modules::Def::Item(i)) => Some(i),
                        _ => None,
                    })
                    .is_some_and(|i| {
                        info(self.db, i).is_some_and(|x| x.kind == ItemKind::Alias)
                            && package_of(self.db, i) == here
                    })
            };
            if !head_here && !d.self_ty.has_error() && !alias_here() {
                let tname = show(self.db, &bi, &d.self_ty);
                let e = Diagnostic::error("E0232", self.loc(Span::new(0, d.self_span.end)), format!("`impl {tname}` must be in the package that declares `{tname}`"))
                    .label("type declared elsewhere")
                    .note("an `impl Type` block belongs with the struct, enum or alias it extends (6.5); declare a function that takes the value, or an interface and implement it");
                self.out.push(e);
            } else {
                self.earlier_impls();
            }
            return;
        };
        let iname = bi.display_name(self.db, iface);
        let tname = show(self.db, &bi, &d.self_ty);
        let header = Span::new(0, d.self_span.end);
        // `Send` is derived only, and std interfaces on std types belong
        // to the standard library (7.4).
        let self_std = match &d.self_ty {
            Ty::Named(h, _) => vow_hir::items::is_std_path(h.file(self.db).path(self.db)),
            Ty::Tuple(_) | Ty::Fn(_) => true,
            _ => false,
        };
        let iface_std = vow_hir::items::is_std_path(iface.file(self.db).path(self.db));
        if Some(iface) == bi.send || (self_std && iface_std) {
            let why = if Some(iface) == bi.send {
                "`Send` is derived by the compiler and cannot be implemented by hand (7.7)"
                    .to_string()
            } else {
                format!("an implementation must be in the package that declares the interface or the type, and both `{iname}` and `{tname}` belong to the standard library (7.4)")
            };
            let e = Diagnostic::error(
                "E0232",
                self.loc(header),
                format!("`{tname}` cannot implement `{iname}` here"),
            )
            .label("orphan implementation")
            .note(why);
            self.out.push(e);
            return;
        }
        // The orphan rule: the interface or the type is declared in this
        // package (7.4). Standard library pairs and `Send` were reported above.
        let iface_here = package_of(self.db, iface) == here;
        if !iface_here && !head_here && here.is_some() && !d.self_ty.has_error() {
            let e = Diagnostic::error("E0232", self.loc(Span::new(0, d.self_span.end)), format!("`{tname}` cannot implement `{iname}` here"))
                .label("orphan implementation")
                .note(format!("an implementation must be in the package that declares the interface or the type, and neither `{iname}` nor `{tname}` is declared in this package (7.4)"));
            self.out.push(e);
            return;
        }
        self.earlier_impls();
        // Every super-interface must be implemented too (7.3).
        let env = crate::interfaces::Env {
            db: self.db,
            b: &bi,
            params: &d.generics.params,
            preds: &d.generics.preds,
            eqs: &d.generics.eqs,
        };
        for (s, args) in crate::interfaces::direct_super_args(self.db, iface, &inputs, &d.self_ty) {
            if !env.implements_with_args(&d.self_ty, s, &args) {
                let sname = bi.display_name(self.db, s);
                let e = Diagnostic::error("E0307", self.loc(header), format!("`{tname}` implements `{iname}`, which requires `{sname}`, but `{tname}` does not implement `{sname}`"))
                    .label(format!("needs `impl {sname} for {tname}`"))
                    .note(format!("`{iname}` extends `{sname}`, so every implementer of `{iname}` must implement `{sname}` as well (7.3)"));
                self.out.push(e);
            }
        }
        let idef = interface_def(self.db, iface);
        // Associated types.
        for a in &idef.assoc {
            if !d.assoc.iter().any(|(n, _)| &**n == a) {
                let e = Diagnostic::error("E0234", self.loc(header), format!("the implementation of `{iname}` for `{tname}` does not define `type {a}`"))
                    .label(format!("missing `type {a}`"))
                    .note(format!("`{iname}` declares the associated type `{a}`, which each implementation fixes (7.6)"));
                let e = match n.child(ITEM_LIST).and_then(|l| l.token(L_BRACE)) {
                    Some(lb) => e.fix_edit(
                        Safety::Suggestion,
                        format!("add `type {a} = ...`"),
                        self.loc(Span::at(lb.span().end)),
                        format!("\n    type {a} = todo\n"),
                    ),
                    None => e,
                };
                self.out.push(e);
                return;
            }
        }
        self.assoc_rules(n, iface, &iname, d.as_ref());
        // Required methods.
        let mut missing = Vec::new();
        for (name, m) in &idef.methods {
            let ms = fn_sig(self.db, *m).sig.clone();
            if !ms.default && !d.methods.iter().any(|(n, _)| n == name) {
                missing.push(name.clone());
            }
        }
        if Some(iface) == bi.show
            && !d
                .methods
                .iter()
                .any(|(n, _)| n == "show" || n == "write_to")
        {
            missing.push("show".into());
        }
        if !missing.is_empty() {
            let list = missing
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let sigs: Vec<String> = missing
                .iter()
                .filter_map(|m| idef.methods.iter().find(|(n, _)| n == m))
                .filter_map(|(_, mid)| syntax(self.db, *mid).map(|s| s.text().trim().to_string()))
                .collect();
            let mut e = Diagnostic::error(
                "E0217",
                self.loc(header),
                format!("the implementation of `{iname}` for `{tname}` is missing {list}"),
            )
            .label("missing methods")
            .note(format!("`{iname}` requires: {}", sigs.join("; ")));
            if let Some(rb) = n.child(ITEM_LIST).and_then(|l| l.token(R_BRACE)) {
                let text: String = sigs
                    .iter()
                    .map(|s| format!("    {s} {{\n        todo()\n    }}\n"))
                    .collect();
                e = e.fix_edit(
                    Safety::Suggestion,
                    "add the missing methods",
                    self.loc(Span::at(rb.span().start)),
                    text,
                );
            }
            self.out.push(e);
        }
        // Each method against the interface's declaration.
        for (name, m) in &d.methods {
            let Some(im) = with_supers(self.db, iface)
                .iter()
                .find_map(|i| crate::interfaces::iface_method(self.db, *i, name))
            else {
                let mspan = info(self.db, *m)
                    .map(|i| i.name_span)
                    .unwrap_or(Span::at(0));
                let e = Diagnostic::error(
                    "E0219",
                    self.loc_of(*m, mspan),
                    format!("`{name}` is not a method of `{iname}`"),
                )
                .label("not in the interface")
                .note(format!(
                    "move it to a separate `impl {tname} {{ ... }}` block"
                ));
                self.out.push(e);
                continue;
            };
            let iargs = d.iface.as_ref().map(|x| x.1.clone()).unwrap_or_default();
            self.compare_method(*m, im, &d.self_ty, &iargs, &iname, &d.assoc);
        }
    }

    /// Associated types of an implementation against the interface (7.6):
    /// each is declared by the interface, defined once, and meets the
    /// bounds and `where` equalities the interface puts on it.
    fn assoc_rules(
        &mut self,
        n: &SyntaxNode,
        iface: ItemId,
        iname: &str,
        d: &crate::lower::ImplDef,
    ) {
        let bi = b(self.db);
        let supers = with_supers(self.db, iface);
        let declared: Vec<String> = supers
            .iter()
            .flat_map(|i| crate::lower::interface_assoc_names(self.db, *i))
            .collect();
        let mut spans: Vec<(String, Span)> = Vec::new();
        if let Some(list) = n.child(ITEM_LIST) {
            for a in list.children_of(ASSOC_TYPE) {
                let Some(tok) = a.child_tokens().find(|t| t.kind() == IDENT) else {
                    continue;
                };
                let name = tok.text().to_string();
                let ty_span = a
                    .children()
                    .find(|c| crate::lower::is_type_node(c.kind()))
                    .map(|c| c.trimmed_span())
                    .unwrap_or(tok.span());
                if let Some((_, first)) = spans.iter().find(|(x, _)| *x == name) {
                    let e = Diagnostic::error(
                        "E0202",
                        self.loc(tok.span()),
                        format!("`type {name}` is defined twice in this implementation"),
                    )
                    .label("second definition")
                    .secondary(self.loc(*first), "first definition")
                    .note("an implementation fixes each associated type once (7.6)");
                    self.out.push(e);
                    continue;
                }
                if !declared.contains(&name) {
                    let mut e = Diagnostic::error(
                        "E0235",
                        self.loc(tok.span()),
                        format!("`{iname}` has no associated type `{name}`"),
                    )
                    .label("not in the interface")
                    .note(format!(
                        "an implementation defines exactly the associated types its interface declares (7.6); `{iname}` declares {}",
                        if declared.is_empty() {
                            "none".to_string()
                        } else {
                            declared
                                .iter()
                                .map(|x| format!("`{x}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        }
                    ));
                    if let Some(c) =
                        vow_diag::close_matches(&name, declared.iter().map(String::as_str)).first()
                    {
                        e = e.fix_edit(
                            Safety::Suggestion,
                            format!("write `{c}`"),
                            self.loc(tok.span()),
                            c.clone(),
                        );
                    }
                    self.out.push(e);
                }
                spans.push((name, ty_span));
            }
        }
        let env = crate::interfaces::Env {
            db: self.db,
            b: &bi,
            params: &d.generics.params,
            preds: &d.generics.preds,
            eqs: &d.generics.eqs,
        };
        let iargs = d.iface.as_ref().map(|x| x.1.clone()).unwrap_or_default();
        let norm = |t: &Ty| -> Ty {
            let t = t.subst(&|o, i| {
                if i == u32::MAX {
                    Some(d.self_ty.clone())
                } else if o == iface {
                    iargs.get(i as usize).cloned()
                } else {
                    None
                }
            });
            norm_assoc(&env, &t, &d.self_ty, &d.assoc)
        };
        for i in &supers {
            for decl in crate::lower::interface_assoc_decls(self.db, *i).iter() {
                let Some((_, t)) = d.assoc.iter().find(|(x, _)| **x == decl.name) else {
                    continue;
                };
                if t.has_unknowns() {
                    continue;
                }
                let at = spans
                    .iter()
                    .find(|(x, _)| *x == decl.name)
                    .map(|(_, s)| *s)
                    .unwrap_or(Span::new(0, d.self_span.end));
                let shown = show(self.db, &bi, t);
                let mut checks: Vec<(Ty, ItemId, Vec<Ty>)> = Vec::new();
                for bd in &decl.bounds {
                    match bd {
                        crate::lower::Bound::Iface {
                            iface: bif, args, ..
                        } => {
                            checks.push((t.clone(), *bif, args.iter().map(&norm).collect()));
                        }
                        crate::lower::Bound::Fn(f) => {
                            // A function bound: the chosen type must be a
                            // function of that shape, with effects it allows.
                            let want = Ty::Fn(std::sync::Arc::new(crate::ty::FnTy {
                                star: false,
                                ..(**f).clone()
                            }));
                            let fits = match t {
                                Ty::Fn(g) => {
                                    g.params.len() == f.params.len()
                                        && g.params
                                            .iter()
                                            .zip(f.params.iter())
                                            .all(|(a, b)| a.ty == norm(&b.ty) && a.inout == b.inout)
                                        && g.ret == norm(&f.ret)
                                        && (f.star || g.effects.minus(f.effects).is_empty())
                                }
                                _ => false,
                            };
                            if !fits && !t.has_unknowns() {
                                let ws = show(self.db, &bi, &want);
                                let e = Diagnostic::error(
                                    "E0307",
                                    self.loc(at),
                                    format!("`{shown}` is not a `{ws}`, which `{iname}` requires of `type {}`", decl.name),
                                )
                                .label(format!("`type {} = {shown}`", decl.name))
                                .note(format!("`{iname}` bounds its associated type `{}` by a function type, and every implementation's choice must be such a function (7.6)", decl.name));
                                self.out.push(e);
                            }
                        }
                    }
                }
                for (pt, bd) in &decl.preds {
                    if let crate::lower::Bound::Iface {
                        iface: bif, args, ..
                    } = bd
                    {
                        checks.push((norm(pt), *bif, args.iter().map(&norm).collect()));
                    }
                }
                for (ct, bif, bargs) in checks {
                    if ct.has_unknowns() || contains_assoc(&ct) {
                        continue;
                    }
                    if !env.implements_with_args(&ct, bif, &bargs) {
                        let bname = if bargs.is_empty() {
                            bi.display_name(self.db, bif)
                        } else {
                            let a: Vec<String> =
                                bargs.iter().map(|x| show(self.db, &bi, x)).collect();
                            format!("{}[{}]", bi.display_name(self.db, bif), a.join(", "))
                        };
                        let cs = show(self.db, &bi, &ct);
                        let e = Diagnostic::error(
                            "E0307",
                            self.loc(at),
                            format!("`{cs}` does not implement `{bname}`, which `{iname}` requires of `type {}`", decl.name),
                        )
                        .label(format!("`type {} = {shown}`", decl.name))
                        .note(format!("`{iname}` declares a bound on its associated type `{}`, and every implementation's choice must meet it (7.6)", decl.name));
                        self.out.push(e);
                    }
                }
                for (l, r) in &decl.eqs {
                    let (l, r) = (norm(l), norm(r));
                    if l.has_unknowns()
                        || r.has_unknowns()
                        || contains_assoc(&l)
                        || contains_assoc(&r)
                    {
                        continue;
                    }
                    if l != r {
                        let (ls, rs) = (show(self.db, &bi, &l), show(self.db, &bi, &r));
                        let e = Diagnostic::error(
                            "E0301",
                            self.loc(at),
                            format!("`{iname}` requires these types to be equal, but they are `{ls}` and `{rs}`"),
                        )
                        .label(format!("`type {} = {shown}`", decl.name))
                        .note(format!("the `where` clause on `type {}` in `{iname}` must hold for every implementation (7.6)", decl.name));
                        self.out.push(e);
                    }
                }
            }
        }
    }

    fn compare_method(
        &mut self,
        m: ItemId,
        im: ItemId,
        self_ty: &Ty,
        iargs: &[Ty],
        iname: &str,
        assoc: &[(Arc<str>, Ty)],
    ) {
        let bi = b(self.db);
        let ms = fn_sig(self.db, m).sig.clone();
        let is = fn_sig(self.db, im).sig.clone();
        let name = info(self.db, m).map(|i| i.name).unwrap_or_default();
        let mspan = info(self.db, m).map(|i| i.name_span).unwrap_or(Span::at(0));
        let msyn = syntax(self.db, m);
        let iface_of = info(self.db, im).and_then(|i| i.parent);
        // Substitute Self and associated types in the interface signature.
        let fix = |t: &Ty| -> Ty {
            // `Self`, and the interface's own parameters: `T` in `From[T]`.
            let t = t.subst(&|o, i| {
                if Some(o) != iface_of {
                    None
                } else if i == u32::MAX {
                    Some(self_ty.clone())
                } else {
                    iargs.get(i as usize).cloned()
                }
            });
            resolve_assoc(&t, self_ty, assoc)
        };
        let mut problems = Vec::new();
        if ms.params.len() != is.params.len() {
            problems.push(format!(
                "it takes {} parameter{}, the interface's takes {}",
                ms.params.len(),
                if ms.params.len() == 1 { "" } else { "s" },
                is.params.len()
            ));
        } else {
            for (a, b2) in ms.params.iter().zip(is.params.iter()) {
                let want = fix(&b2.ty);
                if !same_shape(&a.ty, &want) {
                    problems.push(format!(
                        "parameter `{}` is `{}`, the interface says `{}`",
                        a.name,
                        show(self.db, &bi, &a.ty),
                        show(self.db, &bi, &want)
                    ));
                }
                if a.inout != b2.inout {
                    problems.push(format!("parameter `{}` differs in `inout`", a.name));
                }
            }
        }
        let want_ret = fix(&is.ret);
        if !same_shape(&ms.ret, &want_ret) {
            problems.push(format!(
                "it returns `{}`, the interface's returns `{}`",
                show(self.db, &bi, &ms.ret),
                show(self.db, &bi, &want_ret)
            ));
        }
        if ms.self_param.is_some() != is.self_param.is_some() {
            problems.push("one takes `self` and the other does not".into());
        } else if ms.self_param != is.self_param {
            problems.push("they differ in `inout self`".into());
        }
        if !problems.is_empty() {
            let span = msyn
                .as_ref()
                .and_then(|s| {
                    s.child(RET_TYPE)
                        .filter(|_| problems[0].starts_with("it returns"))
                        .map(|r| r.trimmed_span())
                })
                .unwrap_or(mspan);
            let sig_text = syntax(self.db, im)
                .map(|s| s.text().trim().to_string())
                .unwrap_or_default();
            let mut e = Diagnostic::error(
                "E0218",
                self.loc_of(m, span),
                format!(
                    "`{name}` does not match its declaration in `{iname}`: {}",
                    problems.join("; ")
                ),
            )
            .label("signature differs")
            .note(format!("the interface declares `{sig_text}`"));
            if problems.len() == 1 && problems[0].starts_with("it returns") {
                if let Some(r) = msyn
                    .as_ref()
                    .and_then(|s| s.child(RET_TYPE))
                    .and_then(|r| r.children().next())
                {
                    e = e.fix_edit(
                        Safety::Suggestion,
                        format!("return `{}`", show(self.db, &bi, &want_ret)),
                        self.loc_of(m, r.trimmed_span()),
                        show(self.db, &bi, &want_ret),
                    );
                }
            }
            self.out.push(e);
        }
        // Effects (8.6): an implementation may not do more than declared.
        if !is.star {
            let extra = ms.effects.minus(is.effects);
            if !extra.is_empty() {
                let span = ms.effects_span.unwrap_or(mspan);
                let e = Diagnostic::error("E0408", self.loc_of(m, span), format!("`{name}` uses {}, which `{iname}.{name}` does not declare", extra.list()))
                    .label("more effects than the interface allows")
                    .note("callers through the interface rely on its declared effects (8.6); declare the effect on the interface method, or do the work elsewhere");
                self.out.push(e);
            }
        }
        // Contracts (9.4): an implementation may not add preconditions.
        if let Some(s) = &msyn {
            for c in s.children_of(CONTRACT) {
                if c.token(REQUIRES_KW).is_some() {
                    let e = Diagnostic::error("E0704", self.loc_of(m, c.trimmed_span()), format!("the implementation of `{iname}.{name}` cannot add a `requires` clause"))
                        .label("added precondition")
                        .note("callers through the interface only know the interface's preconditions (9.4); check the condition in the body instead");
                    self.out.push(e);
                }
            }
        }
    }
}

/// Whether `t` may appear in an extern signature (18.3).
fn c_type(db: &dyn Db, bi: &crate::builtins::Builtins, t: &Ty) -> bool {
    match t {
        Ty::Error => true,
        Ty::Named(h, _) => {
            bi.is_ffi(*h)
                || bi.int_kind(*h).is_some()
                || bi.is_float(*h)
                || info(db, *h).is_some_and(|i| {
                    matches!(
                        i.kind,
                        ItemKind::Handle | ItemKind::ExternStruct | ItemKind::ExternEnum
                    )
                })
        }
        _ => false,
    }
}

fn resolve_assoc(t: &Ty, self_ty: &Ty, assoc: &[(Arc<str>, Ty)]) -> Ty {
    match t {
        Ty::Assoc(base, _, name, _) if &**base == self_ty => assoc
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, t)| t.clone())
            .unwrap_or(Ty::Error),
        Ty::Named(h, a) => Ty::Named(
            *h,
            a.iter().map(|x| resolve_assoc(x, self_ty, assoc)).collect(),
        ),
        Ty::Tuple(a) => Ty::Tuple(a.iter().map(|x| resolve_assoc(x, self_ty, assoc)).collect()),
        _ => t.clone(),
    }
}

/// `t` with associated types of `self_ty` and of concrete types resolved.
fn norm_assoc(env: &crate::interfaces::Env, t: &Ty, self_ty: &Ty, assoc: &[(Arc<str>, Ty)]) -> Ty {
    match t {
        Ty::Assoc(base, i, name, args) => {
            let base = norm_assoc(env, base, self_ty, assoc);
            if &base == self_ty {
                if let Some((_, t)) = assoc.iter().find(|(n, _)| n == name) {
                    return t.clone();
                }
            }
            env.projected_assoc(&base, *i, name, args, 0)
                .unwrap_or_else(|| Ty::Assoc(Arc::new(base), *i, name.clone(), args.clone()))
        }
        Ty::Named(h, a) => Ty::Named(
            *h,
            a.iter()
                .map(|x| norm_assoc(env, x, self_ty, assoc))
                .collect(),
        ),
        Ty::Tuple(a) => Ty::Tuple(
            a.iter()
                .map(|x| norm_assoc(env, x, self_ty, assoc))
                .collect(),
        ),
        _ => t.clone(),
    }
}

fn contains_assoc(t: &Ty) -> bool {
    let mut found = false;
    t.walk(&mut |x| {
        if matches!(x, Ty::Assoc(..)) {
            found = true;
        }
    });
    found
}

/// Equal types, treating unknown parts and type parameters leniently.
fn same_shape(a: &Ty, b: &Ty) -> bool {
    match (a, b) {
        (Ty::Error, _) | (_, Ty::Error) => true,
        (Ty::Param(..), Ty::Param(..)) => true,
        (Ty::Assoc(..), _) | (_, Ty::Assoc(..)) => true,
        (Ty::Named(x, xs), Ty::Named(y, ys)) => {
            x == y
                && xs.len() == ys.len()
                && xs.iter().zip(ys.iter()).all(|(p, q)| same_shape(p, q))
        }
        (Ty::Tuple(xs), Ty::Tuple(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(p, q)| same_shape(p, q))
        }
        // Function types match in their parameters, labels, `inout`
        // markers, result and effects, `uses *` included (2.11, 8.4).
        (Ty::Fn(f), Ty::Fn(g)) => {
            f.params.len() == g.params.len()
                && f.params.iter().zip(g.params.iter()).all(|(p, q)| {
                    p.inout == q.inout && p.label == q.label && same_shape(&p.ty, &q.ty)
                })
                && same_shape(&f.ret, &g.ret)
                && f.star == g.star
                && (f.star || f.effects == g.effects)
        }
        _ => a == b,
    }
}

/// `MAX_RETRIES`, `PI_2`: upper case letters, digits and single underscores.
fn is_upper_snake(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// `maxRetries` and `max_retries` both become `MAX_RETRIES`.
fn upper_snake(name: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if c.is_ascii_uppercase() && prev_lower {
            out.push('_');
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        out.push(c.to_ascii_uppercase());
    }
    out
}

/// Whether some type matches both `a` (written with the parameters of impl
/// `a_id`) and `b` (with those of `b_id`).
/// Whether some choice of type arguments for both impls makes `a` (written
/// with `a_id`'s parameters) and `b` (with `b_id`'s) the same type (7.4).
/// The parameters of both are unknowns of one shared substitution, so a
/// parameter used twice must stand for one type everywhere.
fn overlap(a: &Ty, a_id: ItemId, b: &Ty, b_id: ItemId) -> Option<Bindings> {
    let mut s = HashMap::new();
    unify(a, b, &[a_id, b_id], &mut s).then_some(s)
}

/// `t` with every bound parameter of `owners` replaced by what it stands for.
fn apply(t: &Ty, owners: &[ItemId], s: &Bindings) -> Ty {
    t.subst(&|o, i| {
        if owners.contains(&o) {
            s.get(&(o, i)).map(|x| apply(x, owners, s))
        } else {
            None
        }
    })
}

type Bindings = HashMap<(ItemId, u32), Ty>;

/// Follows the bindings of a parameter of `owners` to what it stands for.
fn walk(t: &Ty, owners: &[ItemId], s: &Bindings) -> Ty {
    let mut t = t.clone();
    while let Ty::Param(o, i, _) = &t {
        match s.get(&(*o, *i)) {
            Some(next) if owners.contains(o) => t = next.clone(),
            _ => break,
        }
    }
    t
}

/// Whether the unbound parameter `v` occurs in `t`.
fn occurs(v: (ItemId, u32), t: &Ty, owners: &[ItemId], s: &Bindings) -> bool {
    match walk(t, owners, s) {
        Ty::Param(o, i, _) => (o, i) == v,
        Ty::Named(_, xs) | Ty::Tuple(xs) => xs.iter().any(|x| occurs(v, x, owners, s)),
        Ty::Fn(f) => {
            f.params.iter().any(|p| occurs(v, &p.ty, owners, s)) || occurs(v, &f.ret, owners, s)
        }
        Ty::Any(_, bs) => bs.iter().any(|(_, x)| occurs(v, x, owners, s)),
        Ty::Assoc(x, _, _, args) => {
            occurs(v, &x, owners, s) || args.iter().any(|a| occurs(v, a, owners, s))
        }
        Ty::Var(_) | Ty::Error => false,
    }
}

fn unify(a: &Ty, b: &Ty, owners: &[ItemId], s: &mut Bindings) -> bool {
    let (a, b) = (walk(a, owners, s), walk(b, owners, s));
    let var = |t: &Ty| match t {
        Ty::Param(o, i, _) if owners.contains(o) => Some((*o, *i)),
        _ => None,
    };
    match (var(&a), var(&b)) {
        (Some(x), Some(y)) if x == y => return true,
        (Some(x), _) => {
            if occurs(x, &b, owners, s) {
                return false;
            }
            s.insert(x, b);
            return true;
        }
        (_, Some(y)) => {
            if occurs(y, &a, owners, s) {
                return false;
            }
            s.insert(y, a);
            return true;
        }
        _ => {}
    }
    match (&a, &b) {
        (Ty::Var(_) | Ty::Error, _) | (_, Ty::Var(_) | Ty::Error) => true,
        (Ty::Named(x, xs), Ty::Named(y, ys)) => {
            x == y
                && xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(p, q)| unify(p, q, owners, s))
        }
        (Ty::Tuple(xs), Ty::Tuple(ys)) => {
            xs.len() == ys.len()
                && xs
                    .iter()
                    .zip(ys.iter())
                    .all(|(p, q)| unify(p, q, owners, s))
        }
        (Ty::Fn(f), Ty::Fn(g)) => {
            f.params.len() == g.params.len()
                && f.params
                    .iter()
                    .zip(g.params.iter())
                    .all(|(p, q)| unify(&p.ty, &q.ty, owners, s))
                && unify(&f.ret, &g.ret, owners, s)
        }
        (Ty::Any(x, _), Ty::Any(y, _)) => x == y,
        _ => a == b,
    }
}

/// The other aliases through which alias `start` names itself, if it does:
/// each alias's target is searched for type names that resolve, in that
/// alias's own file, to another alias (2.14).
fn alias_cycle(db: &dyn Db, start: ItemId) -> Option<Vec<String>> {
    fn refs(db: &dyn Db, id: ItemId) -> Vec<ItemId> {
        let Some(node) = syntax(db, id) else {
            return Vec::new();
        };
        let Some(target) = node
            .children()
            .find(|c| crate::lower::is_type_node(c.kind()))
        else {
            return Vec::new();
        };
        let names = crate::lower::Names::new(db, id.file(db));
        // The alias's own type parameters shadow items of the same name.
        let params: Vec<String> = node
            .descendants()
            .filter(|d| d.kind() == GENERIC_PARAM)
            .filter_map(|g| g.first_token())
            .map(|t| t.text().to_string())
            .collect();
        target
            .descendants()
            .filter(|d| d.kind() == PATH)
            // Only a path's first segment names something in this file;
            // `geo.Matrix` names an item of module `geo`.
            .filter_map(|p| p.children().find(|c| c.kind() == PATH_SEGMENT))
            .filter_map(|s| s.first_token())
            .filter(|t| !params.iter().any(|p| p == t.text()))
            .filter_map(|t| match names.lookup(t.text()) {
                Some(vow_hir::modules::Def::Item(i)) => Some(i),
                _ => None,
            })
            .filter(|i| info(db, *i).is_some_and(|x| x.kind == ItemKind::Alias))
            .collect()
    }
    let mut stack: Vec<(ItemId, Vec<ItemId>)> = refs(db, start)
        .into_iter()
        .filter(|i| *i != start)
        .map(|i| (i, vec![i]))
        .collect();
    let mut seen: Vec<ItemId> = Vec::new();
    while let Some((id, path)) = stack.pop() {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        for next in refs(db, id) {
            if next == start {
                return Some(
                    path.iter()
                        .filter_map(|i| info(db, *i).map(|x| format!("`{}`", x.name)))
                        .collect(),
                );
            }
            let mut p = path.clone();
            p.push(next);
            stack.push((next, p));
        }
    }
    None
}

/// The package that declares `id`, or `None` for the standard library.
fn package_of(db: &dyn Db, id: ItemId) -> Option<u32> {
    let file = id.file(db);
    if vow_hir::items::is_std_path(file.path(db)) {
        return None;
    }
    let m = module_of(db, file)?;
    let ws = vow_db::Workspace::get(db);
    Some(ws.modules(db)[m as usize].package)
}

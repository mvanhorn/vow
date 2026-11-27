//! Building the workspace from files on disk: the program's modules, its
//! packages and their manifests (11.2, 12.1), and the standard library.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use vow_db::{Database, Durability, Module, Package, SourceFile, Workspace};
use vow_diag::{close_matches, Diagnostic, Safety, Span};

use crate::{Diag, Loc};

/// The effects of 8.1, in their canonical order.
pub const EFFECTS: [&str; 9] = [
    "io", "fs", "net", "clock", "rand", "env", "proc", "task", "ffi",
];

/// The result of loading: what to check, and problems found while loading.
pub struct Loaded {
    pub workspace: Workspace,
    /// Diagnostics from manifests and the file system.
    pub diagnostics: Vec<Diag>,
    /// The directory paths are shown relative to.
    pub root: PathBuf,
}

/// A problem that stops loading: a path that does not exist.
#[derive(Debug)]
pub struct LoadError(pub String);

struct Loader<'a> {
    db: &'a mut Database,
    root: PathBuf,
    modules: Vec<Module>,
    packages: Vec<Package>,
    diagnostics: Vec<Diag>,
    /// Package directories already loaded, to their package index.
    loaded: BTreeMap<PathBuf, u32>,
}

/// Loads the standard library and the program at `path`: a `.vow` file, a
/// directory holding `main.vow`, or a package directory holding `vow.toml`.
pub fn load(db: &mut Database, path: &Path) -> Result<Loaded, LoadError> {
    let meta = std::fs::metadata(path)
        .map_err(|e| LoadError(format!("cannot read {}: {e}", path.display())))?;
    let (root, kind) = if meta.is_dir() {
        if path.join("vow.toml").is_file() {
            (path.to_path_buf(), Kind::Package)
        } else if path.join("main.vow").is_file() {
            (path.to_path_buf(), Kind::Dir)
        } else {
            return Err(LoadError(format!(
                "{} holds neither vow.toml nor main.vow",
                path.display()
            )));
        }
    } else {
        // `main.vow` has the empty path as its parent.
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        (parent.to_path_buf(), Kind::File)
    };
    let mut l = Loader {
        db,
        root: root.clone(),
        modules: Vec::new(),
        packages: Vec::new(),
        diagnostics: Vec::new(),
        loaded: BTreeMap::new(),
    };
    l.load_std();
    let entry = match kind {
        Kind::Package => {
            let p = l.load_package(&root);
            l.find(p, "main")
        }
        Kind::Dir => {
            let p = l.add_package("main".into());
            l.load_sources(p, &root);
            l.find(p, "main")
        }
        Kind::File => {
            let p = l.add_package("main".into());
            l.load_sources(p, &root);
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            l.find(p, &stem)
        }
    };
    let ws = Workspace::builder(l.modules, l.packages, entry)
        .durability(Durability::LOW)
        .new(&*l.db);
    Ok(Loaded {
        workspace: ws,
        diagnostics: l.diagnostics,
        root,
    })
}

#[derive(Clone, Copy)]
enum Kind {
    Package,
    Dir,
    File,
}

impl Loader<'_> {
    fn find(&self, package: u32, name: &str) -> Option<u32> {
        self.modules
            .iter()
            .position(|m| m.package == package && m.name == name)
            .map(|i| i as u32)
    }

    fn add_package(&mut self, name: String) -> u32 {
        self.packages.push(Package {
            name,
            ..Package::default()
        });
        (self.packages.len() - 1) as u32
    }

    fn load_std(&mut self) {
        let p = self.add_package("std".into());
        self.packages[p as usize].is_std = true;
        for (name, text) in crate::std_files() {
            let file = SourceFile::builder(format!("<std>/{name}.vow"), text.to_string())
                .durability(Durability::HIGH)
                .new(&*self.db);
            self.modules.push(Module {
                name: name.to_string(),
                file,
                package: p,
            });
        }
    }

    fn display_path(&self, path: &Path) -> String {
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        rel.to_string_lossy().replace('\\', "/")
    }

    fn source(&mut self, path: &Path) -> Option<SourceFile> {
        let text = std::fs::read_to_string(path).ok()?;
        let shown = self.display_path(path);
        Some(SourceFile::new(&*self.db, shown, text))
    }

    /// Adds every `.vow` file under `dir` as a module of `package`.
    fn load_sources(&mut self, package: u32, dir: &Path) {
        let mut files = Vec::new();
        collect(dir, &mut files);
        for f in files {
            let rel = f.strip_prefix(dir).unwrap_or(&f);
            let mut parts: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            if let Some(last) = parts.last_mut() {
                *last = last.trim_end_matches(".vow").to_string();
            }
            let Some(file) = self.source(&f) else {
                continue;
            };
            self.modules.push(Module {
                name: parts.join("."),
                file,
                package,
            });
        }
    }

    fn load_package(&mut self, dir: &Path) -> u32 {
        let key = dir.canonicalize().unwrap_or(dir.to_path_buf());
        if let Some(&p) = self.loaded.get(&key) {
            return p;
        }
        let p = self.add_package(String::new());
        self.loaded.insert(key, p);
        let manifest_path = dir.join("vow.toml");
        let Some(manifest) = self.source(&manifest_path) else {
            return p;
        };
        self.packages[p as usize].manifest = Some(manifest);
        let text = manifest.text(&*self.db).clone();
        let value: toml::Table = match text.parse() {
            Ok(v) => v,
            Err(e) => {
                let span = e
                    .span()
                    .map(|r| Span::new(r.start as u32, r.end as u32))
                    .unwrap_or(Span::at(0));
                self.diagnostics.push(Diagnostic::error(
                    "E0806",
                    Loc::abs(manifest, span),
                    format!("vow.toml is not valid TOML: {}", e.message()),
                ));
                return p;
            }
        };
        let find = |needle: &str| -> Span {
            match text.find(needle) {
                Some(i) => Span::new(i as u32, (i + needle.len()) as u32),
                None => Span::at(0),
            }
        };
        const TABLES: [&str; 7] = [
            "package",
            "dependencies",
            "dev-dependencies",
            "effects",
            "policy",
            "native",
            "test",
        ];
        for (k, _) in value.iter() {
            if !TABLES.contains(&k.as_str()) {
                let close = close_matches(k, TABLES);
                let mut d = Diagnostic::error(
                    "E0806",
                    Loc::abs(manifest, find(&format!("[{k}"))),
                    format!("unknown table `[{k}]` in vow.toml"),
                )
                .label("unknown table");
                if let Some(c) = close.first() {
                    d = d.note(format!("did you mean `[{c}]`?"));
                }
                self.diagnostics.push(d);
            }
        }
        if let Some(pkg) = value.get("package").and_then(|v| v.as_table()) {
            if let Some(n) = pkg.get("name").and_then(|v| v.as_str()) {
                self.packages[p as usize].name = n.to_string();
            }
            for k in pkg.keys() {
                if ![
                    "name",
                    "version",
                    "vow",
                    "description",
                    "license",
                    "authors",
                    "repository",
                ]
                .contains(&k.as_str())
                {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E0806",
                            Loc::abs(manifest, find(k)),
                            format!("unknown key `{k}` in `[package]`"),
                        )
                        .label("unknown key"),
                    );
                }
            }
        }
        // Sources first, so this package's modules come before its
        // dependencies' in the module list.
        self.load_sources(p, &dir.join("src"));
        if let Some(deps) = value.get("dependencies").and_then(|v| v.as_table()) {
            for (name, spec) in deps {
                let local = spec
                    .get("as")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| name.rsplit('/').next().unwrap_or(name).to_string());
                let Some(dep_path) = spec.get("path").and_then(|v| v.as_str()) else {
                    continue;
                };
                let dep_dir = dir.join(dep_path);
                if !dep_dir.join("vow.toml").is_file() {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E0806",
                            Loc::abs(manifest, find(dep_path)),
                            format!("dependency `{name}` has no vow.toml at `{dep_path}`"),
                        )
                        .label("no package here"),
                    );
                    continue;
                }
                let d = self.load_package(&dep_dir);
                self.packages[p as usize].deps.push((local, d));
            }
        }
        if let Some(eff) = value.get("effects").and_then(|v| v.as_table()) {
            if let Some(list) = eff.get("allow").and_then(|v| v.as_array()) {
                let names = self.effect_list(manifest, &text, list);
                self.packages[p as usize].effects_allow = Some(names);
            }
        }
        if let Some(pol) = value.get("policy").and_then(|v| v.as_table()) {
            for (dep_name, list) in pol {
                let Some(list) = list.as_array() else {
                    continue;
                };
                let names = self.effect_list(manifest, &text, list);
                let dep = self.packages[p as usize]
                    .deps
                    .iter()
                    .map(|(_, d)| *d)
                    .find(|d| self.packages[*d as usize].name == *dep_name);
                match dep {
                    Some(d) => self.packages[p as usize].policy.push((d, names)),
                    None => self.diagnostics.push(
                        Diagnostic::error(
                            "E0806",
                            Loc::abs(manifest, find(dep_name)),
                            format!("`[policy]` names `{dep_name}`, which is not a dependency"),
                        )
                        .label("not in [dependencies]"),
                    ),
                }
            }
        }
        p
    }

    fn effect_list(
        &mut self,
        manifest: SourceFile,
        text: &str,
        list: &[toml::Value],
    ) -> Vec<String> {
        let mut out = Vec::new();
        for v in list {
            let Some(e) = v.as_str() else { continue };
            if EFFECTS.contains(&e) {
                out.push(e.to_string());
            } else {
                // The string as written, in either TOML quote style, after
                // the `[effects]` table header when there is one.
                let from = text.find("[effects]").unwrap_or(0);
                let found = ['"', '\''].into_iter().find_map(|q| {
                    let needle = format!("{q}{e}{q}");
                    text[from..].find(&needle).map(|i| {
                        let i = from + i;
                        (q, Span::new(i as u32, (i + needle.len()) as u32))
                    })
                });
                let span = found.map_or(Span::at(0), |(_, s)| s);
                let close = close_matches(e, EFFECTS);
                let mut d = Diagnostic::error(
                    "E0802",
                    Loc::abs(manifest, span),
                    format!("unknown effect `{e}` in vow.toml"),
                )
                .label("not an effect")
                .note(format!("the effects are {}", EFFECTS.join(", ")));
                if let (Some(c), Some((q, _))) = (close.first(), found) {
                    d = d.fix_edit(
                        Safety::Safe,
                        format!("write `{c}`"),
                        Loc::abs(manifest, span),
                        format!("{q}{c}{q}"),
                    );
                }
                self.diagnostics.push(d);
            }
        }
        out
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            // Nested packages are loaded through their manifests.
            if !p.join("vow.toml").is_file() {
                collect(&p, out);
            }
        } else if p.extension().is_some_and(|e| e == "vow") {
            out.push(p);
        }
    }
}

/// The modules whose diagnostics a check reports: the entry module and every
/// module it reaches through imports, or every non-standard module when
/// there is no entry.
pub fn modules_to_check(db: &dyn vow_db::Db) -> Vec<u32> {
    let ws = Workspace::get(db);
    let mods = ws.modules(db);
    let pkgs = ws.packages(db);
    let user = |i: u32| !pkgs[mods[i as usize].package as usize].is_std;
    let Some(entry) = ws.entry(db) else {
        return (0..mods.len() as u32).filter(|&i| user(i)).collect();
    };
    let mut seen = vec![false; mods.len()];
    let mut order = Vec::new();
    let mut stack = vec![entry];
    while let Some(m) = stack.pop() {
        if seen[m as usize] {
            continue;
        }
        seen[m as usize] = true;
        order.push(m);
        let scope = crate::module_scope(db, mods[m as usize].file);
        for &(_, t) in scope.imported_modules.iter().rev() {
            if user(t) && !seen[t as usize] {
                stack.push(t);
            }
        }
    }
    order
}

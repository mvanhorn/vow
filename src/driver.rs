//! Loading modules, running the checker, and invoking the C compiler.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ast::Item;
use crate::check::{Checker, ModId};
use crate::diag::{Diagnostic, Diagnostics};
use crate::source::{SourceMap, Span};
use crate::types::Effects;

pub const STD_MODULES: &[(&str, &str)] = &[
    ("io", include_str!("../std/io.vow")),
    ("fs", include_str!("../std/fs.vow")),
    ("env", include_str!("../std/env.vow")),
    ("time", include_str!("../std/time.vow")),
    ("rand", include_str!("../std/rand.vow")),
    ("math", include_str!("../std/math.vow")),
    ("proc", include_str!("../std/proc.vow")),
    ("json", include_str!("../std/json.vow")),
];
pub const PRELUDE: &str = include_str!("../std/prelude.vow");

pub struct Loaded {
    pub sm: SourceMap,
    pub diags: Diagnostics,
    pub modules: Vec<(String, crate::ast::Module, bool, bool, Vec<(String, Span)>)>,
    pub comments: Vec<Vec<crate::lexer::Comment>>,
    pub next_id: u32,
    pub policy: Option<Effects>,
    pub root_dir: PathBuf,
}

/// Find vow.toml by walking up from `dir`.
pub fn find_manifest(dir: &Path) -> Option<PathBuf> {
    let mut d = Some(dir);
    while let Some(x) = d {
        let p = x.join("vow.toml");
        if p.exists() {
            return Some(p);
        }
        d = x.parent();
    }
    None
}

/// Minimal vow.toml reader: `name = "x"`, `effects = ["io", "fs"]`.
pub fn read_policy(path: &Path, diags: &mut Diagnostics, sm: &mut SourceMap) -> Option<Effects> {
    let text = std::fs::read_to_string(path).ok()?;
    let file = sm.add(path.to_path_buf(), path.display().to_string(), text.clone());
    let mut off = 0u32;
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("effects") {
            let rest = rest.trim_start().trim_start_matches('=').trim();
            let inner = rest.trim_start_matches('[').trim_end_matches(']');
            let mut eff = Effects::NONE;
            for item in inner.split(',') {
                let name = item.trim().trim_matches('"');
                if name.is_empty() {
                    continue;
                }
                match Effects::from_name(name) {
                    Some(e) => eff = eff.union(e),
                    None => {
                        let col = line.find(name).unwrap_or(0) as u32;
                        diags.push(
                            Diagnostic::error("E0802", Span::new(file, off + col, off + col + name.len() as u32), format!("unknown effect `{name}` in vow.toml"))
                                .help("effects are: io, fs, net, env, proc, time, rand, ffi"),
                        );
                    }
                }
            }
            return Some(eff);
        }
        off += line.len() as u32 + 1;
    }
    None
}

pub fn load(entry: &Path) -> Loaded {
    let mut sm = SourceMap::default();
    let mut diags = Diagnostics::default();
    let mut next_id = 0u32;
    let mut modules = Vec::new();
    let mut comments = Vec::new();
    let root_dir = entry.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    let root_dir = if root_dir.as_os_str().is_empty() { PathBuf::from(".") } else { root_dir };
    let policy = find_manifest(&root_dir.canonicalize().unwrap_or(root_dir.clone())).and_then(|m| read_policy(&m, &mut diags, &mut sm));

    // prelude
    let pf = sm.add(PathBuf::from("<std>/prelude.vow"), "<std>/prelude.vow".into(), PRELUDE.to_string());
    let (pm, pc) = crate::parser::parse_module(pf, PRELUDE, &mut diags, &mut next_id);
    modules.push(("prelude".to_string(), pm, true, true, vec![]));
    comments.push(pc);

    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut queue: Vec<(String, Option<PathBuf>, bool)> = Vec::new();
    // entry
    let text = match std::fs::read_to_string(entry) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", entry.display());
            std::process::exit(2);
        }
    };
    let display = entry.display().to_string();
    let ef = sm.add(entry.to_path_buf(), display, text.clone());
    let (em, ec) = crate::parser::parse_module(ef, &text, &mut diags, &mut next_id);
    let entry_name = entry.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "main".into());
    by_key.insert(format!("file:{}", entry.display()), 1);
    let imports = collect_imports(&em);
    modules.push((entry_name, em, false, false, imports.clone()));
    comments.push(ec);
    for (name, _) in imports {
        queue.push((name, None, false));
    }
    let mut i = 1;
    while i < modules.len() {
        let imps = modules[i].4.clone();
        for (path, span) in imps {
            let key_std = format!("std:{path}");
            let rel: PathBuf = path.split('.').collect::<Vec<_>>().join("/").into();
            let file_path = root_dir.join(rel.with_extension("vow"));
            let key_file = format!("file:{}", file_path.display());
            if by_key.contains_key(&key_std) || by_key.contains_key(&key_file) {
                continue;
            }
            if file_path.exists() {
                let text = std::fs::read_to_string(&file_path).unwrap_or_default();
                let f = sm.add(file_path.clone(), file_path.display().to_string(), text.clone());
                let (m, c) = crate::parser::parse_module(f, &text, &mut diags, &mut next_id);
                let imps = collect_imports(&m);
                let short = path.rsplit('.').next().unwrap().to_string();
                by_key.insert(key_file, modules.len());
                modules.push((short, m, false, false, imps));
                comments.push(c);
            } else if let Some((_, src)) = STD_MODULES.iter().find(|(n, _)| *n == path) {
                let disp = format!("<std>/{path}.vow");
                let f = sm.add(PathBuf::from(&disp), disp, src.to_string());
                let (m, c) = crate::parser::parse_module(f, src, &mut diags, &mut next_id);
                let imps = collect_imports(&m);
                by_key.insert(key_std, modules.len());
                modules.push((path.clone(), m, true, false, imps));
                comments.push(c);
            } else {
                let std_names: Vec<String> = STD_MODULES.iter().map(|(n, _)| n.to_string()).collect();
                let mut d = Diagnostic::error("E0803", span, format!("cannot find module `{path}`"))
                    .note(format!("looked for {} and the standard library", file_path.display()));
                if let Some(s) = crate::check::best_match(&path, &std_names) {
                    d = d.fix(format!("did you mean `{s}`?"), span, s);
                } else {
                    d = d.help(format!("standard modules: {}", std_names.join(", ")));
                }
                diags.push(d);
                by_key.insert(key_std, usize::MAX);
            }
        }
        i += 1;
    }
    let _ = queue;
    Loaded { sm, diags, modules, comments, next_id, policy, root_dir }
}

fn collect_imports(m: &crate::ast::Module) -> Vec<(String, Span)> {
    m.items
        .iter()
        .filter_map(|it| match it {
            Item::Import(i) => Some((i.path.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join("."), i.span)),
            _ => None,
        })
        .collect()
}

pub struct Checked<'a> {
    pub ck: Checker<'a>,
}

/// Build the checker over loaded modules and check everything.
pub fn check<'a>(sm: &'a SourceMap, diags: &'a mut Diagnostics, modules: Vec<(String, crate::ast::Module, bool, bool, Vec<(String, Span)>)>, next_id: u32, policy: Option<Effects>) -> Checker<'a> {
    let mut ck = Checker::new(sm, diags, next_id);
    let mut name_to_id: HashMap<String, ModId> = HashMap::new();
    let mut import_lists = Vec::new();
    for (name, ast, is_std, is_prelude, imps) in modules {
        let file = ast.file;
        let id = ck.add_module(name.clone(), file, ast, is_std, is_prelude);
        // full dotted path key for files is the short name; collisions are rare
        name_to_id.entry(name).or_insert(id);
        import_lists.push(imps);
    }
    ck.prelude = 0;
    // import cycle detection and wiring
    for (m, imps) in import_lists.iter().enumerate() {
        for (path, span) in imps {
            let short = path.rsplit('.').next().unwrap().to_string();
            if let Some(t) = name_to_id.get(&short) {
                if *t as usize == m {
                    ck.err(Diagnostic::error("E0804", *span, "a module cannot import itself"));
                    continue;
                }
                if ck.modules[m].imports.insert(short.clone(), *t).is_some() {
                    ck.err(Diagnostic::warning("W0004", *span, format!("`{short}` is imported twice")));
                }
            }
        }
    }
    // cycles among user modules
    let n = ck.modules.len();
    let mut state = vec![0u8; n];
    fn dfs(ck: &Checker, m: usize, state: &mut Vec<u8>, stack: &mut Vec<usize>) -> Option<Vec<usize>> {
        state[m] = 1;
        stack.push(m);
        let mut targets: Vec<usize> = ck.modules[m].imports.values().map(|v| *v as usize).collect();
        targets.sort();
        for t in targets {
            if state[t] == 1 {
                let pos = stack.iter().position(|x| *x == t).unwrap();
                let mut cyc = stack[pos..].to_vec();
                cyc.push(t);
                return Some(cyc);
            }
            if state[t] == 0 {
                if let Some(c) = dfs(ck, t, state, stack) {
                    return Some(c);
                }
            }
        }
        stack.pop();
        state[m] = 2;
        None
    }
    for m in 0..n {
        if state[m] == 0 {
            let mut stack = Vec::new();
            if let Some(cyc) = dfs(&ck, m, &mut state, &mut stack) {
                let names: Vec<String> = cyc.iter().map(|i| ck.modules[*i].name.clone()).collect();
                let file = ck.modules[cyc[0]].file;
                let span = ck.modules[cyc[0]]
                    .ast
                    .items
                    .iter()
                    .find_map(|it| match it {
                        Item::Import(i) => Some(i.span),
                        _ => None,
                    })
                    .unwrap_or(Span::new(file, 0, 0));
                ck.err(
                    Diagnostic::error("E0805", span, format!("import cycle: {}", names.join(" -> ")))
                        .help("move the shared definitions into a module that both can import"),
                );
                break;
            }
        }
    }
    ck.effect_policy = policy;
    ck.collect();
    ck.resolve_signatures();
    ck.check_bodies();
    ck
}

pub fn cache_dir() -> PathBuf {
    if let Ok(d) = std::env::var("VOW_CACHE") {
        return PathBuf::from(d);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".cache").join("vow")
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Compile C source to an executable, reusing a cached binary when the source is unchanged.
pub fn compile_c(c_src: &str, release: bool, out: Option<&Path>) -> Result<PathBuf, String> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create cache dir {}: {e}", dir.display()))?;
    let key = format!("{:016x}{}", fnv(c_src), if release { "r" } else { "d" });
    let bin = dir.join(format!("{key}.bin"));
    if !bin.exists() {
        let cfile = dir.join(format!("{key}.c"));
        std::fs::write(&cfile, c_src).map_err(|e| e.to_string())?;
        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
        let tmp_bin = dir.join(format!("{key}.{}.tmp", std::process::id()));
        let opt = if release { "-O2" } else { "-O0" };
        let output = Command::new(&cc)
            .args(["-std=gnu11", "-w", opt, "-fwrapv", "-o"])
            .arg(&tmp_bin)
            .arg(&cfile)
            .arg("-lm")
            .output()
            .map_err(|e| format!("cannot run C compiler `{cc}`: {e}. Install clang or gcc, or set CC."))?;
        if !output.status.success() {
            return Err(format!(
                "internal compiler error: the generated C did not compile (this is a Vow bug).\nC source kept at {}\n{}",
                cfile.display(),
                String::from_utf8_lossy(&output.stderr).lines().take(30).collect::<Vec<_>>().join("\n")
            ));
        }
        std::fs::rename(&tmp_bin, &bin).map_err(|e| e.to_string())?;
        if std::env::var("VOW_KEEP_C").is_err() {
            let _ = std::fs::remove_file(&cfile);
        }
    }
    if let Some(o) = out {
        std::fs::copy(&bin, o).map_err(|e| format!("cannot write {}: {e}", o.display()))?;
        return Ok(o.to_path_buf());
    }
    Ok(bin)
}

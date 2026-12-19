//! Embeds the standard library declaration files.

use std::fmt::Write;
use std::path::Path;

fn main() {
    let dir = Path::new("std");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".vow"))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let mut out = String::from("&[\n");
    for n in &names {
        let path = dir.join(n);
        println!("cargo:rerun-if-changed={}", path.display());
        let stem = n.trim_end_matches(".vow");
        writeln!(
            out,
            r#"    ({stem:?}, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", {:?}))),"#,
            format!("std/{n}")
        )
        .unwrap();
    }
    out.push(']');
    let dest = Path::new(&std::env::var("OUT_DIR").unwrap()).join("std_files.rs");
    std::fs::write(dest, out).unwrap();
}

//! The C header is the contract: every exported function must be declared in
//! `include/vow_platform.h`, and every function the header declares must be
//! exported.

use std::collections::BTreeSet;

fn exported() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    for entry in std::fs::read_dir(dir).unwrap() {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let mut pending = false;
        for line in text.lines() {
            let l = line.trim();
            if l == "#[no_mangle]" {
                pending = true;
                continue;
            }
            if pending && l.contains("fn ") {
                let after = &l[l.find("fn ").unwrap() + 3..];
                let name: String = after
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                names.insert(name);
                pending = false;
            }
        }
    }
    names
}

fn declared() -> BTreeSet<String> {
    let h = include_str!("../include/vow_platform.h");
    let mut names = BTreeSet::new();
    for line in h.lines() {
        let l = line.trim();
        if l.starts_with("typedef")
            || l.starts_with('#')
            || l.starts_with("/*")
            || l.starts_with('*')
        {
            continue;
        }
        if let Some(open) = l.find('(') {
            let head = &l[..open];
            if let Some(name) = head.split([' ', '*']).next_back() {
                if name.starts_with("vow_") {
                    names.insert(name.to_owned());
                }
            }
        }
    }
    names
}

#[test]
fn header_matches_exports() {
    let e = exported();
    let d = declared();
    assert!(e.len() > 100, "found {} exports", e.len());
    let missing: Vec<_> = e.difference(&d).collect();
    let extra: Vec<_> = d.difference(&e).collect();
    assert!(
        missing.is_empty(),
        "exported but not in the header: {missing:?}"
    );
    assert!(
        extra.is_empty(),
        "in the header but not exported: {extra:?}"
    );
}

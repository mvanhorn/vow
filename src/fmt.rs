//! Formatter and API summaries.

/// List public declarations with their doc comments.
pub fn api_summary(src: &str) -> String {
    let mut out = String::new();
    let mut doc: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut impl_header: Option<String> = None;
    for line in src.lines() {
        let t = line.trim();
        if let Some(c) = t.strip_prefix("//") {
            doc.push(c.trim().to_string());
            continue;
        }
        if depth == 0 && t.starts_with("impl") {
            impl_header = Some(t.trim_end_matches('{').trim().to_string());
            out.push_str(&format!("\n{}\n", impl_header.as_ref().unwrap()));
        }
        let is_decl = (depth == 0 || (depth == 1 && impl_header.is_some()))
            && (t.starts_with("pub ") || t.starts_with("extern") && t.contains(" pub fn "));
        if is_decl {
            let sig = t.trim_end_matches('{').trim().replace("pub ", "");
            let sig = if let Some(i) = sig.find("fn ") { if sig.starts_with("extern") { sig[i..].to_string() } else { sig } } else { sig };
            let indent = if depth == 1 { "    " } else { "" };
            for d in &doc {
                out.push_str(&format!("{indent}// {d}\n"));
            }
            out.push_str(&format!("{indent}{sig}\n"));
        }
        if !t.is_empty() {
            doc.clear();
        }
        for ch in t.chars() {
            match ch {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
        if depth == 0 {
            impl_header = None;
        }
    }
    out
}

pub fn cmd(files: &[String], check_only: bool) -> i32 {
    let _ = (files, check_only);
    eprintln!("vow fmt: not implemented yet");
    1
}

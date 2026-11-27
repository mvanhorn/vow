//! Formatter and API summaries.

/// List public declarations with their doc comments. Public structs and
/// enums are shown with their bodies; impl blocks only when they have
/// public members.
pub fn api_summary(src: &str) -> String {
    let mut out = String::new();
    let mut doc: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut in_impl = false;
    let mut pending_impl: Option<String> = None;
    let mut body_until: Option<i32> = None; // printing a pub struct/enum body
    for line in src.lines() {
        let t = line.trim();
        let delta = bracket_delta(t).0;
        if let Some(d) = body_until {
            depth += count_braces(t);
            if !t.starts_with("//") && !t.is_empty() {
                let ind = if depth <= d { "" } else { "    " };
                out.push_str(&format!("{ind}{t}\n"));
            }
            if depth <= d {
                body_until = None;
            }
            let _ = delta;
            continue;
        }
        if let Some(c) = t.strip_prefix("//") {
            doc.push(c.trim().to_string());
            continue;
        }
        if depth == 0 && t.starts_with("impl") {
            pending_impl = Some(t.trim_end_matches('{').trim().to_string());
            in_impl = true;
        }
        let is_decl = (depth == 0 || (depth == 1 && in_impl))
            && (t.starts_with("pub ") || t.starts_with("extern") && t.contains(" pub fn "));
        if is_decl {
            if depth == 1 {
                if let Some(h) = pending_impl.take() {
                    out.push_str(&format!("\n{h}\n"));
                }
            }
            let sig = t.trim_end_matches('{').trim().replace("pub ", "");
            let sig = if let Some(i) = sig.find("fn ") { if sig.starts_with("extern") { sig[i..].to_string() } else { sig } } else { sig };
            let indent = if depth == 1 { "    " } else { "" };
            if depth == 0 {
                out.push('\n');
            }
            for d in &doc {
                out.push_str(&format!("{indent}// {d}\n"));
            }
            let is_type = depth == 0 && (sig.starts_with("struct ") || sig.starts_with("enum ") || sig.starts_with("interface "));
            if is_type && t.ends_with('{') {
                out.push_str(&format!("{sig} {{\n"));
                body_until = Some(depth);
                depth += count_braces(t);
                doc.clear();
                continue;
            }
            out.push_str(&format!("{indent}{sig}\n"));
        }
        if !t.is_empty() {
            doc.clear();
        }
        depth += count_braces(t);
        if depth == 0 {
            in_impl = false;
            pending_impl = None;
        }
    }
    out.trim_start().to_string()
}

/// Net `{`/`}` count of a line, ignoring strings and comments.
fn count_braces(line: &str) -> i32 {
    let mut d = 0;
    let mut in_str = false;
    let mut esc = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '/' if chars.peek() == Some(&'/') => break,
            '{' => d += 1,
            '}' => d -= 1,
            _ => {}
        }
    }
    d
}

pub fn cmd(files: &[String], check_only: bool) -> i32 {
    let mut paths = Vec::new();
    if files.is_empty() {
        collect(std::path::Path::new("."), &mut paths);
    }
    for f in files {
        let p = std::path::PathBuf::from(f);
        if p.is_dir() {
            collect(&p, &mut paths);
        } else {
            paths.push(p);
        }
    }
    let mut unformatted = 0;
    for p in &paths {
        let Ok(src) = std::fs::read_to_string(p) else {
            eprintln!("vow fmt: cannot read {}", p.display());
            return 1;
        };
        let out = format_source(&src);
        if out != src {
            unformatted += 1;
            if check_only {
                println!("{}", p.display());
            } else if std::fs::write(p, &out).is_err() {
                eprintln!("vow fmt: cannot write {}", p.display());
                return 1;
            }
        }
    }
    if check_only && unformatted > 0 {
        eprintln!("{unformatted} file(s) need formatting; run `vow fmt`");
        return 1;
    }
    0
}

fn collect(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') || name == "target" {
            continue;
        }
        if p.is_dir() {
            collect(&p, out);
        } else if p.extension().is_some_and(|e| e == "vow") {
            out.push(p);
        }
    }
}

/// Canonical layout: 4-space indentation from bracket depth, single spaces
/// around binary operators and after commas and colons, no trailing
/// whitespace, at most one blank line in a row, none just inside braces,
/// and a final newline. Comments and string contents are left untouched.
pub fn format_source(src: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut depth: i32 = 0;
    for raw in src.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if lines.last().is_some_and(|l: &String| !l.is_empty() && !l.ends_with('{')) {
                lines.push(String::new());
            }
            continue;
        }
        let body = space_line(trimmed);
        let (opens, closes_first) = bracket_delta(&body);
        let lead_close = body.chars().take_while(|c| matches!(c, '}' | ']' | ')')).count() as i32;
        let _ = closes_first;
        let ind = (depth - lead_close).max(0);
        if body.starts_with('}') {
            while lines.last().is_some_and(|l| l.is_empty()) {
                lines.pop();
            }
        }
        let continuation = body.starts_with('.')
            || body.starts_with("&&")
            || body.starts_with("||")
            || body.starts_with("requires ")
            || body.starts_with("ensures ");
        let extra = if continuation { 1 } else { 0 };
        lines.push(format!("{}{}", "    ".repeat((ind + extra) as usize), body));
        depth = (depth + opens).max(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Net bracket depth change of a line, ignoring strings and comments.
fn bracket_delta(line: &str) -> (i32, bool) {
    let mut d = 0;
    let mut in_str = false;
    let mut esc = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '/' if chars.peek() == Some(&'/') => break,
            '{' | '[' | '(' => d += 1,
            '}' | ']' | ')' => d -= 1,
            _ => {}
        }
    }
    (d, false)
}

/// Normalize spacing on one line outside strings and comments.
fn space_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let push_op = |out: &mut String, op: &str| {
        while out.ends_with(' ') {
            out.pop();
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(op);
        out.push(' ');
    };
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '"' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    break;
                }
                i += 1;
            }
            i = (i + 1).min(chars.len());
            out.extend(&chars[start..i]);
            continue;
        }
        if c == '/' && next == Some('/') {
            let rest: String = chars[i..].iter().collect();
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(rest.trim_end());
            break;
        }
        if c == ' ' || c == '\t' {
            if !out.ends_with(' ') && !out.is_empty() {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        let three: String = chars[i..(i + 3).min(chars.len())].iter().collect();
        if three == "..=" {
            out.push_str("..=");
            i += 3;
            continue;
        }
        if matches!(two.as_str(), "==" | "!=" | "<=" | ">=" | "&&" | "||" | "+=" | "-=" | "*=" | "/=" | "%=" | "->" | "=>") {
            push_op(&mut out, &two);
            i += 2;
            while chars.get(i) == Some(&' ') {
                i += 1;
            }
            continue;
        }
        if two == ".." {
            out.push_str("..");
            i += 2;
            continue;
        }
        match c {
            ',' => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(',');
                if i + 1 < chars.len() && !matches!(next, Some(')' | ']' | '}')) {
                    out.push(' ');
                }
                i += 1;
                while chars.get(i) == Some(&' ') {
                    i += 1;
                }
                continue;
            }
            ':' => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(':');
                if i + 1 < chars.len() {
                    out.push(' ');
                }
                i += 1;
                while chars.get(i) == Some(&' ') {
                    i += 1;
                }
                continue;
            }
            '=' | '<' | '>' | '+' | '*' | '/' | '%' => {
                // `<`/`>` are only comparisons (generics use `[]`).
                push_op(&mut out, &c.to_string());
                i += 1;
                while chars.get(i) == Some(&' ') {
                    i += 1;
                }
                continue;
            }
            '-' => {
                // binary minus only after an operand
                let prev = out.trim_end().chars().last();
                let word: String = out.trim_end().chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
                let keyword = matches!(word.as_str(), "return" | "in" | "if" | "else" | "while" | "match" | "requires" | "ensures");
                let binary = !keyword && prev.is_some_and(|p| p.is_alphanumeric() || matches!(p, ')' | ']' | '_' | '"' | '}'));
                if binary {
                    push_op(&mut out, "-");
                    i += 1;
                    while chars.get(i) == Some(&' ') {
                        i += 1;
                    }
                } else {
                    out.push('-');
                    i += 1;
                }
                continue;
            }
            '{' => {
                if out.chars().last().is_some_and(|p| !matches!(p, ' ' | '(' | '[')) {
                    out.push(' ');
                }
                out.push('{');
                i += 1;
                continue;
            }
            '(' | '[' => {
                out.push(c);
                i += 1;
                while chars.get(i) == Some(&' ') {
                    i += 1;
                }
                continue;
            }
            ')' | ']' => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push(c);
                i += 1;
                continue;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::format_source;

    #[test]
    fn formats_and_is_idempotent() {
        let src = "fn  add(a:Int,b:Int)->Int{\n  a+b // sum\n}\n\n\n\nfn main() uses io {\n\n print(add(1 , -2))\n  return -1\n    let s = \"a,b:{1+2}\"\n   let r=0..10\n}\n";
        let want = "fn add(a: Int, b: Int) -> Int {\n    a + b // sum\n}\n\nfn main() uses io {\n    print(add(1, -2))\n    return -1\n    let s = \"a,b:{1+2}\"\n    let r = 0..10\n}\n";
        let got = format_source(src);
        assert_eq!(got, want);
        assert_eq!(format_source(&got), got);
    }
}

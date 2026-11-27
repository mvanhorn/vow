//! Long-form explanations for diagnostic codes.

pub fn explain(code: &str) -> Option<String> {
    let code = code.to_uppercase();
    if code == "LIST" {
        let mut out = String::new();
        for (c, title, _) in CODES {
            out.push_str(&format!("{c}  {title}\n"));
        }
        return Some(out);
    }
    CODES.iter().find(|(c, _, _)| *c == code).map(|(c, t, body)| format!("{c}: {t}\n\n{}", body.trim()))
}

const CODES: &[(&str, &str, &str)] = &[];

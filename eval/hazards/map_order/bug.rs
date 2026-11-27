use std::collections::HashMap;
fn main() {
    let mut m = HashMap::new();
    for w in ["pear", "apple", "fig", "kiwi", "plum", "lime", "date", "nut"] { m.insert(w, w.len()); }
    let out: Vec<&str> = m.keys().cloned().collect();
    println!("{}", out.join(","));
}

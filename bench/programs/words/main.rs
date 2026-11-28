use std::collections::HashMap;
fn main() {
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut s: i64 = 7;
    for _ in 0..1000000 {
        s = (s * 1103515245 + 12345) % 2147483648;
        *counts.entry(format!("w{}", s % 5000)).or_insert(0) += 1;
    }
    let (mut best, mut bestn) = (String::new(), 0);
    for (k, v) in &counts {
        if *v > bestn || (*v == bestn && *k < best) {
            best = k.clone();
            bestn = *v;
        }
    }
    println!("{} {} {}", counts.len(), best, bestn);
}

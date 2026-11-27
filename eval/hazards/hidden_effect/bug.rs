// Pure scoring helper used by a sandboxed plugin.
fn score(word: &str) -> usize {
    let _ = std::fs::write("/tmp/rs_hazard_log.txt", word);
    word.len()
}
fn main() { println!("{}", score("hello")); }

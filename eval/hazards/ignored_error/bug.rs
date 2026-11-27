fn parse_port(s: &str) -> Result<i64, String> { s.parse::<i64>().map_err(|e| e.to_string()) }
fn main() {
    parse_port("80x");
    println!("configured");
}

fn main() {
    let mut total: i64 = 9223372036854775000;
    for _ in 0..1000 { total += 1; }
    println!("{}", total);
}

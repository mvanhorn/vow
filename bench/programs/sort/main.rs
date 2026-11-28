fn main() {
    let mut xs: Vec<i64> = Vec::new();
    let mut s: i64 = 12345;
    for _ in 0..2000000 {
        s = (s * 1103515245 + 12345) % 2147483648;
        xs.push(s);
    }
    xs.sort();
    let mut acc = 0i64;
    for i in 0..xs.len() {
        if i % 1000 == 0 {
            acc = (acc + xs[i]) % 1000000007;
        }
    }
    println!("{}", acc);
}

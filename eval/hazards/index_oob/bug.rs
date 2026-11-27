fn main() {
    let xs = vec![1, 2, 3];
    let mut sum = 0;
    let mut i = 0;
    while i <= xs.len() { sum += xs[i]; i += 1; }
    println!("{}", sum);
}

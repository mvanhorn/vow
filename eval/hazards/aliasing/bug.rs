fn main() {
    let original = vec![1, 2, 3];
    let mut draft = original;
    draft[0] = 99;
    println!("{}", original[0]);
}

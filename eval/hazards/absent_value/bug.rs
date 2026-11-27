use std::collections::HashMap;
fn main() {
    let mut users = HashMap::new();
    users.insert("ann", 30i64);
    let age = users.get("bob");
    println!("{}", age + 1);
}

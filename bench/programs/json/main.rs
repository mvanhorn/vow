use serde_json::Value;
use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let mut total = 0i64;
    for _ in 0..32 {
        let rows: Value = serde_json::from_str(&input).unwrap();
        for row in rows.as_array().unwrap() {
            if row["active"].as_bool().unwrap() {
                total += row["id"].as_i64().unwrap();
                total += row["readings"][0].as_i64().unwrap();
                total += row["label"].as_str().unwrap().len() as i64;
            }
        }
    }
    println!("{total}");
}

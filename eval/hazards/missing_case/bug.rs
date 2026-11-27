enum Status { Active, Suspended, Closed }
fn fee(s: Status) -> i64 {
    match s {
        Status::Active => 0,
        Status::Suspended => 5,
    }
}
fn main() { println!("{}", fee(Status::Closed)); }

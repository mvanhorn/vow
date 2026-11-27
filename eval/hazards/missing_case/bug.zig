extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
const Status = enum { active, suspended, closed };
fn fee(s: Status) i64 {
    return switch (s) {
        .active => 0,
        .suspended => 5,
    };
}
pub fn main() void {
    _ = printf("%lld\n", fee(.closed));
}

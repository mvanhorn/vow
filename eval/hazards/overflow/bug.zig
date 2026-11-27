extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() void {
    var total: i64 = 9223372036854775000;
    var i: usize = 0;
    while (i < 1000) : (i += 1) total += 1;
    _ = printf("%lld\n", total);
}

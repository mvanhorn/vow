extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() void {
    const xs = [_]i64{ 1, 2, 3 };
    const s: []const i64 = &xs;
    var sum: i64 = 0;
    var i: usize = 0;
    while (i <= s.len) : (i += 1) sum += s[i];
    _ = printf("%lld\n", sum);
}

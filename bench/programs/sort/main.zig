const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() !void {
    const gpa = std.heap.c_allocator;
    const n = 2000000;
    const xs = try gpa.alloc(i64, n);
    defer gpa.free(xs);
    var s: i64 = 12345;
    for (xs) |*x| {
        s = @mod(s * 1103515245 + 12345, 2147483648);
        x.* = s;
    }
    std.mem.sort(i64, xs, {}, std.sort.asc(i64));
    var acc: i64 = 0;
    var i: usize = 0;
    while (i < n) : (i += 1000) acc = @mod(acc + xs[i], 1000000007);
    _ = printf("%lld\n", acc);
}

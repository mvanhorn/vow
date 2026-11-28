const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
const Tree = struct { l: ?*Tree, r: ?*Tree };
const gpa = std.heap.c_allocator;
fn make(d: i64) !*Tree {
    const t = try gpa.create(Tree);
    t.* = if (d == 0) .{ .l = null, .r = null } else .{ .l = try make(d - 1), .r = try make(d - 1) };
    return t;
}
fn check(t: *Tree) i64 {
    return if (t.l) |l| 1 + check(l) + check(t.r.?) else 1;
}
fn free(t: *Tree) void {
    if (t.l) |l| {
        free(l);
        free(t.r.?);
    }
    gpa.destroy(t);
}
pub fn main() !void {
    var total: i64 = 0;
    var i: usize = 0;
    while (i < 20) : (i += 1) {
        const t = try make(16);
        total += check(t);
        free(t);
    }
    _ = printf("%lld\n", total);
}

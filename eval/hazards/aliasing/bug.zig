const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() !void {
    const gpa = std.heap.c_allocator;
    var original: std.ArrayList(i64) = .empty;
    try original.appendSlice(gpa, &.{ 1, 2, 3 });
    var draft = original;
    draft.items[0] = 99;
    _ = printf("%lld\n", original.items[0]);
}

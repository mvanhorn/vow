const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() !void {
    var users: std.StringHashMapUnmanaged(i64) = .empty;
    try users.put(std.heap.c_allocator, "ann", 30);
    const age = users.get("bob");
    _ = printf("%lld\n", age + 1);
}

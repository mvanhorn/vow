const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() !void {
    const gpa = std.heap.c_allocator;
    var m: std.StringHashMapUnmanaged(usize) = .empty;
    for ([_][]const u8{ "pear", "apple", "fig", "kiwi", "plum", "lime", "date", "nut" }) |w| try m.put(gpa, w, w.len);
    var out: std.ArrayList(u8) = .empty;
    var it = m.keyIterator();
    while (it.next()) |k| {
        if (out.items.len > 0) try out.append(gpa, ',');
        try out.appendSlice(gpa, k.*);
    }
    try out.append(gpa, 0);
    _ = printf("%s\n", out.items.ptr);
}

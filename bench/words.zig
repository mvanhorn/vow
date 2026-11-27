const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() !void {
    const gpa = std.heap.c_allocator;
    var counts: std.StringHashMapUnmanaged(i64) = .empty;
    var s: i64 = 7;
    var i: usize = 0;
    while (i < 1000000) : (i += 1) {
        s = @mod(s * 1103515245 + 12345, 2147483648);
        var buf: [32]u8 = undefined;
        const w = try std.fmt.bufPrint(&buf, "w{d}", .{@mod(s, 5000)});
        const gop = try counts.getOrPut(gpa, w);
        if (!gop.found_existing) {
            gop.key_ptr.* = try gpa.dupe(u8, w);
            gop.value_ptr.* = 0;
        }
        gop.value_ptr.* += 1;
    }
    var best: []const u8 = "";
    var bestn: i64 = 0;
    var it = counts.iterator();
    while (it.next()) |e| {
        const v = e.value_ptr.*;
        if (v > bestn or (v == bestn and std.mem.order(u8, e.key_ptr.*, best) == .lt)) {
            best = e.key_ptr.*;
            bestn = v;
        }
    }
    var z: [32]u8 = undefined;
    @memcpy(z[0..best.len], best);
    z[best.len] = 0;
    _ = printf("%u %s %lld\n", counts.count(), @as([*:0]const u8, @ptrCast(&z)), bestn);
}

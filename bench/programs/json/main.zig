const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;

pub fn main(init: std.process.Init) !void {
    const alloc = std.heap.c_allocator;
    var buf: [8192]u8 = undefined;
    var stdin = std.Io.File.stdin().readerStreaming(init.io, &buf);
    const input = try stdin.interface.allocRemaining(alloc, .unlimited);
    defer alloc.free(input);
    var total: i64 = 0;
    for (0..32) |_| {
        const tree = try std.json.parseFromSlice(std.json.Value, alloc, input, .{});
        defer tree.deinit();
        for (tree.value.array.items) |item| {
            const row = item.object;
            if (row.get("active").?.bool) {
                total += row.get("id").?.integer;
                total += row.get("readings").?.array.items[0].integer;
                total += @intCast(row.get("label").?.string.len);
            }
        }
    }
    _ = printf("%lld\n", total);
}

const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;

pub fn main() !void {
    const allocator = std.heap.c_allocator;
    const labels = [_][]const u8{ "ready", "café", "busy", "東京" };
    var report: std.ArrayList(u8) = .empty;
    defer report.deinit(allocator);
    for (0..250000) |row| {
        var digits: [20]u8 = undefined;
        try report.appendSlice(allocator, try std.fmt.bufPrint(&digits, "{d}", .{row}));
        try report.appendSlice(allocator, ": ");
        try report.appendSlice(allocator, labels[row % 4]);
        try report.append(allocator, '\n');
    }
    var checksum: u64 = 0;
    for (report.items, 0..) |byte, i| {
        checksum += (i % 251 + 1) * @as(u64, byte);
    }
    _ = printf("%llu %llu\n", @as(c_ulonglong, report.items.len), @as(c_ulonglong, checksum));
}

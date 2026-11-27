const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
fn parsePort(s: []const u8) !i64 {
    return std.fmt.parseInt(i64, s, 10);
}
pub fn main() void {
    parsePort("80x");
    _ = printf("configured\n");
}

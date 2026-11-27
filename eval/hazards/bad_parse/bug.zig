const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() void {
    const qty = std.fmt.parseInt(i64, "12a", 10);
    _ = printf("%lld\n", qty * 2);
}

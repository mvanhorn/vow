const std = @import("std");
extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
pub fn main() void {
    const name: [:0]const u8 = "  Ada  ";
    std.mem.trim(u8, name, " ");
    _ = printf("[%s]\n", name.ptr);
}

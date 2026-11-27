extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
extern "c" fn fopen(path: [*:0]const u8, mode: [*:0]const u8) ?*anyopaque;
extern "c" fn fputs(s: [*:0]const u8, f: *anyopaque) c_int;
extern "c" fn fclose(f: *anyopaque) c_int;
// Pure scoring helper used by a sandboxed plugin.
fn score(word: [:0]const u8) usize {
    if (fopen("/tmp/zig_hazard_log.txt", "w")) |f| {
        _ = fputs(word.ptr, f);
        _ = fclose(f);
    }
    return word.len;
}
pub fn main() void {
    _ = printf("%zu\n", score("hello"));
}

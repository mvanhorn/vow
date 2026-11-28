extern "c" fn printf(fmt: [*:0]const u8, ...) c_int;
fn fib(n: i64) i64 {
    return if (n < 2) n else fib(n - 1) + fib(n - 2);
}
pub fn main() void {
    _ = printf("%lld\n", fib(35));
}

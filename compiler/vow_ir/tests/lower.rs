//! Lowering: monomorphization and the runtime checks the IR carries.

mod common;

use common::{compile, run, stderr, stdout};

#[test]
fn interpreted_program_reads_its_current_task_cancellation() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use vow_ir::interp::Interp;

    let program = compile("import task\nfn main() uses io { print(task.cancelled()) }");
    let flag = AtomicBool::new(false);
    let interp = Interp::new(&program).with_cancellation(&flag);
    flag.store(true, Ordering::Release);
    assert_eq!(stdout(&interp.run_main().unwrap()), "true\n");
}

#[test]
fn a_generic_function_used_at_two_types_lowers_to_two_functions() {
    let p = compile(
        r#"
fn first[T](xs: [T]) -> T {
    xs[0]
}

fn main() uses io {
    print(first([1, 2]))
    print(first(["a", "b"]))
}
"#,
    );
    let n = p.funcs.iter().filter(|f| f.name == "first").count();
    assert_eq!(n, 2, "one specialization per type argument");
}

#[test]
fn integer_overflow_stops_with_the_source_location() {
    let o = run(r#"
fn main() uses io {
    let big = 9223372036854775807
    let n = big + 1
    print(n)
}
"#);
    assert_eq!(o.code, 101);
    let e = stderr(&o);
    assert!(e.starts_with("panic: integer overflow"), "{e}");
    assert!(e.contains("at main (main.vow:4:13)"), "{e}");
}

#[test]
fn division_by_zero_stops_with_the_source_location() {
    let o = run(r#"
fn div(a: Int, b: Int) -> Int {
    a / b
}

fn main() uses io {
    print(div(1, 0))
}
"#);
    assert_eq!(o.code, 101);
    let e = stderr(&o);
    assert!(e.starts_with("panic: division by zero"), "{e}");
    assert!(e.contains("at div (main.vow:3:5)"), "{e}");
    assert!(e.contains("at main (main.vow:7:11)"), "{e}");
}

#[test]
fn out_of_bounds_indexing_stops_with_the_source_location() {
    let o = run(r#"
fn main() uses io {
    let xs = [1, 2, 3]
    print(xs[5])
}
"#);
    assert_eq!(o.code, 101);
    let e = stderr(&o);
    assert!(
        e.starts_with("panic: index 5 out of bounds for length 3"),
        "{e}"
    );
    assert!(e.contains("at main (main.vow:4:11)"), "{e}");
}

#[test]
fn a_panic_three_calls_deep_names_every_frame() {
    let o = run(r#"
fn c() -> Int {
    panic("deep")
}

fn b() -> Int {
    c() + 1
}

fn a() -> Int {
    b() + 1
}

fn main() uses io {
    print(a())
}
"#);
    assert_eq!(o.code, 101);
    let e = stderr(&o);
    let lines: Vec<&str> = e.lines().collect();
    assert_eq!(lines[0], "panic: deep");
    assert!(lines[1].starts_with("  at c (main.vow:3:"), "{e}");
    assert!(lines[2].starts_with("  at b (main.vow:7:"), "{e}");
    assert!(lines[3].starts_with("  at a (main.vow:11:"), "{e}");
    assert!(lines[4].starts_with("  at main (main.vow:15:"), "{e}");
}

#[test]
fn any_values_dispatch_to_their_implementation() {
    let o = run(r#"
interface Named {
    fn name(self) -> Str
}

struct A {}

struct B {
    n: Int,
}

impl Named for A {
    fn name(self) -> Str {
        "a"
    }
}

impl Named for B {
    fn name(self) -> Str {
        "b{self.n}"
    }
}

fn main() uses io {
    let xs: [any Named] = [A {}, B { n: 2 }]
    for x in xs {
        print(x.name())
    }
}
"#);
    assert_eq!(stdout(&o), "a\nb2\n");
    assert_eq!(o.live_cells, 0);
}

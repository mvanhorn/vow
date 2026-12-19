//! Native builds through the Cranelift backend: `vow run`, `vow build` and
//! `vow test` agree with the reference interpreter, panic traces included.
//!
//! These need the runtime platform library, its sysroot and the bundled
//! linker (`scripts/build-platform.sh`, then `scripts/build-sysroot.sh`).
//! Without them they are skipped, unless `VOW_REQUIRE_NATIVE` is set, as CI
//! sets it.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

fn vow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vow"))
        .args(args)
        .env_remove("VOW_LEAK_CHECK")
        .output()
        .expect("run vow")
}

fn dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = std::env::temp_dir().join(format!(
        "vow-native-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn file(text: &str) -> PathBuf {
    let p = dir().join("main.vow");
    std::fs::write(&p, text).unwrap();
    p
}

/// Whether native builds work here; panics when they must.
fn native() -> bool {
    let p = file("fn main() {\n}\n");
    let o = vow(&["run", p.to_str().unwrap()]);
    if o.status.success() {
        return true;
    }
    let err = String::from_utf8_lossy(&o.stderr);
    let missing = ["platform library", "sysroot", "bundled linker"]
        .iter()
        .any(|m| err.contains(m));
    if std::env::var_os("VOW_REQUIRE_NATIVE").is_some() || !missing {
        panic!("native build failed: {err}");
    }
    eprintln!("skipped: {err}");
    false
}

fn both(src: &str) -> (Output, Output) {
    let p = file(src);
    let p = p.to_str().unwrap();
    (
        vow(&["run", "--backend", "cranelift", p]),
        vow(&["run", "--backend", "interp", p]),
    )
}

#[test]
fn process_arguments_preserve_order_and_boundaries() {
    let p = file("import env\nfn main() uses env, io {\n print(env.program() != \"\")\n let values = env.args()\n print(values.len())\n for value in values { print(value) }\n}\n");
    let path = p.to_str().unwrap();
    let has_native = native();
    for backend in ["interp", "cranelift", "llvm"] {
        if (backend != "interp" && !has_native) || (backend == "llvm" && !cfg!(feature = "llvm")) {
            continue;
        }
        for (args, expected) in [
            (vec![], "true\n0\n"),
            (
                vec!["--today", "", "two words", "東京", "--"],
                "true\n5\n--today\n\ntwo words\n東京\n--\n",
            ),
        ] {
            let out = Command::new(env!("CARGO_BIN_EXE_vow"))
                .args(["run", "--backend", backend, path, "--"])
                .args(args)
                .env("VOW_LEAK_CHECK", "1")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{backend}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
                expected
            );
        }
    }
}

#[test]
fn file_operations_preserve_bytes_and_report_typed_errors() {
    let has_native = native();
    for backend in ["interp", "cranelift", "llvm"] {
        if (backend != "interp" && !has_native) || (backend == "llvm" && !cfg!(feature = "llvm")) {
            continue;
        }
        let work = dir();
        std::fs::write(work.join("invalid"), [0xff]).unwrap();
        let mut raw = b"tasker 1\n".to_vec();
        raw.extend(0..=255);
        std::fs::write(work.join("binary"), &raw).unwrap();
        std::fs::write(
            work.join("main.vow"),
            r#"
import fs
fn main() uses fs, io {
    let bytes = fs.read_bytes("binary").unwrap()
    var line = 1
    for b in bytes {
        if b == 10 { line += 1 } else if b < 32 || b > 126 {
            print(line)
            break
        }
    }
    fs.write_bytes("copy", bytes).unwrap()
    fs.write_bytes("empty", []).unwrap()
    print(fs.read_bytes("empty").unwrap().len())
    match fs.read_bytes("missing") {
        Err(fs.FsError.NotFound(path)) => print(path),
        _ => panic("expected missing input"),
    }
    match fs.write_bytes("missing/child", bytes) {
        Err(fs.FsError.NotFound(path)) => print(path),
        _ => panic("expected missing parent for binary output"),
    }
    fs.append("saved", "created").unwrap()
    print(fs.read("saved").unwrap())
    fs.write("saved", "東").unwrap()
    fs.append("saved", "京").unwrap()
    print(fs.read("saved").unwrap())
    fs.write("staged", "new contents").unwrap()
    fs.rename("staged", "saved").unwrap()
    match fs.rename("staged", "saved") {
        Err(fs.FsError.NotFound(path)) => print(path),
        _ => panic("expected missing source"),
    }
    match fs.rename("saved", "") {
        Err(fs.FsError.InvalidPath(path)) => print(path == ""),
        _ => panic("expected invalid destination"),
    }
    match fs.read("invalid") {
        Err(fs.FsError.InvalidUtf8(path)) => print(path),
        _ => panic("expected invalid UTF-8"),
    }
    match fs.write("missing/child", "data") {
        Err(fs.FsError.NotFound(path)) => print(path),
        _ => panic("expected missing parent"),
    }
}
"#,
        )
        .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(["run", "--backend", backend, "main.vow"])
            .current_dir(&work)
            .env("VOW_LEAK_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n"),
            "2\n0\nmissing\nmissing/child\ncreated\n東京\nstaged\ntrue\ninvalid\nmissing/child\n"
        );
        assert_eq!(std::fs::read(work.join("saved")).unwrap(), b"new contents");
        assert!(!work.join("staged").exists());
        assert_eq!(std::fs::read(work.join("copy")).unwrap(), raw);
        std::fs::remove_dir_all(work).unwrap();
    }
}

/// Both backends print and exit the same. A program the checker rejects
/// would pass this vacuously, so a compile error fails it instead.
fn assert_same(src: &str) {
    let (n, i) = both(src);
    let err = String::from_utf8_lossy(&i.stderr);
    assert!(
        !err.starts_with("error"),
        "the program does not compile: {err}"
    );
    assert_eq!(
        String::from_utf8_lossy(&n.stdout),
        String::from_utf8_lossy(&i.stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&n.stderr),
        String::from_utf8_lossy(&i.stderr)
    );
    assert_eq!(n.status.code(), i.status.code());
}

#[test]
fn panic_traces_match_the_interpreter() {
    if !native() {
        return;
    }
    assert_same(
        "fn inner(xs: [Int]) -> Int {\n    xs[5]\n}\n\nfn outer() -> Int {\n    inner([1, 2, 3])\n}\n\nfn main() uses io {\n    print(outer())\n}\n",
    );
    assert_same("fn main() uses io {\n    print(\"before\")\n    let x: Int = 9223372036854775807\n    print(x + 1)\n}\n");
    assert_same("fn main() uses io {\n    let s = \"héllo\"\n    print(s[0..2])\n}\n");
}

#[test]
#[cfg(feature = "llvm")]
fn llvm_preserves_callers_across_function_value_adapters() {
    if !native() {
        return;
    }
    for source in [
        "fn boom(s: Str) -> Int { panic(s) }\nfn dispatch(fs: [fn(Str) -> Int]) -> Int { fs[0](\"boom\") }\nfn main() uses io { print(dispatch([boom])) }\n",
        "fn check(x: Int) requires x > 0 {}\nfn dispatch(fs: [fn(Int)]) { fs[0](0) }\nfn main() { dispatch([check]) }\n",
    ] {
        let src = file(source);
        let src = src.to_str().unwrap();
        let expected = vow(&["run", "--backend", "interp", src]);
        assert_eq!(expected.status.code(), Some(101));
        let trace = String::from_utf8_lossy(&expected.stderr);
        assert!(trace.contains("at dispatch") && trace.contains("at main"), "{trace}");
        for mode in ["--debugger", "--release"] {
            let exe = dir().join(format!("trace{}", std::env::consts::EXE_SUFFIX));
            let build = vow(&["build", "--backend", "llvm", mode, src, "-o", exe.to_str().unwrap()]);
            assert!(build.status.success(), "{build:?}");
            let actual = Command::new(exe).env_remove("VOW_LEAK_CHECK").output().unwrap();
            assert_eq!(actual.status.code(), Some(101), "{actual:?}");
            assert_eq!(String::from_utf8_lossy(&actual.stderr), trace, "{mode}");
        }
    }
}

#[test]
fn empty_runtime_strings_slice() {
    if !native() {
        return;
    }
    // Strings built at run time may have no buffer at all when empty;
    // slicing them (as starts_with and split do) must not read through it.
    assert_same(
        "fn main() uses io {\n    let s = \"\".to_upper()\n    print(s.starts_with(\"\"))\n    print(s[0..0])\n    print(\"\".to_lower().split(\",\"))\n    print(\"ab\".to_upper().ends_with(\"\"))\n}\n",
    );
}

#[test]
fn stack_overflow_matches_the_interpreter() {
    if !native() {
        return;
    }
    assert_same("fn down(n: Int) -> Int {\n    down(n + 1) + 1\n}\n\nfn main() uses io {\n    print(down(0))\n}\n");
}

#[test]
fn values_match_the_interpreter() {
    if !native() {
        return;
    }
    assert_same(
        r#"
struct P {
    name: Str,
    tags: [Str],
}

enum Shape {
    Circle(Float),
    Rect(Float, Float),
}

fn area(s: Shape) -> Float {
    match s {
        Circle(r) => 3.0 * r * r,
        Rect(w, h) => w * h,
    }
}

fn main() uses io {
    var ps = [P { name: "a", tags: ["x"] }]
    var q = ps[0]
    q.tags.push("y")
    ps.push(q)
    print(ps)
    print(area(Shape.Rect(2.0, 3.5)))
    let n: Int8 = 100
    print(n.wrapping_add(100))
    print(7 % -3)
    print(-7 / 2)
    print(2.0.sqrt())
    let f = fn(x: Int) -> Int => x * 2
    print([1, 2, 3].map(f))
}
"#,
    );
}

#[test]
fn build_writes_an_executable() {
    if !native() {
        return;
    }
    let d = dir();
    let src = d.join("hello.vow");
    std::fs::write(&src, "fn main() uses io {\n    print(\"hello\")\n}\n").unwrap();
    let exe = d.join(if cfg!(windows) { "hello.exe" } else { "hello" });
    let o = vow(&["build", src.to_str().unwrap(), "-o", exe.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let r = Command::new(&exe).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&r.stdout), "hello\n");
}

#[test]
fn leaks_fail_the_leak_check() {
    if !native() {
        return;
    }
    // Every program here releases what it allocates.
    let p = file("fn main() uses io {\n    let xs = [[\"a\"], [\"b\"]]\n    print(xs)\n}\n");
    let o = Command::new(env!("CARGO_BIN_EXE_vow"))
        .args(["run", p.to_str().unwrap()])
        .env("VOW_LEAK_CHECK", "1")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn native_tests_run_one_process_each() {
    if !native() {
        return;
    }
    let p = file(
        "test \"passes\" {\n    assert(1 + 1 == 2)\n}\n\ntest \"fails\" {\n    assert(1 + 1 == 3)\n}\n\nfn main() {\n}\n",
    );
    let p = p.to_str().unwrap();
    let n = vow(&["test", "--backend", "cranelift", p]);
    let i = vow(&["test", "--backend", "interp", p]);
    assert_eq!(
        String::from_utf8_lossy(&n.stdout),
        String::from_utf8_lossy(&i.stdout)
    );
    assert_eq!(n.status.code(), Some(1));
}

#[test]
fn unknown_targets_list_the_supported_ones() {
    let p = file("fn main() {\n}\n");
    let o = vow(&[
        "build",
        "--target",
        "sparc-sun-solaris",
        p.to_str().unwrap(),
    ]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    for t in [
        "x86_64-unknown-linux-musl",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
        "x86_64-pc-windows-gnullvm",
    ] {
        assert!(err.contains(t), "{err}");
    }
}

#[test]
fn a_missing_sysroot_says_how_to_build_it() {
    let pkg = dir();
    std::fs::write(pkg.join("libvow_platform.a"), "").unwrap();
    let p = file("fn main() {\n}\n");
    let o = Command::new(env!("CARGO_BIN_EXE_vow"))
        .args([
            "build",
            "--target",
            "x86_64-unknown-linux-musl",
            p.to_str().unwrap(),
        ])
        .env("VOW_PLATFORM_DIR", &pkg)
        .output()
        .unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("scripts/build-sysroot.sh x86_64-unknown-linux-musl"),
        "{err}"
    );
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_recursive_arithmetic_and_overflow() {
    if !native() {
        return;
    }
    let fib = file(
        r#"
fn fib(n: Int) -> Int {
    if n < 2 { return n }
    fib(n - 1) + fib(n - 2)
}
fn main() {
    if fib(15) != 610 {
        let x: Int = 9223372036854775807
        let _ = x + 1
    }
}
"#,
    );
    let result = vow(&["run", "--backend", "llvm", fib.to_str().unwrap()]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for body in [
        "let x: Int = 4000000000; let _ = x * x",
        "let x: UInt8 = 0; let _ = x - 1",
        "let x: Int8 = 127; let _ = x + 1",
    ] {
        let source = file(&format!("fn main() {{ {body} }}"));
        let result = vow(&["run", "--backend", "llvm", source.to_str().unwrap()]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(101), "{body}: {stderr}");
        assert!(stderr.contains("panic: integer overflow"), "{stderr}");
    }
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_division_remainder_and_shift_boundaries() {
    if !native() {
        return;
    }
    let src = file(
        r#"
fn main() {
    let x: Int8 = -17
    let y: UInt8 = 240
    if !(x / 4 == -4 && x % 4 == -1 && x >> 2 == -5 && y >> 4 == 15 && y << 1 == 224) {
        let _ = y / 0
    }
}
"#,
    );
    let o = vow(&["run", "--backend", "llvm", src.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    for (expr, reason) in [
        ("x / 0", "division by zero"),
        ("x % 0", "division by zero"),
        ("x / -1", "integer overflow"),
        ("x % -1", "integer overflow"),
        ("-x", "integer overflow"),
        ("x >> -1", "shift out of range"),
        ("x << 8", "shift out of range"),
    ] {
        let source = file(&format!(
            "fn main() {{ let x: Int8 = -128; let _ = {expr} }}"
        ));
        let result = vow(&["run", "--backend", "llvm", source.to_str().unwrap()]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(101), "{expr}: {stderr}");
        assert!(stderr.contains(reason), "{expr}: {stderr}");
    }
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_float_results_and_unordered_comparisons() {
    if !native() {
        return;
    }
    let src = file(
        r#"
fn calc(a: Float, b: Float) -> Float { (a * b + b) / b - 1.0 }
fn main() {
    let nan = 0.0 / 0.0
    let a: Float32 = 5.5
    if calc(-3.0, 2.0) != -3.0 || a % 2.0 != 1.5 || nan == nan || !(nan != nan) || nan < 1.0 || nan >= 1.0 {
        let n: Int8 = 127
        let _ = n + 1
    }
}
"#,
    );
    for backend in ["interp", "cranelift", "llvm"] {
        let result = vow(&["run", "--backend", backend, src.to_str().unwrap()]);
        assert!(
            result.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_struct_copies_own_their_strings_and_preserve_inout_fields() {
    if !native() {
        return;
    }
    let src = file(
        r#"
struct Inner { x: Int, label: Str }
struct Outer { tag: UInt8, payload: Inner }
fn change(_unused: (), inout n: Int) { n += 2 }
fn edited(p: Outer) -> Outer {
    var copy = p
    change((), inout copy.payload.x)
    copy.payload.label = "new"
    copy
}
fn main() uses io {
    let label = "Vow"
    let original = Outer { tag: 7, payload: Inner { x: 40, label: "hello, {label}" } }
    let updated = edited(original)
    if original.payload.x == 40 && updated.payload.x == 42 && updated.tag == 7 {
        print(original.payload.label)
        print(updated.payload.label)
    }
}
"#,
    );
    for backend in ["interp", "cranelift", "llvm"] {
        let result = Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(["run", "--backend", backend, src.to_str().unwrap()])
            .env("VOW_LEAK_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, b"hello, Vow\nnew\n", "{backend}");
    }
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_wrapping_conversions_use_source_signedness() {
    if !native() {
        return;
    }
    let src = file(
        r#"
fn main() uses io {
    let neg: Int8 = -1
    let high: UInt8 = 255
    if neg.wrap_to_int32() == -1 && high.wrap_to_int32() == 255 && high.wrap_to_int8() == -1 && 300.wrap_to_uint8() == 44 {
        print("ok")
    }
}
"#,
    );
    let result = vow(&["run", "--backend", "llvm", src.to_str().unwrap()]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"ok\n");
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_checked_integer_conversions_report_target_type() {
    if !native() {
        return;
    }
    for (value, target, name) in [("-1", "uint8", "UInt8"), ("128", "int8", "Int8")] {
        let src = file(&format!(
            "fn main() {{ let n: Int = {value}; let _ = n.to_{target}() }}"
        ));
        let result = vow(&["run", "--backend", "llvm", src.to_str().unwrap()]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(101), "{stderr}");
        assert!(
            stderr.contains(&format!("value out of range for {name}")),
            "{stderr}"
        );
    }
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_process_exit_and_panic_preserve_output_and_status() {
    if !native() {
        return;
    }
    let src = file(
        r#"import proc
fn main() uses io, proc {
    print("bye")
    proc.exit(23)
}"#,
    );
    let result = vow(&["run", "--backend", "llvm", src.to_str().unwrap()]);
    assert_eq!(
        result.status.code(),
        Some(23),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"bye\n");
    let src = file(
        r#"fn die(msg: Str) -> Never { panic(msg) }
fn main() uses io { print("before"); die("something broke") }"#,
    );
    let result = vow(&["run", "--backend", "llvm", src.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert_eq!(result.status.code(), Some(101), "{stderr}");
    assert_eq!(result.stdout, b"before\n");
    let reference = vow(&["run", "--backend", "interp", src.to_str().unwrap()]);
    assert_eq!(result.stderr, reference.stderr, "{stderr}");
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_panic_in_standard_library_keeps_its_frame() {
    if !native() {
        return;
    }
    let src =
        file("fn open(x: Int?) -> Int { x.unwrap() }\nfn main() uses io { print(open(None)) }");
    let path = src.to_str().unwrap();
    let reference = vow(&["run", "--backend", "interp", path]);
    assert_eq!(reference.status.code(), Some(101));
    assert!(
        String::from_utf8_lossy(&reference.stderr).contains("at Option.unwrap (std/prelude.vow:")
    );
    let result = vow(&["run", "--backend", "llvm", path]);
    assert_eq!(result.status.code(), Some(101));
    assert_eq!(
        String::from_utf8_lossy(&result.stderr),
        String::from_utf8_lossy(&reference.stderr)
    );
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_lists_visit_owned_fields_when_copying_and_dropping() {
    if !native() {
        return;
    }
    let src = file(
        r#"struct Entry { label: Str, n: Int }
fn main() uses io {
    let who = "Vow"
    let old = [Entry { label: "hello, {who}", n: 4 }]
    var xs = old
    xs.push(Entry { label: "bye, {who}", n: 5 })
    if xs.len() == 2 && old.len() == 1 {
        print(old[0].label)
        print(xs[1].label)
    }
}"#,
    );
    let result = Command::new(env!("CARGO_BIN_EXE_vow"))
        .args(["run", "--backend", "llvm", src.to_str().unwrap()])
        .env("VOW_LEAK_CHECK", "1")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"hello, Vow\nbye, Vow\n");
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_list_index_checks_both_bounds() {
    if !native() {
        return;
    }
    for idx in [-1, 2] {
        let src = file(&format!(
            "fn main() {{ let xs = [5, 7]; let _ = xs[{idx}] }}"
        ));
        let result = vow(&["run", "--backend", "llvm", src.to_str().unwrap()]);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(101), "{stderr}");
        assert!(
            stderr.contains(&format!("index {idx} out of bounds for length 2")),
            "{stderr}"
        );
    }
}

#[cfg(feature = "llvm")]
#[test]
fn llvm_utf8_slices_preserve_the_owner_and_validate_boundaries() {
    if !native() {
        return;
    }
    let source = file(
        r#"fn window(value: Str) -> Str {
    let owned = "x{value}z"
    owned[1..5]
}
fn main() uses io {
    let s = window("🦀")
    print(s)
    print(s[4..4].len())
    print("".to_lower()[0..0].len())
}"#,
    );
    for backend in ["interp", "cranelift", "llvm"] {
        let run = Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(["run", "--backend", backend, source.to_str().unwrap()])
            .env("VOW_LEAK_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, "🦀\n0\n0\n".as_bytes(), "{backend}");
    }
    for (range, expected) in [
        ("1..4", "slice 1..4 is not on a character boundary"),
        ("0..2", "slice 0..2 is not on a character boundary"),
        ("0..5", "slice 0..5 out of bounds for length 4"),
    ] {
        let source = file(&format!(
            "fn main() {{ let s = \"🦀\"; let _ = s[{range}] }}"
        ));
        let run = vow(&["run", "--backend", "llvm", source.to_str().unwrap()]);
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(101), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    }
}

#[cfg(feature = "llvm")]
#[test]
fn native_enum_payloads_keep_only_active_variant_fields_alive() {
    if !native() {
        return;
    }
    let src = file(
        r#"enum Value { Empty, Code(UInt8), Pair(UInt8, Str, UInt16) }
fn describe(v: Value) -> Str {
    match v {
        Empty => "empty",
        Code(c) => "code {c}",
        Pair(n, s, k) => "{n}:{s}:{k}",
    }
}
fn main() uses io {
    let who = "Vow"
    let a = [Value.Pair(7, "hello {who}", 513), Code(3)]
    var b = a
    b.push(Empty)
    print(describe(a[0]))
    print(describe(b[1]))
    print(describe(b[2]))
}"#,
    );
    for backend in ["interp", "cranelift", "llvm"] {
        let run = Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(["run", "--backend", backend, src.to_str().unwrap()])
            .env("VOW_LEAK_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"7:hello Vow:513\ncode 3\nempty\n", "{backend}");
    }
}

#[cfg(feature = "llvm")]
#[test]
fn native_list_mutations_preserve_aliases_and_transfer_owned_elements() {
    if !native() {
        return;
    }
    let src = file(
        r#"fn main() uses io {
    let who = "Vow"
    let original = ["first {who}", "second {who}"]
    var items = original[0..2]
    items.swap(0, 1)
    items.insert(2, "third {who}")
    print(items.remove_at(0))
    items[0] = "changed {who}"
    print(items.pop())
    print(original[0])
    print(items[0])
    items.truncate(-1)
    print(items.len())
}"#,
    );
    for backend in ["interp", "cranelift", "llvm"] {
        let run = Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(["run", "--backend", backend, src.to_str().unwrap()])
            .env("VOW_LEAK_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout),
            "second Vow\nSome(\"third Vow\")\nfirst Vow\nchanged Vow\n0\n",
            "{backend}"
        );
    }
}

#[cfg(feature = "llvm")]
#[test]
fn native_returned_closures_own_captures_and_return_aggregates() {
    if !native() {
        return;
    }
    let src = file(
        r#"struct Reply { text: Str, count: Int }
fn make(prefix: Str) -> fn(Str) -> Reply {
    let head = "{prefix}:"
    fn(s) => Reply { text: "{head}{s}", count: s.len() }
}
fn main() uses io {
    let jobs = [make("one"), make("two")]
    let f = jobs[1]
    let value = f("🐉")
    print(value.text)
    print(value.count)
    let _ = f("discard")
}"#,
    );
    for backend in ["interp", "cranelift", "llvm"] {
        let run = Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(["run", "--backend", backend, src.to_str().unwrap()])
            .env("VOW_LEAK_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, "two:🐉\n4\n".as_bytes(), "{backend}");
    }
}

#[cfg(feature = "llvm")]
#[test]
fn native_float_to_int_checks_truncated_value_at_signed_limits() {
    if !native() {
        return;
    }
    let valid = file(
        r#"fn main() uses io {
        print((-9223372036854775808.0).to_int())
        print(9223372036854774784.0.to_int())
        print((-0.75).to_int())
    }"#,
    );
    for backend in ["interp", "cranelift", "llvm"] {
        let out = vow(&["run", "--backend", backend, valid.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            out.stdout, b"-9223372036854775808\n9223372036854774784\n0\n",
            "{backend}"
        );
    }
    for input in [
        "9223372036854775808.0",
        "-9223372036854777856.0",
        "0.0 / 0.0",
        "1.0 / 0.0",
    ] {
        let src = file(&format!(
            "fn main() {{ let x = {input}; let _ = x.to_int() }}"
        ));
        let out = vow(&["run", "--backend", "llvm", src.to_str().unwrap()]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(101), "{input}: {stderr}");
        assert!(
            stderr.contains("float out of range for Int"),
            "{input}: {stderr}"
        );
    }
}

#[test]
fn binary_stdout_preserves_every_byte_without_a_newline() {
    if !native() {
        return;
    }
    let src = r#"import io
fn main() uses io {
    var bytes: [Byte] = []
    io.write_bytes(bytes)
    for i in 0..256 { bytes.push(i.to_uint8()) }
    io.write_bytes(bytes)
    io.write_bytes(bytes)
}"#;
    let expected: Vec<_> = (0..=255u8).cycle().take(512).collect();
    let source = file(src);
    let backends = ["cranelift", "interp"];
    for backend in backends
        .into_iter()
        .chain(cfg!(feature = "llvm").then_some("llvm"))
    {
        let output = Command::new(env!("CARGO_BIN_EXE_vow"))
            .args(["run", "--backend", backend])
            .arg(&source)
            .env("VOW_LEAK_CHECK", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, expected);
    }
}

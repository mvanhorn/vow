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

const PREFIX: &str = "vow-native-test";

/// Where this test binary puts its scratch directories: one directory per
/// run under Cargo's target tmp dir, so nothing lands in the system temp dir.
/// Runs older than an hour are removed the first time this is called.
fn scratch_root() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(PREFIX);
        if let Ok(entries) = std::fs::read_dir(&base) {
            for e in entries.flatten() {
                let old = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > 3600);
                if old {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        base.join(std::process::id().to_string())
    })
}

fn vow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vow"))
        .args(args)
        .env_remove("VOW_LEAK_CHECK")
        .output()
        .expect("run vow")
}

fn dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let d = scratch_root().join(N.fetch_add(1, Ordering::SeqCst).to_string());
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
fn root_task_reports_uncancelled_on_both_backends() {
    if !native() {
        return;
    }
    let (native, interp) = both("import task\nfn main() uses io { print(task.cancelled()) }");
    for run in [native, interp] {
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"false\n");
    }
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
    for backend in ["cranelift", "interp"] {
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

//! The checker stays fast on large inputs: thousands of functions,
//! thousands of impls, a match over a wide tuple and a match whose alternatives
//! overlap each check well under a second in a release build.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use vow_diag::Severity;
use vow_types::driver::analyze;

/// One second in release; debug builds get more room.
const LIMIT: Duration = if cfg!(debug_assertions) {
    Duration::from_secs(10)
} else {
    Duration::from_secs(1)
};

fn scratch(text: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "vow-perf-test-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.vow");
    std::fs::write(&path, text).unwrap();
    path
}

/// Checks `text` and returns the error codes and how long the check took.
fn check(text: &str) -> (Vec<String>, Duration) {
    let path = scratch(text);
    let start = Instant::now();
    let a = analyze(&path).unwrap_or_else(|e| panic!("{}", e.0));
    let took = start.elapsed();
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
    let codes = a
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.to_string())
        .collect();
    (codes, took)
}

#[test]
fn two_thousand_functions_check_quickly() {
    let mut text = String::from("fn f0(x: Int) -> Int {\n    x + 1\n}\n\n");
    for i in 1..2000 {
        text.push_str(&format!(
            "fn f{i}(x: Int) -> Int {{\n    let y = f{}(x)\n    if y > {i} {{ y - 1 }} else {{ y + 1 }}\n}}\n\n",
            i - 1
        ));
    }
    text.push_str("fn main() {\n    let _ = f1999(0)\n}\n");
    let (codes, took) = check(&text);
    assert!(codes.is_empty(), "unexpected errors: {codes:?}");
    assert!(took < LIMIT, "2000 functions took {took:?}");
}

#[test]
fn a_thirty_column_tuple_match_checks_quickly() {
    // Row i matches `true` in column i. With a last row of all `false`, the
    // match covers every value.
    let n = 30;
    let ty = vec!["Bool"; n].join(", ");
    let mut arms = String::new();
    for i in 0..n {
        let row: Vec<&str> = (0..n).map(|j| if i == j { "true" } else { "_" }).collect();
        arms.push_str(&format!("        ({}) => {i},\n", row.join(", ")));
    }
    let all_false = vec!["false"; n].join(", ");
    let exhaustive = format!(
        "fn f(t: ({ty})) -> Int {{\n    match t {{\n{arms}        ({all_false}) => {n},\n    }}\n}}\n\nfn main() {{}}\n"
    );
    let (codes, took) = check(&exhaustive);
    assert!(codes.is_empty(), "unexpected errors: {codes:?}");
    assert!(took < LIMIT, "exhaustive 30-column match took {took:?}");

    // Without the last row, `(false, false, ...)` is missing.
    let missing =
        format!("fn f(t: ({ty})) -> Int {{\n    match t {{\n{arms}    }}\n}}\n\nfn main() {{}}\n");
    let (codes, took) = check(&missing);
    assert_eq!(
        codes,
        vec!["E0506".to_string()],
        "the missing row is reported"
    );
    assert!(took < LIMIT, "non-exhaustive 30-column match took {took:?}");
}

#[test]
fn thousands_of_impls_check_quickly() {
    // Each impl is checked against the earlier impls that could overlap it.
    // Tuple and blanket impls have no head item, so every one of them is a
    // candidate for every other.
    let mut text = String::from("struct S {\n    x: Int,\n}\n\n");
    for i in 0..1000 {
        text.push_str(&format!(
            "interface A{i} {{}}\n\ninterface B{i} {{}}\n\ninterface C{i} {{}}\n\n\
             impl A{i} for S {{}}\n\nimpl B{i} for (Int, Bool) {{}}\n\nimpl[T] C{i} for T {{}}\n\n"
        ));
    }
    text.push_str("fn main() {}\n");
    let (codes, took) = check(&text);
    assert!(codes.is_empty(), "unexpected errors: {codes:?}");
    assert!(took < LIMIT, "3000 impls took {took:?}");
}

#[test]
fn overlapping_alternatives_check_quickly() {
    // `true | false | _` in every column of one arm. Expanded naively, the
    // rows double at each column.
    let n = 24;
    let ty = vec!["Bool"; n].join(", ");
    let row = vec!["true | false | _"; n].join(", ");
    let text = format!(
        "fn f(t: ({ty})) -> Int {{\n    match t {{\n        ({row}) => 1,\n    }}\n}}\n\nfn main() {{}}\n"
    );
    let (codes, took) = check(&text);
    assert!(codes.is_empty(), "unexpected errors: {codes:?}");
    assert!(
        took < LIMIT,
        "24 columns of overlapping alternatives took {took:?}"
    );
}

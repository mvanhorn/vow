//! Parser behavior: recovery, strings, safe fixes and speed.

use std::time::Instant;

use vow_diag::{fix, Safety};
use vow_syntax::{parse, Mode, SyntaxKind, SyntaxNode};

fn codes(text: &str) -> Vec<&'static str> {
    parse(text, Mode::User)
        .errors
        .iter()
        .map(|d| d.code)
        .collect()
}

#[test]
fn three_unrelated_errors_are_all_reported() {
    let text = "fn a() {\n    let x = (1 + \n}\n\nfn b() -> Int {\n    return 1 +* 2\n}\n\nfn c() {\n    x++\n}\n";
    let parsed = parse(text, Mode::User);
    let lines: Vec<usize> = parsed
        .errors
        .iter()
        .map(|d| text[..d.primary.loc.start as usize].matches('\n').count() + 1)
        .collect();
    assert_eq!(
        parsed.errors.len(),
        3,
        "{:?}",
        parsed.errors.iter().map(|d| &d.message).collect::<Vec<_>>()
    );
    assert!(
        lines[0] <= 3 && lines[1] == 6 && lines[2] == 10,
        "{lines:?}"
    );
}

#[test]
fn unterminated_string_is_one_error() {
    let text = "fn main() uses io {\n    print(\"hello)\n    print(1)\n}\n";
    assert_eq!(codes(text), vec!["E0104"]);
}

#[test]
fn interpolation_nests_and_escapes() {
    let text = "fn f(m: Map[Str, Int]) -> Str {\n    \"a \\{literal\\} {m[\"k\"]} {\"inner {1 + 2}\"} {g({x: 1})}\"\n}\n";
    let parsed = parse(text, Mode::User);
    assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
    let root = SyntaxNode::new_root(parsed.green);
    let interps = root
        .descendants()
        .filter(|n| n.kind() == SyntaxKind::INTERPOLATION)
        .count();
    assert_eq!(interps, 4);
    assert_eq!(root.text(), text);
}

#[test]
fn applying_safe_fixes_leaves_no_syntax_error() {
    let cases = [
        "fn main() {\n    let x = 1\n    x++\n}\n",
        "fn main() {\n    let ok = 1 < 2 < 3\n}\n",
        "fn main() {\n    let b = true and false or not true\n}\n",
        "def helper() {\n}\n",
        "fn f(xs: Vec<Int>) -> HashMap<Str, Int> {\n    {}\n}\n",
        "fn main() {\n    let m = {\"a\" => 1, \"b\" = 2}\n}\n",
        "fn f(x: Int) -> Str {\n    match x {\n        1 -> \"one\",\n        _: \"other\",\n    }\n}\n",
        "fn main() {\n    let f = |x| x + 1\n    let g = x => x * 2\n}\n",
        "fn main() {\n    let s = 'hi'\n    let n = 007\n    let f = 1.\n}\n",
        "fn main() {\n    let x = null\n    let mut y = 2\n    let z = y as Float\n}\n",
        "enum Shape {\n    Circle { radius: Float },\n}\n",
        "fn f[T]() {}\nfn g<T>(x: T) {}\n",
        "fn main() {\n    let s = \"{x:.2}\"\n}\n",
    ];
    for text in cases {
        let parsed = parse(text, Mode::User);
        assert!(!parsed.errors.is_empty(), "no error in {text:?}");
        let edits: Vec<_> = parsed
            .errors
            .iter()
            .flat_map(|d| d.fixes.iter())
            .filter(|f| f.safety == Safety::Safe)
            .flat_map(|f| f.edits.iter().map(|e| (e.loc, e.text.as_str())))
            .collect();
        if edits.is_empty() {
            continue;
        }
        let fixed = fix::apply(text, &edits).expect("fixes overlap");
        let after = parse(&fixed, Mode::User);
        // Fixes that leave a suggestion-only error are fine; a safe fix may
        // never introduce a new error.
        for d in &after.errors {
            assert!(
                parsed
                    .errors
                    .iter()
                    .any(|e| e.code == d.code && e.fixes.iter().all(|f| f.safety != Safety::Safe)),
                "fixing {text:?} gave {fixed:?} with new error {} {}",
                d.code,
                d.message
            );
        }
    }
}

#[test]
fn large_file_parses_quickly() {
    let mut text = String::new();
    let mut n = 0;
    while n * 11 < 50_000 {
        text.push_str(&format!(
            "fn f{n}(x: Int, ys: [Int]) -> Int uses io {{\n    let z = x * 2 + ys.len()\n    if z > 10 {{\n        print(\"big {{z}}\")\n    }}\n    match z {{\n        0 => 1,\n        _ => z,\n    }}\n}}\n\n"
        ));
        n += 1;
    }
    // Warm up, then take the best of five to keep the test stable on
    // loaded machines.
    parse(&text, Mode::User);
    let best = (0..5)
        .map(|_| {
            let t = Instant::now();
            let parsed = parse(&text, Mode::User);
            assert!(parsed.errors.is_empty());
            t.elapsed()
        })
        .min()
        .unwrap();
    let limit = if cfg!(debug_assertions) { 2000 } else { 100 };
    assert!(best.as_millis() < limit, "50k lines took {best:?}");
}

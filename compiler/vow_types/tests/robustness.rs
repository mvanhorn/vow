//! Malformed input gives diagnostics, never a panic or a hang (16.1).
//!
//! Every conformance program is checked again after being cut short at
//! several points and after single-byte edits, all chosen deterministically,
//! plus inputs that nest very deeply. Each variant lives alone in its own
//! directory, because the loader reads every file next to the one it is given.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

const CUTS: usize = 8;
const EDITS: usize = 8;
const LIMIT: Duration = Duration::from_secs(60);
const STACK: usize = 256 << 20;
/// A depth every deep-input shape must accept without reaching the limit.
const SHALLOW: usize = 300;

/// Bytes and fragments that tend to break a parser: delimiters, quotes,
/// interpolation, comments, invalid UTF-8 and control characters.
const INTERESTING: &[&[u8]] = &[
    b"{",
    b"}",
    b"(",
    b")",
    b"[",
    b"]",
    b"\"",
    b"'",
    b"|",
    b".",
    b":",
    b"=",
    b">",
    b"<",
    b"\n",
    b"\\",
    b"0",
    b"-",
    b"\xff",
    b"\xe2\x82",
    b"..",
    b"?",
    b"@",
    b"fn ",
    b"match ",
    b"{\"",
    b"${",
    b"/*",
    b"//",
    b"inout ",
    b"..=",
    b"_",
    b"999999999999999999999999999999",
    b"\t",
    b"\r",
    b"\x00",
];

/// A small deterministic generator (SplitMix64), so failures reproduce.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn seed(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
    })
}

fn variants(name: &str, src: &[u8]) -> Vec<(String, Vec<u8>)> {
    let n = src.len();
    let mut rng = Rng(seed(name));
    let mut out = Vec::new();
    for k in 0..CUTS {
        let at = if k == 0 { n / 2 } else { rng.below(n + 1) };
        out.push((format!("{name} cut at {at}"), src[..at].to_vec()));
    }
    for _ in 0..EDITS {
        let i = rng.below(n);
        let op = rng.below(4);
        let ins = INTERESTING[rng.below(INTERESTING.len())];
        let i = i.min(n);
        let v: Vec<u8> = match op {
            0 => [&src[..i], &src[(i + 1).min(n)..]].concat(),
            1 => [&src[..i], ins, &src[(i + 1).min(n)..]].concat(),
            2 => [&src[..i], ins, &src[i..]].concat(),
            _ => {
                let j = rng.below(n).min(n);
                let (a, b) = (i.min(j), i.max(j));
                [&src[..a], &src[b..]].concat()
            }
        };
        out.push((format!("{name} edit {op} at {i}"), v));
    }
    out
}

fn deep(depth: usize) -> Vec<(String, Vec<u8>)> {
    let wrap = |open: &str, mid: &str, close: &str| {
        format!(
            "fn main() {{\n    let x = {}{}{}\n}}\n",
            open.repeat(depth),
            mid,
            close.repeat(depth)
        )
    };
    let chain = {
        let mut s = String::from("fn main() {\n    let x = 1");
        for _ in 0..depth {
            s.push_str(" + 1");
        }
        s.push_str("\n}\n");
        s
    };
    let types = format!(
        "fn f(x: {}Int{}) {{}}\n",
        "List[".repeat(depth),
        "]".repeat(depth)
    );
    let blocks = format!(
        "fn main() {{\n{}{}\n}}\n",
        "{ ".repeat(depth),
        " }".repeat(depth)
    );
    let pats = format!(
        "fn main() {{\n    match 1 {{\n        {}_{} => 0\n    }}\n}}\n",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let interp = format!(
        "fn main() {{\n    let x = {}{}\n}}\n",
        "\"${".repeat(depth),
        "}\"".repeat(depth)
    );
    let postfix = format!(
        "fn main() {{\n    let xs = [1]\n    let x = xs{}\n}}\n",
        "[0]".repeat(depth)
    );
    let fields = format!("fn main() {{\n    let x = y{}\n}}\n", ".f".repeat(depth));
    let calls = format!("fn main() {{\n    let x = f{}\n}}\n", "()".repeat(depth));
    let elses = format!(
        "fn f(c: Bool) -> Int {{\n    if c {{ 0 }}{} else {{ 1 }}\n}}\n",
        " else if c { 0 }".repeat(depth)
    );
    vec![
        ("deep parens".into(), wrap("(", "1", ")").into_bytes()),
        ("deep lists".into(), wrap("[", "1", "]").into_bytes()),
        ("deep unary".into(), wrap("-", "1", "").into_bytes()),
        ("unclosed parens".into(), wrap("(", "1", "").into_bytes()),
        ("long chain".into(), chain.into_bytes()),
        ("deep types".into(), types.into_bytes()),
        ("deep blocks".into(), blocks.into_bytes()),
        ("deep patterns".into(), pats.into_bytes()),
        ("deep interpolation".into(), interp.into_bytes()),
        ("long index chain".into(), postfix.into_bytes()),
        ("long field chain".into(), fields.into_bytes()),
        ("long call chain".into(), calls.into_bytes()),
        ("long else-if chain".into(), elses.into_bytes()),
    ]
}

fn conformance_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            conformance_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "vow") {
            out.push(p);
        }
    }
}

/// What a variant's diagnostics must show about the nesting limit.
#[derive(Clone, Copy)]
enum Expect {
    /// Anything, as long as checking finishes.
    Any,
    /// The nesting limit (E0110) is reported.
    TooDeep,
    /// The nesting limit is not reported.
    WithinLimit,
}

/// Checks one variant on a large stack. `Err` describes a panic, a hang or
/// a missed expectation.
fn check(dir: &Path, data: Vec<u8>, expect: Expect) -> Result<(), String> {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join("main.vow");
    std::fs::write(&file, data).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let r = std::panic::catch_unwind(|| {
                vow_types::driver::analyze(&file)
                    .map(|a| {
                        a.diagnostics
                            .iter()
                            .any(|d| d.code == "E0110" && d.message.contains("levels deep"))
                    })
                    .unwrap_or(false)
            });
            let _ = tx.send(r.map_err(|p| {
                p.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "panic".into())
            }));
        })
        .unwrap();
    match rx.recv_timeout(LIMIT) {
        Ok(Ok(deep)) => match (expect, deep) {
            (Expect::TooDeep, false) => Err("no E0110 for input past the nesting limit".into()),
            (Expect::WithinLimit, true) => Err("E0110 for input within the nesting limit".into()),
            _ => Ok(()),
        },
        Ok(Err(msg)) => Err(format!("panicked: {msg}")),
        Err(_) => Err(format!("did not finish within {}s", LIMIT.as_secs())),
    }
}

#[test]
fn malformed_input_never_panics_or_hangs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance");
    let mut files = Vec::new();
    conformance_files(&root, &mut files);
    assert!(
        files.len() > 100,
        "found only {} conformance files",
        files.len()
    );

    let mut jobs = Vec::new();
    for f in &files {
        let name = f
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        jobs.extend(
            variants(&name, &std::fs::read(f).unwrap())
                .into_iter()
                .map(|(n, d)| (n, d, Expect::Any)),
        );
    }
    jobs.extend(
        deep(5_000)
            .into_iter()
            .map(|(n, d)| (format!("{n} (5000)"), d, Expect::TooDeep)),
    );
    jobs.extend(
        deep(SHALLOW)
            .into_iter()
            .map(|(n, d)| (format!("{n} ({SHALLOW})"), d, Expect::WithinLimit)),
    );

    let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("vow-robustness-{}", std::process::id()));
    std::panic::set_hook(Box::new(|_| {}));
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((name, data, expect)) = jobs.get(i) else {
                    break;
                };
                if let Err(e) = check(&scratch.join(i.to_string()), data.clone(), *expect) {
                    failures.lock().unwrap().push(format!("{name}: {e}"));
                }
            });
        }
    });
    let _ = std::panic::take_hook();
    let _ = std::fs::remove_dir_all(&scratch);
    let failures = failures.into_inner().unwrap();
    assert!(
        failures.is_empty(),
        "{} of {} variants failed:\n{}",
        failures.len(),
        jobs.len(),
        failures.join("\n")
    );
}

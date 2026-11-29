//! Generate terminating programs. Integer leaves are bounded at every level
//! so disagreement cannot be hidden by an unintended arithmetic panic.

pub struct Case {
    pub source: String,
    pub exit: i32,
}

struct Random(u64);

impl Random {
    // SplitMix64. Reproduction does not depend on the host or Rust version.
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        (z ^ (z >> 31)) % limit
    }

    fn map_updates(&mut self) -> String {
        use std::fmt::Write;
        let mut code = String::from("    var counts: Map[Str, Int] = {}\n");
        let mut snapshots = Vec::new();
        // A small key space produces both insertions and overwrites. Keep a
        // snapshot alive across later writes to exercise copy-on-write.
        for step in 0..9 {
            let key = format!("k{}", self.below(3));
            let item = self.below(3);
            let action = match step {
                0 => 0,
                1 => 1,
                _ => self.below(5),
            };
            match action {
                0 | 2 => writeln!(
                    code,
                    "    counts[\"{key}\"] = counts.get_or(\"{key}\", 0) + xs[{item}]"
                )
                .unwrap(),
                1 => {
                    let name = format!("snapshot{step}");
                    writeln!(code, "    let {name} = counts").unwrap();
                    snapshots.push(name);
                }
                3 => writeln!(code, "    let _ = counts.remove(\"{key}\")").unwrap(),
                _ => writeln!(code, "    counts[\"{key}\"] = mix(xs[{item}], delta)").unwrap(),
            }
        }
        // Compare membership and values independently of map iteration order.
        for map in snapshots.iter().map(String::as_str).chain(["counts"]) {
            writeln!(
                code,
                "    print(({map}.len(), {map}.get(\"k0\"), {map}.get(\"k1\"), {map}.get(\"k2\")))"
            )
            .unwrap();
        }
        code
    }

    fn int(&mut self, depth: usize) -> String {
        if depth == 0 {
            return match self.below(3) {
                0 => "x".into(),
                1 => "y".into(),
                _ => format!("({})", self.below(127) as i64 - 63),
            };
        }
        let left = self.int(depth - 1);
        let right = self.int(depth - 1);
        match self.below(7) {
            0 => format!("(({left} + {right}) % 97)"),
            1 => format!("(({left} - {right}) % 97)"),
            2 => format!("(({left} * {right}) % 97)"),
            3 => format!("({left} % {})", self.below(30) + 1),
            4 => format!("(if {left} < {right} {{ x }} else {{ y }})"),
            5 => format!("(match {left} == {right} {{ true => {left}, false => {right} }})"),
            _ => format!("({left} / {})", self.below(15) + 1),
        }
    }
}

pub fn generate(seed: u64) -> Case {
    let mut rng = Random(seed);
    let expr = rng.int(2 + (seed % 2) as usize);
    let items = (0..3 + rng.below(5))
        .map(|_| (rng.below(71) as i64 - 35).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let rounds = 1 + rng.below(5);
    let offset = rng.below(31);
    let label = ["ready", "café", "東京", "β"][rng.below(4) as usize];
    let mutation = match rng.below(3) {
        0 => "xs[i] = mix(xs[i], bonus)",
        1 => "xs[i] = mix(bonus, xs[i])",
        _ => "xs[i] = recur(2, xs[i])",
    };
    let exit = if seed % 8 == 6 {
        101
    } else if seed % 4 == 3 {
        (rng.below(60) + 3) as i32
    } else {
        0
    };
    let (import, effects, finish) = if exit == 0 {
        ("", "io", String::new())
    } else if exit == 101 {
        ("", "io", "print(pick(xs, xs.len()))".into())
    } else {
        ("import proc", "io, proc", format!("proc.exit({exit})"))
    };
    let map_updates = rng.map_updates();
    let source = format!(
        r#"{import}
fn mix(x: Int, y: Int) -> Int {{ {expr} }}
fn pick(xs: [Int], index: Int) -> Int {{ xs[index] }}
fn recur(n: Int, x: Int) -> Int {{
    if n == 0 {{ x }} else {{ mix(recur(n - 1, x), n) }}
}}
fn update(inout xs: [Int], bonus: Int) {{
    for i in 0..xs.len() {{ {mutation} }}
}}
fn main() uses {effects} {{
    var xs = [{items}]
    let original = xs
    for i in 0..{rounds} {{ update(inout xs, i + {offset}) }}
    print(original)
    print(xs)
    let delta = xs[0]
    let mapped = xs.map(fn(x) => mix(x, delta))
    print(mapped)
    var report = StrBuilder.new()
    report.push_str("{label}")
    report.push(mapped[0])
    let text = report.finish()
    var bytes = text.bytes()
    bytes[0] = 97
    print(text)
    print(bytes)
{map_updates}    {finish}
}}
"#
    );
    Case { source, exit }
}

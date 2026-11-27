#!/bin/sh
# Time `vow check` on a generated ~10k-line program, and full builds of one
# program in Vow, Go and Rust. Usage: bench/compile_speed.sh [vow binary]
vow="${1:-vow}"
dir=$(mktemp -d)
python3 - "$dir/big.vow" <<'PY'
import sys
out = []
for i in range(500):
    out.append(f"""struct P{i} {{
    a: Int,
    b: Str,
}}

fn f{i}(xs: [Int], p: P{i}) -> Result[Int, Str] {{
    var total = 0
    for x in xs {{
        if x % 3 == 0 {{
            total += x * {i}
        }} else {{
            total -= 1
        }}
    }}
    let m = {{"k": total}}
    match m.get("k") {{
        Some(v) => Ok(v + p.a),
        None => Err("missing {{p.b}}"),
    }}
}}
""")
out.append("fn main() uses io {\n" + "\n".join(f"    print(f{i}([1, 2, 3], P{i} {{ a: {i}, b: \"x\" }}))" for i in range(500)) + "\n}\n")
open(sys.argv[1], "w").write("\n".join(out))
PY
echo "lines: $(wc -l < "$dir/big.vow")"
t0=$(python3 -c 'import time;print(time.time())')
"$vow" check "$dir/big.vow" >/dev/null || exit 1
t1=$(python3 -c 'import time;print(time.time())')
python3 -c "print('vow check 10k lines: %.0f ms' % (($t1-$t0)*1000))"

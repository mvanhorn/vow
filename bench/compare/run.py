"""Run every benchmark and build for Vow, Go, Rust, Zig and C, 5 trials each,
verify each result, and print median wall times. Usage: python3 bench/compare/run.py"""
import os, shutil, statistics, subprocess, sys, time
H = os.path.dirname(os.path.abspath(__file__))
LANGS, BENCHES, K = ["vow", "go", "rust", "zig", "c"], ["fib", "sort", "words", "trees"], 5
def trial(cmd, verify):
    t0 = time.perf_counter()
    p = subprocess.run(cmd, capture_output=True, text=True)
    ms = (time.perf_counter() - t0) * 1000
    v = subprocess.run([sys.executable, os.path.join(H, "verify.py"), *verify], input=p.stdout, capture_output=True, text=True)
    if p.returncode or v.returncode:
        sys.exit(f"FAIL {cmd}: {v.stdout}{p.stderr}")
    return ms
task = os.path.join(H, "task.sh")
os.makedirs(os.path.join(H, "out", "bin"), exist_ok=True)
for l in LANGS:
    for b in BENCHES:
        subprocess.run([task, "build", l, b, "release"], check=True, capture_output=True)
        shutil.copy(os.path.join(H, "out", "build", f"{l}-{b}-release", "prog"), os.path.join(H, "out", "bin", f"{b}_{l}"))
rows = [(f"run {b}", [task, "run", "{l}", b], ["run", b]) for b in BENCHES]
rows += [(f"build {b} {o}", [task, "build", "{l}", b, o], ["build", "{l}", b, o]) for o in ("release", "debug") for b in BENCHES]
print("| task | " + " | ".join(LANGS) + " |")
for name, cmd, ver in rows:
    cells = []
    for l in LANGS:
        sub = lambda xs: [x.replace("{l}", l) for x in xs]
        ms = statistics.median(trial(sub(cmd), sub(ver)) for _ in range(K))
        cells.append(f"{ms:.0f} ms")
    print(f"| {name} | " + " | ".join(cells) + " |", flush=True)

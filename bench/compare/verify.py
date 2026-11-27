#!/usr/bin/env python3
"""verify.py run <bench>               stdin must equal the bench's expected output
verify.py build <lang> <bench> <opt>   stdin must say 'built ...' and the fresh binary must print the expected output
verify.py agent <lang>                 stdin must report all hidden tests passing"""
import os, subprocess, sys, time
EXPECTED = {"fib": "9227465", "sort": "684352845", "words": "5000 w2903 253", "trees": "2621420"}
H = os.path.dirname(os.path.abspath(__file__))
out = sys.stdin.read().strip()
kind = sys.argv[1] if len(sys.argv) > 1 else ""
def fail(msg):
    print("FAIL:", msg); sys.exit(1)
if kind == "run":
    b = sys.argv[2]
    if out != EXPECTED[b]: fail(f"got {out!r}, want {EXPECTED[b]!r}")
elif kind == "build":
    lang, b, opt = sys.argv[2:5]
    if out.splitlines()[-1:] != [f"built {lang} {b} {opt}"]: fail(f"build did not report success: {out[-200:]!r}")
    binp = os.path.join(H, "out", "build", f"{lang}-{b}-{opt}", "prog")
    if not os.path.isfile(binp) or time.time() - os.path.getmtime(binp) > 120: fail("no fresh binary")
    got = subprocess.run([binp], capture_output=True, text=True, timeout=60).stdout.strip()
    if got != EXPECTED[b]: fail(f"fresh binary printed {got!r}")
elif kind == "agent":
    last = out.splitlines()[-1] if out else ""
    parts = last.split()
    if len(parts) != 2 or parts[0] != "PASS": fail(f"bad summary {last!r}")
    p, t = parts[1].split("/")
    if p != t or int(t) == 0: fail(f"{p}/{t} hidden tests")
else:
    fail("usage")
print("OK")

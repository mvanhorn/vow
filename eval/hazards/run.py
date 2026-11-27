"""Classify how each toolchain handles a seeded bug: caught at compile time,
prevented by design (the program is correct anyway, checked against
expected.txt over 5 runs), caught at runtime (nonzero exit), or silent.
Release builds, since that is what ships. Score: compile/prevented 2,
runtime 1, silent 0."""
import os, subprocess, sys, tempfile, json
HERE = os.path.dirname(os.path.abspath(__file__))
tmp = tempfile.mkdtemp()
def build(lang, src, out):
    cmd = {'vow': ['vow', 'build', '--release', src, '-o', out],
           'go': ['go', 'build', '-o', out, src],
           'rs': ['rustc', '-O', '--edition', '2021', '-o', out, src],
           # ReleaseSafe keeps Zig's overflow and bounds checks; ReleaseFast would remove them.
           'zig': ['zig', 'build-exe', '-O', 'ReleaseSafe', '-lc', src, f'-femit-bin={out}'],
           'c': ['cc', '-O2', '-o', out, src]}[lang]
    return subprocess.run(cmd, capture_output=True, text=True)
LANGS = ['vow', 'go', 'rs', 'zig', 'c']
rows = {}
for case in sorted(d for d in os.listdir(HERE) if os.path.isdir(os.path.join(HERE, d))):
    rows[case] = {}
    for lang in LANGS:
        src = os.path.join(HERE, case, f'bug.{lang}')
        out = os.path.join(tmp, f'{case}-{lang}')
        b = build(lang, src, out)
        if b.returncode != 0:
            rows[case][lang] = 'compile'
            continue
        p = subprocess.run([out], capture_output=True, text=True)
        exp = os.path.join(HERE, case, 'expected.txt')
        if p.returncode != 0:
            rows[case][lang] = 'runtime'
        elif os.path.exists(exp) and all(subprocess.run([out], capture_output=True, text=True).stdout == open(exp).read() for _ in range(5)):
            rows[case][lang] = 'prevented'  # the bug cannot happen in this language
        else:
            rows[case][lang] = 'silent'
score = {'compile': 2, 'prevented': 2, 'runtime': 1, 'silent': 0}
print(json.dumps(rows, indent=1))
for lang in LANGS:
    print(lang, sum(score[r[lang]] for r in rows.values()), '/', 2 * len(rows))

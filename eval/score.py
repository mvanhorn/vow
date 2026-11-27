"""Score a solutions directory: python3 score.py <dir> <vow|go|rust>"""
import os, subprocess, sys, json, collections
HERE = os.path.dirname(os.path.abspath(__file__))
sol, lang = sys.argv[1], sys.argv[2]
ext = {'vow': 'vow', 'go': 'go', 'rust': 'rs'}[lang]
tasks = sorted(sys.argv[3].split(',')) if len(sys.argv) > 3 else sorted(os.listdir(os.path.join(HERE, 'tasks')))
attempts = collections.defaultdict(list)
log = os.path.join(sol, 'attempts.log')
if os.path.exists(log):
    for line in open(log):
        f, rc = line.split()
        attempts[f.rsplit('.', 1)[0]].append(int(rc))
res = {}
for t in tasks:
    src = os.path.join(sol, f'{t}.{ext}')
    r = {'present': os.path.exists(src), 'passed': 0, 'total': 0,
         'compiles': len(attempts[t]), 'failed_compiles': sum(1 for a in attempts[t] if a != 0),
         'loc': sum(1 for l in open(src) if l.strip()) if os.path.exists(src) else 0}
    tdir = os.path.join(HERE, 'tasks', t, 'tests')
    ins = sorted(f for f in os.listdir(tdir) if f.endswith('.in'))
    r['total'] = len(ins)
    if r['present']:
        b = os.path.join(sol, f'{t}.score.bin')
        cmd = {'vow': ['vow', 'build', src, '-o', b], 'go': ['go', 'build', '-o', b, src],
               'rust': ['rustc', '--edition', '2021', '-O', '-o', b, src]}[lang]
        ok = subprocess.run(cmd, capture_output=True).returncode == 0
        r['builds'] = ok
        if ok:
            for f in ins:
                inp = open(os.path.join(tdir, f)).read()
                want = open(os.path.join(tdir, f[:-3] + '.out')).read()
                try:
                    p = subprocess.run([b], input=inp, capture_output=True, text=True, timeout=10)
                    if p.stdout == want: r['passed'] += 1
                except subprocess.TimeoutExpired:
                    pass
    res[t] = r
solved = sum(1 for r in res.values() if r['total'] and r['passed'] == r['total'])
tests = sum(r['passed'] for r in res.values()); total = sum(r['total'] for r in res.values())
comp = sum(r['compiles'] for r in res.values()); fail = sum(r['failed_compiles'] for r in res.values())
first_clean = sum(1 for t in tasks if attempts[t] and attempts[t][0] == 0)
summary = {'lang': lang, 'tasks_fully_solved': solved, 'tasks': len(tasks), 'tests_passed': tests, 'tests_total': total,
           'compile_attempts': comp, 'failed_compiles': fail, 'first_compile_clean': first_clean,
           'loc': sum(r['loc'] for r in res.values())}
print(json.dumps({'summary': summary, 'tasks': res}, indent=1))

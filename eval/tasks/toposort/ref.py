import sys
deps={}
for l in sys.stdin.read().split('\n'):
    if not l.strip(): continue
    a,b=l.split(':',1);a=a.strip()
    deps.setdefault(a,set())
    for d in b.split():
        deps[a].add(d);deps.setdefault(d,set())
done=set()
while len(done)<len(deps):
    ready=sorted(t for t in deps if t not in done and deps[t]<=done)
    if not ready:
        print('cycle: '+' '.join(sorted(t for t in deps if t not in done)));break
    print(ready[0]);done.add(ready[0])

import sys,heapq
L=[l for l in sys.stdin.read().split('\n')]
E=int(L[0]);g={}
for l in L[1:1+E]:
    u,v,w=l.split();w=int(w)
    g.setdefault(u,[]).append((v,w));g.setdefault(v,[]).append((u,w))
for l in L[1+E:]:
    if not l.strip(): continue
    s,t=l.split()
    if s not in g or t not in g: print('unreachable');continue
    best={s:(0,[s])};pq=[(0,[s])];done=set()
    while pq:
        d,p=heapq.heappop(pq);u=p[-1]
        if u in done: continue
        done.add(u)
        for v,w in g[u]:
            nd=d+w;np=p+[v]
            if v not in best or (nd,np)<best[v]:
                best[v]=(nd,np);heapq.heappush(pq,(nd,np))
    if t not in best: print('unreachable')
    else: print(f"{best[t][0]}: "+' -> '.join(best[t][1]))

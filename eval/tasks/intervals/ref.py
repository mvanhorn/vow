import sys
L=[l for l in sys.stdin.read().split('\n') if l.strip()]
n=int(L[0]);iv=sorted(tuple(map(int,l.split())) for l in L[1:1+n])
m=[]
for s,e in iv:
    if m and s<=m[-1][1]+1: m[-1][1]=max(m[-1][1],e)
    else: m.append([s,e])
for s,e in m: print(s,e)
print('total',sum(e-s+1 for s,e in m))
for l in L[1+n:]:
    x=int(l.split()[1])
    h=[(s,e) for s,e in m if s<=x<=e]
    print(f'{x} in [{h[0][0]}, {h[0][1]}]' if h else f'{x} out')

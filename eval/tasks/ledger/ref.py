import sys
acc={}
def amt(s):
    return int(s) if s.isdigit() and int(s)>0 else None
for l in sys.stdin.read().split('\n'):
    w=l.split()
    if not w: continue
    c=w[0]
    if c=='open' and len(w)==2:
        if w[1] in acc: print(f'error: {w[1]} exists')
        else: acc[w[1]]=0
    elif c in('deposit','withdraw') and len(w)==3:
        n=w[1]
        if n not in acc: print(f'error: no account {n}');continue
        a=amt(w[2])
        if a is None: print('error: bad amount');continue
        if c=='deposit': acc[n]+=a
        elif acc[n]<a: print(f'error: insufficient funds in {n}')
        else: acc[n]-=a
    elif c=='transfer' and len(w)==4:
        f,t=w[1],w[2]
        if f not in acc: print(f'error: no account {f}');continue
        if t not in acc: print(f'error: no account {t}');continue
        a=amt(w[3])
        if a is None: print('error: bad amount');continue
        if acc[f]<a: print(f'error: insufficient funds in {f}');continue
        acc[f]-=a;acc[t]+=a
    else: print('error: bad command')
for n in sorted(acc): print(n,acc[n])
